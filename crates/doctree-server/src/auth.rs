//! Accounts and tokens.
//!
//! - Passwords: argon2id (PHC strings), hashed off the async runtime.
//! - Access tokens: HS256 JWTs, valid for 15 minutes, sent as `Authorization: Bearer`.
//! - Refresh tokens: 32 random bytes, stored only as a SHA-256 hash, valid for
//!   30 days. Each refresh returns a new one; the old one keeps working for a
//!   few seconds only, so a client that lost the response can retry.
//! - Email links (magic sign-in, confirmation, invitations): single-use random
//!   tokens, stored hashed. Following one proves the address; see
//!   `doctree_db::mark_email_verified` for why that can remove a password.

use std::sync::LazyLock;

use argon2::Argon2;
use argon2::password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash};
use axum::Json;
use axum::extract::{FromRequestParts, State};
use axum::http::StatusCode;
use axum::http::header::AUTHORIZATION;
use axum::http::request::Parts;
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::AppState;
use crate::error::{ApiError, ApiResult};
use crate::mail::Email;
use crate::workspaces::{self, WorkspaceView};

const ACCESS_TTL: Duration = Duration::minutes(15);
const MAGIC_LINK_TTL: Duration = Duration::minutes(15);
const VERIFY_TTL: Duration = Duration::days(2);
const REFRESH_TTL: Duration = Duration::days(30);
const MIN_PASSWORD: usize = 8;

/// The secret that signs access tokens.
pub struct Keys {
    encoding: EncodingKey,
    decoding: DecodingKey,
}

impl Keys {
    pub fn from_secret(secret: &[u8]) -> Result<Self, jsonwebtoken::errors::Error> {
        Ok(Self {
            encoding: EncodingKey::from_secret(secret)?,
            decoding: DecodingKey::from_secret(secret)?,
        })
    }

    /// Random keys: fine for development, but every token dies with the process.
    pub fn random() -> Self {
        Self::from_secret(&random_bytes::<32>()).expect("32 random bytes make a valid HMAC key")
    }
}

#[derive(Serialize, Deserialize)]
struct Claims {
    sub: Uuid,
    iat: i64,
    exp: i64,
}

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut buf = [0u8; N];
    getrandom::fill(&mut buf).expect("the OS random source failed");
    buf
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn hash_token(token: &str) -> String {
    hex(&Sha256::digest(token.as_bytes()))
}

/// A new random token for a link, and the hash to store.
pub(crate) fn new_token() -> (String, String) {
    let token = hex(&random_bytes::<32>());
    let hash = hash_token(&token);
    (token, hash)
}

/// Limits: sign-in attempts per address, and emails per recipient.
const LOGIN_LIMIT: (usize, std::time::Duration) = (10, std::time::Duration::from_secs(15 * 60));
pub(crate) const MAIL_LIMIT: (usize, std::time::Duration) =
    (5, std::time::Duration::from_secs(60 * 60));

pub(crate) fn too_many() -> ApiError {
    ApiError::new(
        StatusCode::TOO_MANY_REQUESTS,
        "too_many_requests",
        "Too many attempts. Try again later.",
    )
}

/// Count an email to `to`; refuse when that address got too many lately.
pub(crate) fn allow_mail(state: &AppState, to: &str) -> ApiResult<()> {
    if state
        .limits
        .allow(&format!("mail:{to}"), MAIL_LIMIT.0, MAIL_LIMIT.1)
    {
        Ok(())
    } else {
        Err(too_many())
    }
}

pub fn access_token(keys: &Keys, user: Uuid) -> ApiResult<String> {
    let now = OffsetDateTime::now_utc();
    let claims = Claims {
        sub: user,
        iat: now.unix_timestamp(),
        exp: (now + ACCESS_TTL).unix_timestamp(),
    };
    jsonwebtoken::encode(&Header::new(Algorithm::HS256), &claims, &keys.encoding)
        .map_err(ApiError::internal)
}

