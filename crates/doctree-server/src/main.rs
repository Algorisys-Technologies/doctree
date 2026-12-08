use std::net::SocketAddr;

use doctree_server::auth::Keys;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,doctree_server=debug".into()),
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
    let keys = match std::env::var("DOCTREE_JWT_SECRET") {
        Ok(secret) if secret.len() >= 32 => Keys::from_secret(secret.as_bytes())?,
        Ok(_) => anyhow::bail!("DOCTREE_JWT_SECRET must be at least 32 characters"),
        Err(_) => {
            tracing::warn!(
                "DOCTREE_JWT_SECRET is not set: using a random key, so sign-ins end when the server stops"
            );
            Keys::random()
        }
    };
    let web_dir = std::env::var_os("DOCTREE_WEB_DIR").map(Into::into);

    if let Some(db) = &db {
        doctree_server::compactor::spawn(db.clone());
    }
    let mailer = doctree_server::mail::Mailer::from_env()?;
    let files = doctree_server::files::store_from_env()?;
    let ai = doctree_server::llm::Llm::from_env()?;
    match &ai {
        Some(ai) => tracing::info!("AI on: {} {}", ai.provider.as_str(), ai.model),
        None => tracing::info!("AI off (set ANTHROPIC_API_KEY, OPENAI_API_KEY or GEMINI_API_KEY)"),
    }
    let app = doctree_server::router(
        doctree_server::AppState::new(db, keys, mailer)
            .with_files(files)
            .with_ai(ai),
        web_dir,
    );
    let listener = tokio::net::TcpListener::bind(bind).await?;
    tracing::info!("listening on http://{bind}");
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
