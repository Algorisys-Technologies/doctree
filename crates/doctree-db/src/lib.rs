//! Postgres access for the Doctree server. Plain runtime queries (no compile-time
//! database needed); each function is one statement or one short transaction.

use sqlx::{FromRow, Postgres, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;

pub use sqlx::{self, PgPool};

/// The server's schema migrations (`crates/doctree-db/migrations`).
pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

/// Connect to Postgres and bring the schema up to date.
pub async fn connect_and_migrate(database_url: &str) -> Result<PgPool, sqlx::Error> {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(16)
        .connect(database_url)
        .await?;
    MIGRATOR.run(&pool).await?;
    Ok(pool)
}

/// True when the database answers a trivial query.
pub async fn sqlx_ping(pool: &PgPool) -> bool {
    sqlx::query("SELECT 1").execute(pool).await.is_ok()
}

// ---- users -------------------------------------------------------------

#[derive(Debug, Clone, FromRow)]
pub struct User {
    pub id: Uuid,
    pub email: String,
    pub name: String,
    pub password_hash: Option<String>,
}

pub async fn user_by_email(pool: &PgPool, email: &str) -> sqlx::Result<Option<User>> {
    sqlx::query_as(
        "SELECT id, email, name, password_hash FROM app_user WHERE lower(email) = lower($1)",
    )
    .bind(email)
    .fetch_optional(pool)
    .await
}

pub async fn user_by_id(pool: &PgPool, id: Uuid) -> sqlx::Result<Option<User>> {
    sqlx::query_as("SELECT id, email, name, password_hash FROM app_user WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await
}

/// Insert a user; `Ok(None)` when the email is taken. `verified` when the
/// caller has proof the person reads this address (they followed an emailed link).
pub async fn create_user(
    tx: &mut Transaction<'_, Postgres>,
    email: &str,
    name: &str,
    password_hash: Option<&str>,
    verified: bool,
) -> sqlx::Result<Option<User>> {
    sqlx::query_as(
        "INSERT INTO app_user (id, email, name, password_hash, email_verified_at)
         VALUES ($1, $2, $3, $4, CASE WHEN $5 THEN now() END)
         ON CONFLICT DO NOTHING
         RETURNING id, email, name, password_hash",
    )
    .bind(Uuid::new_v4())
    .bind(email)
    .bind(name)
    .bind(password_hash)
    .bind(verified)
    .fetch_optional(&mut **tx)
    .await
}

/// Record that the user proved they read their email.
///
/// The first time an address is proved by a magic link or an invitation
/// (`keep_password = false`), a password set before that is removed and every
/// session is ended: someone else may have registered the address with their
/// own password, waiting for the real owner to start using the account.
/// A confirmation link from the sign-up itself keeps the password.
pub async fn mark_email_verified(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    keep_password: bool,
) -> sqlx::Result<()> {
    let row: Option<(Option<OffsetDateTime>,)> =
        sqlx::query_as("SELECT email_verified_at FROM app_user WHERE id = $1 FOR UPDATE")
            .bind(user)
            .fetch_optional(&mut **tx)
            .await?;
    let Some((None,)) = row else { return Ok(()) };
    if !keep_password {
        sqlx::query("UPDATE app_user SET password_hash = NULL WHERE id = $1")
            .bind(user)
            .execute(&mut **tx)
            .await?;
        revoke_all_refresh_tokens(tx, user).await?;
    }
    sqlx::query("UPDATE app_user SET email_verified_at = now(), updated_at = now() WHERE id = $1")
        .bind(user)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub async fn rename_user(pool: &PgPool, user: Uuid, name: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE app_user SET name = $2, updated_at = now() WHERE id = $1")
        .bind(user)
        .bind(name)
        .execute(pool)
        .await?;
    Ok(())
}

/// Light, dark or system: a person's appearance.
pub async fn user_appearance(pool: &PgPool, user: Uuid) -> sqlx::Result<String> {
    let (a,): (String,) = sqlx::query_as("SELECT appearance FROM app_user WHERE id = $1")
        .bind(user)
        .fetch_one(pool)
        .await?;
    Ok(a)
}

pub async fn set_user_appearance(pool: &PgPool, user: Uuid, appearance: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE app_user SET appearance = $2, updated_at = now() WHERE id = $1")
        .bind(user)
        .bind(appearance)
        .execute(pool)
        .await?;
    Ok(())
}

/// Set a new password and end every session: whoever else held one is out.
pub async fn set_password(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    password_hash: &str,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE app_user SET password_hash = $2, updated_at = now() WHERE id = $1")
        .bind(user)
        .bind(password_hash)
        .execute(&mut **tx)
        .await?;
    revoke_all_refresh_tokens(tx, user).await
}

async fn revoke_all_refresh_tokens(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE refresh_token SET revoked_at = now() - make_interval(secs => $2)
         WHERE user_id = $1 AND (revoked_at IS NULL OR revoked_at > now() - make_interval(secs => $2))",
    )
    .bind(user)
    .bind(REFRESH_REUSE_GRACE_SECS * 2.0)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn user_by_email_tx(
    tx: &mut Transaction<'_, Postgres>,
    email: &str,
) -> sqlx::Result<Option<User>> {
    sqlx::query_as(
        "SELECT id, email, name, password_hash FROM app_user WHERE lower(email) = lower($1)",
    )
    .bind(email)
    .fetch_optional(&mut **tx)
    .await
}

// ---- email tokens -------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmailPurpose {
    VerifyEmail,
    MagicLink,
    Invite,
}

impl EmailPurpose {
    fn as_str(self) -> &'static str {
        match self {
            Self::VerifyEmail => "verify_email",
            Self::MagicLink => "magic_link",
            Self::Invite => "invite",
        }
    }
}

pub struct NewEmailToken<'a> {
    pub token_hash: &'a str,
    pub purpose: EmailPurpose,
    pub email: &'a str,
    pub workspace: Option<Uuid>,
    pub invited_by: Option<Uuid>,
    /// A page invitation shares this page (and what is under it) only.
    pub page: Option<Uuid>,
    pub can_write: bool,
    pub expires_at: OffsetDateTime,
}

pub async fn create_email_token(pool: &PgPool, t: NewEmailToken<'_>) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO email_token (token_hash, purpose, email, workspace_id, invited_by, page_id, can_write, expires_at)
         VALUES ($1, $2::email_token_purpose, $3, $4, $5, $6, $7, $8)",
    )
    .bind(t.token_hash)
    .bind(t.purpose.as_str())
    .bind(t.email)
    .bind(t.workspace)
    .bind(t.invited_by)
    .bind(t.page)
    .bind(t.can_write)
    .bind(t.expires_at)
    .execute(pool)
    .await?;
    Ok(())
}

#[derive(Debug, Clone, FromRow)]
pub struct UsedEmailToken {
    pub email: String,
    pub workspace_id: Option<Uuid>,
    pub page_id: Option<Uuid>,
    pub can_write: bool,
}

/// Use a live token of this purpose, once.
pub async fn consume_email_token(
    tx: &mut Transaction<'_, Postgres>,
    token_hash: &str,
    purpose: EmailPurpose,
) -> sqlx::Result<Option<UsedEmailToken>> {
    sqlx::query_as(
        "UPDATE email_token SET used_at = now()
         WHERE token_hash = $1 AND purpose = $2::email_token_purpose AND used_at IS NULL AND expires_at > now()
         RETURNING email, workspace_id, page_id, can_write",
    )
    .bind(token_hash)
    .bind(purpose.as_str())
    .fetch_optional(&mut **tx)
    .await
}

#[derive(Debug, Clone, FromRow, serde::Serialize)]
pub struct PendingInvite {
    pub email: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
}

/// Open invitations to a workspace, newest first, one per address.
pub async fn pending_invites(pool: &PgPool, workspace: Uuid) -> sqlx::Result<Vec<PendingInvite>> {
    sqlx::query_as(
        "SELECT DISTINCT ON (email) email, created_at, expires_at FROM email_token
         WHERE workspace_id = $1 AND purpose = 'invite' AND page_id IS NULL AND used_at IS NULL AND expires_at > now()
         ORDER BY email, created_at DESC",
    )
    .bind(workspace)
    .fetch_all(pool)
    .await
}

/// Cancel every open invitation to `email`.
pub async fn revoke_invites(pool: &PgPool, workspace: Uuid, email: &str) -> sqlx::Result<u64> {
    let done = sqlx::query(
        "UPDATE email_token SET used_at = now()
         WHERE workspace_id = $1 AND purpose = 'invite' AND page_id IS NULL AND lower(email) = lower($2) AND used_at IS NULL",
    )
    .bind(workspace)
    .bind(email)
    .execute(pool)
    .await?;
    Ok(done.rows_affected())
}

// ---- guests and page grants -----------------------------------------------

#[derive(Debug, Clone, FromRow, serde::Serialize)]
pub struct PageInvite {
    pub email: String,
    pub can_write: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
}

/// Open invitations to one page, one per address.
pub async fn page_invites(
    pool: &PgPool,
    workspace: Uuid,
    page: Uuid,
) -> sqlx::Result<Vec<PageInvite>> {
    sqlx::query_as(
        "SELECT DISTINCT ON (email) email, can_write, expires_at FROM email_token
         WHERE workspace_id = $1 AND page_id = $2 AND purpose = 'invite' AND used_at IS NULL AND expires_at > now()
         ORDER BY email, created_at DESC",
    )
    .bind(workspace)
    .bind(page)
    .fetch_all(pool)
    .await
}

pub async fn revoke_page_invites(
    pool: &PgPool,
    workspace: Uuid,
    page: Uuid,
    email: &str,
) -> sqlx::Result<u64> {
    let done = sqlx::query(
        "UPDATE email_token SET used_at = now()
         WHERE workspace_id = $1 AND page_id = $2 AND purpose = 'invite' AND lower(email) = lower($3) AND used_at IS NULL",
    )
    .bind(workspace)
    .bind(page)
    .bind(email)
    .execute(pool)
    .await?;
    Ok(done.rows_affected())
}

/// Make `user` a guest, unless they already belong to the workspace in any role.
pub async fn add_guest(
    tx: &mut Transaction<'_, Postgres>,
    workspace: Uuid,
    user: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO workspace_member (workspace_id, user_id, role) VALUES ($1, $2, 'guest')
         ON CONFLICT (workspace_id, user_id) DO NOTHING",
    )
    .bind(workspace)
    .bind(user)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Share a page with a user. Sharing again can add the right to edit, never take it away.
pub async fn grant_page(
    tx: &mut Transaction<'_, Postgres>,
    workspace: Uuid,
    page: Uuid,
    user: Uuid,
    can_write: bool,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO page_grant (workspace_id, page_id, user_id, can_write) VALUES ($1, $2, $3, $4)
         ON CONFLICT (workspace_id, page_id, user_id) DO UPDATE SET can_write = page_grant.can_write OR EXCLUDED.can_write",
    )
    .bind(workspace)
    .bind(page)
    .bind(user)
    .bind(can_write)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// A guest's grants: page id → can write.
pub async fn grants_of(
    pool: &PgPool,
    workspace: Uuid,
    user: Uuid,
) -> sqlx::Result<std::collections::HashMap<String, bool>> {
    let rows: Vec<(Uuid, bool)> = sqlx::query_as(
        "SELECT page_id, can_write FROM page_grant WHERE workspace_id = $1 AND user_id = $2",
    )
    .bind(workspace)
    .bind(user)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|(p, w)| (p.to_string(), w)).collect())
}

#[derive(Debug, Clone, FromRow, serde::Serialize)]
pub struct PageGuest {
    pub user_id: Uuid,
    pub email: String,
    pub name: String,
    pub can_write: bool,
}

/// Who a page is shared with directly.
pub async fn page_guests(
    pool: &PgPool,
    workspace: Uuid,
    page: Uuid,
) -> sqlx::Result<Vec<PageGuest>> {
    sqlx::query_as(
        "SELECT u.id AS user_id, u.email, u.name, g.can_write FROM page_grant g JOIN app_user u ON u.id = g.user_id
         WHERE g.workspace_id = $1 AND g.page_id = $2 ORDER BY u.email",
    )
    .bind(workspace)
    .bind(page)
    .fetch_all(pool)
    .await
}

pub async fn revoke_grant(
    pool: &PgPool,
    workspace: Uuid,
    page: Uuid,
    user: Uuid,
) -> sqlx::Result<u64> {
    let done = sqlx::query(
        "DELETE FROM page_grant WHERE workspace_id = $1 AND page_id = $2 AND user_id = $3",
    )
    .bind(workspace)
    .bind(page)
    .bind(user)
    .execute(pool)
    .await?;
    Ok(done.rows_affected())
}

// ---- refresh tokens -----------------------------------------------------

pub async fn store_refresh_token(
    pool: &PgPool,
    token_hash: &str,
    user_id: Uuid,
    expires_at: OffsetDateTime,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO refresh_token (token_hash, user_id, expires_at) VALUES ($1, $2, $3)")
        .bind(token_hash)
        .bind(user_id)
        .bind(expires_at)
        .execute(pool)
        .await?;
    Ok(())
}

/// How long a used refresh token still works. A client can lose the response
/// that carried its new token (the page reloads mid-request); without a grace
/// period it would then be signed out.
pub const REFRESH_REUSE_GRACE_SECS: f64 = 30.0;

/// Use a refresh token and return its user. A token works once, plus retries
/// within the grace period.
pub async fn consume_refresh_token(pool: &PgPool, token_hash: &str) -> sqlx::Result<Option<Uuid>> {
    let row: Option<(Uuid,)> = sqlx::query_as(
        "UPDATE refresh_token SET revoked_at = COALESCE(revoked_at, now())
         WHERE token_hash = $1 AND expires_at > now()
           AND (revoked_at IS NULL OR revoked_at > now() - make_interval(secs => $2))
         RETURNING user_id",
    )
    .bind(token_hash)
    .bind(REFRESH_REUSE_GRACE_SECS)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|r| r.0))
}

/// Sign out: the token stops working at once, with no grace period.
pub async fn revoke_refresh_token(pool: &PgPool, token_hash: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE refresh_token SET revoked_at = now() - make_interval(secs => $2) WHERE token_hash = $1")
        .bind(token_hash)
        .bind(REFRESH_REUSE_GRACE_SECS * 2.0)
        .execute(pool)
        .await?;
    Ok(())
}

// ---- workspaces ---------------------------------------------------------

#[derive(Debug, Clone, FromRow, serde::Serialize)]
pub struct WorkspaceRow {
    pub id: Uuid,
    pub name: String,
    pub icon: String,
    pub folder_oid: Uuid,
    pub role: String,
}

