//! Webhooks: a workspace's owner has its events sent to a URL.
//!
//! Events are the audit log's actions (`member.joined`, `page.published`, …),
//! `comment.created`, and `content.changed` (a doc anyone in the workspace may
//! open was edited; one event per doc per few seconds). A webhook takes every
//! event, or those it names (a name or a prefix: `member`, `content.changed`).
//!
//! Each event is a row in `webhook_delivery`. A worker sends due rows: a POST
//! of JSON, signed with the webhook's secret. A request that fails is tried
//! again after 30 s, 2 min, 10 min, 1 h and 6 h, then given up on. After 20
//! given up on in a row, the webhook turns itself off. Only public addresses
//! are called, unless `DOCTREE_WEBHOOKS_ALLOW_PRIVATE` is set (a server on a
//! private network). Redirects are not followed.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::Notify;
use uuid::Uuid;

use crate::AppState;
use crate::api::caller::Caller;
use crate::error::{ApiError, ApiResult};

/// The first part of every event name; subscriptions name these or whole events.
pub const GROUPS: [&str; 10] = [
    "content",
    "comment",
    "member",
    "guest",
    "page",
    "docs",
    "token",
    "ai",
    "workspace",
    "webhook",
];
const MAX_WEBHOOKS: usize = 10;
/// Wait before each try again, after the first, second, … failure.
const RETRY_SECS: [f64; 5] = [30.0, 120.0, 600.0, 3600.0, 6.0 * 3600.0];
const TIMEOUT: Duration = Duration::from_secs(10);
const DELIVERIES_KEPT_DAYS: i64 = 30;

#[derive(Debug, Clone)]
pub struct Settings {
    /// Call addresses on private networks too.
    pub allow_private: bool,
    /// How long edits to a doc are gathered into one `content.changed`.
    pub debounce: Duration,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            allow_private: false,
            debounce: Duration::from_secs(10),
        }
    }
}

impl Settings {
    pub fn from_env() -> Self {
        let on = |v: String| matches!(v.as_str(), "1" | "true" | "yes" | "on");
        Self {
            allow_private: std::env::var("DOCTREE_WEBHOOKS_ALLOW_PRIVATE").is_ok_and(on),
            ..Self::default()
        }
    }
}

