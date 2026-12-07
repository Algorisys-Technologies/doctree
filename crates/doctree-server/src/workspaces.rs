//! Workspaces and their members.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use doctree_collab::{SeedPage, folder_seed};
use doctree_db::sqlx::{Postgres, Transaction};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::auth::AuthUser;
use crate::error::{ApiError, ApiResult};
use crate::AppState;

#[derive(Serialize)]
pub struct WorkspaceView {
    pub id: Uuid,
    pub name: String,
    pub icon: String,
    pub role: String,
}

impl From<doctree_db::WorkspaceRow> for WorkspaceView {
    fn from(w: doctree_db::WorkspaceRow) -> Self {
        Self { id: w.id, name: w.name, icon: w.icon, role: w.role }
    }
}

/// Create a workspace, with its folder doc holding the two starting spaces.
pub async fn create_in(tx: &mut Transaction<'_, Postgres>, owner: Uuid, name: &str) -> ApiResult<WorkspaceView> {
    let id = Uuid::new_v4();
    let (general, private) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    let now_ms = (OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as f64;
    let seed = folder_seed(
        &id.to_string(),
        &[
            SeedPage { id: &general, name: "General", kind: "space" },
            SeedPage { id: &private, name: "Private", kind: "space" },
        ],
        &owner.to_string(),
        now_ms,
    );
    let row = doctree_db::create_workspace(tx, id, name, owner, &seed.state, &seed.state_vector).await?;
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
        return Err(ApiError::bad_request("invalid_name", "Give the workspace a name."));
    }
    let mut tx = state.db()?.begin().await?;
    let workspace = create_in(&mut tx, user, &name).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(workspace)))
}

/// The caller's role in a workspace, or 403 when not a member.
pub async fn require_role(state: &AppState, workspace: Uuid, user: Uuid) -> ApiResult<String> {
    doctree_db::member_role(state.db()?, workspace, user).await?.ok_or_else(ApiError::forbidden)
}

pub async fn members(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path(workspace): Path<Uuid>,
) -> ApiResult<Json<Vec<doctree_db::Member>>> {
    require_role(&state, workspace, user).await?;
    Ok(Json(doctree_db::members(state.db()?, workspace).await?))
}

#[derive(Deserialize)]
pub struct AddMember {
    email: String,
    #[serde(default = "default_role")]
    role: String,
}

fn default_role() -> String {
    "member".into()
}

/// Owners add people who already have an account. (Email invitations come later.)
pub async fn add_member(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path(workspace): Path<Uuid>,
    Json(body): Json<AddMember>,
) -> ApiResult<StatusCode> {
    if require_role(&state, workspace, user).await? != "owner" {
        return Err(ApiError::forbidden());
    }
    if body.role != "member" {
        // Guests need per-page grants, which the sync server does not enforce yet.
        return Err(ApiError::bad_request("unsupported_role", "Only members can be added for now."));
    }
    let db = state.db()?;
    let invitee = doctree_db::user_by_email(db, body.email.trim())
        .await?
        .ok_or_else(|| ApiError::not_found("no_such_user", "Nobody has an account with that email yet."))?;
    doctree_db::upsert_member(db, workspace, invitee.id, &body.role).await?;
    Ok(StatusCode::NO_CONTENT)
}