/// Create a workspace owned by `owner`, with its folder doc already holding `folder_state`.
pub async fn create_workspace(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    name: &str,
    owner: Uuid,
    folder_state: &[u8],
    folder_state_vector: &[u8],
) -> sqlx::Result<WorkspaceRow> {
    // The folder doc's id is the workspace id (the page tree's root id too).
    sqlx::query("INSERT INTO workspace (id, name, owner_id, folder_oid) VALUES ($1, $2, $3, $1)")
        .bind(id)
        .bind(name)
        .bind(owner)
        .execute(&mut **tx)
        .await?;
    sqlx::query(
        "INSERT INTO workspace_member (workspace_id, user_id, role) VALUES ($1, $2, 'owner')",
    )
    .bind(id)
    .bind(owner)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO collab (oid, workspace_id, kind, state, state_vector) VALUES ($1, $1, 'folder', $2, $3)",
    )
    .bind(id)
    .bind(folder_state)
    .bind(folder_state_vector)
    .execute(&mut **tx)
    .await?;
    Ok(WorkspaceRow {
        id,
        name: name.to_owned(),
        icon: String::new(),
        folder_oid: id,
        role: "owner".into(),
    })
}

pub async fn workspaces_of(pool: &PgPool, user: Uuid) -> sqlx::Result<Vec<WorkspaceRow>> {
    sqlx::query_as(
        "SELECT w.id, w.name, w.icon, w.folder_oid, m.role::text AS role
         FROM workspace w JOIN workspace_member m ON m.workspace_id = w.id
         WHERE m.user_id = $1 AND w.deleted_at IS NULL
         ORDER BY w.created_at",
    )
    .bind(user)
    .fetch_all(pool)
    .await
}

/// The user's role in a workspace, if a member.
pub async fn member_role(
    pool: &PgPool,
    workspace: Uuid,
    user: Uuid,
) -> sqlx::Result<Option<String>> {
    let row: Option<(String,)> = sqlx::query_as(
        "SELECT role::text FROM workspace_member m JOIN workspace w ON w.id = m.workspace_id
         WHERE m.workspace_id = $1 AND m.user_id = $2 AND w.deleted_at IS NULL",
    )
    .bind(workspace)
    .bind(user)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|r| r.0))
}

#[derive(Debug, Clone, FromRow, serde::Serialize)]
pub struct Member {
    pub user_id: Uuid,
    pub email: String,
    pub name: String,
    pub role: String,
    /// A bot of an API token: it cannot sign in.
    pub bot: bool,
}

pub async fn members(pool: &PgPool, workspace: Uuid) -> sqlx::Result<Vec<Member>> {
    sqlx::query_as(
        "SELECT u.id AS user_id, u.email, u.name, m.role::text AS role, u.bot
         FROM workspace_member m JOIN app_user u ON u.id = m.user_id
         WHERE m.workspace_id = $1 ORDER BY m.joined_at",
    )
    .bind(workspace)
    .fetch_all(pool)
    .await
}

/// Make a member an admin or a member again. Owners, guests and bots are left
/// alone. Returns the role before, when changed.
pub async fn set_member_role(
    pool: &PgPool,
    workspace: Uuid,
    user: Uuid,
    role: &str,
) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar(
        "UPDATE workspace_member m SET role = $3::member_role
         FROM workspace_member before, app_user u
         WHERE m.workspace_id = $1 AND m.user_id = $2
           AND before.workspace_id = m.workspace_id AND before.user_id = m.user_id
           AND u.id = m.user_id AND NOT u.bot
           AND m.role IN ('member', 'admin') AND $3 IN ('member', 'admin')
         RETURNING before.role::text",
    )
    .bind(workspace)
    .bind(user)
    .bind(role)
    .fetch_optional(pool)
    .await
}

/// Make `to` (a member or admin, not a bot) the workspace's owner; `from`,
/// its owner now, becomes an admin. False when `from` is not the owner or
/// `to` cannot own it.
pub async fn transfer_owner(
    pool: &PgPool,
    workspace: Uuid,
    from: Uuid,
    to: Uuid,
) -> sqlx::Result<bool> {
    let mut tx = pool.begin().await?;
    // One transfer at a time per workspace.
    sqlx::query("SELECT 1 FROM workspace WHERE id = $1 FOR UPDATE")
        .bind(workspace)
        .execute(&mut *tx)
        .await?;
    let ok: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM workspace_member WHERE workspace_id = $1 AND user_id = $2 AND role = 'owner')
            AND EXISTS (SELECT 1 FROM workspace_member m JOIN app_user u ON u.id = m.user_id
                        WHERE m.workspace_id = $1 AND m.user_id = $3 AND m.role IN ('member', 'admin') AND NOT u.bot)",
    )
    .bind(workspace)
    .bind(from)
    .bind(to)
    .fetch_one(&mut *tx)
    .await?;
    if !ok || from == to {
        return Ok(false);
    }
    sqlx::query(
        "UPDATE workspace_member SET role = CASE WHEN user_id = $2 THEN 'admin'::member_role ELSE 'owner'::member_role END
         WHERE workspace_id = $1 AND user_id IN ($2, $3)",
    )
    .bind(workspace)
    .bind(from)
    .bind(to)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE workspace SET owner_id = $2 WHERE id = $1")
        .bind(workspace)
        .bind(to)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(true)
}

/// Take someone out of a workspace, with what was theirs in it: groups,
/// restricted pages' entries, page grants, personal API tokens, reminders
/// and inbox entries. Their private pages stay, for if they come back.
/// Returns their role, or None when they were not in it (or are its owner,
/// or a bot: bots go with their token).
pub async fn remove_member(
    tx: &mut Transaction<'_, Postgres>,
    workspace: Uuid,
    user: Uuid,
) -> sqlx::Result<Option<String>> {
    let role: Option<String> = sqlx::query_scalar(
        "DELETE FROM workspace_member m USING app_user u
         WHERE m.workspace_id = $1 AND m.user_id = $2 AND u.id = m.user_id
           AND m.role <> 'owner' AND NOT u.bot
         RETURNING m.role::text",
    )
    .bind(workspace)
    .bind(user)
    .fetch_optional(&mut **tx)
    .await?;
    if role.is_none() {
        return Ok(None);
    }
    for sql in [
        "DELETE FROM group_member WHERE user_id = $2
           AND group_id IN (SELECT id FROM user_group WHERE workspace_id = $1)",
        "DELETE FROM scope_access WHERE user_id = $2
           AND scope_id IN (SELECT page_id FROM page_scope WHERE workspace_id = $1)",
        "DELETE FROM page_grant WHERE workspace_id = $1 AND user_id = $2",
        "DELETE FROM api_token WHERE workspace_id = $1 AND user_id = $2 AND kind = 'personal'",
        "DELETE FROM reminder WHERE workspace_id = $1 AND user_id = $2",
        "DELETE FROM notification WHERE workspace_id = $1 AND user_id = $2",
    ] {
        sqlx::query(sql)
            .bind(workspace)
            .bind(user)
            .execute(&mut **tx)
            .await?;
    }
    Ok(role)
}

/// Add (or change the role of) a member. `role` is "member" or "guest".
/// Owners and admins keep their role.
pub async fn upsert_member<'e, E: sqlx::PgExecutor<'e>>(
    db: E,
    workspace: Uuid,
    user: Uuid,
    role: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO workspace_member (workspace_id, user_id, role) VALUES ($1, $2, $3::member_role)
         ON CONFLICT (workspace_id, user_id) DO UPDATE SET role = EXCLUDED.role
         WHERE workspace_member.role NOT IN ('owner', 'admin')",
    )
    .bind(workspace)
    .bind(user)
    .bind(role)
    .execute(db)
    .await?;
    Ok(())
}

// ---- groups ------------------------------------------------------------------

/// A group of a workspace's members.
#[derive(Debug, Clone, FromRow)]
pub struct Group {
    pub id: Uuid,
    pub name: String,
    pub members: Vec<Uuid>,
}

/// A workspace's groups, by name.
pub async fn groups(pool: &PgPool, workspace: Uuid) -> sqlx::Result<Vec<Group>> {
    sqlx::query_as(
        "SELECT g.id, g.name,
                COALESCE(array_agg(m.user_id ORDER BY m.added_at) FILTER (WHERE m.user_id IS NOT NULL), '{}') AS members
         FROM user_group g LEFT JOIN group_member m ON m.group_id = g.id
         WHERE g.workspace_id = $1
         GROUP BY g.id ORDER BY lower(g.name)",
    )
    .bind(workspace)
    .fetch_all(pool)
    .await
}

/// Make a group. `None`: the workspace has one with that name already.
pub async fn create_group(
    pool: &PgPool,
    workspace: Uuid,
    id: Uuid,
    name: &str,
    by: Uuid,
) -> sqlx::Result<Option<Uuid>> {
    sqlx::query_scalar(
        "INSERT INTO user_group (id, workspace_id, name, created_by) VALUES ($1, $2, $3, $4)
         ON CONFLICT DO NOTHING RETURNING id",
    )
    .bind(id)
    .bind(workspace)
    .bind(name)
    .bind(by)
    .fetch_optional(pool)
    .await
}

/// Rename a group. Err(unique violation) when the name is taken; false: no such group.
pub async fn rename_group(
    pool: &PgPool,
    workspace: Uuid,
    group: Uuid,
    name: &str,
) -> sqlx::Result<bool> {
    let done = sqlx::query("UPDATE user_group SET name = $3 WHERE id = $2 AND workspace_id = $1")
        .bind(workspace)
        .bind(group)
        .bind(name)
        .execute(pool)
        .await?;
    Ok(done.rows_affected() > 0)
}

/// Delete a group; its name when there was one.
pub async fn delete_group(
    pool: &PgPool,
    workspace: Uuid,
    group: Uuid,
) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("DELETE FROM user_group WHERE id = $2 AND workspace_id = $1 RETURNING name")
        .bind(workspace)
        .bind(group)
        .fetch_optional(pool)
        .await
}

/// Add a member (not a guest) of the workspace to one of its groups. Returns
/// false when the group or the member is not there.
pub async fn add_group_member(
    pool: &PgPool,
    workspace: Uuid,
    group: Uuid,
    user: Uuid,
) -> sqlx::Result<bool> {
    let done = sqlx::query(
        "INSERT INTO group_member (group_id, user_id)
         SELECT g.id, m.user_id FROM user_group g
         JOIN workspace_member m ON m.workspace_id = g.workspace_id AND m.user_id = $3 AND m.role <> 'guest'
         WHERE g.id = $2 AND g.workspace_id = $1
         ON CONFLICT DO NOTHING",
    )
    .bind(workspace)
    .bind(group)
    .bind(user)
    .execute(pool)
    .await?;
    if done.rows_affected() > 0 {
        return Ok(true);
    }
    // Already in it.
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM group_member gm JOIN user_group g ON g.id = gm.group_id
                        WHERE g.workspace_id = $1 AND gm.group_id = $2 AND gm.user_id = $3)",
    )
    .bind(workspace)
    .bind(group)
    .bind(user)
    .fetch_one(pool)
    .await
}

/// Take someone out of a group. False when they were not in it.
pub async fn remove_group_member(
    pool: &PgPool,
    workspace: Uuid,
    group: Uuid,
    user: Uuid,
) -> sqlx::Result<bool> {
    let done = sqlx::query(
        "DELETE FROM group_member gm USING user_group g
         WHERE g.id = gm.group_id AND g.workspace_id = $1 AND gm.group_id = $2 AND gm.user_id = $3",
    )
    .bind(workspace)
    .bind(group)
    .bind(user)
    .execute(pool)
    .await?;
    Ok(done.rows_affected() > 0)
}

// ---- restricted pages ----------------------------------------------------------

/// A restricted page: the root of a subtree kept in a folder doc of its own.
#[derive(Debug, Clone, FromRow, serde::Serialize)]
pub struct Scope {
    pub page_id: Uuid,
    pub folder_oid: Uuid,
    /// The folder doc it was taken from: the workspace's, or another restricted page's.
    pub parent_folder: Uuid,
    /// The page it shows under; None at the top of `parent_folder`.
    pub parent_id: Option<Uuid>,
    pub position: f64,
}

/// Someone (or a group) on a restricted page's list.
#[derive(Debug, Clone, FromRow, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct AccessEntry {
    pub user_id: Option<Uuid>,
    pub group_id: Option<Uuid>,
    /// view, comment or edit.
    pub level: String,
}

/// What `user` may do with docs of `scope` (None: outside any): view,
/// comment, edit, or None (nothing). Private docs and guests are checked apart.
pub async fn scope_level(
    pool: &PgPool,
    scope: Option<Uuid>,
    user: Uuid,
) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT scope_level($1, $2)::text")
        .bind(scope)
        .bind(user)
        .fetch_one(pool)
        .await
}

/// Each restricted page of a workspace `user` may open, with what they may do.
pub async fn readable_scopes(
    pool: &PgPool,
    workspace: Uuid,
    user: Uuid,
) -> sqlx::Result<Vec<(Scope, String)>> {
    #[derive(FromRow)]
    struct Row {
        #[sqlx(flatten)]
        scope: Scope,
        level: String,
    }
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT page_id, folder_oid, parent_folder, parent_id, position, level FROM (
             SELECT ps.*, scope_level(ps.page_id, $2)::text AS level FROM page_scope ps
             WHERE ps.workspace_id = $1) s
         WHERE level IS NOT NULL ORDER BY position, page_id",
    )
    .bind(workspace)
    .bind(user)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|r| (r.scope, r.level)).collect())
}

/// A restricted page of a workspace.
pub async fn scope(pool: &PgPool, workspace: Uuid, page: Uuid) -> sqlx::Result<Option<Scope>> {
    sqlx::query_as(
        "SELECT page_id, folder_oid, parent_folder, parent_id, position FROM page_scope
         WHERE workspace_id = $1 AND page_id = $2",
    )
    .bind(workspace)
    .bind(page)
    .fetch_optional(pool)
    .await
}

/// Whether a restricted page also needs its readers to open the restricted
/// page above it.
pub async fn scope_inherits(pool: &PgPool, page: Uuid) -> sqlx::Result<bool> {
    Ok(
        sqlx::query_scalar::<_, bool>("SELECT inherit FROM page_scope WHERE page_id = $1")
            .bind(page)
            .fetch_optional(pool)
            .await?
            .unwrap_or(false),
    )
}