/// A doc's kind, and who edited it.
type Edits = (&'static str, HashSet<Uuid>);

/// The server's side of webhooks: which workspaces have one, edits waiting
/// to be told, and a nudge for the worker.
#[derive(Default)]
pub struct Webhooks {
    pub settings: Settings,
    wake: Notify,
    active: Mutex<HashSet<Uuid>>,
    /// (workspace, doc) → (kind, who edited it).
    pending: Mutex<HashMap<(Uuid, Uuid), Edits>>,
}

impl Webhooks {
    pub fn new(settings: Settings) -> Self {
        Self {
            settings,
            ..Self::default()
        }
    }

    fn has_webhooks(&self, workspace: Uuid) -> bool {
        self.active
            .lock()
            .expect("webhooks lock")
            .contains(&workspace)
    }

    /// A doc was edited. Cheap when the workspace has no webhook.
    pub fn changed(&self, workspace: Uuid, oid: Uuid, kind: &'static str, by: Uuid) {
        if !self.has_webhooks(workspace) {
            return;
        }
        self.pending
            .lock()
            .expect("webhooks lock")
            .entry((workspace, oid))
            .or_insert_with(|| (kind, HashSet::new()))
            .1
            .insert(by);
    }
}

/// Whether a webhook with these subscriptions wants `event`.
pub fn wants(subscriptions: &[String], event: &str) -> bool {
    subscriptions.is_empty()
        || subscriptions.iter().any(|s| {
            event == s
                || (event.starts_with(s.as_str()) && event.as_bytes().get(s.len()) == Some(&b'.'))
        })
}

/// HMAC-SHA256, as hex.
pub fn sign(secret: &str, message: &str) -> String {
    let mut key = [0u8; 64];
    if secret.len() > 64 {
        key[..32].copy_from_slice(&Sha256::digest(secret.as_bytes()));
    } else {
        key[..secret.len()].copy_from_slice(secret.as_bytes());
    }
    let pad = |b: u8| key.iter().map(|k| k ^ b).collect::<Vec<u8>>();
    let inner = Sha256::new()
        .chain_update(pad(0x36))
        .chain_update(message.as_bytes())
        .finalize();
    let outer = Sha256::new()
        .chain_update(pad(0x5c))
        .chain_update(inner)
        .finalize();
    crate::auth::hex(&outer)
}

fn payload(id: Uuid, workspace: Uuid, event: &str, data: &Value) -> String {
    json!({
        "id": id,
        "event": event,
        "workspace_id": workspace,
        "created_at": rfc3339(now_millis()),
        "data": data,
    })
    .to_string()
}

/// The page an event is about, if any: `doc` (edits), `page` (comments), or
/// an audit entry's `detail.page`.
fn doc_of(data: &Value) -> Option<Uuid> {
    [&data["doc"], &data["page"], &data["detail"]["page"]]
        .into_iter()
        .find_map(|v| v.as_str().and_then(|s| Uuid::parse_str(s).ok()))
}

/// Send `event` to the workspace's webhooks that want it, and whose maker may
/// open the page it is about.
pub async fn emit(state: &AppState, workspace: Uuid, event: &str, data: Value) {
    if !state.webhooks.has_webhooks(workspace) {
        return;
    }
    let Ok(db) = state.db() else {
        return;
    };
    let queued = doctree_db::queue_deliveries(
        db,
        workspace,
        event,
        doc_of(&data),
        |subs| wants(subs, event),
        |id| payload(id, workspace, event, &data),
    )
    .await;
    match queued {
        Ok(0) => {}
        Ok(_) => state.webhooks.wake.notify_one(),
        Err(e) => tracing::error!(%workspace, event, error = %e, "webhooks: could not queue"),
    }
}

async fn reload_active(state: &AppState) -> ApiResult<()> {
    let list = doctree_db::webhook_workspaces(state.db()?).await?;
    *state.webhooks.active.lock().expect("webhooks lock") = list.into_iter().collect();
    Ok(())
}

/// Start the worker: sends deliveries, gathers edits into events, and forgets
/// old deliveries.
pub fn spawn(state: AppState) {
    let Ok(db) = state.db().cloned() else {
        return;
    };
    let edits = state.clone();
    tokio::spawn(async move {
        if let Err(e) = reload_active(&edits).await {
            tracing::warn!(error = %e.message, "webhooks: could not load");
        }
        let mut every = tokio::time::interval(edits.webhooks.settings.debounce);
        loop {
            every.tick().await;
            tell_edits(&edits).await;
        }
    });
    let sender = state.clone();
    tokio::spawn(async move {
        let mut pruned = std::time::Instant::now() - Duration::from_secs(3600);
        loop {
            tokio::select! {
                _ = sender.webhooks.wake.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(5)) => {}
            }
            loop {
                let due = match doctree_db::claim_deliveries(&db, 20, 120.0).await {
                    Ok(due) => due,
                    Err(e) => {
                        tracing::warn!(error = %e, "webhooks: could not read deliveries");
                        break;
                    }
                };
                if due.is_empty() {
                    break;
                }
                let settings = sender.webhooks.settings.clone();
                futures_util::future::join_all(due.into_iter().map(|d| {
                    let (db, settings) = (db.clone(), settings.clone());
                    async move { deliver(&db, &settings, d).await }
                }))
                .await;
            }
            if pruned.elapsed() > Duration::from_secs(3600) {
                pruned = std::time::Instant::now();
                if let Err(e) = doctree_db::prune_deliveries(&db, DELIVERIES_KEPT_DAYS).await {
                    tracing::warn!(error = %e, "webhooks: pruning failed");
                }
            }
        }
    });
}

