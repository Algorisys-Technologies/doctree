//! Doctree's HTTP and realtime server.

use axum::{Json, Router, extract::State, routing::get};
use serde::Serialize;
use tower_http::trace::TraceLayer;

#[derive(Clone)]
pub struct AppState {
    pub db: Option<doctree_db::PgPool>,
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

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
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
        let res = router(AppState { db: None })
            .oneshot(Request::get("/health").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = res.into_body().collect().await.unwrap().to_bytes();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["database"], "not configured");
    }
}