/// Set whether a restricted page also needs the restricted page above it.
pub async fn set_scope_inherit(
    tx: &mut Transaction<'_, Postgres>,
    page: Uuid,
    inherit: bool,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE page_scope SET inherit = $2 WHERE page_id = $1")
        .bind(page)
        .bind(inherit)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// The restricted page whose folder doc this is.
pub async fn scope_of_folder(pool: &PgPool, folder: Uuid) -> sqlx::Result<Option<Scope>> {
    sqlx::query_as(
        "SELECT page_id, folder_oid, parent_folder, parent_id, position FROM page_scope WHERE folder_oid = $1",
    )
    .bind(folder)
    .fetch_optional(pool)
    .await
}

/// Every restricted page of a workspace.
pub async fn workspace_scopes(pool: &PgPool, workspace: Uuid) -> sqlx::Result<Vec<Scope>> {
    sqlx::query_as(
        "SELECT page_id, folder_oid, parent_folder, parent_id, position FROM page_scope
         WHERE workspace_id = $1 ORDER BY position, page_id",
    )
    .bind(workspace)
    .fetch_all(pool)
    .await
}

/// Restrict a page: its scope row, its (empty) folder doc in the scope, and its list.
pub async fn create_scope(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    workspace: Uuid,
    scope: &Scope,
    access: &[AccessEntry],
    by: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO page_scope (page_id, workspace_id, folder_oid, parent_folder, parent_id, position, created_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(scope.page_id)
    .bind(workspace)
    .bind(scope.folder_oid)
    .bind(scope.parent_folder)
    .bind(scope.parent_id)
    .bind(scope.position)
    .bind(by)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO collab (oid, workspace_id, kind, state, state_vector, scope_id)
         VALUES ($1, $2, 'folder', '', '', $3)",
    )
    .bind(scope.folder_oid)
    .bind(workspace)
    .bind(scope.page_id)
    .execute(&mut **tx)
    .await?;
    set_scope_access(tx, scope.page_id, access).await
}

/// A restricted page's list.
pub async fn scope_access(pool: &PgPool, scope: Uuid) -> sqlx::Result<Vec<AccessEntry>> {
    sqlx::query_as(
        "SELECT user_id, group_id, level::text AS level FROM scope_access WHERE scope_id = $1
         ORDER BY group_id IS NULL, level DESC",
    )
    .bind(scope)
    .fetch_all(pool)
    .await
}

/// Replace a restricted page's list.
pub async fn set_scope_access(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: Uuid,
    access: &[AccessEntry],
) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM scope_access WHERE scope_id = $1")
        .bind(scope)
        .execute(&mut **tx)
        .await?;
    let users: Vec<Option<Uuid>> = access.iter().map(|a| a.user_id).collect();
    let groups: Vec<Option<Uuid>> = access.iter().map(|a| a.group_id).collect();
    let levels: Vec<&str> = access.iter().map(|a| a.level.as_str()).collect();
    sqlx::query(
        "INSERT INTO scope_access (scope_id, user_id, group_id, level)
         SELECT $1, u, g, l::access_level FROM unnest($2::uuid[], $3::uuid[], $4::text[]) AS t(u, g, l)
         ON CONFLICT DO NOTHING",
    )
    .bind(scope)
    .bind(&users)
    .bind(&groups)
    .bind(&levels)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Where a restricted page shows: under which page, in what order.
pub async fn move_scope(
    pool: &PgPool,
    workspace: Uuid,
    page: Uuid,
    parent_id: Option<Uuid>,
    position: f64,
) -> sqlx::Result<bool> {
    let done = sqlx::query(
        "UPDATE page_scope SET parent_id = $3, position = $4 WHERE workspace_id = $1 AND page_id = $2",
    )
    .bind(workspace)
    .bind(page)
    .bind(parent_id)
    .bind(position)
    .execute(pool)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// Unrestrict a page whose subtree was moved back to the folder doc
/// `outer_folder` (in scope `outer`, None for the workspace's): docs still in
/// the scope go there too, its folder doc is deleted, and the scope with its list.
pub async fn delete_scope(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    workspace: Uuid,
    page: Uuid,
    outer_folder: Uuid,
    outer: Option<Uuid>,
) -> sqlx::Result<Vec<Uuid>> {
    let folder: Option<Uuid> = sqlx::query_scalar(
        "SELECT folder_oid FROM page_scope WHERE workspace_id = $1 AND page_id = $2",
    )
    .bind(workspace)
    .bind(page)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(folder) = folder else {
        return Ok(Vec::new());
    };
    sqlx::query(
        "UPDATE collab SET deleted_at = now(), state = '', state_vector = '', scope_id = NULL WHERE oid = $1",
    )
    .bind(folder)
    .execute(&mut **tx)
    .await?;
    sqlx::query("DELETE FROM collab_update WHERE oid = $1")
        .bind(folder)
        .execute(&mut **tx)
        .await?;
    let moved: Vec<Uuid> =
        sqlx::query_scalar("UPDATE collab SET scope_id = $2 WHERE scope_id = $1 RETURNING oid")
            .bind(page)
            .bind(outer)
            .fetch_all(&mut **tx)
            .await?;
    // Restricted pages that showed inside it now show in the folder it went back to.
    sqlx::query("UPDATE page_scope SET parent_folder = $2 WHERE parent_folder = $1")
        .bind(folder)
        .bind(outer_folder)
        .execute(&mut **tx)
        .await?;
    sqlx::query("DELETE FROM page_scope WHERE page_id = $1")
        .bind(page)
        .execute(&mut **tx)
        .await?;
    Ok(moved)
}

/// Docs that `by` moved to a place: a restricted page's subtree (`scope`), or
/// the workspace's tree (None). Docs not there yet are made there; existing
/// ones change only where `by` may edit them now (private ones of `by` become
/// the workspace's). Returns the ids changed.
pub async fn set_scope(
    pool: &PgPool,
    workspace: Uuid,
    docs: &[(Uuid, &str)],
    scope: Option<Uuid>,
    by: Uuid,
) -> sqlx::Result<Vec<Uuid>> {
    if docs.is_empty() {
        return Ok(Vec::new());
    }
    let oids: Vec<Uuid> = docs.iter().map(|(o, _)| *o).collect();
    let kinds: Vec<&str> = docs.iter().map(|(_, k)| *k).collect();
    if scope.is_some() {
        sqlx::query(
            "INSERT INTO collab (oid, workspace_id, kind, state, state_vector, scope_id)
             SELECT oid, $1, kind::collab_kind, '', '', $4
             FROM unnest($2::uuid[], $3::text[]) AS t(oid, kind)
             ON CONFLICT (oid) DO NOTHING",
        )
        .bind(workspace)
        .bind(&oids)
        .bind(&kinds)
        .bind(scope)
        .execute(pool)
        .await?;
    }
    sqlx::query_scalar(
        "UPDATE collab SET scope_id = $3, owner_id = NULL
         WHERE workspace_id = $1 AND oid = ANY($2) AND kind <> 'folder' AND deleted_at IS NULL
           AND (owner_id = $4 OR (owner_id IS NULL AND scope_level(scope_id, $4) = 'edit'))
           AND (scope_id IS DISTINCT FROM $3 OR owner_id IS NOT NULL)
         RETURNING oid",
    )
    .bind(workspace)
    .bind(&oids)
    .bind(scope)
    .bind(by)
    .fetch_all(pool)
    .await
}

// ---- collaborative docs -------------------------------------------------

#[derive(Debug, Clone, FromRow)]
pub struct CollabHead {
    pub workspace_id: Uuid,
    pub kind: String,
    /// Set for private docs: only this user may open them.
    pub owner_id: Option<Uuid>,
    /// Set for docs of a restricted page: only people on its list (and admins) may open them.
    pub scope_id: Option<Uuid>,
    pub state: Vec<u8>,
    pub compacted_seq: i64,
}

pub async fn collab_head(pool: &PgPool, oid: Uuid) -> sqlx::Result<Option<CollabHead>> {
    sqlx::query_as(
        "SELECT workspace_id, kind::text AS kind, owner_id, scope_id, state, compacted_seq FROM collab WHERE oid = $1 AND deleted_at IS NULL",
    )
    .bind(oid)
    .fetch_optional(pool)
    .await
}

/// A doc's head without its state, and a version that changes whenever its
/// content may have: (compacted seq, pending updates, last pending seq).
/// `seq`s can commit out of order, so the count is part of it.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct CollabVersion {
    pub workspace_id: Uuid,
    pub kind: String,
    pub owner_id: Option<Uuid>,
    pub scope_id: Option<Uuid>,
    pub compacted_seq: i64,
    pub pending: i64,
    pub last_seq: i64,
}

pub async fn collab_version(pool: &PgPool, oid: Uuid) -> sqlx::Result<Option<CollabVersion>> {
    sqlx::query_as(
        "SELECT c.workspace_id, c.kind::text AS kind, c.owner_id, c.scope_id, c.compacted_seq,
                count(u.seq) AS pending, COALESCE(max(u.seq), 0) AS last_seq
         FROM collab c LEFT JOIN collab_update u ON u.oid = c.oid
         WHERE c.oid = $1 AND c.deleted_at IS NULL
         GROUP BY c.oid",
    )
    .bind(oid)
    .fetch_optional(pool)
    .await
}

/// The workspace and kind of each of these docs that exists (deleted ones too).
pub async fn collab_kinds(
    pool: &PgPool,
    oids: &[Uuid],
) -> sqlx::Result<std::collections::HashMap<Uuid, (Uuid, String)>> {
    if oids.is_empty() {
        return Ok(Default::default());
    }
    let rows: Vec<(Uuid, Uuid, String)> =
        sqlx::query_as("SELECT oid, workspace_id, kind::text FROM collab WHERE oid = ANY($1)")
            .bind(oids)
            .fetch_all(pool)
            .await?;
    Ok(rows.into_iter().map(|(o, w, k)| (o, (w, k))).collect())
}

/// Make sure a doc row exists (empty state). Returns the workspace it belongs to.
///
/// Reads first: opening a doc that exists must not write (an upsert would lock
/// the row, and wait for a compaction holding it).
pub async fn ensure_collab(
    pool: &PgPool,
    oid: Uuid,
    workspace: Uuid,
    kind: &str,
) -> sqlx::Result<Uuid> {
    let found: Option<Uuid> = sqlx::query_scalar("SELECT workspace_id FROM collab WHERE oid = $1")
        .bind(oid)
        .fetch_optional(pool)
        .await?;
    if let Some(ws) = found {
        return Ok(ws);
    }
    let inserted: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO collab (oid, workspace_id, kind, state, state_vector) VALUES ($1, $2, $3::collab_kind, '', '')
         ON CONFLICT (oid) DO NOTHING
         RETURNING workspace_id",
    )
    .bind(oid)
    .bind(workspace)
    .bind(kind)
    .fetch_optional(pool)
    .await?;
    match inserted {
        Some(ws) => Ok(ws),
        // Someone else created it in between.
        None => {
            sqlx::query_scalar("SELECT workspace_id FROM collab WHERE oid = $1")
                .bind(oid)
                .fetch_one(pool)
                .await
        }
    }
}

/// Updates appended after the compacted state, oldest first.
///
/// Read these *before* `collab_head`. If a compaction commits in between, the
/// reader gets old updates plus a state that already holds them, and Yjs
/// ignores the duplicates. The other order could miss the merged updates.
pub async fn pending_updates(pool: &PgPool, oid: Uuid) -> sqlx::Result<Vec<(i64, Vec<u8>)>> {
    sqlx::query_as("SELECT seq, update FROM collab_update WHERE oid = $1 ORDER BY seq")
        .bind(oid)
        .fetch_all(pool)
        .await
}

/// Several docs of a workspace at once, as (oid, state, pending updates), for
/// those `user` may read (not deleted, not someone else's private doc).
/// Updates are read first, for the reason given at `pending_updates`.
pub async fn docs_for_reading(
    pool: &PgPool,
    workspace: Uuid,
    user: Uuid,
    oids: &[Uuid],
) -> sqlx::Result<Vec<(Uuid, Vec<u8>, Vec<Vec<u8>>)>> {
    let updates: Vec<(Uuid, Vec<u8>)> = sqlx::query_as(
        "SELECT oid, update FROM collab_update WHERE oid = ANY($1) ORDER BY oid, seq",
    )
    .bind(oids)
    .fetch_all(pool)
    .await?;
    let heads: Vec<(Uuid, Vec<u8>)> = sqlx::query_as(
        "SELECT oid, state FROM collab
         WHERE oid = ANY($3) AND workspace_id = $1 AND deleted_at IS NULL
           AND (owner_id IS NULL OR owner_id = $2) AND scope_level(scope_id, $2) IS NOT NULL",
    )
    .bind(workspace)
    .bind(user)
    .bind(oids)
    .fetch_all(pool)
    .await?;
    let mut by_oid: std::collections::HashMap<Uuid, Vec<Vec<u8>>> =
        std::collections::HashMap::new();
    for (oid, u) in updates {
        by_oid.entry(oid).or_default().push(u);
    }
    Ok(heads
        .into_iter()
        .map(|(oid, state)| {
            let u = by_oid.remove(&oid).unwrap_or_default();
            (oid, state, u)
        })
        .collect())
}

/// A doc read for syncing: its head and its pending updates (with their `seq`).
pub struct SyncDoc {
    pub head: CollabHead,
    pub updates: Vec<(i64, Vec<u8>)>,
}

/// Create docs that do not exist yet, in one statement. `docs` are (oid,
/// kind name). Ids taken already (even by a deleted doc) are left as they are.
pub async fn create_collabs(
    pool: &PgPool,
    workspace: Uuid,
    docs: &[(Uuid, &str)],
) -> sqlx::Result<()> {
    let oids: Vec<Uuid> = docs.iter().map(|(o, _)| *o).collect();
    let kinds: Vec<&str> = docs.iter().map(|(_, k)| *k).collect();
    sqlx::query(
        "INSERT INTO collab (oid, workspace_id, kind, state, state_vector)
         SELECT o, $2, k::collab_kind, '', '' FROM unnest($1::uuid[], $3::text[]) AS t(o, k)
         ON CONFLICT (oid) DO NOTHING",
    )
    .bind(&oids)
    .bind(workspace)
    .bind(&kinds)
    .execute(pool)
    .await?;
    Ok(())
}

/// Several existing docs at once, for syncing them. Docs that do not exist or
/// are deleted are left out. Updates are read first, as for `pending_updates`.
pub async fn docs_for_sync(
    pool: &PgPool,
    oids: &[Uuid],
) -> sqlx::Result<std::collections::HashMap<Uuid, SyncDoc>> {
    let updates: Vec<(Uuid, i64, Vec<u8>)> = sqlx::query_as(
        "SELECT oid, seq, update FROM collab_update WHERE oid = ANY($1) ORDER BY oid, seq",
    )
    .bind(oids)
    .fetch_all(pool)
    .await?;
    #[derive(sqlx::FromRow)]
    struct HeadRow {
        oid: Uuid,
        workspace_id: Uuid,
        kind: String,
        owner_id: Option<Uuid>,
        scope_id: Option<Uuid>,
        state: Vec<u8>,
        compacted_seq: i64,
    }
    let heads: Vec<HeadRow> = sqlx::query_as(
        "SELECT oid, workspace_id, kind::text AS kind, owner_id, scope_id, state, compacted_seq FROM collab
         WHERE oid = ANY($1) AND deleted_at IS NULL",
    )
    .bind(oids)
    .fetch_all(pool)
    .await?;
    let mut docs: std::collections::HashMap<Uuid, SyncDoc> = heads
        .into_iter()
        .map(|h| {
            let head = CollabHead {
                workspace_id: h.workspace_id,
                kind: h.kind,
                owner_id: h.owner_id,
                scope_id: h.scope_id,
                state: h.state,
                compacted_seq: h.compacted_seq,
            };
            (
                h.oid,
                SyncDoc {
                    head,
                    updates: Vec::new(),
                },
            )
        })
        .collect();
    for (oid, seq, u) in updates {
        if let Some(d) = docs.get_mut(&oid) {
            d.updates.push((seq, u));
        }
    }
    Ok(docs)
}