/// Turn the edits gathered since last time into `content.changed` events.
async fn tell_edits(state: &AppState) {
    let pending = std::mem::take(&mut *state.webhooks.pending.lock().expect("webhooks lock"));
    if pending.is_empty() {
        return;
    }
    let Ok(db) = state.db() else {
        return;
    };
    let oids: Vec<Uuid> = pending.keys().map(|(_, oid)| *oid).collect();
    // Private docs are nobody else's business.
    let shared: HashSet<Uuid> = match doctree_db::shared_docs(db, &oids).await {
        Ok(docs) => docs.into_iter().map(|(oid, _)| oid).collect(),
        Err(e) => {
            tracing::warn!(error = %e, "webhooks: could not check docs");
            return;
        }
    };
    for ((workspace, oid), (kind, by)) in pending {
        if !shared.contains(&oid) {
            continue;
        }
        let mut by: Vec<Uuid> = by.into_iter().collect();
        by.sort();
        emit(
            state,
            workspace,
            "content.changed",
            json!({"doc": oid, "kind": kind, "by": by}),
        )
        .await;
    }
}

async fn deliver(db: &doctree_db::PgPool, settings: &Settings, d: doctree_db::DueDelivery) {
    let outcome = send(settings, &d).await;
    let (delivered, status, error) = match &outcome {
        Ok(code) if (200..300).contains(code) => (true, Some(i32::from(*code)), None),
        Ok(code) => (
            false,
            Some(i32::from(*code)),
            Some(format!("the server answered {code}")),
        ),
        Err(e) => (false, None, Some(e.clone())),
    };
    let retry_in = if delivered {
        None
    } else {
        usize::try_from(d.attempts - 1)
            .ok()
            .and_then(|n| RETRY_SECS.get(n).copied())
    };
    if let Err(e) =
        doctree_db::finish_delivery(db, d.id, delivered, status, error.as_deref(), retry_in).await
    {
        tracing::warn!(delivery = %d.id, error = %e, "webhooks: could not note a delivery");
    }
}

/// POST one delivery; the HTTP status, or why there was none.
async fn send(settings: &Settings, d: &doctree_db::DueDelivery) -> Result<u16, String> {
    let url = valid_url(&d.url, settings).map_err(|e| e.message)?;
    let mut client = reqwest::Client::builder()
        .timeout(TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("Doctree-Webhooks/1");
    if !settings.allow_private {
        let addr = crate::preview::public_address(&url)
            .await
            .map_err(|_| "the address is not a public one".to_owned())?;
        // Connect to the address that was checked, whatever DNS says now.
        client = client.resolve(url.host_str().unwrap_or_default(), addr);
    }
    let client = client.build().map_err(|e| e.to_string())?;
    let t = time::OffsetDateTime::now_utc().unix_timestamp();
    let signature = sign(&d.secret, &format!("{t}.{}", d.payload));
    let res = client
        .post(url)
        .header("content-type", "application/json")
        .header("doctree-event", &d.event)
        .header("doctree-delivery", d.id.to_string())
        .header("doctree-signature", format!("t={t},v1={signature}"))
        .body(d.payload.clone())
        .send()
        .await
        .map_err(|e| e.without_url().to_string())?;
    Ok(res.status().as_u16())
}

fn valid_url(raw: &str, settings: &Settings) -> ApiResult<Url> {
    let bad = |m: &str| ApiError::bad_request("bad_url", m);
    if raw.len() > 2000 {
        return Err(bad("The URL is too long."));
    }
    let url = Url::parse(raw.trim()).map_err(|_| bad("That is not a URL."))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none_or(str::is_empty) {
        return Err(bad("Webhooks call http:// or https:// URLs."));
    }
    if !settings.allow_private {
        let host = url
            .host_str()
            .unwrap_or_default()
            .trim_start_matches('[')
            .trim_end_matches(']');
        let private_ip = host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| !crate::preview::is_public(ip));
        if private_ip || host.eq_ignore_ascii_case("localhost") {
            return Err(bad("Webhooks call public addresses only."));
        }
    }
    Ok(url)
}