/// The user an access token belongs to, if it is valid and unexpired.
pub fn verify_access(keys: &Keys, token: &str) -> Option<Uuid> {
    let mut validation = Validation::new(Algorithm::HS256);
    validation.leeway = 30;
    jsonwebtoken::decode::<Claims>(token, &keys.decoding, &validation)
        .ok()
        .map(|d| d.claims.sub)
}

async fn hash_password(password: String) -> ApiResult<String> {
    tokio::task::spawn_blocking(move || {
        Argon2::default()
            .hash_password(password.as_bytes())
            .map(|h| h.to_string())
    })
    .await
    .map_err(ApiError::internal)?
    .map_err(ApiError::internal)
}

/// Check a password. With no hash (unknown user, or no password set) it checks
/// against a hash of a random password, so the answer takes the same time.
async fn verify_password(password: String, hash: Option<String>) -> bool {
    tokio::task::spawn_blocking(move || {
        let hash = hash.as_deref().unwrap_or(&DUMMY_HASH);
        PasswordHash::new(hash)
            .map(|parsed| {
                Argon2::default()
                    .verify_password(password.as_bytes(), &parsed)
                    .is_ok()
            })
            .unwrap_or(false)
    })
    .await
    .unwrap_or(false)
}

/// A signed-in user, from the `Authorization: Bearer <access token>` header.
pub struct AuthUser(pub Uuid);

impl FromRequestParts<AppState> for AuthUser {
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
            .ok_or_else(ApiError::unauthorized)?;
        verify_access(&state.keys, token)
            .map(AuthUser)
            .ok_or_else(ApiError::unauthorized)
    }
}

#[derive(Serialize)]
pub struct UserView {
    pub id: Uuid,
    pub email: String,
    pub name: String,
}

#[derive(Serialize)]
pub struct Session {
    pub user: UserView,
    pub access_token: String,
    pub refresh_token: String,
    /// Seconds until the access token expires.
    pub expires_in: i64,
    /// Set on sign-up: the workspace the server just created.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_workspace: Option<Uuid>,
    /// Set when the client should open this workspace (an invitation was accepted).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_workspace: Option<Uuid>,
    /// Set when a page was shared with the user: open it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_page: Option<Uuid>,
}

pub(crate) async fn issue(
    state: &AppState,
    user: doctree_db::User,
    new_workspace: Option<Uuid>,
    open_workspace: Option<Uuid>,
) -> ApiResult<Session> {
    let db = state.db()?;
    let refresh = hex(&random_bytes::<32>());
    doctree_db::store_refresh_token(
        db,
        &hash_token(&refresh),
        user.id,
        OffsetDateTime::now_utc() + REFRESH_TTL,
    )
    .await?;
    Ok(Session {
        access_token: access_token(&state.keys, user.id)?,
        refresh_token: refresh,
        expires_in: ACCESS_TTL.whole_seconds(),
        user: UserView {
            id: user.id,
            email: user.email,
            name: user.name,
        },
        new_workspace,
        open_workspace,
        open_page: None,
    })
}

pub(crate) fn normalize_email(email: &str) -> ApiResult<String> {
    let email = email.trim().to_lowercase();
    let valid = email.len() <= 254
        && email
            .split_once('@')
            .is_some_and(|(local, domain)| !local.is_empty() && domain.contains('.'));
    if valid {
        Ok(email)
    } else {
        Err(ApiError::bad_request(
            "invalid_email",
            "Enter a valid email address.",
        ))
    }
}

#[derive(Deserialize)]
pub struct SignUp {
    email: String,
    password: String,
    #[serde(default)]
    name: String,
}