/// Append one update; returns its workspace-wide sequence number.
pub async fn append_update(
    pool: &PgPool,
    workspace: Uuid,
    oid: Uuid,
    update: &[u8],
    author: Uuid,
) -> sqlx::Result<i64> {
    let row: (i64,) = sqlx::query_as(
        "INSERT INTO collab_update (workspace_id, oid, update, author_id) VALUES ($1, $2, $3, $4) RETURNING seq",
    )
    .bind(workspace)
    .bind(oid)
    .bind(update)
    .bind(author)
    .fetch_one(pool)
    .await?;
    Ok(row.0)
}

/// Append several updates in one transaction (one commit, so one flush to
/// disk instead of one each), in order. Returns their seqs, in the same order.
pub async fn append_updates(
    pool: &PgPool,
    workspace: Uuid,
    author: Uuid,
    updates: &[(Uuid, &[u8])],
) -> sqlx::Result<Vec<i64>> {
    let mut tx = pool.begin().await?;
    let mut seqs = Vec::with_capacity(updates.len());
    for (oid, update) in updates {
        let row: (i64,) = sqlx::query_as(
            "INSERT INTO collab_update (workspace_id, oid, update, author_id) VALUES ($1, $2, $3, $4) RETURNING seq",
        )
        .bind(workspace)
        .bind(oid)
        .bind(update)
        .bind(author)
        .fetch_one(&mut *tx)
        .await?;
        seqs.push(row.0);
    }
    tx.commit().await?;
    Ok(seqs)
}

/// Make docs private to `owner`, or (None) the workspace's again. Only docs
/// that are the workspace's or already `by`'s change. Returns the ids changed.
pub async fn set_owner(
    pool: &PgPool,
    workspace: Uuid,
    oids: &[Uuid],
    owner: Option<Uuid>,
    by: Uuid,
) -> sqlx::Result<Vec<Uuid>> {
    let rows: Vec<(Uuid,)> = sqlx::query_as(
        "UPDATE collab SET owner_id = $3, scope_id = CASE WHEN $3 IS NULL THEN scope_id END
         WHERE workspace_id = $1 AND oid = ANY($2) AND kind <> 'folder'
           AND (owner_id IS NULL OR owner_id = $4) AND owner_id IS DISTINCT FROM $3
           AND (owner_id IS NOT NULL OR scope_level(scope_id, $4) = 'edit')
         RETURNING oid",
    )
    .bind(workspace)
    .bind(oids)
    .bind(owner)
    .bind(by)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|(o,)| o).collect())
}

/// The new rows of a private database are its owner's too: their docs (the
/// row, and its body) are made the owner's, created first when they do not
/// exist yet. Docs that are someone else's are left alone. Returns the
/// existing docs whose owner changed.
pub async fn own_rows(
    pool: &PgPool,
    workspace: Uuid,
    rows: &[Uuid],
    owner: Uuid,
) -> sqlx::Result<Vec<Uuid>> {
    let bodies: Vec<Uuid> = rows.iter().map(|r| Uuid::new_v5(r, b"body")).collect();
    sqlx::query(
        "INSERT INTO collab (oid, workspace_id, kind, state, state_vector, owner_id)
         SELECT oid, $1, kind::collab_kind, '', '', $4
         FROM unnest($2::uuid[], $3::text[]) AS t(oid, kind)
         ON CONFLICT (oid) DO NOTHING",
    )
    .bind(workspace)
    .bind([rows, &bodies[..]].concat())
    .bind(
        std::iter::repeat_n("row", rows.len())
            .chain(std::iter::repeat_n("document", bodies.len()))
            .collect::<Vec<_>>(),
    )
    .bind(owner)
    .execute(pool)
    .await?;
    set_owner(
        pool,
        workspace,
        &[rows, &bodies[..]].concat(),
        Some(owner),
        owner,
    )
    .await
}

/// Synced blocks shown on `page` take it as their home when they have none
/// and are new: no doc yet, or a block doc made in the last 10 minutes (an
/// older block without a home was made before homes were kept, and may be
/// shown on other pages). With `claim_old`, any block without a home is
/// taken. When the page is private, its new blocks become its owner's: those
/// not made yet are made now, owned. Returns existing docs whose owner changed.
pub async fn home_synced_blocks(
    pool: &PgPool,
    workspace: Uuid,
    page: Uuid,
    blocks: &[Uuid],
    claim_old: bool,
) -> sqlx::Result<Vec<Uuid>> {
    if blocks.is_empty() {
        return Ok(Vec::new());
    }
    let homed: Vec<(Uuid,)> = sqlx::query_as(
        "INSERT INTO synced_home (block_id, page_id, workspace_id)
         SELECT b, $2, $1 FROM unnest($3::uuid[]) AS b
         WHERE b <> $2 AND NOT EXISTS (
             SELECT 1 FROM collab c WHERE c.oid = b
               AND (c.workspace_id <> $1 OR c.kind <> 'block'
                    OR (NOT $4 AND c.created_at < now() - interval '10 minutes')))
         ON CONFLICT (block_id) DO NOTHING
         RETURNING block_id",
    )
    .bind(workspace)
    .bind(page)
    .bind(blocks)
    .bind(claim_old)
    .fetch_all(pool)
    .await?;
    let homed: Vec<Uuid> = homed.into_iter().map(|(b,)| b).collect();
    let place: Option<(Option<Uuid>, Option<Uuid>)> = sqlx::query_as(
        "SELECT owner_id, scope_id FROM collab WHERE oid = $1 AND workspace_id = $2",
    )
    .bind(page)
    .bind(workspace)
    .fetch_optional(pool)
    .await?;
    // On a restricted page: restricted with it.
    if let Some((None, Some(scope))) = place {
        sqlx::query(
            "INSERT INTO collab (oid, workspace_id, kind, state, state_vector, scope_id)
             SELECT b, $1, 'block', '', '', $3 FROM unnest($2::uuid[]) AS b
             ON CONFLICT (oid) DO NOTHING",
        )
        .bind(workspace)
        .bind(&homed)
        .bind(scope)
        .execute(pool)
        .await?;
        return sqlx::query_scalar(
            "UPDATE collab SET scope_id = $3
             WHERE workspace_id = $1 AND oid = ANY($2) AND kind = 'block' AND owner_id IS NULL
               AND scope_id IS DISTINCT FROM $3
             RETURNING oid",
        )
        .bind(workspace)
        .bind(&homed)
        .bind(scope)
        .fetch_all(pool)
        .await;
    }
    let Some((Some(owner), _)) = place else {
        return Ok(Vec::new());
    };
    sqlx::query(
        "INSERT INTO collab (oid, workspace_id, kind, state, state_vector, owner_id)
         SELECT b, $1, 'block', '', '', $3 FROM unnest($2::uuid[]) AS b
         ON CONFLICT (oid) DO NOTHING",
    )
    .bind(workspace)
    .bind(&homed)
    .bind(owner)
    .execute(pool)
    .await?;
    set_owner(pool, workspace, &homed, Some(owner), owner).await
}

/// The synced blocks whose home is one of these pages.
pub async fn synced_blocks_of(
    pool: &PgPool,
    workspace: Uuid,
    pages: &[Uuid],
) -> sqlx::Result<Vec<Uuid>> {
    let rows: Vec<(Uuid,)> = sqlx::query_as(
        "SELECT block_id FROM synced_home WHERE workspace_id = $1 AND page_id = ANY($2)",
    )
    .bind(workspace)
    .bind(pages)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|(b,)| b).collect())
}

/// Make a member's private folder theirs (it is a folder, so `set_owner` skips it).
pub async fn own_folder(pool: &PgPool, oid: Uuid, owner: Uuid) -> sqlx::Result<()> {
    sqlx::query("UPDATE collab SET owner_id = $2 WHERE oid = $1 AND owner_id IS NULL")
        .bind(oid)
        .bind(owner)
        .execute(pool)
        .await?;
    Ok(())
}

/// Delete docs for good (a page deleted from the trash). The row stays as a
/// tombstone with its content wiped, so a device that still has a copy cannot
/// bring the doc back by attaching it. The folder doc is never deleted here.
pub async fn delete_collabs(
    pool: &PgPool,
    workspace: Uuid,
    oids: &[Uuid],
    by: Uuid,
) -> sqlx::Result<u64> {
    let mut tx = pool.begin().await?;
    // Someone else's private docs are not ours to delete.
    let deleted: Vec<(Uuid,)> = sqlx::query_as(
        "UPDATE collab SET deleted_at = now(), state = '', state_vector = '', updated_at = now()
         WHERE workspace_id = $1 AND oid = ANY($2) AND kind <> 'folder' AND deleted_at IS NULL
           AND (owner_id IS NULL OR owner_id = $3) AND scope_level(scope_id, $3) = 'edit'
         RETURNING oid",
    )
    .bind(workspace)
    .bind(oids)
    .bind(by)
    .fetch_all(&mut *tx)
    .await?;
    let deleted: Vec<Uuid> = deleted.into_iter().map(|(o,)| o).collect();
    sqlx::query(
        "DELETE FROM collab_update WHERE workspace_id = $1 AND oid = ANY($2) AND oid <> $1",
    )
    .bind(workspace)
    .bind(&deleted)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(deleted.len() as u64)
}

/// Docs worth compacting: many pending updates, or quiet for `idle_secs`.
pub async fn compaction_candidates(
    pool: &PgPool,
    min_updates: i64,
    idle_secs: f64,
) -> sqlx::Result<Vec<Uuid>> {
    let rows: Vec<(Uuid,)> = sqlx::query_as(
        "SELECT oid FROM collab_update GROUP BY oid
         HAVING count(*) >= $1 OR max(created_at) < now() - make_interval(secs => $2)
         LIMIT 100",
    )
    .bind(min_updates)
    .bind(idle_secs)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|r| r.0).collect())
}

