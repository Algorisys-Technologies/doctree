//! Workspaces and their members.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use doctree_collab::{SeedPage, folder_seed};
use doctree_db::sqlx::{Postgres, Transaction};
use serde::{Deserialize, Serialize};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::AppState;
use crate::auth::{
    AuthUser, LinkToken, Session, allow_mail, expired_link, hash_token, issue, new_token,
    normalize_email, sign_in_by_email, too_many,
};
use crate::error::{ApiError, ApiResult};
use crate::mail::Email;

#[derive(Serialize)]
pub struct WorkspaceView {
    pub id: Uuid,
    pub name: String,
    pub icon: String,
    pub role: String,
}

impl From<doctree_db::WorkspaceRow> for WorkspaceView {
    fn from(w: doctree_db::WorkspaceRow) -> Self {
        Self {
            id: w.id,
            name: w.name,
            icon: w.icon,
            role: w.role,
        }
    }
}

/// Create a workspace, with its folder doc holding the two starting spaces.
pub async fn create_in(
    tx: &mut Transaction<'_, Postgres>,
    owner: Uuid,
    name: &str,
) -> ApiResult<WorkspaceView> {
    let id = Uuid::new_v4();
    // Private pages live in each member's own private folder, not here.
    let general = Uuid::new_v4().to_string();
    let now_ms = (OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as f64;
    let seed = folder_seed(
        &id.to_string(),
        &[SeedPage {
            id: &general,
            name: "General",
            kind: "space",
        }],
        &owner.to_string(),
        now_ms,
    );
    let row =
        doctree_db::create_workspace(tx, id, name, owner, &seed.state, &seed.state_vector).await?;
    Ok(row.into())
}

#[derive(Deserialize)]
pub struct NewWorkspace {
    name: String,
}

pub async fn create(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Json(body): Json<NewWorkspace>,
) -> ApiResult<(StatusCode, Json<WorkspaceView>)> {
    let name: String = body.name.trim().chars().take(100).collect();
    if name.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_name",
            "Give the workspace a name.",
        ));
    }
    let mut tx = state.db()?.begin().await?;
    let workspace = create_in(&mut tx, user, &name).await?;
    tx.commit().await?;
    crate::audit::record(
        &state,
        workspace.id,
        Some(user),
        "workspace.created",
        serde_json::json!({"name": name}),
    )
    .await;
    Ok((StatusCode::CREATED, Json(workspace)))
}

/// The caller's role in a workspace, or 403 when not a member.
pub async fn require_role(state: &AppState, workspace: Uuid, user: Uuid) -> ApiResult<String> {
    doctree_db::member_role(state.db()?, workspace, user)
        .await?
        .ok_or_else(ApiError::forbidden)
}

pub async fn members(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path(workspace): Path<Uuid>,
) -> ApiResult<Json<Vec<doctree_db::Member>>> {
    crate::guests::require_member(&state, workspace, user).await?;
    Ok(Json(doctree_db::members(state.db()?, workspace).await?))
}

const INVITE_TTL: Duration = Duration::days(7);
/// Invitations one person may send per day.
const INVITES_PER_DAY: usize = 100;

/// Owners and admins manage the workspace.
pub fn is_admin(role: &str) -> bool {
    matches!(role, "owner" | "admin")
}

fn require_admin(role: &str) -> ApiResult<()> {
    if is_admin(role) {
        Ok(())
    } else {
        Err(ApiError::forbidden())
    }
}

#[derive(Deserialize)]
pub struct Invite {
    email: String,
}

/// Owners and admins invite anyone by email. The link signs the invitee in (creating
/// their account if needed) and makes them a member.
pub async fn invite(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path(workspace): Path<Uuid>,
    Json(body): Json<Invite>,
) -> ApiResult<StatusCode> {
    require_admin(&require_role(&state, workspace, user).await?)?;
    let db = state.db()?;
    let email = normalize_email(&body.email)?;
    // Guests can be invited: the invitation makes them members.
    let already = doctree_db::members(db, workspace)
        .await?
        .into_iter()
        .any(|m| m.email.eq_ignore_ascii_case(&email) && m.role != "guest");
    if already {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "already_member",
            "This person is already a member.",
        ));
    }
    if !state.limits.allow(
        &format!("invites:{user}"),
        INVITES_PER_DAY,
        std::time::Duration::from_secs(86_400),
    ) {
        return Err(too_many());
    }
    allow_mail(&state, &email)?;

    let inviter = doctree_db::user_by_id(db, user)
        .await?
        .ok_or_else(ApiError::unauthorized)?;
    let ws_name = doctree_db::workspaces_of(db, user)
        .await?
        .into_iter()
        .find(|w| w.id == workspace)
        .map(|w| w.name)
        .unwrap_or_else(|| "a workspace".into());
    let (token, token_hash) = new_token();
    doctree_db::create_email_token(
        db,
        doctree_db::NewEmailToken {
            token_hash: &token_hash,
            purpose: doctree_db::EmailPurpose::Invite,
            email: &email,
            workspace: Some(workspace),
            invited_by: Some(user),
            page: None,
            can_write: false,
            expires_at: OffsetDateTime::now_utc() + INVITE_TTL,
        },
    )
    .await?;
    crate::audit::record(
        &state,
        workspace,
        Some(user),
        "member.invited",
        serde_json::json!({"email": email}),
    )
    .await;
    let who = if inviter.name.is_empty() {
        inviter.email.clone()
    } else {
        format!("{} ({})", inviter.name, inviter.email)
    };
    state.mailer.send(Email {
        to: email,
        subject: format!(
            "{} invited you to {ws_name} on Doctree",
            if inviter.name.is_empty() {
                &inviter.email
            } else {
                &inviter.name
            }
        ),
        body: format!(
            "{who} invited you to edit \"{ws_name}\" with them on Doctree.\n\n\
             Join here:\n\n{}\n\n\
             The link works once, for {} days. If you were not expecting it, ignore this email.\n",
            state.mailer.link(&format!("/invite/{token}")),
            INVITE_TTL.whole_days(),
        ),
    });
    Ok(StatusCode::NO_CONTENT)
}

