//! Doctree's HTTP and realtime server.

pub mod access;
pub mod ai;
pub mod ai_settings;
pub mod api;
pub mod ask;
pub mod audit;
pub mod auth;
pub mod backup;
pub mod comments;
pub mod compactor;
pub mod error;
pub mod export;
pub mod files;
pub mod guests;
pub mod hub;
pub mod llm;
pub mod mail;
pub mod preview;
pub mod private;
pub mod publish;
pub mod ratelimit;
pub mod reminders;
pub mod search;
pub mod sync;
pub mod tokens;
pub mod vault;
pub mod versions;
pub mod webhooks;
pub mod workspaces;

use std::path::PathBuf;
use std::sync::Arc;

use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::routing::{get, patch, post};
use axum::{Json, Router, extract::State};
use serde::Serialize;
use tower_http::cors::{Any, CorsLayer};
use tower_http::services::{ServeDir, ServeFile};
use tower_http::trace::TraceLayer;

use crate::auth::Keys;
use crate::error::{ApiError, ApiResult};
use crate::hub::Hub;
use crate::mail::Mailer;
use crate::ratelimit::RateLimiter;

#[derive(Clone)]
pub struct AppState {
    pub db: Option<doctree_db::PgPool>,
    pub keys: Arc<Keys>,
    pub hub: Arc<Hub>,
    pub mailer: Arc<Mailer>,
    pub limits: Arc<RateLimiter>,
    pub files: Arc<dyn object_store::ObjectStore>,
    /// The largest upload, in bytes.
    pub max_upload_bytes: u64,
    /// The server's own AI, when it has an API key.
    pub ai: Option<Arc<llm::Llm>>,
    /// Workspaces' own AI keys, and how to reach each provider.
    pub ai_setup: Arc<ai_settings::AiSetup>,
    pub webhooks: Arc<webhooks::Webhooks>,
}

impl AppState {
    pub fn new(db: Option<doctree_db::PgPool>, keys: Keys, mailer: Mailer) -> Self {
        Self {
            db,
            keys: Arc::new(keys),
            hub: Arc::default(),
            mailer: Arc::new(mailer),
            limits: Arc::default(),
            files: files::memory_store(),
            max_upload_bytes: files::DEFAULT_MAX_UPLOAD_MB * 1024 * 1024,
            ai: None,
            ai_setup: Arc::default(),
            webhooks: Arc::default(),
        }
    }

    pub fn with_webhook_settings(mut self, settings: webhooks::Settings) -> Self {
        self.webhooks = Arc::new(webhooks::Webhooks::new(settings));
        self
    }

    pub fn with_ai_setup(mut self, setup: ai_settings::AiSetup) -> Self {
        self.ai_setup = Arc::new(setup);
        self
    }

    pub fn with_ai(mut self, ai: Option<llm::Llm>) -> Self {
        self.ai = ai.map(Arc::new);
        self
    }

    pub fn with_files(mut self, store: Arc<dyn object_store::ObjectStore>) -> Self {
        self.files = store;
        self
    }

    pub fn with_file_settings(mut self, settings: files::Settings) -> Self {
        self.files = settings.store;
        self.max_upload_bytes = settings.max_upload_bytes;
        self
    }

    pub fn db(&self) -> ApiResult<&doctree_db::PgPool> {
        self.db.as_ref().ok_or_else(ApiError::unavailable)
    }
}

#[derive(Serialize)]
struct Health {
    ok: bool,
    version: &'static str,
    database: &'static str,
}

async fn health(State(state): State<AppState>) -> Json<Health> {
    let database = match &state.db {
        None => "not configured",
        Some(pool) => match doctree_db::sqlx_ping(pool).await {
            true => "ok",
            false => "unreachable",
        },
    };
    Json(Health {
        ok: true,
        version: env!("CARGO_PKG_VERSION"),
        database,
    })
}