/// Drop the update log of a doc that no longer exists (deleted, or never attached).
pub async fn drop_updates(tx: &mut Transaction<'_, Postgres>, oid: Uuid) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM collab_update WHERE oid = $1")
        .bind(oid)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// Lock a live doc for compaction and read its state plus pending updates.
/// `None` when the doc was deleted.
pub async fn lock_for_compaction(
    tx: &mut Transaction<'_, Postgres>,
    oid: Uuid,
) -> sqlx::Result<Option<(Vec<u8>, Vec<(i64, Vec<u8>)>)>> {
    let head: Option<(Vec<u8>,)> =
        sqlx::query_as("SELECT state FROM collab WHERE oid = $1 AND deleted_at IS NULL FOR UPDATE")
            .bind(oid)
            .fetch_optional(&mut **tx)
            .await?;
    let Some((state,)) = head else {
        return Ok(None);
    };
    let updates =
        sqlx::query_as("SELECT seq, update FROM collab_update WHERE oid = $1 ORDER BY seq")
            .bind(oid)
            .fetch_all(&mut **tx)
            .await?;
    Ok(Some((state, updates)))
}

/// Store a compacted state and drop exactly the updates it absorbed.
///
/// Deleting by `seq <= max` would be wrong: an insert that took a lower seq but
/// committed after we read the log would be deleted without being merged.
pub async fn finish_compaction(
    tx: &mut Transaction<'_, Postgres>,
    oid: Uuid,
    state: &[u8],
    state_vector: &[u8],
    merged: &[i64],
) -> sqlx::Result<()> {
    let up_to = merged.iter().copied().max().unwrap_or(0);
    sqlx::query(
        "UPDATE collab SET state = $2, state_vector = $3, compacted_seq = GREATEST(compacted_seq, $4), updated_at = now() WHERE oid = $1",
    )
    .bind(oid)
    .bind(state)
    .bind(state_vector)
    .bind(up_to)
    .execute(&mut **tx)
    .await?;
    sqlx::query("DELETE FROM collab_update WHERE oid = $1 AND seq = ANY($2)")
        .bind(oid)
        .bind(merged)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Versions

/// Versions kept per page; older ones go.
pub const VERSIONS_KEPT: i64 = 50;

/// Save `state` as a version of a page (a document doc), unless one was saved
/// less than `every_secs` ago. With `every_secs` 0, always. Returns its id.
pub async fn save_version(
    db: &mut sqlx::PgConnection,
    oid: Uuid,
    state: &[u8],
    every_secs: f64,
) -> sqlx::Result<Option<i64>> {
    let id: Option<(i64,)> = sqlx::query_as(
        "INSERT INTO collab_version (oid, workspace_id, state)
         SELECT c.oid, c.workspace_id, $2 FROM collab c
         WHERE c.oid = $1 AND c.kind = 'document' AND c.deleted_at IS NULL
           AND NOT EXISTS (SELECT 1 FROM collab_version v
                           WHERE v.oid = $1 AND v.created_at > now() - make_interval(secs => $3))
         RETURNING id",
    )
    .bind(oid)
    .bind(state)
    .bind(every_secs)
    .fetch_optional(&mut *db)
    .await?;
    if id.is_some() {
        sqlx::query(
            "DELETE FROM collab_version WHERE oid = $1 AND id NOT IN
               (SELECT id FROM collab_version WHERE oid = $1 ORDER BY created_at DESC, id DESC LIMIT $2)",
        )
        .bind(oid)
        .bind(VERSIONS_KEPT)
        .execute(&mut *db)
        .await?;
    }
    Ok(id.map(|r| r.0))
}

#[derive(Debug, Clone, sqlx::FromRow, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionInfo {
    pub id: i64,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

/// The versions of a page, newest first.
pub async fn versions(pool: &PgPool, oid: Uuid) -> sqlx::Result<Vec<VersionInfo>> {
    sqlx::query_as(
        "SELECT id, created_at FROM collab_version WHERE oid = $1 ORDER BY created_at DESC, id DESC",
    )
    .bind(oid)
    .fetch_all(pool)
    .await
}

/// One version's state.
pub async fn version_state(pool: &PgPool, oid: Uuid, id: i64) -> sqlx::Result<Option<Vec<u8>>> {
    sqlx::query_scalar("SELECT state FROM collab_version WHERE oid = $1 AND id = $2")
        .bind(oid)
        .bind(id)
        .fetch_optional(pool)
        .await
}

// ---------------------------------------------------------------------------
// Files

pub struct FileRow {
    pub object_key: String,
    pub content_type: String,
    pub size_bytes: i64,
    /// The name it was uploaded with; empty for images.
    pub name: String,
}

#[allow(clippy::too_many_arguments)]
pub async fn create_file(
    pool: &PgPool,
    id: Uuid,
    workspace: Uuid,
    owner: Uuid,
    object_key: &str,
    content_type: &str,
    size_bytes: i64,
    name: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO file_object (id, workspace_id, owner_id, object_key, content_type, size_bytes, name)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(id)
    .bind(workspace)
    .bind(owner)
    .bind(object_key)
    .bind(content_type)
    .bind(size_bytes)
    .bind(name)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn file(pool: &PgPool, workspace: Uuid, id: Uuid) -> sqlx::Result<Option<FileRow>> {
    let row: Option<(String, String, i64, String)> = sqlx::query_as(
        "SELECT object_key, content_type, size_bytes, name FROM file_object WHERE id = $1 AND workspace_id = $2",
    )
    .bind(id)
    .bind(workspace)
    .fetch_optional(pool)
    .await?;
    Ok(
        row.map(|(object_key, content_type, size_bytes, name)| FileRow {
            object_key,
            content_type,
            size_bytes,
            name,
        }),
    )
}

/// A file by id, whatever its workspace: (workspace, content type, size, name).
pub async fn file_by_id(
    pool: &PgPool,
    id: Uuid,
) -> sqlx::Result<Option<(Uuid, String, i64, String)>> {
    sqlx::query_as(
        "SELECT workspace_id, content_type, size_bytes, name FROM file_object WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
}

/// Files uploaded more than `secs` seconds ago, by workspace: (workspace, id, object key).
pub async fn files_older_than(pool: &PgPool, secs: f64) -> sqlx::Result<Vec<(Uuid, Uuid, String)>> {
    sqlx::query_as(
        "SELECT workspace_id, id, object_key FROM file_object
         WHERE created_at < now() - make_interval(secs => $1)
         ORDER BY workspace_id",
    )
    .bind(secs)
    .fetch_all(pool)
    .await
}

/// Calls `each` with every Yjs blob of a workspace, one at a time: its docs
/// (not those deleted for good), the updates not yet merged into them, and
/// their saved versions.
pub async fn each_workspace_blob(
    pool: &PgPool,
    workspace: Uuid,
    mut each: impl FnMut(&[u8]),
) -> sqlx::Result<()> {
    use futures_util::TryStreamExt;
    let mut rows = sqlx::query_scalar::<_, Vec<u8>>(
        "SELECT state FROM collab WHERE workspace_id = $1 AND deleted_at IS NULL
         UNION ALL SELECT update FROM collab_update WHERE workspace_id = $1
         UNION ALL SELECT state FROM collab_version WHERE workspace_id = $1",
    )
    .bind(workspace)
    .fetch(pool);
    while let Some(blob) = rows.try_next().await? {
        each(&blob);
    }
    Ok(())
}

pub async fn delete_file(pool: &PgPool, workspace: Uuid, id: Uuid) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM file_object WHERE id = $1 AND workspace_id = $2")
        .bind(id)
        .bind(workspace)
        .execute(pool)
        .await?;
    Ok(())
}

/// Bytes stored for a workspace, for its quota.
pub async fn workspace_file_bytes(pool: &PgPool, workspace: Uuid) -> sqlx::Result<i64> {
    let (n,): (Option<i64>,) =
        sqlx::query_as("SELECT sum(size_bytes)::bigint FROM file_object WHERE workspace_id = $1")
            .bind(workspace)
            .fetch_one(pool)
            .await?;
    Ok(n.unwrap_or(0))
}

/// Page docs whose indexed text is missing or older than their state.
pub async fn stale_texts(pool: &PgPool, limit: i64) -> sqlx::Result<Vec<(Uuid, Uuid, Vec<u8>)>> {
    sqlx::query_as(
        "SELECT c.oid, c.workspace_id, c.state FROM collab c
         LEFT JOIN collab_text t ON t.oid = c.oid
         WHERE c.kind = 'document' AND c.deleted_at IS NULL
           AND (t.oid IS NULL OR t.updated_at < c.updated_at)
         ORDER BY c.updated_at
         LIMIT $1",
    )
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// Store a page's plain text for search.
pub async fn set_text(pool: &PgPool, oid: Uuid, workspace: Uuid, body: &str) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO collab_text (oid, workspace_id, body) VALUES ($1, $2, $3)
         ON CONFLICT (oid) DO UPDATE SET body = EXCLUDED.body, updated_at = now()",
    )
    .bind(oid)
    .bind(workspace)
    .bind(body)
    .execute(pool)
    .await?;
    Ok(())
}

#[derive(Debug, Clone, sqlx::FromRow, serde::Serialize)]
pub struct SearchHit {
    pub oid: Uuid,
    /// A bit of the text around the match, with matches between `\u{2}` and `\u{3}`.
    pub snippet: String,
}

/// Pages of a workspace whose text matches `tsquery` (in `to_tsquery` syntax),
/// best first, leaving out pages private to someone else.
pub async fn search(
    pool: &PgPool,
    workspace: Uuid,
    user: Uuid,
    tsquery: &str,
    limit: i64,
) -> sqlx::Result<Vec<SearchHit>> {
    sqlx::query_as(
        "SELECT t.oid,
                ts_headline('simple', t.body, q,
                  'StartSel=\u{2}, StopSel=\u{3}, MaxWords=24, MinWords=8, MaxFragments=1, FragmentDelimiter= … ') AS snippet
         FROM collab_text t
         JOIN collab c ON c.oid = t.oid, to_tsquery('simple', $3) q
         WHERE t.workspace_id = $1 AND c.deleted_at IS NULL
           AND (c.owner_id IS NULL OR c.owner_id = $2)
           AND scope_level(c.scope_id, $2) IS NOT NULL
           AND t.tsv @@ q
         ORDER BY ts_rank(t.tsv, q) DESC
         LIMIT $4",
    )
    .bind(workspace)
    .bind(user)
    .bind(tsquery)
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// The indexed text of one page, if `user` may read it (not someone else's
/// private page, not deleted).
pub async fn page_text(
    pool: &PgPool,
    workspace: Uuid,
    user: Uuid,
    oid: Uuid,
) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar(
        "SELECT t.body FROM collab_text t JOIN collab c ON c.oid = t.oid
         WHERE t.oid = $3 AND t.workspace_id = $1 AND c.deleted_at IS NULL
           AND (c.owner_id IS NULL OR c.owner_id = $2) AND scope_level(c.scope_id, $2) IS NOT NULL",
    )
    .bind(workspace)
    .bind(user)
    .bind(oid)
    .fetch_optional(pool)
    .await
}

#[derive(Debug, Clone, sqlx::FromRow, serde::Serialize)]
pub struct Published {
    pub oid: Uuid,
    pub workspace_id: Uuid,
    pub slug: String,
    pub published_by: Uuid,
}

/// Publish a page under `slug`, or keep the slug it already has. Returns the slug in use.
pub async fn publish(
    pool: &PgPool,
    oid: Uuid,
    workspace: Uuid,
    slug: &str,
    by: Uuid,
) -> sqlx::Result<String> {
    let (slug,): (String,) = sqlx::query_as(
        "INSERT INTO published_page (oid, workspace_id, slug, published_by) VALUES ($1, $2, $3, $4)
         ON CONFLICT (oid) DO UPDATE SET oid = EXCLUDED.oid
         RETURNING slug",
    )
    .bind(oid)
    .bind(workspace)
    .bind(slug)
    .bind(by)
    .fetch_one(pool)
    .await?;
    Ok(slug)
}

pub async fn unpublish(pool: &PgPool, oid: Uuid, workspace: Uuid) -> sqlx::Result<bool> {
    let done = sqlx::query("DELETE FROM published_page WHERE oid = $1 AND workspace_id = $2")
        .bind(oid)
        .bind(workspace)
        .execute(pool)
        .await?;
    Ok(done.rows_affected() > 0)
}

pub async fn published_by_slug(pool: &PgPool, slug: &str) -> sqlx::Result<Option<Published>> {
    sqlx::query_as(
        "SELECT oid, workspace_id, slug, published_by FROM published_page WHERE slug = $1",
    )
    .bind(slug)
    .fetch_optional(pool)
    .await
}

pub async fn published_in(pool: &PgPool, workspace: Uuid) -> sqlx::Result<Vec<Published>> {
    sqlx::query_as(
        "SELECT oid, workspace_id, slug, published_by FROM published_page WHERE workspace_id = $1",
    )
    .bind(workspace)
    .fetch_all(pool)
    .await
}

// ---------------------------------------------------------------------------
// Comments and the inbox

/// How people are named to others: their name, or the part of their email
/// before the @ (guests do not get to see members' addresses).
const DISPLAY_NAME: &str =
    "CASE WHEN u.name <> '' THEN u.name ELSE split_part(u.email, '@', 1) END";

#[derive(Debug, Clone, FromRow)]
pub struct ThreadRow {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub oid: Uuid,
    pub anchor_start: Vec<u8>,
    pub anchor_end: Vec<u8>,
    pub quote: String,
    pub created_by: Option<Uuid>,
    pub created_at: OffsetDateTime,
    pub resolved_at: Option<OffsetDateTime>,
    pub resolved_by: Option<Uuid>,
}

const THREAD_COLUMNS: &str = "id, workspace_id, oid, anchor_start, anchor_end, quote, created_by, created_at, resolved_at, resolved_by";

#[derive(Debug, Clone, FromRow)]
pub struct CommentRow {
    pub id: Uuid,
    pub thread_id: Uuid,
    pub author_id: Option<Uuid>,
    pub body: String,
    pub mentions: Vec<Uuid>,
    pub created_at: OffsetDateTime,
    pub edited_at: Option<OffsetDateTime>,
}

const COMMENT_COLUMNS: &str =
    "c.id, c.thread_id, c.author_id, c.body, c.mentions, c.created_at, c.edited_at";

pub struct NewThread<'a> {
    pub id: Uuid,
    pub workspace: Uuid,
    pub oid: Uuid,
    pub anchor_start: &'a [u8],
    pub anchor_end: &'a [u8],
    pub quote: &'a str,
    pub created_by: Uuid,
}

pub async fn create_thread(
    tx: &mut Transaction<'_, Postgres>,
    t: NewThread<'_>,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO comment_thread (id, workspace_id, oid, anchor_start, anchor_end, quote, created_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(t.id)
    .bind(t.workspace)
    .bind(t.oid)
    .bind(t.anchor_start)
    .bind(t.anchor_end)
    .bind(t.quote)
    .bind(t.created_by)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn add_comment(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    thread: Uuid,
    author: Uuid,
    body: &str,
    mentions: &[Uuid],
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO comment (id, thread_id, author_id, body, mentions) VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(id)
    .bind(thread)
    .bind(author)
    .bind(body)
    .bind(mentions)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// The threads on a page, oldest first.
pub async fn threads_of(pool: &PgPool, oid: Uuid) -> sqlx::Result<Vec<ThreadRow>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {THREAD_COLUMNS} FROM comment_thread WHERE oid = $1 ORDER BY created_at, id"
    )))
    .bind(oid)
    .fetch_all(pool)
    .await
}

/// Every comment on a page, oldest first.
pub async fn comments_of(pool: &PgPool, oid: Uuid) -> sqlx::Result<Vec<CommentRow>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COMMENT_COLUMNS} FROM comment c JOIN comment_thread t ON t.id = c.thread_id
         WHERE t.oid = $1 ORDER BY c.created_at, c.id"
    )))
    .bind(oid)
    .fetch_all(pool)
    .await
}

pub async fn thread(pool: &PgPool, id: Uuid) -> sqlx::Result<Option<ThreadRow>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {THREAD_COLUMNS} FROM comment_thread WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await
}

pub async fn comment(pool: &PgPool, id: Uuid) -> sqlx::Result<Option<CommentRow>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COMMENT_COLUMNS} FROM comment c WHERE c.id = $1"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await
}

/// Resolve a thread (`by` is who did), or open it again (`None`).
pub async fn set_resolved(pool: &PgPool, thread: Uuid, by: Option<Uuid>) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE comment_thread SET resolved_by = $2, resolved_at = CASE WHEN $2::uuid IS NULL THEN NULL ELSE now() END
         WHERE id = $1",
    )
    .bind(thread)
    .bind(by)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn edit_comment(
    pool: &PgPool,
    id: Uuid,
    body: &str,
    mentions: &[Uuid],
) -> sqlx::Result<()> {
    sqlx::query("UPDATE comment SET body = $2, mentions = $3, edited_at = now() WHERE id = $1")
        .bind(id)
        .bind(body)
        .bind(mentions)
        .execute(pool)
        .await?;
    Ok(())
}

/// Delete a comment, and its thread once no comment is left. True when the thread went too.
pub async fn delete_comment(pool: &PgPool, id: Uuid, thread: Uuid) -> sqlx::Result<bool> {
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM comment WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    let gone = sqlx::query(
        "DELETE FROM comment_thread WHERE id = $1 AND NOT EXISTS (SELECT 1 FROM comment WHERE thread_id = $1)",
    )
    .bind(thread)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        > 0;
    tx.commit().await?;
    Ok(gone)
}

/// Everyone taking part in a thread: who started it, who wrote in it, and who was mentioned.
pub async fn thread_participants(pool: &PgPool, thread: Uuid) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT created_by FROM comment_thread WHERE id = $1 AND created_by IS NOT NULL
         UNION SELECT author_id FROM comment WHERE thread_id = $1 AND author_id IS NOT NULL
         UNION SELECT unnest(mentions) FROM comment WHERE thread_id = $1",
    )
    .bind(thread)
    .fetch_all(pool)
    .await
}

/// People's display names (see `DISPLAY_NAME`), for the ids that exist.
pub async fn display_names(pool: &PgPool, ids: &[Uuid]) -> sqlx::Result<Vec<(Uuid, String)>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT u.id, {DISPLAY_NAME} FROM app_user u WHERE u.id = ANY($1)"
    )))
    .bind(ids)
    .fetch_all(pool)
    .await
}

pub struct NewNotification {
    pub user: Uuid,
    pub kind: &'static str,
}

