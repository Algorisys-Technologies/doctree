use std::net::SocketAddr;

use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,doctree_server=debug".into()),
        )
        .init();

    let bind: SocketAddr = std::env::var("DOCTREE_BIND")
        .unwrap_or_else(|_| "127.0.0.1:8730".into())
        .parse()?;
    let db = match std::env::var("DATABASE_URL") {
        Ok(url) => Some(doctree_db::connect_and_migrate(&url).await?),
        Err(_) => {
            tracing::warn!("DATABASE_URL is not set: starting without a database");
            None
        }
    };

    let app = doctree_server::router(doctree_server::AppState { db });
    let listener = tokio::net::TcpListener::bind(bind).await?;
    tracing::info!("listening on http://{bind}");
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
