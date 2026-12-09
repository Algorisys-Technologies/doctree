//! Reading and writing docs on the server, for the API. An edit is made on a
//! doc loaded from Postgres, stored as one update like any client's, and
//! relayed to the sockets that have the doc open, so people see it at once.

use std::collections::HashMap;

use axum::body::Bytes;
use doctree_proto::sync::{CollabKind, Update};
use doctree_proto::{Body, Envelope};
use prost::Message as _;
use uuid::Uuid;
use yrs::{Doc, ReadTxn, StateVector, Transact};

use crate::AppState;
use crate::access::AccessLevel;
use crate::error::{ApiError, ApiResult};
use crate::hub::Event;

/// Who is reading or writing, and where.
#[derive(Clone, Copy)]
pub struct Store<'a> {
    pub state: &'a AppState,
    pub workspace: Uuid,
    pub user: Uuid,
}

pub fn kind_of(name: &str) -> CollabKind {
    match name {
        "folder" => CollabKind::Folder,
        "document" => CollabKind::Document,
        "database" => CollabKind::Database,
        "row" => CollabKind::Row,
        "block" => CollabKind::Block,
        _ => CollabKind::Unspecified,
    }
}

/// ms since 1970, now.
pub fn now_ms() -> f64 {
    (time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as f64
}

/// Where a doc lives: the workspace's tree, someone's private pages, or a
/// restricted page's subtree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Shared,
    Private(Uuid),
    Scope(Uuid),
}

impl Place {
    pub fn of(owner: Option<Uuid>, scope: Option<Uuid>) -> Self {
        match (owner, scope) {
            (Some(o), _) => Self::Private(o),
            (None, Some(s)) => Self::Scope(s),
            (None, None) => Self::Shared,
        }
    }

    pub fn is_private(self) -> bool {
        matches!(self, Self::Private(_))
    }

    pub fn scope(self) -> Option<Uuid> {
        match self {
            Self::Scope(s) => Some(s),
            _ => None,
        }
    }
}

/// A doc as loaded, with what it is, where it lives, and what the caller may do.
pub struct Loaded {
    pub doc: Doc,
    pub kind: String,
    pub owner: Option<Uuid>,
    pub place: Place,
    pub level: AccessLevel,
}

/// One new doc to store: its id, kind, and first update.
pub struct NewDoc {
    pub oid: Uuid,
    pub kind: &'static str,
    pub update: Vec<u8>,
}

/// An update that changes nothing: no structs, no deletions.
fn is_noop(update: &[u8]) -> bool {
    update == [0, 0]
}