fn valid_events(events: Vec<String>) -> ApiResult<Vec<String>> {
    if events.len() > 30 {
        return Err(ApiError::bad_request(
            "bad_events",
            "Name at most 30 events.",
        ));
    }
    let mut out: Vec<String> = Vec::new();
    for e in events {
        let e = e.trim().to_owned();
        let group = e.split('.').next().unwrap_or_default();
        let ok = GROUPS.contains(&group)
            && e.len() <= 60
            && e.chars()
                .all(|c| c.is_ascii_lowercase() || c == '.' || c == '_');
        if !ok {
            return Err(ApiError::bad_request(
                "bad_events",
                format!(
                    "\"{e}\" is not an event. Events start with one of: {}.",
                    GROUPS.join(", ")
                ),
            ));
        }
        if !out.contains(&e) {
            out.push(e);
        }
    }
    Ok(out)
}

// ---- API ---------------------------------------------------------------------

async fn require_owner(
    state: &AppState,
    caller: &Caller,
    workspace: Uuid,
    write: bool,
) -> ApiResult<()> {
    if write {
        caller.check_write(state, workspace).await?;
    } else {
        caller.check(state, workspace).await?;
    }
    if !crate::workspaces::is_admin(
        &crate::workspaces::require_role(state, workspace, caller.user).await?,
    ) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "owners_only",
            "Only the workspace's owner can manage webhooks.",
        ));
    }
    Ok(())
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct WebhookView {
    pub id: Uuid,
    pub url: String,
    /// Names or prefixes of the events it takes; empty: every event.
    pub events: Vec<String>,
    /// Off: nothing is sent. A webhook turns itself off after 20 failed deliveries in a row.
    pub active: bool,
    /// Deliveries given up on in a row.
    pub failures: i32,
    pub created_at: String,
}

impl From<doctree_db::Webhook> for WebhookView {
    fn from(w: doctree_db::Webhook) -> Self {
        Self {
            id: w.id,
            url: w.url,
            events: w.events,
            active: w.active,
            failures: w.failures,
            created_at: rfc3339(w.created_at),
        }
    }
}

/// Now, to the millisecond.
fn now_millis() -> time::OffsetDateTime {
    let now = time::OffsetDateTime::now_utc();
    now.replace_millisecond(now.millisecond()).unwrap_or(now)
}

fn rfc3339(t: time::OffsetDateTime) -> String {
    t.format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct CreatedWebhook {
    #[serde(flatten)]
    pub webhook: WebhookView,
    /// Signs every request (`Doctree-Signature`). Shown this once.
    pub secret: String,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct NewWebhook {
    pub url: String,
    #[serde(default)]
    pub events: Vec<String>,
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct WebhookChange {
    pub url: Option<String>,
    pub events: Option<Vec<String>>,
    pub active: Option<bool>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct DeliveryView {
    pub id: Uuid,
    pub event: String,
    pub attempts: i32,
    /// "waiting", "sending", "delivered", "retrying" (failed; tried again at `next_at`), or "failed" (given up on).
    pub state: String,
    pub status: Option<i32>,
    pub error: Option<String>,
    pub created_at: String,
    pub next_at: Option<String>,
}

fn not_found() -> ApiError {
    ApiError::not_found("no_webhook", "There is no such webhook.")
}

#[utoipa::path(get, path = "/api/v1/workspaces/{workspace}/webhooks", tag = "webhooks",
    params(("workspace" = Uuid, Path)),
    responses((status = 200, body = [WebhookView]), (status = 403, body = crate::api::ErrorBody)),
    security(("token" = [])))]
/// The workspace's webhooks (owners only).
pub async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Path(workspace): Path<Uuid>,
) -> ApiResult<Json<Vec<WebhookView>>> {
    require_owner(&state, &caller, workspace, false).await?;
    let hooks = doctree_db::webhooks(state.db()?, workspace).await?;
    Ok(Json(hooks.into_iter().map(Into::into).collect()))
}

#[utoipa::path(post, path = "/api/v1/workspaces/{workspace}/webhooks", tag = "webhooks",
    params(("workspace" = Uuid, Path)), request_body = NewWebhook,
    responses((status = 201, body = CreatedWebhook), (status = 400, body = crate::api::ErrorBody), (status = 403, body = crate::api::ErrorBody)),
    security(("token" = [])))]
