//! Which AI a workspace uses: the server's, or its own provider and API key
//! ("bring your own key").
//!
//! The owner of a workspace may set a provider (Claude, OpenAI or Gemini), a
//! model and a key. The key is checked with the provider before it is saved,
//! saved encrypted (`vault.rs`), and never sent back: the app sees its last
//! four characters. Requests from the workspace then go to that provider, on
//! the workspace's account. Without settings, the server's own AI answers,
//! if it has one. `DOCTREE_AI_BYOK=off` turns the feature off on a server.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::AppState;
use crate::auth::AuthUser;
use crate::error::{ApiError, ApiResult};
use crate::llm::{Effort, Llm, Message, Provider, Request};
use crate::vault::Vault;

const MAX_KEY_CHARS: usize = 500;
const MAX_MODEL_CHARS: usize = 100;
/// Key checks one owner may make per hour (each is a call to the provider).
const CHECKS_PER_HOUR: usize = 20;

/// How the server finds a workspace's AI.
pub struct AiSetup {
    /// Workspaces may bring their own key.
    pub byok: bool,
    vault: Vault,
    /// Where each provider's API is (changed for tests, or a proxy).
    urls: HashMap<Provider, String>,
    /// Clients for workspaces with their own key, with the settings' version.
    cache: Mutex<HashMap<Uuid, (i64, Arc<Llm>)>>,
}

impl Default for AiSetup {
    fn default() -> Self {
        Self::new(true, Vault::random())
    }
}

impl AiSetup {
    pub fn new(byok: bool, vault: Vault) -> Self {
        Self {
            byok,
            vault,
            urls: Provider::ALL
                .into_iter()
                .map(|p| (p, p.default_base_url().to_owned()))
                .collect(),
            cache: Mutex::default(),
        }
    }

    /// From `DOCTREE_AI_BYOK` (on unless `off`), the providers' `*_BASE_URL`
    /// variables, and the server's secret for the vault.
    pub fn from_env(secret: Option<&[u8]>) -> Self {
        let byok = !matches!(
            std::env::var("DOCTREE_AI_BYOK").as_deref().map(str::trim),
            Ok("off" | "false" | "0")
        );
        let vault = match secret {
            Some(s) => Vault::from_secret(s),
            None => Vault::random(),
        };
        let mut setup = Self::new(byok, vault);
        for p in Provider::ALL {
            if let Ok(url) = std::env::var(p.env_names().1)
                && !url.trim().is_empty()
            {
                setup.urls.insert(p, url);
            }
        }
        setup
    }

    pub fn with_url(mut self, provider: Provider, url: String) -> Self {
        self.urls.insert(provider, url);
        self
    }

    fn client(&self, provider: Provider, key: String, model: String) -> Llm {
        Llm::new(provider, key, model, self.urls[&provider].clone())
    }
}

/// The AI that answers for a workspace, or an error the app can show.
pub async fn llm_for(state: &AppState, workspace: Uuid) -> ApiResult<Arc<Llm>> {
    let setup = &state.ai_setup;
    if setup.byok
        && let Some(own) = doctree_db::workspace_ai(state.db()?, workspace).await?
    {
        if let Some((version, llm)) = setup.cache.lock().expect("ai cache").get(&workspace)
            && *version == own.version
        {
            return Ok(llm.clone());
        }
        let provider =
            Provider::parse(&own.provider).ok_or_else(|| ApiError::internal("provider"))?;
        let Some(key) = setup.vault.open(workspace.as_bytes(), &own.key_sealed) else {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "ai_key_unreadable",
                "The workspace's saved AI key can no longer be read: its owner should enter it again.",
            ));
        };
        let llm = Arc::new(setup.client(provider, key, own.model));
        setup
            .cache
            .lock()
            .expect("ai cache")
            .insert(workspace, (own.version, llm.clone()));
        return Ok(llm);
    }
    state.ai.clone().ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            "ai_off",
            "AI is not set up for this workspace.",
        )
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderInfo {
    id: &'static str,
    default_model: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    /// Whether AI answers in this workspace.
    enabled: bool,
    /// `workspace` (its own key), `server`, or none.
    source: Option<&'static str>,
    provider: Option<String>,
    model: Option<String>,
    /// The saved key's last characters (owners only).
    #[serde(skip_serializing_if = "Option::is_none")]
    key_hint: Option<String>,
    /// The caller may change the settings.
    can_manage: bool,
    /// The server's own AI, which answers when the workspace has no settings.
    server: Option<ServerAi>,
    providers: Vec<ProviderInfo>,
}

#[derive(Serialize)]
pub struct ServerAi {
    provider: &'static str,
    model: String,
}

