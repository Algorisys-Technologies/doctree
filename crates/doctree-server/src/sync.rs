//! The realtime socket: one per open workspace on a device.
//!
//! 1. The client's first frame is `Hello` with an access token.
//! 2. `SyncRequest` attaches a doc. The server answers with what the client is
//!    missing (`Update`) and its own state vector (`SyncRequest`), and the client
//!    answers that with what the server is missing.
//! 3. Each client `Update` is stored, acknowledged (`Ack`) and sent to every
//!    other socket attached to the doc. `Awareness` is relayed, never stored.
//!
//! Guests never attach the folder doc. They attach only documents shared with
//! them (see `guests`), and edit only those shared for editing. When what they
//! may see changes, the server sends `AccessChanged` for each affected doc and
//! a `tree_changed` notice, so the client reloads its list of shared pages.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::response::Response;
use doctree_proto::sync::{
    AccessChanged, Ack, Awareness, CollabKind, Notice, SyncRequest, Update, notice::Level,
};
use doctree_proto::{Body, Envelope};
use futures_util::FutureExt as _;
use prost::Message as _;
use tokio::sync::broadcast::error::RecvError;
use uuid::Uuid;

use crate::AppState;
use crate::access::AccessLevel;
use crate::auth::verify_access;
use crate::hub::Event;

const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
const PING_EVERY: Duration = Duration::from_secs(25);
const MAX_FRAME: usize = 16 << 20;
/// Most SyncRequests in one SyncBatch.
const MAX_BATCH: usize = 1000;
/// Most updates stored in one commit.
const MAX_UPDATE_BATCH: usize = 500;
/// How often a guest connection may recheck what it can see.
const GUEST_RECHECK: Duration = Duration::from_secs(1);

static NEXT_CONN: AtomicU64 = AtomicU64::new(1);

pub async fn upgrade(
    State(state): State<AppState>,
    Path(workspace): Path<Uuid>,
    ws: WebSocketUpgrade,
) -> Response {
    ws.max_message_size(MAX_FRAME)
        .on_upgrade(move |socket| async move { serve(state, workspace, socket).await })
}

fn frame(body: Body) -> Message {
    Message::Binary(Bytes::from(Envelope { body: Some(body) }.encode_to_vec()))
}

fn notice(level: Level, code: &str, message: &str) -> Message {
    frame(Body::Notice(Notice {
        level: level as i32,
        code: code.into(),
        message: message.into(),
    }))
}

/// A sync request refused. When it may not be opened, `AccessChanged` follows
/// the notice, so the client knows which doc it cannot read.
fn refused(oid: &[u8], (code, message): (&str, String)) -> Vec<Message> {
    let mut out = vec![notice(Level::Error, code, &message)];
    if code == "forbidden" && oid.len() == 16 {
        out.push(frame(Body::AccessChanged(AccessChanged {
            oid: oid.to_vec(),
            can_read: false,
            can_write: false,
        })));
    }
    out
}

/// Tell the client it may read a doc but not change it.
fn read_only(oid: Uuid) -> Message {
    frame(Body::AccessChanged(AccessChanged {
        oid: oid.as_bytes().to_vec(),
        can_read: true,
        can_write: false,
    }))
}

pub fn kind_name(kind: CollabKind) -> Option<&'static str> {
    Some(match kind {
        CollabKind::Folder => "folder",
        CollabKind::User => "user",
        CollabKind::Document => "document",
        CollabKind::Database => "database",
        CollabKind::Row => "row",
        CollabKind::Block => "block",
        CollabKind::Unspecified => return None,
    })
}

async fn close(mut socket: WebSocket, code: u16, reason: &str) {
    let _ = socket
        .send(Message::Close(Some(CloseFrame {
            code,
            reason: reason.into(),
        })))
        .await;
}

/// Wait for `Hello` and check the token and membership.
async fn handshake(
    state: &AppState,
    workspace: Uuid,
    socket: &mut WebSocket,
) -> Result<(Uuid, String), (u16, &'static str)> {
    let first = tokio::time::timeout(HELLO_TIMEOUT, socket.recv()).await;
    let Ok(Some(Ok(Message::Binary(bytes)))) = first else {
        return Err((4400, "expected hello"));
    };
    let Ok(Envelope {
        body: Some(Body::Hello(hello)),
    }) = Envelope::decode(bytes)
    else {
        return Err((4400, "expected hello"));
    };
    let user = verify_access(&state.keys, &hello.access_token).ok_or((4401, "unauthorized"))?;
    let db = state.db().map_err(|_| (1011, "no database"))?;
    match doctree_db::member_role(db, workspace, user).await {
        Ok(Some(role)) => Ok((user, role)),
        Ok(_) => Err((4403, "forbidden")),
        Err(err) => {
            tracing::error!("membership check failed: {err}");
            Err((1011, "server error"))
        }
    }
}

