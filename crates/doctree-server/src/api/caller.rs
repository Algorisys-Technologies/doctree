//! Who is calling the API: an API token (`dt_…`) or a signed-in session.

use axum::extract::FromRequestParts;
use axum::http::StatusCode;
use axum::http::header::AUTHORIZATION;
use axum::http::request::Parts;
use uuid::Uuid;

use crate::AppState;
use crate::auth::{hash_token, verify_access};
use crate::error::{ApiError, ApiResult};

/// API tokens start with this, so they are easy to spot (and to scan for in leaks).
pub const TOKEN_PREFIX: &str = "dt_";

/// Requests one caller may make per minute.
const PER_MINUTE: usize = 600;

#[derive(Debug, Clone)]
pub struct Caller {
    /// Who it acts as: the person, or the token's bot.
    pub user: Uuid,
    /// The workspace an API token is for (a session may use any of the user's).
    pub token_workspace: Option<Uuid>,
    pub can_write: bool,
}

impl FromRequestParts<AppState> for Caller {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let header = parts
            .headers
            .get(AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let token = header
            .strip_prefix("Bearer ")
            .ok_or_else(unauthorized)?
            .trim();
        let caller = if token.starts_with(TOKEN_PREFIX) {
            let found = doctree_db::api_token_by_hash(state.db()?, &hash_token(token)).await?;
            let t = found.ok_or_else(unauthorized)?;
            Caller {
                user: t.user_id,
                token_workspace: Some(t.workspace_id),
                can_write: t.can_write,
            }
        } else {
            let user = verify_access(&state.keys, token).ok_or_else(unauthorized)?;
            Caller {
                user,
                token_workspace: None,
                can_write: true,
            }
        };
        if !state.limits.allow(
            &format!("api:{}", caller.user),
            PER_MINUTE,
            std::time::Duration::from_secs(60),
        ) {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "rate_limited",
                format!("At most {PER_MINUTE} requests a minute. Wait a little and try again."),
            ));
        }
        Ok(caller)
    }
}

fn unauthorized() -> ApiError {
    ApiError::new(
        StatusCode::UNAUTHORIZED,
        "unauthorized",
        "Send a valid token: Authorization: Bearer dt_…",
    )
}

impl Caller {
    /// May this caller use the workspace? Members only: guests see single
    /// pages, which the API does not cover yet.
    pub async fn check(&self, state: &AppState, workspace: Uuid) -> ApiResult<()> {
        if self.token_workspace.is_some_and(|w| w != workspace) {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "wrong_workspace",
                "This token is for another workspace.",
            ));
        }
        match doctree_db::member_role(state.db()?, workspace, self.user)
            .await?
            .as_deref()
        {
            Some("owner" | "admin" | "member") => Ok(()),
            _ => Err(ApiError::forbidden()),
        }
    }

    /// Like `check`, and the caller may change things.
    pub async fn check_write(&self, state: &AppState, workspace: Uuid) -> ApiResult<()> {
        self.check(state, workspace).await?;
        if !self.can_write {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "read_only",
                "This token can read but not write.",
            ));
        }
        Ok(())
    }
}