/// Tell `to` about comment `comment` (in `thread` on page `oid`), written by `actor`.
pub async fn notify(
    tx: &mut Transaction<'_, Postgres>,
    workspace: Uuid,
    oid: Uuid,
    thread: Uuid,
    comment: Uuid,
    actor: Uuid,
    to: &[NewNotification],
) -> sqlx::Result<()> {
    for n in to {
        sqlx::query(
            "INSERT INTO notification (user_id, workspace_id, kind, oid, thread_id, comment_id, actor_id)
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(n.user)
        .bind(workspace)
        .bind(n.kind)
        .bind(oid)
        .bind(thread)
        .bind(comment)
        .bind(actor)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

#[derive(Debug, Clone, FromRow, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Notification {
    pub id: i64,
    pub kind: String,
    pub oid: Uuid,
    pub thread_id: Option<Uuid>,
    pub comment_id: Option<Uuid>,
    /// For reminders: the reminder, and the row it is about (if a row).
    pub reminder_id: Option<Uuid>,
    pub row_id: Option<Uuid>,
    pub actor_id: Option<Uuid>,
    pub actor_name: Option<String>,
    pub body: String,
    pub quote: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    pub read: bool,
}

/// A person's latest notifications in a workspace, newest first.
pub async fn notifications(
    pool: &PgPool,
    user: Uuid,
    workspace: Uuid,
    limit: i64,
) -> sqlx::Result<Vec<Notification>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT n.id, n.kind, n.oid, n.thread_id, n.comment_id, n.reminder_id,
                CASE WHEN r.oid <> r.page_id THEN r.oid END AS row_id, n.actor_id,
                (SELECT {DISPLAY_NAME} FROM app_user u WHERE u.id = n.actor_id) AS actor_name,
                COALESCE(c.body, r.note, '') AS body, COALESCE(t.quote, '') AS quote,
                n.created_at, n.read_at IS NOT NULL AS read
         FROM notification n
         LEFT JOIN comment c ON c.id = n.comment_id
         LEFT JOIN comment_thread t ON t.id = n.thread_id
         LEFT JOIN reminder r ON r.id = n.reminder_id
         WHERE n.user_id = $1 AND n.workspace_id = $2
         ORDER BY n.created_at DESC, n.id DESC LIMIT $3"
    )))
    .bind(user)
    .bind(workspace)
    .bind(limit)
    .fetch_all(pool)
    .await
}

pub async fn unread_count(pool: &PgPool, user: Uuid, workspace: Uuid) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "SELECT count(*) FROM notification WHERE user_id = $1 AND workspace_id = $2 AND read_at IS NULL",
    )
    .bind(user)
    .bind(workspace)
    .fetch_one(pool)
    .await
}

/// Mark notifications read: those given, or all of them (`None`). Also by thread.
pub async fn mark_read(
    pool: &PgPool,
    user: Uuid,
    workspace: Uuid,
    ids: Option<&[i64]>,
    thread: Option<Uuid>,
) -> sqlx::Result<u64> {
    let done = sqlx::query(
        "UPDATE notification SET read_at = now()
         WHERE user_id = $1 AND workspace_id = $2 AND read_at IS NULL
           AND ($3::bigint[] IS NULL OR id = ANY($3))
           AND ($4::uuid IS NULL OR thread_id = $4)",
    )
    .bind(user)
    .bind(workspace)
    .bind(ids)
    .bind(thread)
    .execute(pool)
    .await?;
    Ok(done.rows_affected())
}

// ---- Links between pages ----------------------------------------------------

/// Store a page's text and the pages it links to, together.
pub async fn set_text_and_links(
    pool: &PgPool,
    oid: Uuid,
    workspace: Uuid,
    body: &str,
    links: &[Uuid],
) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO collab_text (oid, workspace_id, body) VALUES ($1, $2, $3)
         ON CONFLICT (oid) DO UPDATE SET body = EXCLUDED.body, updated_at = now()",
    )
    .bind(oid)
    .bind(workspace)
    .bind(body)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM page_link WHERE from_oid = $1")
        .bind(oid)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO page_link (from_oid, workspace_id, to_page)
         SELECT $1, $2, unnest($3::uuid[]) ON CONFLICT DO NOTHING",
    )
    .bind(oid)
    .bind(workspace)
    .bind(links)
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

/// Pages of `workspace` that link to `page` and that `user` could open as a
/// member: not deleted, and not someone else's private page. Guests' access is
/// checked by the caller.
pub async fn backlinks(
    pool: &PgPool,
    workspace: Uuid,
    page: Uuid,
    user: Uuid,
) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT l.from_oid FROM page_link l
         JOIN collab c ON c.oid = l.from_oid
         WHERE l.workspace_id = $1 AND l.to_page = $2 AND l.from_oid <> $2
           AND c.deleted_at IS NULL AND c.kind = 'document'
           AND (c.owner_id IS NULL OR c.owner_id = $3) AND scope_level(c.scope_id, $3) IS NOT NULL
         ORDER BY c.updated_at DESC
         LIMIT 200",
    )
    .bind(workspace)
    .bind(page)
    .bind(user)
    .fetch_all(pool)
    .await
}

// ---- a workspace's own AI ---------------------------------------------------

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct WorkspaceAi {
    pub provider: String,
    pub model: String,
    pub key_sealed: Vec<u8>,
    pub key_hint: String,
    /// Changes with every save: tells a cached client from a stale one.
    pub version: i64,
}

pub async fn workspace_ai(pool: &PgPool, workspace: Uuid) -> sqlx::Result<Option<WorkspaceAi>> {
    sqlx::query_as(
        "SELECT provider, model, key_sealed, key_hint,
                (extract(epoch FROM updated_at) * 1000000)::bigint AS version
         FROM workspace_ai WHERE workspace_id = $1",
    )
    .bind(workspace)
    .fetch_optional(pool)
    .await
}

pub async fn set_workspace_ai(
    pool: &PgPool,
    workspace: Uuid,
    provider: &str,
    model: &str,
    key_sealed: &[u8],
    key_hint: &str,
    by: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO workspace_ai (workspace_id, provider, model, key_sealed, key_hint, updated_by)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (workspace_id) DO UPDATE SET
           provider = $2, model = $3, key_sealed = $4, key_hint = $5, updated_by = $6,
           updated_at = greatest(now(), workspace_ai.updated_at + interval '1 microsecond')",
    )
    .bind(workspace)
    .bind(provider)
    .bind(model)
    .bind(key_sealed)
    .bind(key_hint)
    .bind(by)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn clear_workspace_ai(pool: &PgPool, workspace: Uuid) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM workspace_ai WHERE workspace_id = $1")
        .bind(workspace)
        .execute(pool)
        .await?;
    Ok(())
}

// ---- API tokens -------------------------------------------------------------

#[derive(Debug, Clone, FromRow, serde::Serialize)]
pub struct ApiToken {
    pub id: Uuid,
    pub workspace_id: Uuid,
    /// Who it acts as: its maker (personal) or its bot.
    pub user_id: Uuid,
    pub kind: String,
    pub name: String,
    pub can_write: bool,
    pub created_by: Option<Uuid>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_used_at: Option<OffsetDateTime>,
}

/// The columns of an `ApiToken`, from `api_token` as `t`.
macro_rules! api_token_columns {
    () => {
        "t.id, t.workspace_id, t.user_id, t.kind::text AS kind, t.name, t.can_write, t.created_by, t.created_at, t.last_used_at"
    };
}

/// A bot user, made a member of the workspace. Returns its id.
pub async fn create_bot(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    workspace: Uuid,
    name: &str,
) -> sqlx::Result<Uuid> {
    let id = Uuid::new_v4();
    // Never a real address: nobody can sign in as a bot or get its mail.
    sqlx::query("INSERT INTO app_user (id, email, name, bot) VALUES ($1, $2, $3, true)")
        .bind(id)
        .bind(format!("bot-{}@bots.invalid", id.simple()))
        .bind(name)
        .execute(&mut **tx)
        .await?;
    sqlx::query(
        "INSERT INTO workspace_member (workspace_id, user_id, role) VALUES ($1, $2, 'member')",
    )
    .bind(workspace)
    .bind(id)
    .execute(&mut **tx)
    .await?;
    Ok(id)
}

pub struct NewApiToken<'a> {
    pub id: Uuid,
    pub token_hash: &'a str,
    pub workspace: Uuid,
    pub user: Uuid,
    pub kind: &'a str,
    pub name: &'a str,
    pub can_write: bool,
    pub created_by: Uuid,
}

pub async fn create_api_token<'e, E: sqlx::PgExecutor<'e>>(
    db: E,
    t: &NewApiToken<'_>,
) -> sqlx::Result<ApiToken> {
    sqlx::query_as(concat!(
        "INSERT INTO api_token AS t (id, token_hash, workspace_id, user_id, kind, name, can_write, created_by)
         VALUES ($1, $2, $3, $4, $5::api_token_kind, $6, $7, $8) RETURNING ",
        api_token_columns!()
    ))
    .bind(t.id)
    .bind(t.token_hash)
    .bind(t.workspace)
    .bind(t.user)
    .bind(t.kind)
    .bind(t.name)
    .bind(t.can_write)
    .bind(t.created_by)
    .fetch_one(db)
    .await
}

/// A workspace's bot tokens and `user`'s own personal ones, newest first.
pub async fn api_tokens(pool: &PgPool, workspace: Uuid, user: Uuid) -> sqlx::Result<Vec<ApiToken>> {
    sqlx::query_as(concat!(
        "SELECT ",
        api_token_columns!(),
        " FROM api_token t WHERE t.workspace_id = $1 AND (t.kind = 'bot' OR t.user_id = $2)
         ORDER BY t.created_at DESC"
    ))
    .bind(workspace)
    .bind(user)
    .fetch_all(pool)
    .await
}

pub async fn api_token(pool: &PgPool, workspace: Uuid, id: Uuid) -> sqlx::Result<Option<ApiToken>> {
    sqlx::query_as(concat!(
        "SELECT ",
        api_token_columns!(),
        " FROM api_token t WHERE t.workspace_id = $1 AND t.id = $2"
    ))
    .bind(workspace)
    .bind(id)
    .fetch_optional(pool)
    .await
}

/// Delete a token. A bot's token takes the bot out of the workspace too (its
/// user stays, so its edits keep their name).
pub async fn delete_api_token(pool: &PgPool, workspace: Uuid, id: Uuid) -> sqlx::Result<bool> {
    let mut tx = pool.begin().await?;
    let gone: Option<(String, Uuid)> = sqlx::query_as(
        "DELETE FROM api_token WHERE workspace_id = $1 AND id = $2 RETURNING kind::text, user_id",
    )
    .bind(workspace)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some((kind, user)) = &gone
        && kind == "bot"
    {
        sqlx::query("DELETE FROM workspace_member WHERE workspace_id = $1 AND user_id = $2")
            .bind(workspace)
            .bind(user)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(gone.is_some())
}

/// The token with this hash, if its user is still a member (not a guest) of
/// its workspace. Notes the use (at most once a minute).
pub async fn api_token_by_hash(pool: &PgPool, hash: &str) -> sqlx::Result<Option<ApiToken>> {
    let found: Option<ApiToken> = sqlx::query_as(concat!(
        "SELECT ",
        api_token_columns!(),
        " FROM api_token t
         JOIN workspace_member m ON m.workspace_id = t.workspace_id AND m.user_id = t.user_id
         JOIN workspace w ON w.id = t.workspace_id
         WHERE t.token_hash = $1 AND m.role <> 'guest' AND w.deleted_at IS NULL"
    ))
    .bind(hash)
    .fetch_optional(pool)
    .await?;
    if let Some(t) = &found
        && t.last_used_at
            .is_none_or(|at| OffsetDateTime::now_utc() - at > time::Duration::minutes(1))
    {
        sqlx::query("UPDATE api_token SET last_used_at = now() WHERE id = $1")
            .bind(t.id)
            .execute(pool)
            .await?;
    }
    Ok(found)
}

// ---- Reminders ---------------------------------------------------------------

#[derive(Debug, Clone, FromRow, serde::Serialize)]
pub struct Reminder {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub page_id: Uuid,
    pub oid: Uuid,
    pub field_id: Option<String>,
    pub before_minutes: i32,
    pub at_minute: i32,
    pub time_zone: String,
    pub note: String,
    #[serde(with = "time::serde::rfc3339::option")]
    pub remind_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub fired_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

macro_rules! reminder_columns {
    () => {
        "id, workspace_id, user_id, page_id, oid, field_id, before_minutes, at_minute, time_zone, note, remind_at, fired_at, created_at"
    };
}

pub struct NewReminder<'a> {
    pub id: Uuid,
    pub workspace: Uuid,
    pub user: Uuid,
    pub page: Uuid,
    pub oid: Uuid,
    pub field: Option<&'a str>,
    pub before_minutes: i32,
    pub at_minute: i32,
    pub time_zone: &'a str,
    pub note: &'a str,
    pub remind_at: Option<OffsetDateTime>,
}

pub async fn create_reminder(pool: &PgPool, r: &NewReminder<'_>) -> sqlx::Result<Reminder> {
    sqlx::query_as(concat!(
        "INSERT INTO reminder (id, workspace_id, user_id, page_id, oid, field_id, before_minutes, at_minute, time_zone, note, remind_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) RETURNING ",
        reminder_columns!()
    ))
    .bind(r.id)
    .bind(r.workspace)
    .bind(r.user)
    .bind(r.page)
    .bind(r.oid)
    .bind(r.field)
    .bind(r.before_minutes)
    .bind(r.at_minute)
    .bind(r.time_zone)
    .bind(r.note)
    .bind(r.remind_at)
    .fetch_one(pool)
    .await
}

/// A person's reminders in a workspace (those still to come first), optionally about one page or row.
pub async fn reminders(
    pool: &PgPool,
    workspace: Uuid,
    user: Uuid,
    oid: Option<Uuid>,
) -> sqlx::Result<Vec<Reminder>> {
    sqlx::query_as(concat!(
        "SELECT ",
        reminder_columns!(),
        " FROM reminder WHERE workspace_id = $1 AND user_id = $2 AND ($3::uuid IS NULL OR oid = $3)
         ORDER BY fired_at IS NOT NULL, remind_at NULLS LAST, created_at LIMIT 500"
    ))
    .bind(workspace)
    .bind(user)
    .bind(oid)
    .fetch_all(pool)
    .await
}

pub async fn delete_reminder(
    pool: &PgPool,
    workspace: Uuid,
    user: Uuid,
    id: Uuid,
) -> sqlx::Result<bool> {
    let done =
        sqlx::query("DELETE FROM reminder WHERE workspace_id = $1 AND user_id = $2 AND id = $3")
            .bind(workspace)
            .bind(user)
            .bind(id)
            .execute(pool)
            .await?;
    Ok(done.rows_affected() > 0)
}

/// Date reminders whose row changed since they last read its date: the row's
/// state and pending updates, to read the date again.
pub async fn reminders_to_refresh(
    pool: &PgPool,
    limit: i64,
) -> sqlx::Result<Vec<(Reminder, Vec<u8>, Vec<Vec<u8>>)>> {
    let due: Vec<Reminder> = sqlx::query_as(concat!(
        "SELECT ",
        reminder_columns!(),
        " FROM reminder r WHERE r.fired_at IS NULL AND r.field_id IS NOT NULL
           AND (EXISTS (SELECT 1 FROM collab c WHERE c.oid = r.oid AND c.updated_at > r.checked_at)
             OR EXISTS (SELECT 1 FROM collab_update u WHERE u.oid = r.oid AND u.created_at > r.checked_at))
         ORDER BY r.checked_at LIMIT $1"
    ))
    .bind(limit)
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(due.len());
    for r in due {
        let state: Option<(Vec<u8>,)> =
            sqlx::query_as("SELECT state FROM collab WHERE oid = $1 AND deleted_at IS NULL")
                .bind(r.oid)
                .fetch_optional(pool)
                .await?;
        let updates = pending_updates(pool, r.oid)
            .await?
            .into_iter()
            .map(|(_, u)| u)
            .collect();
        out.push((r, state.map(|s| s.0).unwrap_or_default(), updates));
    }
    Ok(out)
}

/// Store when a reminder is due (None: its date is empty), as read at `checked`.
pub async fn set_remind_at(
    pool: &PgPool,
    id: Uuid,
    remind_at: Option<OffsetDateTime>,
    checked: OffsetDateTime,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE reminder SET remind_at = $2, checked_at = $3 WHERE id = $1")
        .bind(id)
        .bind(remind_at)
        .bind(checked)
        .execute(pool)
        .await?;
    Ok(())
}

/// Reminders that are due, taken (marked fired) in `tx` so two servers never fire one twice.
pub async fn take_due_reminders(
    tx: &mut Transaction<'_, Postgres>,
    limit: i64,
) -> sqlx::Result<Vec<Reminder>> {
    sqlx::query_as(concat!(
        "UPDATE reminder SET fired_at = now() WHERE id IN (
           SELECT id FROM reminder WHERE fired_at IS NULL AND remind_at <= now()
           ORDER BY remind_at LIMIT $1 FOR UPDATE SKIP LOCKED)
         RETURNING ",
        reminder_columns!()
    ))
    .bind(limit)
    .fetch_all(&mut **tx)
    .await
}