struct Conn<'a> {
    state: &'a AppState,
    workspace: Uuid,
    user: Uuid,
    id: u64,
    /// Attached docs and their kinds.
    attached: HashMap<Uuid, CollabKind>,
    /// Cursors this connection has shown, per doc: awareness client → last clock.
    /// They are cleared for everyone when the doc detaches or the socket closes.
    presence: HashMap<Uuid, HashMap<u64, u64>>,
    /// For guests: the pages they may open, and whether they may edit them.
    guest: Option<GuestAccess>,
    /// For members: the restricted pages they may open, at what level (read
    /// when first needed, again after access changes).
    scopes: Option<HashMap<Uuid, AccessLevel>>,
    /// Attached docs of restricted pages: their scope and the level they were opened at.
    scoped: HashMap<Uuid, (Uuid, AccessLevel)>,
    /// Groups or lists changed since `scopes` was read.
    scopes_stale: bool,
}

struct GuestAccess {
    pages: HashMap<String, bool>,
    /// The shared tree as last sent, to notice renames and moves.
    tree: String,
    /// The folder or the grants changed since `pages` was computed.
    stale: bool,
}

async fn serve(state: AppState, workspace: Uuid, mut socket: WebSocket) {
    let (user, role) = match handshake(&state, workspace, &mut socket).await {
        Ok(found) => found,
        Err((code, reason)) => return close(socket, code, reason).await,
    };
    let mut events = state.hub.subscribe(workspace);
    let guest = (role == "guest").then(|| GuestAccess {
        pages: HashMap::new(),
        tree: String::new(),
        stale: true,
    });
    let mut conn = Conn {
        state: &state,
        workspace,
        user,
        id: NEXT_CONN.fetch_add(1, Ordering::Relaxed),
        attached: HashMap::new(),
        presence: HashMap::new(),
        guest,
        scopes: None,
        scoped: HashMap::new(),
        scopes_stale: false,
    };
    let mut recheck = tokio::time::interval(GUEST_RECHECK);
    tracing::debug!(conn = conn.id, %user, %workspace, "socket open");

    if socket.send(notice(Level::Info, "ready", "")).await.is_err() {
        return;
    }
    let mut ping = tokio::time::interval(PING_EVERY);
    ping.tick().await;

    loop {
        tokio::select! {
            incoming = socket.recv() => {
                let Some(Ok(message)) = incoming else { break };
                // Updates that have already arrived are stored together (one
                // commit instead of one each: an import sends thousands).
                // Whatever else arrived meanwhile is handled after them, in order.
                let mut next = Some(message);
                let mut closing = false;
                while let Some(message) = next.take() {
                    let replies = match message {
                        Message::Binary(bytes) => match Envelope::decode(bytes) {
                            Ok(Envelope { body: Some(Body::Update(first)) }) => {
                                let mut batch = vec![first];
                                while batch.len() < MAX_UPDATE_BATCH {
                                    match socket.recv().now_or_never() {
                                        Some(Some(Ok(Message::Binary(b)))) => match Envelope::decode(b.clone()) {
                                            Ok(Envelope { body: Some(Body::Update(u)) }) => batch.push(u),
                                            _ => {
                                                next = Some(Message::Binary(b));
                                                break;
                                            }
                                        },
                                        Some(Some(Ok(other))) => {
                                            next = Some(other);
                                            break;
                                        }
                                        Some(_) => {
                                            closing = true;
                                            break;
                                        }
                                        None => break, // nothing more yet
                                    }
                                }
                                conn.updates(batch).await
                            }
                            Ok(Envelope { body: Some(body) }) => conn.handle(body).await,
                            _ => vec![notice(Level::Error, "bad_frame", "Could not decode the frame.")],
                        },
                        Message::Close(_) => {
                            closing = true;
                            vec![]
                        }
                        _ => vec![],
                    };
                    for reply in replies {
                        if socket.send(reply).await.is_err() {
                            closing = true;
                            break;
                        }
                    }
                    if closing { break; }
                }
                if closing { break; }
            }
            event = events.recv() => match event {
                Ok(event) => {
                    // The folder changed, or someone's access did: guests recheck soon.
                    if event.oid == workspace && let Some(g) = conn.guest.as_mut() {
                        g.stale = true;
                    }
                    // Groups or restricted pages' lists changed: members recheck soon.
                    if event.oid == workspace && event.frame.is_empty() && conn.guest.is_none() {
                        conn.scopes_stale = true;
                    }
                    if event.frame.is_empty() {
                        // A doc's privacy changed: close it if we may no longer open it.
                        if event.oid != workspace && conn.attached.contains_key(&event.oid) {
                            let mut failed = false;
                            for reply in conn.recheck_doc(event.oid).await {
                                if socket.send(reply).await.is_err() { failed = true; break; }
                            }
                            if failed { break; }
                        }
                        continue;
                    }
                    let wanted = match event.to {
                        Some(to) => to == conn.user,
                        None => conn.attached.contains_key(&event.oid),
                    };
                    if event.origin != conn.id && wanted
                        && socket.send(Message::Binary(event.frame.clone())).await.is_err() {
                        break;
                    }
                }
                Err(RecvError::Lagged(_)) => {
                    // We dropped live updates. Reconnecting re-runs the state-vector
                    // exchange for every attached doc, which repairs the gap.
                    close(socket, 4409, "lagged, reconnect").await;
                    conn.close_all();
                    drop(events);
                    state.hub.leave(workspace);
                    return;
                }
                Err(RecvError::Closed) => break,
            },
            _ = ping.tick() => {
                if socket.send(Message::Ping(Bytes::new())).await.is_err() { break; }
            }
            _ = recheck.tick(), if conn.guest.as_ref().is_some_and(|g| g.stale) || conn.scopes_stale => {
                // Taken out of the workspace (or left it): this connection ends.
                if let Ok(db) = state.db()
                    && matches!(doctree_db::member_role(db, workspace, user).await, Ok(None))
                {
                    close(socket, 4403, "forbidden").await;
                    break;
                }
                let replies = if conn.guest.is_some() {
                    conn.recheck_guest().await
                } else {
                    conn.recheck_scopes().await
                };
                let mut failed = false;
                for reply in replies {
                    if socket.send(reply).await.is_err() { failed = true; break; }
                }
                if failed { break; }
            }
        }
    }
    for oid in conn.presence.keys().copied().collect::<Vec<_>>() {
        conn.clear_presence(oid);
    }
    conn.close_all();
    drop(events);
    state.hub.leave(workspace);
    tracing::debug!(conn = conn.id, "socket closed");
}