pub async fn sign_up(
    State(state): State<AppState>,
    Json(body): Json<SignUp>,
) -> ApiResult<(StatusCode, Json<Session>)> {
    let db = state.db()?;
    let email = normalize_email(&body.email)?;
    if body.password.chars().count() < MIN_PASSWORD {
        return Err(ApiError::bad_request(
            "weak_password",
            format!("Use at least {MIN_PASSWORD} characters."),
        ));
    }
    let name = display_name(&body.name, &email);
    let hash = hash_password(body.password).await?;

    let mut tx = db.begin().await?;
    let user = doctree_db::create_user(&mut tx, &email, &name, Some(&hash), false)
        .await?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::CONFLICT,
                "email_taken",
                "An account with this email already exists.",
            )
        })?;
    let workspace = workspaces::create_in(&mut tx, user.id, &format!("{name}'s workspace")).await?;
    tx.commit().await?;

    // Ask the owner of the address to confirm it. Someone else may have typed it.
    if allow_mail(&state, &email).is_ok() {
        let (token, token_hash) = new_token();
        doctree_db::create_email_token(
            db,
            doctree_db::NewEmailToken {
                token_hash: &token_hash,
                purpose: doctree_db::EmailPurpose::VerifyEmail,
                email: &email,
                workspace: None,
                invited_by: None,
                page: None,
                can_write: false,
                expires_at: OffsetDateTime::now_utc() + VERIFY_TTL,
            },
        )
        .await?;
        state.mailer.send(Email {
            to: email.clone(),
            subject: "Confirm your email for Doctree".into(),
            body: format!(
                "Hi {name},\n\nConfirm that this is your email address:\n\n{}\n\n\
                 If you did not create a Doctree account, ignore this email.\n",
                state.mailer.link(&format!("/auth/link/{token}")),
            ),
        });
    }

    tracing::info!(user = %user.id, "signed up");
    Ok((
        StatusCode::CREATED,
        Json(issue(&state, user, Some(workspace.id), None).await?),
    ))
}

fn display_name(given: &str, email: &str) -> String {
    match given.trim() {
        "" => email.split('@').next().unwrap_or_default().to_owned(),
        name => name.chars().take(100).collect(),
    }
}

/// Sign in someone who proved they read `email` (they followed a link we sent),
/// creating the account and its first workspace if there is none.
/// Returns the user and, for a new account, its workspace.
pub(crate) async fn sign_in_by_email(
    tx: &mut doctree_db::sqlx::Transaction<'_, doctree_db::sqlx::Postgres>,
    email: &str,
    keep_password: bool,
) -> ApiResult<(doctree_db::User, Option<Uuid>)> {
    if let Some(user) = doctree_db::user_by_email_tx(tx, email).await? {
        doctree_db::mark_email_verified(tx, user.id, keep_password).await?;
        let user = doctree_db::user_by_email_tx(tx, email)
            .await?
            .ok_or_else(ApiError::unauthorized)?;
        return Ok((user, None));
    }
    let name = display_name("", email);
    let user = doctree_db::create_user(tx, email, &name, None, true)
        .await?
        .ok_or_else(|| ApiError::internal("the account appeared while creating it"))?;
    let workspace = workspaces::create_in(tx, user.id, &format!("{name}'s workspace")).await?;
    tracing::info!(user = %user.id, "signed up by email link");
    Ok((user, Some(workspace.id)))
}

#[derive(Deserialize)]
pub struct MagicLinkRequest {
    email: String,
}

