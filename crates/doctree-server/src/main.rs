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
    let jwt_secret = std::env::var("DOCTREE_JWT_SECRET").ok();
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
        // How long the audit log keeps events.
        let days = std::env::var("DOCTREE_AUDIT_DAYS")
            .ok()
            .and_then(|d| d.parse::<i64>().ok())
            .filter(|d| *d > 0)
            .unwrap_or(365);
        doctree_server::audit::spawn_pruner(db.clone(), days);
    }
    let mailer = doctree_server::mail::Mailer::from_env()?;
    let files = doctree_server::files::Settings::from_env()?;
    if let Some(db) = &db {
        doctree_server::files::spawn_sweeper(db.clone(), files.store.clone(), files.unused_grace);
    }
    let ai = doctree_server::llm::Llm::from_env()?;
    // Workspaces' own AI keys are sealed with this secret.
    let vault_secret = std::env::var("DOCTREE_SECRET_KEY")
        .ok()
        .filter(|s| s.len() >= 32)
        .or(jwt_secret.filter(|s| s.len() >= 32));
    if vault_secret.is_none() {
        tracing::warn!(
            "neither DOCTREE_SECRET_KEY nor DOCTREE_JWT_SECRET is set: workspaces' AI keys will not survive a restart"
        );
    }
    let ai_setup =
        doctree_server::ai_settings::AiSetup::from_env(vault_secret.as_deref().map(str::as_bytes));
    match &ai {
        Some(ai) => tracing::info!("AI on: {} {}", ai.provider.as_str(), ai.model),
        None => tracing::info!("AI off (set ANTHROPIC_API_KEY, OPENAI_API_KEY or GEMINI_API_KEY)"),
    }
    let state = doctree_server::AppState::new(db, keys, mailer)
        .with_file_settings(files)
        .with_ai(ai)
        .with_ai_setup(ai_setup)
        .with_webhook_settings(doctree_server::webhooks::Settings::from_env());
    if state.db().is_ok() {
        doctree_server::reminders::spawn(state.clone());
        doctree_server::webhooks::spawn(state.clone());
    }
    let app = doctree_server::router(state, web_dir);
    let listener = tokio::net::TcpListener::bind(bind).await?;
    tracing::info!("listening on http://{bind}");
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