/// Add a webhook; its signing secret comes back this once.
pub async fn create(
    State(state): State<AppState>,
    caller: Caller,
    Path(workspace): Path<Uuid>,
    Json(body): Json<NewWebhook>,
) -> ApiResult<(StatusCode, Json<CreatedWebhook>)> {
    require_owner(&state, &caller, workspace, true).await?;
    let url = valid_url(&body.url, &state.webhooks.settings)?;
    let events = valid_events(body.events)?;
    let db = state.db()?;
    if doctree_db::webhooks(db, workspace).await?.len() >= MAX_WEBHOOKS {
        return Err(ApiError::bad_request(
            "too_many_webhooks",
            "A workspace has at most 10 webhooks.",
        ));
    }
    let secret = format!("whsec_{}", crate::auth::new_token().0);
    let hook = doctree_db::create_webhook(
        db,
        Uuid::new_v4(),
        workspace,
        url.as_str(),
        &secret,
        &events,
        caller.user,
    )
    .await?;
    reload_active(&state).await?;
    crate::audit::record(
        &state,
        workspace,
        Some(caller.user),
        "webhook.created",
        json!({"webhook": hook.id, "url": hook.url, "events": hook.events}),
    )
    .await;
    Ok((
        StatusCode::CREATED,
        Json(CreatedWebhook {
            webhook: hook.into(),
            secret,
        }),
    ))
}

#[utoipa::path(patch, path = "/api/v1/workspaces/{workspace}/webhooks/{webhook}", tag = "webhooks",
    params(("workspace" = Uuid, Path), ("webhook" = Uuid, Path)), request_body = WebhookChange,
    responses((status = 200, body = WebhookView), (status = 404, body = crate::api::ErrorBody)),
    security(("token" = [])))]
/// Change a webhook's URL or events, or turn it off or on (on again forgets its failures).
pub async fn update(
    State(state): State<AppState>,
    caller: Caller,
    Path((workspace, id)): Path<(Uuid, Uuid)>,
    Json(body): Json<WebhookChange>,
) -> ApiResult<Json<WebhookView>> {
    require_owner(&state, &caller, workspace, true).await?;
    let url = body
        .url
        .as_deref()
        .map(|u| valid_url(u, &state.webhooks.settings))
        .transpose()?;
    let events = body.events.map(valid_events).transpose()?;
    let hook = doctree_db::update_webhook(
        state.db()?,
        workspace,
        id,
        url.as_ref().map(Url::as_str),
        events.as_deref(),
        body.active,
    )
    .await?
    .ok_or_else(not_found)?;
    reload_active(&state).await?;
    crate::audit::record(
        &state,
        workspace,
        Some(caller.user),
        "webhook.updated",
        json!({"webhook": hook.id, "url": hook.url, "events": hook.events, "active": hook.active}),
    )
    .await;
    Ok(Json(hook.into()))
}

#[utoipa::path(delete, path = "/api/v1/workspaces/{workspace}/webhooks/{webhook}", tag = "webhooks",
    params(("workspace" = Uuid, Path), ("webhook" = Uuid, Path)),
    responses((status = 204), (status = 404, body = crate::api::ErrorBody)),
    security(("token" = [])))]