/// Put a fired reminder in its person's inbox.
pub async fn notify_reminder(tx: &mut Transaction<'_, Postgres>, r: &Reminder) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO notification (user_id, workspace_id, kind, oid, reminder_id) VALUES ($1, $2, 'reminder', $3, $4)",
    )
    .bind(r.user_id)
    .bind(r.workspace_id)
    .bind(r.page_id)
    .bind(r.id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

// ---- backup and restore ----------------------------------------------------

/// The live docs of a workspace this user may open (theirs and everyone's, not
/// others' private ones): id, kind and owner.
pub async fn workspace_docs(
    pool: &PgPool,
    workspace: Uuid,
    user: Uuid,
) -> sqlx::Result<Vec<(Uuid, String, Option<Uuid>)>> {
    sqlx::query_as(
        "SELECT oid, kind::text, owner_id FROM collab
         WHERE workspace_id = $1 AND deleted_at IS NULL AND (owner_id IS NULL OR owner_id = $2)
           AND scope_level(scope_id, $2) IS NOT NULL
         ORDER BY oid",
    )
    .bind(workspace)
    .bind(user)
    .fetch_all(pool)
    .await
}

/// A stored file, with its id.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct WorkspaceFile {
    pub id: Uuid,
    pub object_key: String,
    pub content_type: String,
    pub size_bytes: i64,
    pub name: String,
}

pub async fn workspace_files(pool: &PgPool, workspace: Uuid) -> sqlx::Result<Vec<WorkspaceFile>> {
    sqlx::query_as(
        "SELECT id, object_key, content_type, size_bytes, name FROM file_object
         WHERE workspace_id = $1 ORDER BY id",
    )
    .bind(workspace)
    .fetch_all(pool)
    .await
}

/// Whether anything of a workspace is on this server: the workspace (deleted
/// too), or any of these docs or files.
pub async fn restore_clashes(
    pool: &PgPool,
    workspace: Uuid,
    docs: &[Uuid],
    files: &[Uuid],
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM workspace WHERE id = $1)
             OR EXISTS (SELECT 1 FROM collab WHERE oid = ANY($2))
             OR EXISTS (SELECT 1 FROM file_object WHERE id = ANY($3))",
    )
    .bind(workspace)
    .bind(docs)
    .bind(files)
    .fetch_one(pool)
    .await
}

/// A restored workspace, its owner the person restoring it (its docs follow).
pub async fn restore_workspace(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    name: &str,
    icon: &str,
    owner: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO workspace (id, name, icon, owner_id, folder_oid) VALUES ($1, $2, $3, $4, $1)",
    )
    .bind(id)
    .bind(name)
    .bind(icon)
    .bind(owner)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO workspace_member (workspace_id, user_id, role) VALUES ($1, $2, 'owner')",
    )
    .bind(id)
    .bind(owner)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn restore_doc(
    tx: &mut Transaction<'_, Postgres>,
    oid: Uuid,
    workspace: Uuid,
    kind: &str,
    state: &[u8],
    state_vector: &[u8],
    owner: Option<Uuid>,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO collab (oid, workspace_id, kind, state, state_vector, owner_id)
         VALUES ($1, $2, $3::collab_kind, $4, $5, $6)",
    )
    .bind(oid)
    .bind(workspace)
    .bind(kind)
    .bind(state)
    .bind(state_vector)
    .bind(owner)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn restore_file(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    workspace: Uuid,
    owner: Uuid,
    object_key: &str,
    content_type: &str,
    size_bytes: i64,
    name: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO file_object (id, workspace_id, owner_id, object_key, content_type, size_bytes, name)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(id)
    .bind(workspace)
    .bind(owner)
    .bind(object_key)
    .bind(content_type)
    .bind(size_bytes)
    .bind(name)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// What a backup carries besides docs and files, as JSON: the people of the
/// workspace (members and whoever wrote what is kept), members, page grants,
/// comment threads and comments, versions (without their states), published
/// pages, reminders and synced blocks' homes, for the docs in `oids`.
pub async fn backup_records(pool: &PgPool, workspace: Uuid, oids: &[Uuid]) -> sqlx::Result<String> {
    sqlx::query_scalar(
        "WITH threads AS (
             SELECT * FROM comment_thread WHERE workspace_id = $1 AND oid = ANY($2)
         ), comments AS (
             SELECT c.* FROM comment c JOIN threads t ON t.id = c.thread_id
         ), grants AS (
             SELECT * FROM page_grant WHERE workspace_id = $1 AND page_id = ANY($2)
         ), published AS (
             SELECT * FROM published_page WHERE workspace_id = $1 AND oid = ANY($2)
         ), reminders AS (
             SELECT * FROM reminder WHERE workspace_id = $1 AND page_id = ANY($2) AND oid = ANY($2)
         ), people AS (
             SELECT user_id AS id FROM workspace_member WHERE workspace_id = $1
             UNION SELECT created_by FROM threads UNION SELECT resolved_by FROM threads
             UNION SELECT author_id FROM comments UNION SELECT unnest(mentions) FROM comments
             UNION SELECT user_id FROM grants UNION SELECT published_by FROM published
             UNION SELECT user_id FROM reminders
         )
         SELECT json_build_object(
             'people', (SELECT coalesce(json_agg(json_build_object(
                            'id', u.id, 'email', u.email, 'name', u.name, 'bot', u.bot) ORDER BY u.id), '[]')
                        FROM app_user u WHERE u.id IN (SELECT id FROM people)),
             'members', (SELECT coalesce(json_agg(json_build_object('user_id', user_id, 'role', role) ORDER BY user_id), '[]')
                         FROM workspace_member WHERE workspace_id = $1),
             'grants', (SELECT coalesce(json_agg(g), '[]') FROM grants g),
             'threads', (SELECT coalesce(json_agg(t ORDER BY t.created_at), '[]') FROM threads t),
             'comments', (SELECT coalesce(json_agg(c ORDER BY c.created_at), '[]') FROM comments c),
             'versions', (SELECT coalesce(json_agg(json_build_object('id', id, 'oid', oid, 'created_at', created_at) ORDER BY id), '[]')
                          FROM collab_version WHERE workspace_id = $1 AND oid = ANY($2)),
             'published', (SELECT coalesce(json_agg(p), '[]') FROM published p),
             'reminders', (SELECT coalesce(json_agg(r), '[]') FROM reminders r),
             'synced_homes', (SELECT coalesce(json_agg(h), '[]') FROM synced_home h
                              WHERE workspace_id = $1 AND block_id = ANY($2)),
             'groups', (SELECT coalesce(json_agg(json_build_object('id', id, 'name', name, 'created_at', created_at) ORDER BY name), '[]')
                        FROM user_group WHERE workspace_id = $1),
             'group_members', (SELECT coalesce(json_agg(json_build_object('group_id', gm.group_id, 'user_id', gm.user_id)), '[]')
                               FROM group_member gm JOIN user_group g ON g.id = gm.group_id WHERE g.workspace_id = $1),
             'scopes', (SELECT coalesce(json_agg(s ORDER BY s.created_at), '[]') FROM page_scope s
                        WHERE workspace_id = $1 AND folder_oid = ANY($2)),
             'scope_access', (SELECT coalesce(json_agg(a), '[]') FROM scope_access a
                              JOIN page_scope s ON s.page_id = a.scope_id
                              WHERE s.workspace_id = $1 AND s.folder_oid = ANY($2)),
             'scoped', (SELECT coalesce(json_agg(json_build_object('oid', oid, 'scope_id', scope_id)), '[]') FROM collab
                        WHERE workspace_id = $1 AND oid = ANY($2) AND scope_id IS NOT NULL)
         )::text",
    )
    .bind(workspace)
    .bind(oids)
    .fetch_one(pool)
    .await
}

/// Saved versions' states, by id.
pub async fn version_states(pool: &PgPool, ids: &[i64]) -> sqlx::Result<Vec<(i64, Vec<u8>)>> {
    sqlx::query_as("SELECT id, state FROM collab_version WHERE id = ANY($1) ORDER BY id")
        .bind(ids)
        .fetch_all(pool)
        .await
}

/// What restoring a backup's records brought back.
#[derive(Debug, Default, Clone, Copy, serde::Serialize)]
pub struct RestoredRecords {
    pub comments: i64,
    pub versions: i64,
    pub published: i64,
    /// Published pages whose address is taken on this server.
    pub published_left_out: i64,
    pub reminders: i64,
    /// Restricted pages, with their lists (groups, and the restorer's own entries).
    pub restricted: i64,
    /// Groups, by name: empty, as nobody is made a member.
    pub groups: i64,
}

/// Restore `backup_records` (`records`, its JSON) for the docs in `kept`.
/// No one is made a member and no account is made: people join again by
/// invitation. Whoever restores it is matched by email, so their comments
/// and reminders stay theirs; other people's comments lose their author.
/// Published pages are the restorer's now. Restricted pages keep their
/// lists' groups (made again, empty) and the restorer's own entries; their
/// docs stay restricted.
pub async fn restore_records(
    tx: &mut Transaction<'_, Postgres>,
    workspace: Uuid,
    restorer: Uuid,
    records: &str,
    kept: &[Uuid],
    versions: &[(Uuid, String, Vec<u8>)],
) -> sqlx::Result<RestoredRecords> {
    let mut out = RestoredRecords::default();
    sqlx::query(
        "CREATE TEMP TABLE restore_map (old uuid PRIMARY KEY, new uuid NOT NULL) ON COMMIT DROP",
    )
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO restore_map (old, new)
         SELECT DISTINCT p.id, u.id
         FROM json_to_recordset($1::json->'people') AS p(id uuid, email text)
         JOIN app_user u ON u.id = $2 AND lower(u.email) = lower(p.email)
         ON CONFLICT DO NOTHING",
    )
    .bind(records)
    .bind(restorer)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO comment_thread (id, workspace_id, oid, anchor_start, anchor_end, quote,
                                     created_by, created_at, resolved_at, resolved_by)
         SELECT t.id, $2, t.oid, t.anchor_start, t.anchor_end, t.quote,
                (SELECT new FROM restore_map WHERE old = t.created_by), t.created_at,
                t.resolved_at, (SELECT new FROM restore_map WHERE old = t.resolved_by)
         FROM json_populate_recordset(null::comment_thread, $1::json->'threads') t
         WHERE t.oid = ANY($3)
         ON CONFLICT DO NOTHING",
    )
    .bind(records)
    .bind(workspace)
    .bind(kept)
    .execute(&mut **tx)
    .await?;
    out.comments = sqlx::query(
        "INSERT INTO comment (id, thread_id, author_id, body, mentions, created_at, edited_at)
         SELECT c.id, c.thread_id, (SELECT new FROM restore_map WHERE old = c.author_id), c.body,
                ARRAY(SELECT coalesce((SELECT new FROM restore_map WHERE old = x), x)
                      FROM unnest(c.mentions) AS x),
                c.created_at, c.edited_at
         FROM json_populate_recordset(null::comment, $1::json->'comments') c
         WHERE c.thread_id IN (SELECT id FROM comment_thread WHERE workspace_id = $2)
         ON CONFLICT DO NOTHING",
    )
    .bind(records)
    .bind(workspace)
    .execute(&mut **tx)
    .await?
    .rows_affected() as i64;
    for (oid, created_at, state) in versions {
        if !kept.contains(oid) {
            continue;
        }
        sqlx::query(
            "INSERT INTO collab_version (oid, workspace_id, state, created_at)
             VALUES ($1, $2, $3, $4::timestamptz)",
        )
        .bind(oid)
        .bind(workspace)
        .bind(state)
        .bind(created_at)
        .execute(&mut **tx)
        .await?;
        out.versions += 1;
    }
    let (published, left_out): (i64, i64) = sqlx::query_as(
        "WITH wanted AS (
             SELECT p.oid, p.slug, $4::uuid AS published_by, p.published_at
             FROM json_populate_recordset(null::published_page, $1::json->'published') p
             WHERE p.oid = ANY($3)
         ), made AS (
             INSERT INTO published_page (oid, workspace_id, slug, published_by, published_at)
             SELECT oid, $2, slug, published_by, published_at FROM wanted
             ON CONFLICT DO NOTHING
             RETURNING 1
         )
         SELECT (SELECT count(*) FROM made), (SELECT count(*) FROM wanted) - (SELECT count(*) FROM made)",
    )
    .bind(records)
    .bind(workspace)
    .bind(kept)
    .bind(restorer)
    .fetch_one(&mut **tx)
    .await?;
    out.published = published;
    out.published_left_out = left_out;
    out.reminders = sqlx::query(
        "INSERT INTO reminder (id, workspace_id, user_id, page_id, oid, field_id, before_minutes,
                               at_minute, time_zone, note, remind_at, checked_at, fired_at, created_at)
         SELECT r.id, $2, m.new, r.page_id, r.oid, r.field_id, r.before_minutes, r.at_minute,
                r.time_zone, r.note, r.remind_at, r.checked_at, r.fired_at, r.created_at
         FROM json_populate_recordset(null::reminder, $1::json->'reminders') r
         JOIN restore_map m ON m.old = r.user_id
         WHERE r.page_id = ANY($3) AND r.oid = ANY($3)
         ON CONFLICT DO NOTHING",
    )
    .bind(records)
    .bind(workspace)
    .bind(kept)
    .execute(&mut **tx)
    .await?
    .rows_affected() as i64;
    sqlx::query(
        "INSERT INTO synced_home (block_id, page_id, workspace_id, created_at)
         SELECT h.block_id, h.page_id, $2, h.created_at
         FROM json_populate_recordset(null::synced_home, $1::json->'synced_homes') h
         WHERE h.block_id = ANY($3)
         ON CONFLICT DO NOTHING",
    )
    .bind(records)
    .bind(workspace)
    .bind(kept)
    .execute(&mut **tx)
    .await?;
    out.groups = sqlx::query(
        "INSERT INTO user_group (id, workspace_id, name, created_by, created_at)
         SELECT g.id, $2, g.name, $3, g.created_at
         FROM json_to_recordset($1::json->'groups') AS g(id uuid, name text, created_at timestamptz)
         ON CONFLICT DO NOTHING",
    )
    .bind(records)
    .bind(workspace)
    .bind(restorer)
    .execute(&mut **tx)
    .await?
    .rows_affected() as i64;
    out.restricted = sqlx::query(
        "INSERT INTO page_scope (page_id, workspace_id, folder_oid, parent_folder, parent_id,
                                 position, created_by, created_at, inherit)
         SELECT s.page_id, $2, s.folder_oid, s.parent_folder, s.parent_id, s.position,
                (SELECT new FROM restore_map WHERE old = s.created_by), s.created_at,
                coalesce(s.inherit, false)
         FROM json_populate_recordset(null::page_scope, $1::json->'scopes') s
         WHERE s.folder_oid = ANY($3)
         ON CONFLICT DO NOTHING",
    )
    .bind(records)
    .bind(workspace)
    .bind(kept)
    .execute(&mut **tx)
    .await?
    .rows_affected() as i64;
    // Groups' entries, and the restorer's; others are not members here.
    sqlx::query(
        "INSERT INTO scope_access (scope_id, user_id, group_id, level)
         SELECT a.scope_id, m.new, g.id, a.level
         FROM json_populate_recordset(null::scope_access, $1::json->'scope_access') a
         JOIN page_scope s ON s.page_id = a.scope_id AND s.workspace_id = $2
         LEFT JOIN restore_map m ON m.old = a.user_id
         LEFT JOIN user_group g ON g.id = a.group_id AND g.workspace_id = $2
         WHERE (a.user_id IS NOT NULL AND m.new IS NOT NULL) OR (a.group_id IS NOT NULL AND g.id IS NOT NULL)
         ON CONFLICT DO NOTHING",
    )
    .bind(records)
    .bind(workspace)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "UPDATE collab c SET scope_id = x.scope_id
         FROM json_to_recordset($1::json->'scoped') AS x(oid uuid, scope_id uuid)
         JOIN page_scope s ON s.page_id = x.scope_id AND s.workspace_id = $2
         WHERE c.oid = x.oid AND c.workspace_id = $2 AND c.oid = ANY($3)",
    )
    .bind(records)
    .bind(workspace)
    .bind(kept)
    .execute(&mut **tx)
    .await?;
    Ok(out)
}