impl Store<'_> {
    /// A doc the caller may read, or None (missing, deleted, elsewhere, private
    /// to someone else, or restricted and not open to them).
    pub async fn read(&self, oid: Uuid) -> ApiResult<Option<Loaded>> {
        let db = self.state.db()?;
        // Updates first, then the head: see `doctree_db::pending_updates`.
        let updates = doctree_db::pending_updates(db, oid).await?;
        let Some(head) = doctree_db::collab_head(db, oid).await? else {
            return Ok(None);
        };
        if head.workspace_id != self.workspace {
            return Ok(None);
        }
        let Some(level) =
            crate::access::doc_level(self.state, head.owner_id, head.scope_id, self.user).await?
        else {
            return Ok(None);
        };
        let logs: Vec<Vec<u8>> = updates.into_iter().map(|(_, u)| u).collect();
        let state = head.state;
        let doc = tokio::task::spawn_blocking(move || doctree_collab::open_doc(&state, &logs))
            .await
            .map_err(ApiError::internal)?
            .map_err(ApiError::internal)?;
        Ok(Some(Loaded {
            doc,
            kind: head.kind,
            owner: head.owner_id,
            place: Place::of(head.owner_id, head.scope_id),
            level,
        }))
    }

    /// Several docs the caller may read, each turned into `T` by `read` (off the async threads).
    pub async fn read_many<T: Send + 'static>(
        &self,
        oids: &[Uuid],
        read: impl Fn(&Doc) -> T + Send + Sync + 'static,
    ) -> ApiResult<HashMap<Uuid, T>> {
        let mut out = HashMap::new();
        let read = std::sync::Arc::new(read);
        for chunk in oids.chunks(2000) {
            let docs =
                doctree_db::docs_for_reading(self.state.db()?, self.workspace, self.user, chunk)
                    .await?;
            let read = read.clone();
            let part = tokio::task::spawn_blocking(move || open_all(docs, &*read))
                .await
                .map_err(ApiError::internal)?;
            out.extend(part);
        }
        Ok(out)
    }

    /// Change a doc the caller may write: `change` edits it in place. The
    /// update it makes is stored and relayed. Returns what `change` returns.
    pub async fn edit<R>(
        &self,
        oid: Uuid,
        change: impl FnOnce(&Doc) -> ApiResult<R>,
    ) -> ApiResult<R> {
        let Some(loaded) = self.read(oid).await? else {
            return Err(ApiError::not_found("not_found", "There is no such page."));
        };
        crate::access::require(Some(loaded.level), AccessLevel::Edit)?;
        let before = loaded.doc.transact().state_vector();
        let result = change(&loaded.doc)?;
        let update = loaded.doc.transact().encode_state_as_update_v1(&before);
        if !is_noop(&update) {
            self.store(oid, kind_of(&loaded.kind), update).await?;
        }
        Ok(result)
    }

    /// Store one update of an existing doc and relay it.
    async fn store(&self, oid: Uuid, kind: CollabKind, update: Vec<u8>) -> ApiResult<()> {
        let seq =
            doctree_db::append_update(self.state.db()?, self.workspace, oid, &update, self.user)
                .await?;
        self.relay(oid, kind, seq, update);
        if let Some(name) = crate::sync::kind_name(kind) {
            self.state
                .webhooks
                .changed(self.workspace, oid, name, self.user);
        }
        Ok(())
    }

    fn relay(&self, oid: Uuid, kind: CollabKind, seq: i64, update: Vec<u8>) {
        let frame = Envelope {
            body: Some(Body::Update(Update {
                oid: oid.as_bytes().to_vec(),
                kind: kind as i32,
                seq: seq as u64,
                update,
            })),
        };
        // Origin 0 is no socket: every socket with the doc open gets it.
        self.state.hub.publish(
            self.workspace,
            Event {
                origin: 0,
                oid,
                frame: Bytes::from(frame.encode_to_vec()),
                to: None,
            },
        );
    }

    /// Store new docs (made with `new_doc`) in `place`: private to the caller,
    /// or in a restricted page the caller may edit.
    pub async fn create(&self, docs: Vec<NewDoc>, place: Place) -> ApiResult<()> {
        if docs.is_empty() {
            return Ok(());
        }
        let db = self.state.db()?;
        let ids: Vec<(Uuid, &str)> = docs.iter().map(|d| (d.oid, d.kind)).collect();
        match place {
            Place::Shared => doctree_db::create_collabs(db, self.workspace, &ids).await?,
            Place::Private(owner) => {
                if owner != self.user {
                    return Err(ApiError::forbidden());
                }
                doctree_db::create_collabs(db, self.workspace, &ids).await?;
                let oids: Vec<Uuid> = docs.iter().map(|d| d.oid).collect();
                doctree_db::set_owner(db, self.workspace, &oids, Some(owner), owner).await?;
            }
            Place::Scope(scope) => {
                let level =
                    crate::access::doc_level(self.state, None, Some(scope), self.user).await?;
                crate::access::require(level, AccessLevel::Edit)?;
                doctree_db::set_scope(db, self.workspace, &ids, Some(scope), self.user).await?;
            }
        }
        for chunk in docs.chunks(500) {
            let items: Vec<(Uuid, &[u8])> =
                chunk.iter().map(|d| (d.oid, d.update.as_slice())).collect();
            let seqs = doctree_db::append_updates(db, self.workspace, self.user, &items).await?;
            for (d, seq) in chunk.iter().zip(seqs) {
                self.relay(d.oid, kind_of(d.kind), seq, d.update.clone());
            }
        }
        Ok(())
    }
}

/// Open docs and read each, spread over the machine's cores when there are many.
fn open_all<T: Send>(
    docs: Vec<(Uuid, Vec<u8>, Vec<Vec<u8>>)>,
    read: &(impl Fn(&Doc) -> T + Sync),
) -> Vec<(Uuid, T)> {
    let one = |(oid, state, updates): (Uuid, Vec<u8>, Vec<Vec<u8>>)| {
        let doc = doctree_collab::open_doc(&state, &updates).ok()?;
        Some((oid, read(&doc)))
    };
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(8);
    if threads <= 1 || docs.len() < 200 {
        return docs.into_iter().filter_map(one).collect();
    }
    let per = docs.len().div_ceil(threads);
    let mut parts: Vec<Vec<_>> = Vec::new();
    let mut docs = docs.into_iter();
    loop {
        let part: Vec<_> = docs.by_ref().take(per).collect();
        if part.is_empty() {
            break;
        }
        parts.push(part);
    }
    std::thread::scope(|s| {
        let running: Vec<_> = parts
            .into_iter()
            .map(|part| s.spawn(move || part.into_iter().filter_map(one).collect::<Vec<_>>()))
            .collect();
        running
            .into_iter()
            .flat_map(|h| h.join().unwrap_or_default())
            .collect()
    })
}

/// A new doc's first update, made by `fill`.
pub fn new_doc(oid: Uuid, kind: &'static str, fill: impl FnOnce(&Doc)) -> NewDoc {
    let doc = Doc::new();
    fill(&doc);
    let update = doc
        .transact()
        .encode_state_as_update_v1(&StateVector::default());
    NewDoc { oid, kind, update }
}
