//! The audit log: who did what to a workspace. Members joining and invited,
//! pages shared and published, API tokens, privacy, docs deleted for good,
//! AI settings, backups and restores. Page edits are not here (versions have
//! those). Owners read it; events go after `DOCTREE_AUDIT_DAYS` (365).
//!
//! Recording never fails the action it is about: a failure is logged.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::AppState;
use crate::api::caller::Caller;
use crate::error::{ApiError, ApiResult};

/// Note that `actor` did `action` in `workspace`. `detail` is a JSON object
/// (never secrets: no token or key values).
pub async fn record(
    state: &AppState,
    workspace: Uuid,
    actor: Option<Uuid>,
    action: &str,
    detail: Value,
) {
    let Ok(db) = state.db() else {
        return;
    };
    if let Err(e) =
        doctree_db::record_audit(db, workspace, actor, action, &detail.to_string()).await
    {
        tracing::error!(%workspace, action, error = %e, "audit: could not record");
    }
    // Webhooks get the same events.
    crate::webhooks::emit(
        state,
        workspace,
        action,
        json!({"actor": actor, "detail": detail}),
    )
    .await;
}

/// Every action the log has, for filters and for clients to name.
pub const ACTIONS: [&str; 32] = [
    "workspace.created",
    "workspace.restored",
    "workspace.backed_up",
    "workspace.imported",
    "member.invited",
    "member.invite_revoked",
    "member.joined",
    "member.role_changed",
    "member.removed",
    "member.left",
    "member.made_owner",
    "group.created",
    "group.renamed",
    "group.deleted",
    "group.member_added",
    "group.member_removed",
    "guest.invited",
    "guest.removed",
    "page.published",
    "page.unpublished",
    "page.privacy_changed",
    "page.restricted",
    "page.unrestricted",
    "page.access_changed",
    "docs.deleted",
    "token.created",
    "token.deleted",
    "ai.settings_changed",
    "ai.settings_cleared",
    "webhook.created",
    "webhook.updated",
    "webhook.deleted",
];

#[derive(Debug, Deserialize, utoipa::IntoParams)]
pub struct AuditQuery {
    /// Events before this one (an `id` from the last page).
    pub before: Option<i64>,
    /// Only actions starting with this ("member", "token.created").
    pub action: Option<String>,
    /// At most this many (default 50, at most 200).
    pub limit: Option<i64>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct AuditActor {
    pub id: Uuid,
    pub name: String,
    pub email: String,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct AuditEntry {
    pub id: i64,
    /// When (RFC 3339).
    pub at: String,
    /// Who; null for someone since deleted.
    pub actor: Option<AuditActor>,
    pub action: String,
    #[schema(value_type = Object)]
    pub detail: Value,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct AuditPage {
    pub events: Vec<AuditEntry>,
    /// Pass as `before` for older events; null at the end.
    pub next_before: Option<i64>,
}

#[utoipa::path(
    get,
    path = "/api/v1/workspaces/{workspace}/audit",
    tag = "workspace",
    params(("workspace" = Uuid, Path), AuditQuery),
    responses((status = 200, body = AuditPage), (status = 403, body = crate::api::ErrorBody, description = "Owners only")),
    security(("token" = []))
)]
/// The workspace's audit log, newest first (owners only).
pub async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Path(workspace): Path<Uuid>,
    Query(q): Query<AuditQuery>,
) -> ApiResult<Json<AuditPage>> {
    caller.check(&state, workspace).await?;
    if !crate::workspaces::is_admin(
        &crate::workspaces::require_role(&state, workspace, caller.user).await?,
    ) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "owners_only",
            "Only the workspace's owner can read its audit log.",
        ));
    }
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let action = q.action.as_deref().map(str::trim).filter(|a| !a.is_empty());
    let rows =
        doctree_db::audit_events(state.db()?, workspace, q.before, action, limit + 1).await?;
    let more = rows.len() as i64 > limit;
    let events: Vec<AuditEntry> = rows
        .into_iter()
        .take(limit as usize)
        .map(|e| AuditEntry {
            id: e.id,
            at: e
                .created_at
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap_or_default(),
            actor: e.actor_id.map(|id| AuditActor {
                id,
                name: e.actor_name.unwrap_or_default(),
                email: e.actor_email.unwrap_or_default(),
            }),
            action: e.action,
            detail: serde_json::from_str(&e.detail).unwrap_or_else(|_| json!({})),
        })
        .collect();
    let next_before = if more {
        events.last().map(|e| e.id)
    } else {
        None
    };
    Ok(Json(AuditPage {
        events,
        next_before,
    }))
}

/// Forget old events every few hours.
pub fn spawn_pruner(db: doctree_db::PgPool, days: i64) {
    tokio::spawn(async move {
        let mut every = tokio::time::interval(std::time::Duration::from_secs(6 * 3600));
        loop {
            every.tick().await;
            match doctree_db::prune_audit(&db, days).await {
                Ok(0) => {}
                Ok(n) => tracing::info!(events = n, "audit: old events removed"),
                Err(e) => tracing::warn!(error = %e, "audit: pruning failed"),
            }
        }
    });
}