/// Email a sign-in link. Answers the same whether or not the address has an
/// account: following the link creates one.
pub async fn request_magic_link(
    State(state): State<AppState>,
    Json(body): Json<MagicLinkRequest>,
) -> ApiResult<StatusCode> {
    let db = state.db()?;
    let email = normalize_email(&body.email)?;
    allow_mail(&state, &email)?;
    let (token, token_hash) = new_token();
    doctree_db::create_email_token(
        db,
        doctree_db::NewEmailToken {
            token_hash: &token_hash,
            purpose: doctree_db::EmailPurpose::MagicLink,
            email: &email,
            workspace: None,
            invited_by: None,
            page: None,
            can_write: false,
            expires_at: OffsetDateTime::now_utc() + MAGIC_LINK_TTL,
        },
    )
    .await?;
    state.mailer.send(Email {
        to: email,
        subject: "Your Doctree sign-in link".into(),
        body: format!(
            "Follow this link to sign in to Doctree:\n\n{}\n\n\
             It works once, for {} minutes. If you did not ask for it, ignore this email.\n",
            state.mailer.link(&format!("/auth/link/{token}")),
            MAGIC_LINK_TTL.whole_minutes(),
        ),
    });
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct LinkToken {
    pub(crate) token: String,
}

/// Follow a magic link or a confirmation link: sign in (creating the account if needed).
pub async fn follow_link(
    State(state): State<AppState>,
    Json(body): Json<LinkToken>,
) -> ApiResult<Json<Session>> {
    let db = state.db()?;
    let token_hash = hash_token(&body.token);
    let mut tx = db.begin().await?;
    let (used, keep_password) = match doctree_db::consume_email_token(
        &mut tx,
        &token_hash,
        doctree_db::EmailPurpose::MagicLink,
    )
    .await?
    {
        Some(used) => (used, false),
        None => {
            let used = doctree_db::consume_email_token(
                &mut tx,
                &token_hash,
                doctree_db::EmailPurpose::VerifyEmail,
            )
            .await?
            .ok_or_else(expired_link)?;
            (used, true)
        }
    };
    let (user, new_workspace) = sign_in_by_email(&mut tx, &used.email, keep_password).await?;
    tx.commit().await?;
    Ok(Json(issue(&state, user, new_workspace, None).await?))
}

pub(crate) fn expired_link() -> ApiError {
    ApiError::new(
        StatusCode::GONE,
        "link_expired",
        "This link was used already or has expired. Ask for a new one.",
    )
}

#[derive(Deserialize)]
pub struct SignIn {
    email: String,
    password: String,
}

pub async fn sign_in(
    State(state): State<AppState>,
    Json(body): Json<SignIn>,
) -> ApiResult<Json<Session>> {
    let db = state.db()?;
    let wrong = || {
        ApiError::new(
            StatusCode::UNAUTHORIZED,
            "wrong_credentials",
            "The email or password is wrong.",
        )
    };
    let email = normalize_email(&body.email).map_err(|_| wrong())?;
    if !state
        .limits
        .allow(&format!("login:{email}"), LOGIN_LIMIT.0, LOGIN_LIMIT.1)
    {
        return Err(too_many());
    }
    let user = doctree_db::user_by_email(db, &email).await?;
    let ok = verify_password(
        body.password,
        user.as_ref().and_then(|u| u.password_hash.clone()),
    )
    .await;
    match user {
        Some(user) if ok && user.password_hash.is_some() => {
            Ok(Json(issue(&state, user, None, None).await?))
        }
        _ => Err(wrong()),
    }
}

/// An argon2id hash of a random password nobody knows; only used to spend the same time.
static DUMMY_HASH: LazyLock<String> = LazyLock::new(|| {
    Argon2::default()
        .hash_password(&random_bytes::<32>())
        .expect("argon2 hashing")
        .to_string()
});

#[derive(Deserialize)]
pub struct Refresh {
    refresh_token: String,
}

pub async fn refresh(
    State(state): State<AppState>,
    Json(body): Json<Refresh>,
) -> ApiResult<Json<Session>> {
    let db = state.db()?;
    let user_id = doctree_db::consume_refresh_token(db, &hash_token(&body.refresh_token))
        .await?
        .ok_or_else(ApiError::unauthorized)?;
    let user = doctree_db::user_by_id(db, user_id)
        .await?
        .ok_or_else(ApiError::unauthorized)?;
    Ok(Json(issue(&state, user, None, None).await?))
}

pub async fn sign_out(
    State(state): State<AppState>,
    Json(body): Json<Refresh>,
) -> ApiResult<StatusCode> {
    doctree_db::revoke_refresh_token(state.db()?, &hash_token(&body.refresh_token)).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
pub struct Me {
    user: UserView,
    /// False for accounts made by email link: they can set one without a current password.
    has_password: bool,
    workspaces: Vec<WorkspaceView>,
    /// "system", "light" or "dark".
    appearance: String,
}

pub async fn me(State(state): State<AppState>, AuthUser(id): AuthUser) -> ApiResult<Json<Me>> {
    let db = state.db()?;
    let user = doctree_db::user_by_id(db, id)
        .await?
        .ok_or_else(ApiError::unauthorized)?;
    let workspaces = doctree_db::workspaces_of(db, id)
        .await?
        .into_iter()
        .map(WorkspaceView::from)
        .collect();
    Ok(Json(Me {
        has_password: user.password_hash.is_some(),
        user: UserView {
            id: user.id,
            email: user.email,
            name: user.name,
        },
        workspaces,
        appearance: doctree_db::user_appearance(db, id).await?,
    }))
}

#[derive(Deserialize)]
pub struct Profile {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    appearance: Option<String>,
}

/// "system", "light" or "dark", checked.
pub fn appearance_of(value: &str) -> ApiResult<&'static str> {
    match value {
        "system" => Ok("system"),
        "light" => Ok("light"),
        "dark" => Ok("dark"),
        _ => Err(ApiError::bad_request(
            "bad_appearance",
            "Appearance is \"system\", \"light\" or \"dark\".",
        )),
    }
}

/// Change the name or the appearance.
pub async fn update_me(
    State(state): State<AppState>,
    AuthUser(id): AuthUser,
    Json(body): Json<Profile>,
) -> ApiResult<Json<UserView>> {
    let db = state.db()?;
    if let Some(name) = &body.name {
        let name: String = name.trim().chars().take(100).collect();
        if name.is_empty() {
            return Err(ApiError::bad_request("invalid_name", "Enter a name."));
        }
        doctree_db::rename_user(db, id, &name).await?;
    }
    if let Some(a) = &body.appearance {
        doctree_db::set_user_appearance(db, id, appearance_of(a)?).await?;
    }
    let user = doctree_db::user_by_id(db, id)
        .await?
        .ok_or_else(ApiError::unauthorized)?;
    Ok(Json(UserView {
        id: user.id,
        email: user.email,
        name: user.name,
    }))
}

#[derive(Deserialize)]
pub struct NewPassword {
    #[serde(default)]
    current_password: Option<String>,
    new_password: String,
}

/// Set or change the password. Every session ends; this one gets new tokens.
pub async fn change_password(
    State(state): State<AppState>,
    AuthUser(id): AuthUser,
    Json(body): Json<NewPassword>,
) -> ApiResult<Json<Session>> {
    let db = state.db()?;
    if body.new_password.chars().count() < MIN_PASSWORD {
        return Err(ApiError::bad_request(
            "weak_password",
            format!("Use at least {MIN_PASSWORD} characters."),
        ));
    }
    let user = doctree_db::user_by_id(db, id)
        .await?
        .ok_or_else(ApiError::unauthorized)?;
    if let Some(hash) = user.password_hash.clone() {
        if !state.limits.allow(
            &format!("login:{}", user.email),
            LOGIN_LIMIT.0,
            LOGIN_LIMIT.1,
        ) {
            return Err(too_many());
        }
        let current = body.current_password.unwrap_or_default();
        if !verify_password(current, Some(hash)).await {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "wrong_password",
                "The current password is wrong.",
            ));
        }
    }
    let hash = hash_password(body.new_password).await?;
    let mut tx = db.begin().await?;
    doctree_db::set_password(&mut tx, id, &hash).await?;
    tx.commit().await?;
    Ok(Json(issue(&state, user, None, None).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn access_tokens_round_trip_and_reject_other_keys() {
        let keys = Keys::random();
        let user = Uuid::new_v4();
        let token = access_token(&keys, user).unwrap();
        assert_eq!(verify_access(&keys, &token), Some(user));
        assert_eq!(verify_access(&Keys::random(), &token), None);
        assert_eq!(verify_access(&keys, "not a token"), None);
    }

    #[tokio::test]
    async fn passwords_verify() {
        let hash = hash_password("correct horse".into()).await.unwrap();
        assert!(verify_password("correct horse".into(), Some(hash.clone())).await);
        assert!(!verify_password("wrong".into(), Some(hash)).await);
        assert!(!verify_password("anything".into(), None).await);
        // The dummy hash parses, so unknown users cost a real verification.
        assert!(PasswordHash::new(&DUMMY_HASH).is_ok());
    }

    #[test]
    fn emails_are_normalized() {
        assert_eq!(
            normalize_email("  Ann@Example.COM ").unwrap(),
            "ann@example.com"
        );
        assert!(normalize_email("ann").is_err());
        assert!(normalize_email("@example.com").is_err());
    }
}
