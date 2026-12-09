//! Version history of pages. The compactor saves a page's state now and then
//! while it changes (`compactor::VERSION_EVERY_SECS`); these read them. A
//! restore is an ordinary edit made by the app, after it saves the current
//! state as a version of its own, so nothing is lost either way.

use axum::Json;
use axum::extract::{Path, State};
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

use crate::AppState;
use crate::auth::AuthUser;
use crate::error::{ApiError, ApiResult};

#[derive(Serialize)]
pub struct VersionList {
    versions: Vec<doctree_db::VersionInfo>,
}

#[derive(Serialize)]
pub struct VersionDoc {
    /// The page's content then, ProseMirror-shaped (as for published pages).
    doc: Value,
}

#[derive(Serialize)]
pub struct Saved {
    id: Option<i64>,
}

/// The page, if `user` is a member who may use it at `need`: a live page of
/// this workspace, not someone else's private page, and (restricted) one they
/// are on the list of.
async fn readable_page(
    state: &AppState,
    workspace: Uuid,
    user: Uuid,
    oid: Uuid,
    need: crate::access::AccessLevel,
) -> ApiResult<()> {
    crate::guests::require_member(state, workspace, user).await?;
    let head = doctree_db::collab_head(state.db()?, oid).await?;
    match head {
        Some(h) if h.workspace_id == workspace && h.kind == "document" => {
            let level = crate::access::doc_level(state, h.owner_id, h.scope_id, user).await?;
            crate::access::require(level, need).map(|_| ())
        }
        _ => Err(ApiError::not_found("no_page", "There is no such page.")),
    }
}

/// `GET /api/workspaces/{id}/docs/{oid}/versions`: newest first.
pub async fn list(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path((workspace, oid)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<VersionList>> {
    readable_page(
        &state,
        workspace,
        user,
        oid,
        crate::access::AccessLevel::View,
    )
    .await?;
    let versions = doctree_db::versions(state.db()?, oid).await?;
    Ok(Json(VersionList { versions }))
}

/// `GET /api/workspaces/{id}/docs/{oid}/versions/{version}`.
pub async fn get(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path((workspace, oid, version)): Path<(Uuid, Uuid, i64)>,
) -> ApiResult<Json<VersionDoc>> {
    readable_page(
        &state,
        workspace,
        user,
        oid,
        crate::access::AccessLevel::View,
    )
    .await?;
    let Some(saved) = doctree_db::version_state(state.db()?, oid, version).await? else {
        return Err(ApiError::not_found(
            "no_version",
            "There is no such version.",
        ));
    };
    let doc = tokio::task::spawn_blocking(move || doctree_collab::page_json(&saved, &[]))
        .await
        .map_err(ApiError::internal)?
        .map_err(ApiError::internal)?;
    Ok(Json(VersionDoc { doc }))
}

/// `POST /api/workspaces/{id}/docs/{oid}/versions`: save the page as it is now.
pub async fn save(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path((workspace, oid)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<Saved>> {
    readable_page(
        &state,
        workspace,
        user,
        oid,
        crate::access::AccessLevel::Edit,
    )
    .await?;
    let db = state.db()?;
    // Updates first: see `doctree_db::pending_updates`.
    let updates: Vec<Vec<u8>> = doctree_db::pending_updates(db, oid)
        .await?
        .into_iter()
        .map(|(_, u)| u)
        .collect();
    let Some(head) = doctree_db::collab_head(db, oid).await? else {
        return Err(ApiError::not_found("no_page", "There is no such page."));
    };
    let now = tokio::task::spawn_blocking(move || doctree_collab::compact(&head.state, &updates))
        .await
        .map_err(ApiError::internal)?
        .map_err(ApiError::internal)?;
    let mut conn = db.acquire().await.map_err(ApiError::internal)?;
    let id = doctree_db::save_version(&mut conn, oid, &now.state, 0.0).await?;
    Ok(Json(Saved { id }))
}