/// The API. With `web_dir`, the server also serves the web app's build from it.
pub fn router(state: AppState, web_dir: Option<PathBuf>) -> Router {
    let api = Router::new()
        .route("/auth/signup", post(auth::sign_up))
        .route("/auth/login", post(auth::sign_in))
        .route("/auth/refresh", post(auth::refresh))
        .route("/auth/logout", post(auth::sign_out))
        .route("/auth/magic", post(auth::request_magic_link))
        .route("/auth/link", post(auth::follow_link))
        .route("/invites/accept", post(workspaces::accept_invite))
        .route("/me", get(auth::me).patch(auth::update_me))
        .route("/me/password", post(auth::change_password))
        .route("/workspaces", post(workspaces::create))
        .route("/workspaces/{id}/members", get(workspaces::members))
        .route(
            "/workspaces/{id}/invites",
            get(workspaces::invites)
                .post(workspaces::invite)
                .delete(workspaces::revoke_invite),
        )
        .route(
            "/workspaces/{id}/docs/delete",
            post(workspaces::delete_docs),
        )
        .route("/workspaces/{id}/docs/privacy", post(private::set_privacy))
        .route("/workspaces/{id}/search", get(search::search))
        .route("/ai", get(ai::status))
        .route("/workspaces/{id}/ai/write", post(ai::write))
        .route(
            "/workspaces/{id}/ai",
            get(ai_settings::get)
                .put(ai_settings::set)
                .delete(ai_settings::clear),
        )
        .route("/workspaces/{id}/ai/ask", post(ask::ask))
        .route(
            "/workspaces/{id}/docs/{oid}/versions",
            get(versions::list).post(versions::save),
        )
        .route(
            "/workspaces/{id}/docs/{oid}/versions/{version}",
            get(versions::get),
        )
        .route(
            "/workspaces/{id}/docs/{oid}/backlinks",
            get(search::backlinks),
        )
        .route(
            "/workspaces/{id}/docs/{oid}/comments",
            get(comments::list).post(comments::create),
        )
        .route(
            "/workspaces/{id}/comments/{thread}",
            post(comments::reply).patch(comments::resolve),
        )
        .route(
            "/workspaces/{id}/comments/{thread}/{comment}",
            patch(comments::edit).delete(comments::delete),
        )
        .route("/workspaces/{id}/inbox", get(comments::inbox))
        .route("/workspaces/{id}/inbox/read", post(comments::mark_read))
        .route("/workspaces/{id}/published", get(publish::list))
        .route(
            "/workspaces/{id}/pages/{page}/publish",
            post(publish::publish).delete(publish::unpublish),
        )
        .route("/public/{slug}", get(publish::read))
        .route("/public/{slug}/files/{file}", get(publish::file))
        .route(
            "/workspaces/{id}/files",
            post(files::upload).layer(axum::extract::DefaultBodyLimit::disable()),
        )
        .route("/workspaces/{id}/files/{file}", get(files::download))
        .route("/workspaces/{id}/shared", get(guests::shared))
        .route(
            "/workspaces/{id}/pages/{page}/access",
            get(guests::page_access).delete(guests::revoke_page_access),
        )
        .route(
            "/workspaces/{id}/pages/{page}/invites",
            post(guests::invite_to_page),
        )
        .route(
            "/workspaces/{id}/api-tokens",
            get(tokens::list).post(tokens::create),
        )
        .route(
            "/workspaces/{id}/api-tokens/{token}",
            axum::routing::delete(tokens::delete),
        )
        .route("/workspaces/{id}/sync", get(sync::upgrade))
        .nest("/v1", api::routes());

    // Tokens travel in headers, never cookies, so any origin may call the API
    // (the desktop and mobile apps are their own origins).
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers([AUTHORIZATION, CONTENT_TYPE]);

    let mut app = Router::new()
        .route("/health", get(health))
        .nest("/api", api);
    if let Some(dir) = web_dir {
        let index = dir.join("index.html");
        app = app.fallback_service(ServeDir::new(dir).fallback(ServeFile::new(index)));
    }
    app.layer(cors)
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    #[tokio::test]
    async fn health_answers_without_a_database() {
        let res = router(
            AppState::new(None, Keys::random(), Mailer::memory("http://app").0),
            None,
        )
        .oneshot(Request::get("/health").body(Body::empty()).unwrap())
        .await
        .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = res.into_body().collect().await.unwrap().to_bytes();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["database"], "not configured");
    }

    #[tokio::test]
    async fn api_needs_a_token() {
        let res = router(
            AppState::new(None, Keys::random(), Mailer::memory("http://app").0),
            None,
        )
        .oneshot(Request::get("/api/me").body(Body::empty()).unwrap())
        .await
        .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }
}