impl Conn<'_> {
    /// Attach a doc, and tell the hub this socket wants its updates.
    fn open_doc(&mut self, oid: Uuid, kind: CollabKind) {
        if self.attached.insert(oid, kind).is_none() {
            self.state.hub.watch(oid, self.id);
        }
    }

    fn close_doc(&mut self, oid: Uuid) {
        if self.attached.remove(&oid).is_some() {
            self.state.hub.unwatch(oid, self.id);
        }
    }

    /// The socket is going away: it watches nothing any more.
    fn close_all(&mut self) {
        for oid in self.attached.keys().copied().collect::<Vec<_>>() {
            self.close_doc(oid);
        }
    }

    async fn handle(&mut self, body: Body) -> Vec<Message> {
        let result = match body {
            Body::SyncRequest(req) => {
                let oid = req.oid.clone();
                return self.attach(req).await.unwrap_or_else(|e| refused(&oid, e));
            }
            Body::SyncBatch(batch) => return self.attach_many(batch.requests).await,
            Body::Update(update) => return self.updates(vec![update]).await,
            Body::Awareness(awareness) => self.awareness(awareness),
            Body::Detach(detach) => {
                if let Ok(oid) = Uuid::from_slice(&detach.oid) {
                    self.close_doc(oid);
                    self.clear_presence(oid);
                }
                Ok(vec![])
            }
            _ => Err((
                "unexpected",
                "The server does not accept this frame.".to_owned(),
            )),
        };
        result.unwrap_or_else(|(code, message)| vec![notice(Level::Error, code, &message)])
    }

    async fn attach(&mut self, req: SyncRequest) -> Result<Vec<Message>, (&'static str, String)> {
        let oid = Uuid::from_slice(&req.oid)
            .map_err(|_| ("bad_oid", "Doc ids are 16-byte UUIDs.".to_owned()))?;
        let kind = CollabKind::try_from(req.kind).unwrap_or(CollabKind::Unspecified);
        let name =
            kind_name(kind).ok_or(("bad_kind", "Say what kind of doc this is.".to_owned()))?;
        // The folder doc's id is the workspace id; a member's private folder has
        // an id made from theirs; a restricted page's folder is in its scope.
        // Nothing else is a folder.
        let private_folder = crate::private::private_folder_id(self.workspace, self.user);
        let mut folder_id =
            oid == self.workspace || (self.guest.is_none() && oid == private_folder);
        if kind == CollabKind::Folder && !folder_id && self.guest.is_none() {
            let db = self
                .state
                .db()
                .map_err(|_| ("no_database", String::new()))?;
            folder_id = doctree_db::scope_of_folder(db, oid)
                .await
                .map_err(internal)?
                .is_some();
        }
        if (kind == CollabKind::Folder) != folder_id {
            return Err((
                "bad_kind",
                "Only the workspace's folder, your private folder and restricted pages' folders are folders.".into(),
            ));
        }
        if self.guest.is_some() {
            if !matches!(
                kind,
                CollabKind::Document | CollabKind::Database | CollabKind::Row | CollabKind::Block
            ) {
                return Err(("forbidden", "Guests open shared pages only.".into()));
            }
            let known = |c: &Self| {
                c.guest
                    .as_ref()
                    .is_some_and(|g| g.pages.contains_key(&oid.to_string()))
            };
            // A row added since we last looked is not in the map yet.
            if !known(self) {
                self.refresh_guest().await?;
            }
            if !known(self) {
                return Err(("forbidden", "This page is not shared with you.".into()));
            }
        }
        let db = self
            .state
            .db()
            .map_err(|_| ("no_database", String::new()))?;
        // Someone's private folder id must not be taken first as another kind of doc.
        if kind != CollabKind::Folder
            && doctree_db::collab_head(db, oid)
                .await
                .map_err(internal)?
                .is_none()
            && doctree_db::members(db, self.workspace)
                .await
                .map_err(internal)?
                .iter()
                .any(|m| crate::private::private_folder_id(self.workspace, m.user_id) == oid)
        {
            return Err(("forbidden", "This id is taken.".into()));
        }
        let owner = doctree_db::ensure_collab(db, oid, self.workspace, name)
            .await
            .map_err(internal)?;
        if owner != self.workspace {
            return Err(("forbidden", "This doc belongs to another workspace.".into()));
        }
        if oid == private_folder {
            doctree_db::own_folder(db, oid, self.user)
                .await
                .map_err(internal)?;
        }

        // Updates first, then the head: see `doctree_db::pending_updates`.
        let updates = doctree_db::pending_updates(db, oid)
            .await
            .map_err(internal)?;
        let head = doctree_db::collab_head(db, oid)
            .await
            .map_err(internal)?
            .ok_or(("gone", "This doc was deleted.".into()))?;
        if !crate::private::may_open(head.owner_id, self.user) {
            return Err(("forbidden", "This page is private.".into()));
        }
        let level = self.level_of(head.scope_id).await?;
        let Some(level) = level else {
            return Err(("forbidden", "This page is restricted.".into()));
        };
        let seq = updates
            .last()
            .map_or(head.compacted_seq, |(seq, _)| *seq.max(&head.compacted_seq));
        let logs: Vec<Vec<u8>> = updates.into_iter().map(|(_, u)| u).collect();
        let remote_sv = req.state_vector;
        let (missing, our_sv) = tokio::task::spawn_blocking(move || {
            doctree_collab::sync_reply(&head.state, &logs, &remote_sv)
        })
        .await
        .map_err(internal)?
        .map_err(|e| ("bad_state_vector", e.to_string()))?;

        self.open_doc(oid, kind);
        self.note_scoped(oid, head.scope_id, level);
        let oid_bytes = oid.as_bytes().to_vec();
        let mut out = Vec::new();
        if level < AccessLevel::Edit {
            out.push(read_only(oid));
        }
        out.extend([
            frame(Body::Update(Update {
                oid: oid_bytes.clone(),
                kind: kind as i32,
                seq: seq as u64,
                update: missing,
            })),
            frame(Body::SyncRequest(SyncRequest {
                oid: oid_bytes,
                kind: kind as i32,
                state_vector: our_sv,
            })),
        ]);
        Ok(out)
    }

    /// Several SyncRequests, answered as `attach` answers each, with the docs
    /// read from the database together. Docs that need more than reading
    /// (new ones, folders) go through `attach` one at a time.
    async fn attach_many(&mut self, requests: Vec<SyncRequest>) -> Vec<Message> {
        if requests.len() > MAX_BATCH {
            return vec![notice(
                Level::Error,
                "batch_too_large",
                &format!("Send at most {MAX_BATCH} requests in a batch."),
            )];
        }
        let mut out = Vec::new();
        let error = |(code, message): (&str, String)| notice(Level::Error, code, &message);
        // Simple ones are read together; the rest go one by one.
        let mut simple: Vec<(Uuid, CollabKind, Vec<u8>)> = Vec::new();
        let mut single: Vec<SyncRequest> = Vec::new();
        for req in requests {
            let kind = CollabKind::try_from(req.kind).unwrap_or(CollabKind::Unspecified);
            match Uuid::from_slice(&req.oid) {
                Ok(oid)
                    if matches!(
                        kind,
                        CollabKind::Document
                            | CollabKind::Database
                            | CollabKind::Row
                            | CollabKind::Block
                    ) && oid != self.workspace =>
                {
                    simple.push((oid, kind, req.state_vector))
                }
                _ => single.push(req),
            }
        }
        if self.guest.is_some()
            && simple.iter().any(|(oid, ..)| {
                !self
                    .guest
                    .as_ref()
                    .is_some_and(|g| g.pages.contains_key(&oid.to_string()))
            })
            && let Err(e) = self.refresh_guest().await
        {
            out.push(error(e));
        }
        let oids: Vec<Uuid> = simple.iter().map(|(oid, ..)| *oid).collect();
        let mut docs = match self.state.db() {
            Ok(db) => match doctree_db::docs_for_sync(db, &oids).await {
                Ok(docs) => docs,
                Err(e) => {
                    out.push(error(internal(e)));
                    return out;
                }
            },
            Err(_) => {
                out.push(error(("no_database", String::new())));
                return out;
            }
        };
        // New docs (a fresh import brings thousands) are created together.
        // Guests and anything unusual still take the full path.
        let new: Vec<(Uuid, &str)> = simple
            .iter()
            .filter(|(oid, ..)| !docs.contains_key(oid))
            .filter_map(|(oid, kind, _)| Some((*oid, kind_name(*kind)?)))
            .collect();
        if self.guest.is_none()
            && !new.is_empty()
            && let Ok(db) = self.state.db()
        {
            let created = async {
                // Someone's private folder id must not be taken as another kind of doc.
                let folders: std::collections::HashSet<Uuid> =
                    doctree_db::members(db, self.workspace)
                        .await?
                        .iter()
                        .map(|m| crate::private::private_folder_id(self.workspace, m.user_id))
                        .collect();
                let new: Vec<(Uuid, &str)> = new
                    .into_iter()
                    .filter(|(oid, _)| !folders.contains(oid))
                    .collect();
                doctree_db::create_collabs(db, self.workspace, &new).await?;
                let oids: Vec<Uuid> = new.iter().map(|(oid, _)| *oid).collect();
                doctree_db::docs_for_sync(db, &oids).await
            }
            .await;
            match created {
                Ok(created) => docs.extend(created),
                Err(e) => {
                    out.push(error(internal(e)));
                    return out;
                }
            }
        }
        let mut ready = Vec::new();
        for (oid, kind, sv) in simple {
            let Some(doc) = docs.remove(&oid) else {
                // New (or deleted): the full path creates it, or says why not.
                single.push(SyncRequest {
                    oid: oid.as_bytes().to_vec(),
                    kind: kind as i32,
                    state_vector: sv,
                });
                continue;
            };
            if let Some(g) = &self.guest
                && !g.pages.contains_key(&oid.to_string())
            {
                out.push(error((
                    "forbidden",
                    "This page is not shared with you.".into(),
                )));
                continue;
            }
            if doc.head.workspace_id != self.workspace {
                out.push(error((
                    "forbidden",
                    "This doc belongs to another workspace.".into(),
                )));
                continue;
            }
            if !crate::private::may_open(doc.head.owner_id, self.user) {
                out.extend(refused(
                    oid.as_bytes(),
                    ("forbidden", "This page is private.".into()),
                ));
                continue;
            }
            let level = match self.level_of(doc.head.scope_id).await {
                Ok(Some(level)) => level,
                Ok(None) => {
                    out.extend(refused(
                        oid.as_bytes(),
                        ("forbidden", "This page is restricted.".into()),
                    ));
                    continue;
                }
                Err(e) => {
                    out.push(error(e));
                    continue;
                }
            };
            self.note_scoped(oid, doc.head.scope_id, level);
            if level < AccessLevel::Edit {
                out.push(read_only(oid));
            }
            ready.push((oid, kind, sv, doc));
        }
        let replies = tokio::task::spawn_blocking(move || {
            ready
                .into_iter()
                .map(|(oid, kind, sv, doc)| {
                    let seq = doc
                        .updates
                        .last()
                        .map_or(doc.head.compacted_seq, |(seq, _)| {
                            *seq.max(&doc.head.compacted_seq)
                        });
                    let logs: Vec<Vec<u8>> = doc.updates.into_iter().map(|(_, u)| u).collect();
                    let reply = doctree_collab::sync_reply(&doc.head.state, &logs, &sv);
                    (oid, kind, seq, reply)
                })
                .collect::<Vec<_>>()
        })
        .await;
        let replies = match replies {
            Ok(r) => r,
            Err(e) => {
                out.push(error(internal(e)));
                return out;
            }
        };
        for (oid, kind, seq, reply) in replies {
            match reply {
                Ok((missing, our_sv)) => {
                    self.open_doc(oid, kind);
                    let oid_bytes = oid.as_bytes().to_vec();
                    out.push(frame(Body::Update(Update {
                        oid: oid_bytes.clone(),
                        kind: kind as i32,
                        seq: seq as u64,
                        update: missing,
                    })));
                    out.push(frame(Body::SyncRequest(SyncRequest {
                        oid: oid_bytes,
                        kind: kind as i32,
                        state_vector: our_sv,
                    })));
                }
                Err(e) => out.push(error(("bad_state_vector", e.to_string()))),
            }
        }
        for req in single {
            let oid = req.oid.clone();
            out.extend(match self.attach(req).await {
                Ok(frames) => frames,
                Err(e) => refused(&oid, e),
            });
        }
        out
    }

    /// May this update be stored? Returns its doc and kind.
    fn check_update(&self, update: &Update) -> Result<(Uuid, CollabKind), (&'static str, String)> {
        let oid = Uuid::from_slice(&update.oid).map_err(|_| ("bad_oid", String::new()))?;
        let kind = *self.attached.get(&oid).ok_or((
            "not_attached",
            "Send a SyncRequest for this doc first.".into(),
        ))?;
        if let Some(g) = &self.guest
            && g.pages.get(&oid.to_string()) != Some(&true)
        {
            return Err((
                "read_only",
                "You can view this page but not edit it.".into(),
            ));
        }
        if self
            .scoped
            .get(&oid)
            .is_some_and(|(_, level)| *level < AccessLevel::Edit)
        {
            return Err((
                "read_only",
                "You can view this page but not edit it.".into(),
            ));
        }
        doctree_collab::validate_update(&update.update)
            .map_err(|e| ("bad_update", e.to_string()))?;
        Ok((oid, kind))
    }

    /// Store updates (in one commit), relay them, and acknowledge each, in
    /// order. One that may not be stored gets its error, the rest go on.
    async fn updates(&mut self, batch: Vec<Update>) -> Vec<Message> {
        let mut out = Vec::new();
        let mut ok: Vec<(Uuid, CollabKind, Update)> = Vec::new();
        for update in batch {
            match self.check_update(&update) {
                Ok((oid, kind)) => ok.push((oid, kind, update)),
                Err((code, message)) => out.push(notice(Level::Error, code, &message)),
            }
        }
        if ok.is_empty() {
            return out;
        }
        let Ok(db) = self.state.db() else {
            out.push(notice(Level::Error, "no_database", ""));
            return out;
        };
        let items: Vec<(Uuid, &[u8])> = ok
            .iter()
            .map(|(oid, _, u)| (*oid, u.update.as_slice()))
            .collect();
        let seqs = match doctree_db::append_updates(db, self.workspace, self.user, &items).await {
            Ok(seqs) => seqs,
            Err(e) => {
                let (code, message) = internal(e);
                out.push(notice(Level::Error, code, &message));
                return out;
            }
        };
        for ((oid, kind, update), seq) in ok.into_iter().zip(seqs) {
            // Rows added to a private database must become private before the
            // update counts as done: without an ack, the client sends it again
            // and this is retried.
            if kind == CollabKind::Database
                && let Err((code, message)) = self.own_new_rows(oid, &update.update).await
            {
                out.push(notice(Level::Error, code, &message));
                continue;
            }
            // Pages moved into a restricted page, or back to the workspace's tree,
            // take that place (with their rows and synced blocks).
            if kind == CollabKind::Folder
                && let Err((code, message)) = self.place_pages(oid, &update.update).await
            {
                out.push(notice(Level::Error, code, &message));
                continue;
            }
            // Likewise synced blocks made on a private page.
            if kind == CollabKind::Document
                && let Err((code, message)) = self.home_new_blocks(oid, &update.update).await
            {
                out.push(notice(Level::Error, code, &message));
                continue;
            }
            let relay = Envelope {
                body: Some(Body::Update(Update {
                    oid: update.oid.clone(),
                    kind: kind as i32,
                    seq: seq as u64,
                    update: update.update,
                })),
            };
            self.state.hub.publish(
                self.workspace,
                Event {
                    origin: self.id,
                    oid,
                    frame: Bytes::from(relay.encode_to_vec()),
                    to: None,
                },
            );
            if let Some(name) = kind_name(kind) {
                self.state
                    .webhooks
                    .changed(self.workspace, oid, name, self.user);
            }
            out.push(frame(Body::Ack(Ack {
                oid: update.oid,
                seq: seq as u64,
            })));
        }
        out
    }

    /// Rows added to a private database are private too: only its owner can
    /// add them (nobody else may open it), so they become the owner's.
    async fn own_new_rows(
        &self,
        database: Uuid,
        update: &[u8],
    ) -> Result<(), (&'static str, String)> {
        let db = self
            .state
            .db()
            .map_err(|_| ("no_database", String::new()))?;
        let update = update.to_vec();
        let rows =
            tokio::task::spawn_blocking(move || doctree_collab::database_rows(&[], &[update]))
                .await
                .map_err(internal)?
                .unwrap_or_default();
        let rows: Vec<Uuid> = rows
            .iter()
            .filter_map(|r| Uuid::parse_str(r).ok())
            .collect();
        if rows.is_empty() {
            return Ok(());
        }
        let head = doctree_db::collab_head(db, database)
            .await
            .map_err(internal)?;
        // Rows of a restricted database are restricted with it.
        if let Some(scope) = head.as_ref().and_then(|h| h.scope_id) {
            let docs: Vec<(Uuid, &str)> = rows
                .iter()
                .flat_map(|r| [(*r, "row"), (Uuid::new_v5(r, b"body"), "document")])
                .collect();
            crate::access::place(self.state, self.workspace, &docs, Some(scope), self.user)
                .await
                .map_err(|e| (e.code, e.message))?;
            return Ok(());
        }
        if head.and_then(|h| h.owner_id) != Some(self.user) {
            return Ok(());
        }
        let changed = doctree_db::own_rows(db, self.workspace, &rows, self.user)
            .await
            .map_err(internal)?;
        // Anyone else who has one of these open checks whether they still may.
        for oid in changed {
            self.state.hub.publish(
                self.workspace,
                Event {
                    origin: 0,
                    oid,
                    frame: Bytes::new(),
                    to: None,
                },
            );
        }
        Ok(())
    }

    /// Pages added to the workspace's folder or to a restricted page's go there:
    /// a move between them is a delete from one folder doc and an add to the
    /// other. (Private pages are made private by the app's privacy call.)
    async fn place_pages(&self, folder: Uuid, update: &[u8]) -> Result<(), (&'static str, String)> {
        // Most folder edits add no page; only an update naming a kind is read.
        if !update.windows(4).any(|w| w == b"kind") {
            return Ok(());
        }
        let db = self
            .state
            .db()
            .map_err(|_| ("no_database", String::new()))?;
        let scope = if folder == self.workspace {
            None
        } else {
            match doctree_db::scope_of_folder(db, folder)
                .await
                .map_err(internal)?
            {
                Some(s) => Some(s.page_id),
                None => return Ok(()),
            }
        };
        let update = update.to_vec();
        let pages =
            tokio::task::spawn_blocking(move || doctree_collab::folder::pages_in_update(&update))
                .await
                .map_err(internal)?;
        let pages: Vec<(Uuid, &str)> = pages
            .iter()
            .filter_map(|(id, kind)| Some((Uuid::parse_str(id).ok()?, kind.as_str())))
            .filter(|(_, kind)| matches!(*kind, "document" | "database"))
            .collect();
        if pages.is_empty() {
            return Ok(());
        }
        let docs = crate::access::with_parts(self.state, self.workspace, &pages)
            .await
            .map_err(|e| (e.code, e.message))?;
        crate::access::place(self.state, self.workspace, &docs, scope, self.user)
            .await
            .map_err(|e| (e.code, e.message))?;
        Ok(())
    }

    /// A synced block takes the page it is first shown on as its home, and is
    /// private when that page is (see `doctree_db::home_synced_blocks`).
    async fn home_new_blocks(
        &self,
        page: Uuid,
        update: &[u8],
    ) -> Result<(), (&'static str, String)> {
        // Most edits touch no synced block: only an update naming one is read.
        if !update.windows(6).any(|w| w == b"synced") {
            return Ok(());
        }
        let changed = crate::private::home_synced_blocks(self.state, self.workspace, page, false)
            .await
            .map_err(|e| (e.code, e.message))?;
        for oid in changed {
            self.state.hub.publish(
                self.workspace,
                Event {
                    origin: 0,
                    oid,
                    frame: Bytes::new(),
                    to: None,
                },
            );
        }
        Ok(())
    }

    fn awareness(&mut self, awareness: Awareness) -> Result<Vec<Message>, (&'static str, String)> {
        let oid = Uuid::from_slice(&awareness.oid).map_err(|_| ("bad_oid", String::new()))?;
        if !self.attached.contains_key(&oid) {
            return Ok(vec![]);
        }
        let entries = doctree_collab::awareness_entries(&awareness.state)
            .ok_or(("bad_awareness", String::new()))?;
        let shown = self.presence.entry(oid).or_default();
        for e in entries {
            if e.removed {
                shown.remove(&e.client);
            } else if shown.len() < 64 || shown.contains_key(&e.client) {
                shown.insert(e.client, e.clock);
            }
        }
        let frame = Envelope {
            body: Some(Body::Awareness(awareness)),
        }
        .encode_to_vec();
        self.state.hub.publish(
            self.workspace,
            Event {
                origin: self.id,
                oid,
                frame: Bytes::from(frame),
                to: None,
            },
        );
        Ok(vec![])
    }

    /// Recompute what a guest may see. True when their tree looks different.
    async fn refresh_guest(&mut self) -> Result<bool, (&'static str, String)> {
        let view = crate::guests::guest_view(self.state, self.workspace, self.user)
            .await
            .map_err(|_| internal("guest view"))?;
        let tree = serde_json::to_string(&view.roots).unwrap_or_default();
        let access = crate::guests::guest_access(self.state, self.workspace, &view)
            .await
            .map_err(|_| internal("guest access"))?;
        let Some(g) = self.guest.as_mut() else {
            return Ok(false);
        };
        let changed = g.tree != tree;
        g.pages = access;
        g.tree = tree;
        g.stale = false;
        Ok(changed)
    }

    /// After a change to the folder or the grants: close what a guest may no
    /// longer see, report changed edit rights, and have the client reload its tree.
    async fn recheck_guest(&mut self) -> Vec<Message> {
        let before = self
            .guest
            .as_ref()
            .map(|g| g.pages.clone())
            .unwrap_or_default();
        let Ok(tree_changed) = self.refresh_guest().await else {
            return vec![];
        };
        let after = self
            .guest
            .as_ref()
            .map(|g| g.pages.clone())
            .unwrap_or_default();
        let mut out = Vec::new();
        for oid in self.attached.keys().copied().collect::<Vec<_>>() {
            let now = after.get(&oid.to_string()).copied();
            if now == before.get(&oid.to_string()).copied() {
                continue;
            }
            if now.is_none() {
                self.close_doc(oid);
                self.clear_presence(oid);
            }
            out.push(frame(Body::AccessChanged(AccessChanged {
                oid: oid.as_bytes().to_vec(),
                can_read: now.is_some(),
                can_write: now == Some(true),
            })));
        }
        if tree_changed {
            out.push(notice(Level::Info, "tree_changed", ""));
        }
        out
    }

    /// After a doc's privacy changed: close it if it is someone else's now.
    async fn recheck_doc(&mut self, oid: Uuid) -> Vec<Message> {
        let Ok(db) = self.state.db() else {
            return vec![];
        };
        let Ok(head) = doctree_db::collab_head(db, oid).await else {
            return vec![];
        };
        // Still readable (it may have moved into or out of a restricted page):
        // keep it, and say so if its edit rights changed.
        if let Some(h) = head.filter(|h| crate::private::may_open(h.owner_id, self.user))
            && let Ok(Some(level)) = self.level_of(h.scope_id).await
        {
            let before = self.scoped.get(&oid).map_or(AccessLevel::Edit, |(_, l)| *l);
            self.note_scoped(oid, h.scope_id, level);
            if (level == AccessLevel::Edit) == (before == AccessLevel::Edit) {
                return vec![];
            }
            return vec![frame(Body::AccessChanged(AccessChanged {
                oid: oid.as_bytes().to_vec(),
                can_read: true,
                can_write: level == AccessLevel::Edit,
            }))];
        }
        self.scoped.remove(&oid);
        self.close_doc(oid);
        self.clear_presence(oid);
        vec![frame(Body::AccessChanged(AccessChanged {
            oid: oid.as_bytes().to_vec(),
            can_read: false,
            can_write: false,
        }))]
    }

    /// What this member may do with docs of `scope` (None: outside any). Guests'
    /// access is their shared pages', checked apart.
    async fn level_of(
        &mut self,
        scope: Option<Uuid>,
    ) -> Result<Option<AccessLevel>, (&'static str, String)> {
        let Some(scope) = scope else {
            return Ok(Some(AccessLevel::Edit));
        };
        if self.guest.is_some() {
            return Ok(Some(AccessLevel::Edit));
        }
        let known = self.scopes.as_ref().and_then(|s| s.get(&scope).copied());
        // Not read yet, or a restricted page this connection has not heard of
        // since lists changed (the change is announced before docs move in).
        if self.scopes.is_none() || (known.is_none() && self.scopes_stale) {
            self.scopes = Some(
                crate::access::readable_scopes(self.state, self.workspace, self.user)
                    .await
                    .map_err(|_| internal("restricted pages"))?,
            );
            return Ok(self.scopes.as_ref().and_then(|s| s.get(&scope).copied()));
        }
        Ok(known)
    }

    /// Remember the level an attached doc of a restricted page was opened at.
    fn note_scoped(&mut self, oid: Uuid, scope: Option<Uuid>, level: AccessLevel) {
        match scope {
            Some(scope) if self.guest.is_none() => {
                self.scoped.insert(oid, (scope, level));
            }
            _ => {
                self.scoped.remove(&oid);
            }
        }
    }

    /// After groups or restricted pages' lists changed: close what this member
    /// may no longer open, report changed edit rights, and have the client
    /// reload its restricted pages.
    async fn recheck_scopes(&mut self) -> Vec<Message> {
        self.scopes_stale = false;
        let Ok(now) = crate::access::readable_scopes(self.state, self.workspace, self.user).await
        else {
            return vec![];
        };
        let mut out = Vec::new();
        for (oid, (scope, before)) in self.scoped.clone() {
            let after = now.get(&scope).copied();
            if after == Some(before) {
                continue;
            }
            match after {
                None => {
                    self.scoped.remove(&oid);
                    self.close_doc(oid);
                    self.clear_presence(oid);
                }
                Some(level) => {
                    self.scoped.insert(oid, (scope, level));
                    // View and Comment both read only: nothing to tell.
                    if (level == AccessLevel::Edit) == (before == AccessLevel::Edit) {
                        continue;
                    }
                }
            }
            out.push(frame(Body::AccessChanged(AccessChanged {
                oid: oid.as_bytes().to_vec(),
                can_read: after.is_some(),
                can_write: after == Some(AccessLevel::Edit),
            })));
        }
        self.scopes = Some(now);
        // Restricted pages may have come or gone from the tree.
        out.push(notice(Level::Info, "tree_changed", ""));
        out
    }

    /// Tell everyone that this connection's cursors on `oid` are gone.
    fn clear_presence(&mut self, oid: Uuid) {
        let Some(shown) = self.presence.remove(&oid) else {
            return;
        };
        if shown.is_empty() {
            return;
        }
        let clients: Vec<(u64, u64)> = shown.into_iter().collect();
        let state = doctree_collab::awareness_removal(&clients);
        let frame = Envelope {
            body: Some(Body::Awareness(Awareness {
                oid: oid.as_bytes().to_vec(),
                state,
            })),
        }
        .encode_to_vec();
        self.state.hub.publish(
            self.workspace,
            Event {
                origin: self.id,
                oid,
                frame: Bytes::from(frame),
                to: None,
            },
        );
    }
}

fn internal(err: impl std::fmt::Display) -> (&'static str, String) {
    tracing::error!("sync error: {err}");
    ("internal", "Something went wrong on the server.".into())
}
