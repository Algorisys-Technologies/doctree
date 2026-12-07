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
    sqlx::query_as("SELECT id, email, name, password_hash FROM app_user WHERE lower(email) = lower($1)")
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

/// Insert a user; `Ok(None)` when the email is taken.
pub async fn create_user(
    tx: &mut Transaction<'_, Postgres>,
    email: &str,
    name: &str,
    password_hash: &str,
) -> sqlx::Result<Option<User>> {
    sqlx::query_as(
        "INSERT INTO app_user (id, email, name, password_hash) VALUES ($1, $2, $3, $4)
         ON CONFLICT (email) DO NOTHING
         RETURNING id, email, name, password_hash",
    )
    .bind(Uuid::new_v4())
    .bind(email)
    .bind(name)
    .bind(password_hash)
    .fetch_optional(&mut **tx)
    .await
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
    sqlx::query("INSERT INTO workspace_member (workspace_id, user_id, role) VALUES ($1, $2, 'owner')")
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
pub async fn member_role(pool: &PgPool, workspace: Uuid, user: Uuid) -> sqlx::Result<Option<String>> {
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
}

pub async fn members(pool: &PgPool, workspace: Uuid) -> sqlx::Result<Vec<Member>> {
    sqlx::query_as(
        "SELECT u.id AS user_id, u.email, u.name, m.role::text AS role
         FROM workspace_member m JOIN app_user u ON u.id = m.user_id
         WHERE m.workspace_id = $1 ORDER BY m.joined_at",
    )
    .bind(workspace)
    .fetch_all(pool)
    .await
}

/// Add (or change the role of) a member. `role` is "member" or "guest".
pub async fn upsert_member(pool: &PgPool, workspace: Uuid, user: Uuid, role: &str) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO workspace_member (workspace_id, user_id, role) VALUES ($1, $2, $3::member_role)
         ON CONFLICT (workspace_id, user_id) DO UPDATE SET role = EXCLUDED.role
         WHERE workspace_member.role <> 'owner'",
    )
    .bind(workspace)
    .bind(user)
    .bind(role)
    .execute(pool)
    .await?;
    Ok(())
}

// ---- collaborative docs -------------------------------------------------

#[derive(Debug, Clone, FromRow)]
pub struct CollabHead {
    pub workspace_id: Uuid,
    pub kind: String,
    pub state: Vec<u8>,
    pub compacted_seq: i64,
}

pub async fn collab_head(pool: &PgPool, oid: Uuid) -> sqlx::Result<Option<CollabHead>> {
    sqlx::query_as(
        "SELECT workspace_id, kind::text AS kind, state, compacted_seq FROM collab WHERE oid = $1 AND deleted_at IS NULL",
    )
    .bind(oid)
    .fetch_optional(pool)
    .await
}

/// Make sure a doc row exists (empty state). Returns the workspace it belongs to.
pub async fn ensure_collab(pool: &PgPool, oid: Uuid, workspace: Uuid, kind: &str) -> sqlx::Result<Uuid> {
    let row: (Uuid,) = sqlx::query_as(
        "INSERT INTO collab (oid, workspace_id, kind, state, state_vector) VALUES ($1, $2, $3::collab_kind, '', '')
         ON CONFLICT (oid) DO UPDATE SET oid = EXCLUDED.oid
         RETURNING workspace_id",
    )
    .bind(oid)
    .bind(workspace)
    .bind(kind)
    .fetch_one(pool)
    .await?;
    Ok(row.0)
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

/// Docs worth compacting: many pending updates, or quiet for `idle_secs`.
pub async fn compaction_candidates(pool: &PgPool, min_updates: i64, idle_secs: f64) -> sqlx::Result<Vec<Uuid>> {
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

/// Lock a doc for compaction and read its state plus pending updates.
pub async fn lock_for_compaction(
    tx: &mut Transaction<'_, Postgres>,
    oid: Uuid,
) -> sqlx::Result<Option<(Vec<u8>, Vec<(i64, Vec<u8>)>)>> {
    let head: Option<(Vec<u8>,)> = sqlx::query_as("SELECT state FROM collab WHERE oid = $1 FOR UPDATE")
        .bind(oid)
        .fetch_optional(&mut **tx)
        .await?;
    let Some((state,)) = head else { return Ok(None) };
    let updates = sqlx::query_as("SELECT seq, update FROM collab_update WHERE oid = $1 ORDER BY seq")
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
