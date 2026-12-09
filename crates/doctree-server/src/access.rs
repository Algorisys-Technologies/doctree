//! Who may read, comment on and edit which docs.
//!
//! - Private docs (`collab.owner_id`): their owner only.
//! - Docs of a restricted page (`collab.scope_id`): the people and groups on
//!   its list, at their level, and every owner and admin (who may edit).
//!   Its list alone counts, not its parents' lists.
//! - Everything else: every member may edit.
//! - Guests: the pages shared with them (`guests.rs`), whatever the above says.
//!
//! The database works levels out the same way (`scope_level` in SQL), so
//! search, backlinks and reading many docs at once agree with this.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::AppState;
use crate::error::{ApiError, ApiResult};

/// What someone may do with a doc.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ToSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum AccessLevel {
    /// Read it.
    View,
    /// Read it, and comment.
    Comment,
    /// Change it.
    Edit,
}

impl AccessLevel {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "view" => Some(Self::View),
            "comment" => Some(Self::Comment),
            "edit" => Some(Self::Edit),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::View => "view",
            Self::Comment => "comment",
            Self::Edit => "edit",
        }
    }
}

/// The restricted pages a member may open, with their level.
pub async fn readable_scopes(
    state: &AppState,
    workspace: Uuid,
    user: Uuid,
) -> ApiResult<HashMap<Uuid, AccessLevel>> {
    Ok(doctree_db::readable_scopes(state.db()?, workspace, user)
        .await?
        .into_iter()
        .filter_map(|(s, level)| Some((s.page_id, AccessLevel::parse(&level)?)))
        .collect())
}

/// What a member may do with a doc that has this owner and scope (guests are
/// checked apart, by what is shared with them).
pub async fn doc_level(
    state: &AppState,
    owner: Option<Uuid>,
    scope: Option<Uuid>,
    user: Uuid,
) -> ApiResult<Option<AccessLevel>> {
    if !crate::private::may_open(owner, user) {
        return Ok(None);
    }
    let Some(scope) = scope else {
        return Ok(Some(AccessLevel::Edit));
    };
    Ok(doctree_db::scope_level(state.db()?, Some(scope), user)
        .await?
        .and_then(|l| AccessLevel::parse(&l)))
}

/// Refuse unless `level` allows `need`.
pub fn require(level: Option<AccessLevel>, need: AccessLevel) -> ApiResult<AccessLevel> {
    match level {
        Some(l) if l >= need => Ok(l),
        Some(_) => Err(ApiError::new(
            axum::http::StatusCode::FORBIDDEN,
            match need {
                AccessLevel::Comment => "cannot_comment",
                _ => "view_only",
            },
            match need {
                AccessLevel::Comment => "You can view this page but not comment on it.",
                _ => "You can view this page but not edit it.",
            },
        )),
        None => Err(ApiError::not_found("not_found", "There is no such page.")),
    }
}

/// Pages' docs and what goes with them: a database's rows and their bodies,
/// and the synced blocks whose home is one of the pages. With kinds, for
/// docs that may need making.
pub async fn with_parts(
    state: &AppState,
    workspace: Uuid,
    pages: &[(Uuid, &str)],
) -> ApiResult<Vec<(Uuid, &'static str)>> {
    let db = state.db()?;
    let mut out: Vec<(Uuid, &'static str)> = Vec::new();
    for &(oid, kind) in pages {
        match kind {
            "document" => out.push((oid, "document")),
            "database" => {
                out.push((oid, "database"));
                let Some(head) = doctree_db::collab_head(db, oid).await? else {
                    continue;
                };
                if head.kind != "database" || head.workspace_id != workspace {
                    continue;
                }
                let updates = doctree_db::pending_updates(db, oid).await?;
                let logs: Vec<Vec<u8>> = updates.into_iter().map(|(_, u)| u).collect();
                let rows = tokio::task::spawn_blocking(move || {
                    doctree_collab::database_rows(&head.state, &logs)
                })
                .await
                .map_err(ApiError::internal)?
                .map_err(ApiError::internal)?;
                for row in rows.iter().filter_map(|r| Uuid::parse_str(r).ok()) {
                    out.push((row, "row"));
                    out.push((Uuid::new_v5(&row, b"body"), "document"));
                }
            }
            _ => {}
        }
    }
    let homes: Vec<Uuid> = out.iter().map(|(o, _)| *o).collect();
    for block in doctree_db::synced_blocks_of(db, workspace, &homes).await? {
        out.push((block, "block"));
    }
    Ok(out)
}

/// Docs that `user` moved to a place (a restricted page's subtree, or the
/// workspace's tree): they go there where `user` may edit them now. Open
/// connections that have one of them check whether they still may.
pub async fn place(
    state: &AppState,
    workspace: Uuid,
    docs: &[(Uuid, &str)],
    scope: Option<Uuid>,
    user: Uuid,
) -> ApiResult<Vec<Uuid>> {
    let changed = doctree_db::set_scope(state.db()?, workspace, docs, scope, user).await?;
    for oid in &changed {
        state.hub.publish(
            workspace,
            crate::hub::Event {
                origin: 0,
                oid: *oid,
                frame: axum::body::Bytes::new(),
                to: None,
            },
        );
    }
    Ok(changed)
}

/// Something changed who may open what in `workspace` (groups, restricted
/// pages and their lists): open connections check again.
pub fn changed(state: &AppState, workspace: Uuid) {
    crate::guests::access_changed(state, workspace);
}