async fn settings(state: &AppState, workspace: Uuid, role: &str) -> ApiResult<Settings> {
    let owner = crate::workspaces::is_admin(role);
    let own = if state.ai_setup.byok {
        doctree_db::workspace_ai(state.db()?, workspace).await?
    } else {
        None
    };
    let server = state.ai.as_ref().map(|a| ServerAi {
        provider: a.provider.as_str(),
        model: a.model.clone(),
    });
    let (source, provider, model) = match (&own, &server) {
        (Some(o), _) => (
            Some("workspace"),
            Some(o.provider.clone()),
            Some(o.model.clone()),
        ),
        (None, Some(s)) => (
            Some("server"),
            Some(s.provider.into()),
            Some(s.model.clone()),
        ),
        (None, None) => (None, None, None),
    };
    Ok(Settings {
        enabled: source.is_some(),
        source,
        provider,
        model,
        key_hint: own.filter(|_| owner).map(|o| o.key_hint),
        can_manage: owner && state.ai_setup.byok,
        server,
        providers: Provider::ALL
            .into_iter()
            .map(|p| ProviderInfo {
                id: p.as_str(),
                default_model: p.default_model(),
            })
            .collect(),
    })
}

/// `GET /api/workspaces/{id}/ai`: which AI answers here. Members only.
pub async fn get(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path(workspace): Path<Uuid>,
) -> ApiResult<Json<Settings>> {
    let role = crate::guests::require_member(&state, workspace, user).await?;
    Ok(Json(settings(&state, workspace, &role).await?))
}

#[derive(Deserialize)]
pub struct Change {
    provider: String,
    /// Empty: the provider's default model.
    #[serde(default)]
    model: String,
    /// Empty: keep the saved key (same provider only).
    #[serde(default)]
    key: String,
}

async fn require_manager(state: &AppState, workspace: Uuid, user: Uuid) -> ApiResult<()> {
    let role = crate::workspaces::require_role(state, workspace, user).await?;
    if !crate::workspaces::is_admin(&role) {
        return Err(ApiError::forbidden());
    }
    if !state.ai_setup.byok {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "byok_off",
            "This server does not let workspaces use their own AI key.",
        ));
    }
    Ok(())
}

/// `PUT /api/workspaces/{id}/ai`: use this provider, model and key. Owners only.
pub async fn set(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path(workspace): Path<Uuid>,
    Json(req): Json<Change>,
) -> ApiResult<Json<Settings>> {
    require_manager(&state, workspace, user).await?;
    let db = state.db()?;
    let Some(provider) = Provider::parse(&req.provider) else {
        return Err(ApiError::bad_request(
            "provider",
            "Choose Claude, OpenAI or Gemini.",
        ));
    };
    let model = match req.model.trim() {
        "" => provider.default_model().to_owned(),
        m if m.chars().count() > MAX_MODEL_CHARS
            || !m
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-._:/@".contains(c)) =>
        {
            return Err(ApiError::bad_request("model", "That is not a model name."));
        }
        m => m.to_owned(),
    };
    let key = req.key.trim();
    let saved = doctree_db::workspace_ai(db, workspace).await?;
    let key: String = if key.is_empty() {
        // Keep the saved key, if it is for this provider.
        match &saved {
            Some(s) if s.provider == provider.as_str() => state
                .ai_setup
                .vault
                .open(workspace.as_bytes(), &s.key_sealed)
                .ok_or_else(|| ApiError::bad_request("key", "Enter the API key again."))?,
            _ => return Err(ApiError::bad_request("key", "Enter an API key.")),
        }
    } else if key.chars().count() > MAX_KEY_CHARS || key.chars().any(char::is_whitespace) {
        return Err(ApiError::bad_request("key", "That is not an API key."));
    } else {
        key.to_owned()
    };

    if !state.limits.allow(
        &format!("ai-check:{user}"),
        CHECKS_PER_HOUR,
        std::time::Duration::from_secs(3600),
    ) {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "Too many tries: wait a while before trying another key.",
        ));
    }
    // A short request: the provider turns down a bad key or an unknown model.
    let llm = state.ai_setup.client(provider, key.clone(), model.clone());
    let messages = [Message::User("Say OK.".into())];
    llm.stream(&Request {
        system: "Answer with one word.",
        messages: &messages,
        tools: &[],
        effort: Effort::Low,
        max_tokens: 16,
    })
    .await?;

    let hint: String = key
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let sealed = state.ai_setup.vault.seal(workspace.as_bytes(), &key);
    doctree_db::set_workspace_ai(
        db,
        workspace,
        provider.as_str(),
        &model,
        &sealed,
        &hint,
        user,
    )
    .await?;
    state
        .ai_setup
        .cache
        .lock()
        .expect("ai cache")
        .remove(&workspace);
    tracing::info!(%workspace, provider = provider.as_str(), %model, "workspace AI set");
    // Never the key.
    crate::audit::record(
        &state,
        workspace,
        Some(user),
        "ai.settings_changed",
        serde_json::json!({"provider": provider.as_str(), "model": model}),
    )
    .await;
    Ok(Json(settings(&state, workspace, "owner").await?))
}

/// `DELETE /api/workspaces/{id}/ai`: forget the workspace's key; the server's AI answers again.
pub async fn clear(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path(workspace): Path<Uuid>,
) -> ApiResult<Json<Settings>> {
    require_manager(&state, workspace, user).await?;
    doctree_db::clear_workspace_ai(state.db()?, workspace).await?;
    crate::audit::record(
        &state,
        workspace,
        Some(user),
        "ai.settings_cleared",
        serde_json::json!({}),
    )
    .await;
    state
        .ai_setup
        .cache
        .lock()
        .expect("ai cache")
        .remove(&workspace);
    Ok(Json(settings(&state, workspace, "owner").await?))
}
