//! Private pages. Each member has a private folder doc, which only they may
//! open, holding their private page tree. The docs of those pages (and of the
//! rows of private databases) are owned by the member: the server refuses
//! them to everyone else, so a page moved to the private folder stops being
//! readable by people who had opened it before.

use axum::Json;
use axum::extract::{Path, State};
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::AppState;
use crate::auth::AuthUser;
use crate::error::{ApiError, ApiResult};
use crate::hub::Event;

/// A member's private folder doc: the same id on every device, and unusable by anyone else.
pub fn private_folder_id(workspace: Uuid, user: Uuid) -> Uuid {
    Uuid::new_v5(&workspace, format!("private:{user}").as_bytes())
}

#[derive(Deserialize)]
pub struct Doc {
    oid: Uuid,
    /// "document" or "database": docs that do not exist yet are created as this kind.
    kind: String,
}

#[derive(Deserialize)]
pub struct SetPrivacy {
    docs: Vec<Doc>,
    private: bool,
}

#[derive(Serialize)]
pub struct Changed {
    changed: usize,
}

/// Make pages private to the caller, or the workspace's again. Databases take
/// their rows (and the rows' bodies) along. Docs private to someone else are
/// left alone.
pub async fn set_privacy(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path(workspace): Path<Uuid>,
    Json(body): Json<SetPrivacy>,
) -> ApiResult<Json<Changed>> {
    crate::guests::require_member(&state, workspace, user).await?;
    if body.docs.len() > 10_000 {
        return Err(ApiError::bad_request(
            "too_many_docs",
            "Send at most 10000 docs at once.",
        ));
    }
    let db = state.db()?;
    let mut oids = Vec::new();
    for doc in &body.docs {
        let kind = match doc.kind.as_str() {
            "document" => "document",
            "database" => "database",
            _ => {
                return Err(ApiError::bad_request(
                    "bad_kind",
                    "Pages are documents or databases.",
                ));
            }
        };
        // A private page may not have been synced yet: create its doc so it is owned from the start.
        if doctree_db::ensure_collab(db, doc.oid, workspace, kind).await? != workspace {
            continue;
        }
        oids.push(doc.oid);
        if kind != "database" {
            continue;
        }
        let Some(head) = doctree_db::collab_head(db, doc.oid).await? else {
            continue;
        };
        if head.kind != "database" {
            continue;
        }
        let updates = doctree_db::pending_updates(db, doc.oid).await?;
        let logs: Vec<Vec<u8>> = updates.into_iter().map(|(_, u)| u).collect();
        let rows =
            tokio::task::spawn_blocking(move || doctree_collab::database_rows(&head.state, &logs))
                .await
                .map_err(ApiError::internal)?
                .map_err(ApiError::internal)?;
        for row in rows.iter().filter_map(|r| Uuid::parse_str(r).ok()) {
            oids.push(row);
            oids.push(Uuid::new_v5(&row, b"body"));
        }
    }
    // Synced blocks follow the page they were made on. Blocks made before homes
    // were kept take a page made private as theirs.
    let mut homes = Vec::new();
    for doc in body.docs.iter().filter(|d| d.kind == "document") {
        if body.private {
            home_synced_blocks(&state, workspace, doc.oid, true).await?;
        }
        homes.push(doc.oid);
    }
    homes.extend(oids.iter().copied());
    oids.extend(doctree_db::synced_blocks_of(db, workspace, &homes).await?);
    let owner = body.private.then_some(user);
    let changed = doctree_db::set_owner(db, workspace, &oids, owner, user).await?;
    if !changed.is_empty() {
        let pages: Vec<Uuid> = body.docs.iter().take(100).map(|d| d.oid).collect();
        crate::audit::record(
            &state,
            workspace,
            Some(user),
            "page.privacy_changed",
            serde_json::json!({"private": body.private, "pages": pages, "docs": changed.len()}),
        )
        .await;
    }
    // Connections that have these docs open check whether they still may.
    for oid in &changed {
        state.hub.publish(
            workspace,
            Event {
                origin: 0,
                oid: *oid,
                frame: Bytes::new(),
                to: None,
            },
        );
    }
    Ok(Json(Changed {
        changed: changed.len(),
    }))
}

/// Give the synced blocks shown on a page their home (see
/// `doctree_db::home_synced_blocks`). Returns docs whose owner changed.
pub async fn home_synced_blocks(
    state: &AppState,
    workspace: Uuid,
    page: Uuid,
    claim_old: bool,
) -> ApiResult<Vec<Uuid>> {
    let db = state.db()?;
    let updates = doctree_db::pending_updates(db, page).await?;
    let Some(head) = doctree_db::collab_head(db, page).await? else {
        return Ok(Vec::new());
    };
    if head.workspace_id != workspace || head.kind != "document" {
        return Ok(Vec::new());
    }
    let logs: Vec<Vec<u8>> = updates.into_iter().map(|(_, u)| u).collect();
    let refs = tokio::task::spawn_blocking(move || doctree_collab::synced_refs(&head.state, &logs))
        .await
        .map_err(ApiError::internal)?
        .unwrap_or_default();
    let blocks: Vec<Uuid> = refs.iter().filter_map(|r| r.parse().ok()).collect();
    Ok(doctree_db::home_synced_blocks(db, workspace, page, &blocks, claim_old).await?)
}

/// Whether `user` may open a doc with this owner.
pub fn may_open(owner: Option<Uuid>, user: Uuid) -> bool {
    owner.is_none_or(|o| o == user)
}