// ---- audit log -------------------------------------------------------------

/// One thing done to a workspace, with who did it.
#[derive(Debug, Clone, FromRow)]
pub struct AuditEvent {
    pub id: i64,
    pub actor_id: Option<Uuid>,
    pub actor_name: Option<String>,
    pub actor_email: Option<String>,
    pub action: String,
    /// JSON.
    pub detail: String,
    pub created_at: OffsetDateTime,
}

/// Note something done to a workspace. `detail` is a JSON object.
pub async fn record_audit(
    pool: &PgPool,
    workspace: Uuid,
    actor: Option<Uuid>,
    action: &str,
    detail: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO audit_event (workspace_id, actor_id, action, detail) VALUES ($1, $2, $3, $4::jsonb)",
    )
    .bind(workspace)
    .bind(actor)
    .bind(action)
    .bind(detail)
    .execute(pool)
    .await?;
    Ok(())
}

/// A workspace's events, newest first: those before `before` (an event id),
/// of actions starting with `action` when given.
pub async fn audit_events(
    pool: &PgPool,
    workspace: Uuid,
    before: Option<i64>,
    action: Option<&str>,
    limit: i64,
) -> sqlx::Result<Vec<AuditEvent>> {
    sqlx::query_as(
        "SELECT e.id, e.actor_id, u.name AS actor_name, u.email AS actor_email,
                e.action, e.detail::text AS detail, e.created_at
         FROM audit_event e LEFT JOIN app_user u ON u.id = e.actor_id
         WHERE e.workspace_id = $1
           AND ($2::bigint IS NULL OR e.id < $2)
           AND ($3::text IS NULL OR e.action LIKE $3 || '%')
         ORDER BY e.id DESC
         LIMIT $4",
    )
    .bind(workspace)
    .bind(before)
    .bind(action)
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// Forget events older than this many days. Returns how many went.
pub async fn prune_audit(pool: &PgPool, days: i64) -> sqlx::Result<u64> {
    Ok(sqlx::query(
        "DELETE FROM audit_event WHERE created_at < now() - make_interval(days => $1::int)",
    )
    .bind(days)
    .execute(pool)
    .await?
    .rows_affected())
}

// ---- webhooks --------------------------------------------------------------

#[derive(Debug, Clone, FromRow)]
pub struct Webhook {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub url: String,
    pub secret: String,
    pub events: Vec<String>,
    pub active: bool,
    pub failures: i32,
    pub created_by: Option<Uuid>,
    pub created_at: OffsetDateTime,
}

macro_rules! webhook_columns {
    () => {
        "id, workspace_id, url, secret, events, active, failures, created_by, created_at"
    };
}

pub async fn webhooks(pool: &PgPool, workspace: Uuid) -> sqlx::Result<Vec<Webhook>> {
    sqlx::query_as(concat!(
        "SELECT ",
        webhook_columns!(),
        " FROM webhook WHERE workspace_id = $1 ORDER BY created_at"
    ))
    .bind(workspace)
    .fetch_all(pool)
    .await
}

pub async fn webhook(pool: &PgPool, workspace: Uuid, id: Uuid) -> sqlx::Result<Option<Webhook>> {
    sqlx::query_as(concat!(
        "SELECT ",
        webhook_columns!(),
        " FROM webhook WHERE workspace_id = $1 AND id = $2"
    ))
    .bind(workspace)
    .bind(id)
    .fetch_optional(pool)
    .await
}

/// Workspaces with a webhook that is on.
pub async fn webhook_workspaces(pool: &PgPool) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar("SELECT DISTINCT workspace_id FROM webhook WHERE active")
        .fetch_all(pool)
        .await
}

pub async fn create_webhook(
    pool: &PgPool,
    id: Uuid,
    workspace: Uuid,
    url: &str,
    secret: &str,
    events: &[String],
    by: Uuid,
) -> sqlx::Result<Webhook> {
    sqlx::query_as(concat!(
        "INSERT INTO webhook (id, workspace_id, url, secret, events, created_by)
         VALUES ($1, $2, $3, $4, $5, $6) RETURNING ",
        webhook_columns!(),
        ""
    ))
    .bind(id)
    .bind(workspace)
    .bind(url)
    .bind(secret)
    .bind(events)
    .bind(by)
    .fetch_one(pool)
    .await
}

/// Change what is given; turning a webhook on forgets its failures.
pub async fn update_webhook(
    pool: &PgPool,
    workspace: Uuid,
    id: Uuid,
    url: Option<&str>,
    events: Option<&[String]>,
    active: Option<bool>,
) -> sqlx::Result<Option<Webhook>> {
    sqlx::query_as(concat!(
        "UPDATE webhook SET url = COALESCE($3, url), events = COALESCE($4, events),
                active = COALESCE($5, active),
                failures = CASE WHEN $5 THEN 0 ELSE failures END
         WHERE workspace_id = $1 AND id = $2 RETURNING ",
        webhook_columns!(),
        ""
    ))
    .bind(workspace)
    .bind(id)
    .bind(url)
    .bind(events)
    .bind(active)
    .fetch_optional(pool)
    .await
}

pub async fn delete_webhook(pool: &PgPool, workspace: Uuid, id: Uuid) -> sqlx::Result<bool> {
    Ok(
        sqlx::query("DELETE FROM webhook WHERE workspace_id = $1 AND id = $2")
            .bind(workspace)
            .bind(id)
            .execute(pool)
            .await?
            .rows_affected()
            > 0,
    )
}

/// Queue an event for each of the workspace's webhooks that is on and wants
/// it (`wants` decides from the webhook's events). `payload(delivery id)`
/// makes the body. Returns how many were queued.
pub async fn queue_deliveries(
    pool: &PgPool,
    workspace: Uuid,
    event: &str,
    doc: Option<Uuid>,
    wants: impl Fn(&[String]) -> bool,
    payload: impl Fn(Uuid) -> String,
) -> sqlx::Result<usize> {
    // An event about a doc goes only to webhooks whose maker may open it: a
    // private page is its owner's, a restricted page its list's. A restricted
    // page's own doc may not exist yet; its `page_scope` row says it is one.
    let hooks: Vec<(Uuid, Vec<String>)> = sqlx::query_as(
        "WITH d AS (
            SELECT (SELECT owner_id FROM collab WHERE oid = $2) AS owner,
                   COALESCE((SELECT scope_id FROM collab WHERE oid = $2),
                            (SELECT page_id FROM page_scope WHERE page_id = $2)) AS scope
         )
         SELECT w.id, w.events FROM webhook w, d
         WHERE w.workspace_id = $1 AND w.active
           AND ($2::uuid IS NULL OR (
                (d.owner IS NULL OR d.owner = w.created_by)
                AND (d.scope IS NULL OR (w.created_by IS NOT NULL AND scope_level(d.scope, w.created_by) IS NOT NULL))
           ))",
    )
    .bind(workspace)
    .bind(doc)
    .fetch_all(pool)
    .await?;
    let mut queued = 0;
    for (hook, events) in hooks {
        if !wants(&events) {
            continue;
        }
        let id = Uuid::new_v4();
        queue_delivery(pool, id, hook, event, &payload(id)).await?;
        queued += 1;
    }
    Ok(queued)
}

/// Queue one delivery to one webhook.
pub async fn queue_delivery(
    pool: &PgPool,
    id: Uuid,
    webhook: Uuid,
    event: &str,
    payload: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO webhook_delivery (id, webhook_id, event, payload) VALUES ($1, $2, $3, $4)",
    )
    .bind(id)
    .bind(webhook)
    .bind(event)
    .bind(payload)
    .execute(pool)
    .await?;
    Ok(())
}

/// A delivery to send now.
#[derive(Debug, Clone, FromRow)]
pub struct DueDelivery {
    pub id: Uuid,
    pub webhook_id: Uuid,
    pub event: String,
    pub payload: String,
    pub attempts: i32,
    pub url: String,
    pub secret: String,
}

/// Take up to `limit` deliveries that are due, putting them off by `lease_secs`
/// so no other worker takes them while they are sent.
pub async fn claim_deliveries(
    pool: &PgPool,
    limit: i64,
    lease_secs: f64,
) -> sqlx::Result<Vec<DueDelivery>> {
    sqlx::query_as(
        "WITH due AS (
            SELECT d.id FROM webhook_delivery d JOIN webhook w ON w.id = d.webhook_id
            WHERE d.done_at IS NULL AND d.next_at <= now() AND w.active
            ORDER BY d.next_at LIMIT $1 FOR UPDATE OF d SKIP LOCKED
         )
         UPDATE webhook_delivery d SET next_at = now() + make_interval(secs => $2),
                attempts = d.attempts + 1
         FROM due, webhook w
         WHERE d.id = due.id AND w.id = d.webhook_id
         RETURNING d.id, d.webhook_id, d.event, d.payload, d.attempts, w.url, w.secret",
    )
    .bind(limit)
    .bind(lease_secs)
    .fetch_all(pool)
    .await
}

/// Note how a delivery went. With `retry_in`, it is tried again then;
/// without, it is done (delivered, or given up on).
pub async fn finish_delivery(
    pool: &PgPool,
    id: Uuid,
    delivered: bool,
    status: Option<i32>,
    error: Option<&str>,
    retry_in: Option<f64>,
) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    let hook: Option<Uuid> = sqlx::query_scalar(
        "UPDATE webhook_delivery SET delivered = $2, status = $3, error = $4,
                next_at = CASE WHEN $5::float8 IS NULL THEN next_at ELSE now() + make_interval(secs => $5) END,
                done_at = CASE WHEN $5::float8 IS NULL THEN now() ELSE NULL END
         WHERE id = $1 RETURNING webhook_id",
    )
    .bind(id)
    .bind(delivered)
    .bind(status)
    .bind(error)
    .bind(retry_in)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(hook) = hook {
        if delivered {
            sqlx::query("UPDATE webhook SET failures = 0 WHERE id = $1 AND failures > 0")
                .bind(hook)
                .execute(&mut *tx)
                .await?;
        } else if retry_in.is_none() {
            sqlx::query(
                "UPDATE webhook SET failures = failures + 1,
                        active = active AND failures + 1 < 20
                 WHERE id = $1",
            )
            .bind(hook)
            .execute(&mut *tx)
            .await?;
        }
    }
    tx.commit().await
}

#[derive(Debug, Clone, FromRow)]
pub struct Delivery {
    pub id: Uuid,
    pub event: String,
    pub attempts: i32,
    pub delivered: bool,
    pub done: bool,
    pub status: Option<i32>,
    pub error: Option<String>,
    pub created_at: OffsetDateTime,
    pub next_at: OffsetDateTime,
}

/// A webhook's latest deliveries, newest first.
pub async fn deliveries(pool: &PgPool, webhook: Uuid, limit: i64) -> sqlx::Result<Vec<Delivery>> {
    sqlx::query_as(
        "SELECT id, event, attempts, delivered, done_at IS NOT NULL AS done, status, error,
                created_at, next_at
         FROM webhook_delivery WHERE webhook_id = $1 ORDER BY created_at DESC LIMIT $2",
    )
    .bind(webhook)
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// Forget deliveries finished more than `days` ago.
pub async fn prune_deliveries(pool: &PgPool, days: i64) -> sqlx::Result<u64> {
    Ok(sqlx::query(
        "DELETE FROM webhook_delivery WHERE done_at < now() - make_interval(days => $1::int)",
    )
    .bind(days)
    .execute(pool)
    .await?
    .rows_affected())
}

/// Of these docs, those anyone in their workspace may open (not private), with their kinds.
pub async fn shared_docs(pool: &PgPool, oids: &[Uuid]) -> sqlx::Result<Vec<(Uuid, String)>> {
    sqlx::query_as(
        "SELECT oid, kind::text FROM collab WHERE oid = ANY($1) AND owner_id IS NULL AND deleted_at IS NULL",
    )
    .bind(oids)
    .fetch_all(pool)
    .await
}
