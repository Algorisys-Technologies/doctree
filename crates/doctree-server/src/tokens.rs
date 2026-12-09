//! API tokens, managed from the app (Settings → API tokens). A token is shown
//! once, when it is made; only its hash is kept.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::AppState;
use crate::api::caller::TOKEN_PREFIX;
use crate::auth::{AuthUser, hash_token, new_token};
use crate::error::{ApiError, ApiResult};

/// Most tokens a workspace may have.
const MAX_TOKENS: usize = 100;

async fn role(state: &AppState, workspace: Uuid, user: Uuid) -> ApiResult<String> {
    match crate::workspaces::require_role(state, workspace, user)
        .await?
        .as_str()
    {
        "guest" => Err(ApiError::forbidden()),
        r => Ok(r.to_owned()),
    }
}

/// `GET /api/workspaces/{id}/api-tokens`: the workspace's bots and the caller's own tokens.
pub async fn list(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path(workspace): Path<Uuid>,
) -> ApiResult<Json<Vec<doctree_db::ApiToken>>> {
    role(&state, workspace, user).await?;
    Ok(Json(
        doctree_db::api_tokens(state.db()?, workspace, user).await?,
    ))
}

#[derive(Deserialize)]
pub struct NewToken {
    name: String,
    /// `personal` (acts as you) or `bot` (owners only).
    kind: String,
    /// `read` or `write`.
    access: String,
}

#[derive(Serialize)]
pub struct Created {
    /// The token itself: shown this once.
    token: String,
    #[serde(flatten)]
    info: doctree_db::ApiToken,
}

/// `POST /api/workspaces/{id}/api-tokens`.
pub async fn create(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path(workspace): Path<Uuid>,
    Json(body): Json<NewToken>,
) -> ApiResult<(StatusCode, Json<Created>)> {
    let role = role(&state, workspace, user).await?;
    let name: String = body.name.trim().chars().take(100).collect();
    if name.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_name",
            "Give the token a name.",
        ));
    }
    let can_write = match body.access.as_str() {
        "read" => false,
        "write" => true,
        _ => {
            return Err(ApiError::bad_request(
                "invalid_access",
                "Access is \"read\" or \"write\".",
            ));
        }
    };
    let db = state.db()?;
    if doctree_db::api_tokens(db, workspace, user).await?.len() >= MAX_TOKENS {
        return Err(ApiError::bad_request(
            "too_many_tokens",
            "Delete some tokens first.",
        ));
    }
    let (secret, _) = new_token();
    let token = format!("{TOKEN_PREFIX}{secret}");
    let mut tx = db.begin().await?;
    let acts_as = match body.kind.as_str() {
        "personal" => user,
        "bot" if crate::workspaces::is_admin(&role) => {
            doctree_db::create_bot(&mut tx, workspace, &name).await?
        }
        "bot" => {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "owner_only",
                "Only the workspace's owner can add bots.",
            ));
        }
        _ => {
            return Err(ApiError::bad_request(
                "invalid_kind",
                "A token is \"personal\" or \"bot\".",
            ));
        }
    };
    let info = doctree_db::create_api_token(
        &mut *tx,
        &doctree_db::NewApiToken {
            id: Uuid::new_v4(),
            token_hash: &hash_token(&token),
            workspace,
            user: acts_as,
            kind: &body.kind,
            name: &name,
            can_write,
            created_by: user,
        },
    )
    .await?;
    tx.commit().await?;
    // Never the token itself.
    crate::audit::record(
        &state,
        workspace,
        Some(user),
        "token.created",
        serde_json::json!({"token": info.id, "name": name, "kind": body.kind, "access": body.access}),
    )
    .await;
    Ok((StatusCode::CREATED, Json(Created { token, info })))
}

/// `DELETE /api/workspaces/{id}/api-tokens/{token}`: your own, or (owners) a bot's.
pub async fn delete(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path((workspace, id)): Path<(Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    let role = role(&state, workspace, user).await?;
    let db = state.db()?;
    let t = doctree_db::api_token(db, workspace, id)
        .await?
        .ok_or_else(|| ApiError::not_found("no_token", "There is no such token."))?;
    let allowed = if t.kind == "bot" {
        crate::workspaces::is_admin(&role)
    } else {
        t.user_id == user
    };
    if !allowed {
        return Err(ApiError::forbidden());
    }
    doctree_db::delete_api_token(db, workspace, id).await?;
    crate::audit::record(
        &state,
        workspace,
        Some(user),
        "token.deleted",
        serde_json::json!({"token": id, "name": t.name, "kind": t.kind}),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}