/// Remove a webhook, with its deliveries.
pub async fn delete(
    State(state): State<AppState>,
    caller: Caller,
    Path((workspace, id)): Path<(Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    require_owner(&state, &caller, workspace, true).await?;
    let db = state.db()?;
    let hook = doctree_db::webhook(db, workspace, id)
        .await?
        .ok_or_else(not_found)?;
    doctree_db::delete_webhook(db, workspace, id).await?;
    reload_active(&state).await?;
    crate::audit::record(
        &state,
        workspace,
        Some(caller.user),
        "webhook.deleted",
        json!({"webhook": id, "url": hook.url}),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(get, path = "/api/v1/workspaces/{workspace}/webhooks/{webhook}/deliveries", tag = "webhooks",
    params(("workspace" = Uuid, Path), ("webhook" = Uuid, Path)),
    responses((status = 200, body = [DeliveryView]), (status = 404, body = crate::api::ErrorBody)),
    security(("token" = [])))]
/// A webhook's latest 50 deliveries, newest first.
pub async fn deliveries(
    State(state): State<AppState>,
    caller: Caller,
    Path((workspace, id)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<Vec<DeliveryView>>> {
    require_owner(&state, &caller, workspace, false).await?;
    let db = state.db()?;
    doctree_db::webhook(db, workspace, id)
        .await?
        .ok_or_else(not_found)?;
    let list = doctree_db::deliveries(db, id, 50).await?;
    Ok(Json(
        list.into_iter()
            .map(|d| DeliveryView {
                id: d.id,
                event: d.event,
                attempts: d.attempts,
                state: match (d.delivered, d.done, d.attempts, &d.error) {
                    (true, ..) => "delivered",
                    (false, true, ..) => "failed",
                    (false, false, 0, _) => "waiting",
                    (false, false, _, None) => "sending",
                    (false, false, _, Some(_)) => "retrying",
                }
                .into(),
                status: d.status,
                error: d.error,
                created_at: rfc3339(d.created_at),
                next_at: (!d.done).then(|| rfc3339(d.next_at)),
            })
            .collect(),
    ))
}

#[utoipa::path(post, path = "/api/v1/workspaces/{workspace}/webhooks/{webhook}/test", tag = "webhooks",
    params(("workspace" = Uuid, Path), ("webhook" = Uuid, Path)),
    responses((status = 202), (status = 404, body = crate::api::ErrorBody)),
    security(("token" = [])))]
/// Send a `webhook.ping` event to this webhook now.
pub async fn test(
    State(state): State<AppState>,
    caller: Caller,
    Path((workspace, id)): Path<(Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    require_owner(&state, &caller, workspace, true).await?;
    let db = state.db()?;
    let hook = doctree_db::webhook(db, workspace, id)
        .await?
        .ok_or_else(not_found)?;
    let delivery = Uuid::new_v4();
    let body = payload(
        delivery,
        workspace,
        "webhook.ping",
        &json!({"webhook": hook.id}),
    );
    doctree_db::queue_delivery(db, delivery, hook.id, "webhook.ping", &body).await?;
    state.webhooks.wake.notify_one();
    Ok(StatusCode::ACCEPTED)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_are_hmac_sha256() {
        // RFC 4231, test case 2.
        assert_eq!(
            sign("Jefe", "what do ya want for nothing?"),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn subscriptions_name_events_or_their_groups() {
        let subs = |s: &[&str]| s.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert!(wants(&[], "member.joined"));
        assert!(wants(&subs(&["member"]), "member.joined"));
        assert!(wants(&subs(&["member.joined"]), "member.joined"));
        assert!(!wants(&subs(&["member.invited"]), "member.joined"));
        assert!(!wants(&subs(&["mem"]), "member.joined"));
        assert!(!wants(&subs(&["content"]), "comment.created"));
    }

    #[test]
    fn urls_are_public_unless_allowed() {
        let public = Settings::default();
        let private = Settings {
            allow_private: true,
            ..Settings::default()
        };
        assert!(valid_url("https://hooks.example.com/x", &public).is_ok());
        assert!(valid_url("http://127.0.0.1:9000/x", &public).is_err());
        assert!(valid_url("http://localhost/x", &public).is_err());
        assert!(valid_url("http://[::1]/x", &public).is_err());
        assert!(valid_url("http://127.0.0.1:9000/x", &private).is_ok());
        assert!(valid_url("ftp://example.com/x", &private).is_err());
        assert!(valid_events(vec!["member".into(), "content.changed".into()]).is_ok());
        assert!(valid_events(vec!["everything".into()]).is_err());
    }
}