pub async fn invites(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path(workspace): Path<Uuid>,
) -> ApiResult<Json<Vec<doctree_db::PendingInvite>>> {
    crate::guests::require_member(&state, workspace, user).await?;
    Ok(Json(
        doctree_db::pending_invites(state.db()?, workspace).await?,
    ))
}

#[derive(Deserialize)]
pub struct RevokeInvite {
    email: String,
}

pub async fn revoke_invite(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path(workspace): Path<Uuid>,
    Query(q): Query<RevokeInvite>,
) -> ApiResult<StatusCode> {
    require_admin(&require_role(&state, workspace, user).await?)?;
    doctree_db::revoke_invites(state.db()?, workspace, q.email.trim()).await?;
    crate::audit::record(
        &state,
        workspace,
        Some(user),
        "member.invite_revoked",
        serde_json::json!({"email": q.email.trim()}),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// Follow an invitation link: sign in as the invited address (creating the
/// account if needed) and join the workspace.
pub async fn accept_invite(
    State(state): State<AppState>,
    Json(body): Json<LinkToken>,
) -> ApiResult<Json<Session>> {
    let db = state.db()?;
    let mut tx = db.begin().await?;
    let used = doctree_db::consume_email_token(
        &mut tx,
        &hash_token(&body.token),
        doctree_db::EmailPurpose::Invite,
    )
    .await?
    .ok_or_else(expired_link)?;
    let workspace = used.workspace_id.ok_or_else(expired_link)?;
    let (user, new_workspace) = sign_in_by_email(&mut tx, &used.email, false).await?;
    if let Some(page) = used.page_id {
        // One page: a guest, unless they are in the workspace already.
        doctree_db::add_guest(&mut tx, workspace, user.id).await?;
        doctree_db::grant_page(&mut tx, workspace, page, user.id, used.can_write).await?;
    } else {
        doctree_db::upsert_member(&mut *tx, workspace, user.id, "member").await?;
    }
    tx.commit().await?;
    if used.page_id.is_some() {
        crate::guests::access_changed(&state, workspace);
    }
    tracing::info!(user = %user.id, %workspace, page = ?used.page_id, "joined by invitation");
    crate::audit::record(
        &state,
        workspace,
        Some(user.id),
        "member.joined",
        match used.page_id {
            Some(page) => {
                serde_json::json!({"as": "guest", "page": page, "can_write": used.can_write})
            }
            None => serde_json::json!({"as": "member"}),
        },
    )
    .await;
    let mut session = issue(&state, user, new_workspace, Some(workspace)).await?;
    session.open_page = used.page_id;
    Ok(Json(session))
}

#[derive(Deserialize)]
pub struct DeleteDocs {
    oids: Vec<Uuid>,
}

/// Delete docs for good (pages emptied from the trash). Members can edit
/// every page, so members can delete them too.
pub async fn delete_docs(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path(workspace): Path<Uuid>,
    Json(body): Json<DeleteDocs>,
) -> ApiResult<StatusCode> {
    crate::guests::require_member(&state, workspace, user).await?;
    if body.oids.len() > 10_000 {
        return Err(ApiError::bad_request(
            "too_many_docs",
            "Delete at most 10000 docs at once.",
        ));
    }
    doctree_db::delete_collabs(state.db()?, workspace, &body.oids, user).await?;
    if !body.oids.is_empty() {
        let some: Vec<&Uuid> = body.oids.iter().take(100).collect();
        crate::audit::record(
            &state,
            workspace,
            Some(user),
            "docs.deleted",
            serde_json::json!({"count": body.oids.len(), "docs": some}),
        )
        .await;
    }
    Ok(StatusCode::NO_CONTENT)
}
