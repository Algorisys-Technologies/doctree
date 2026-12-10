//! The public API, `/api/v1`: what other apps use to read and write a
//! workspace. Callers send an API token (made in the app) or a session token.
//! The OpenAPI description is at `/api/v1/openapi.json`.
//!
//! Writes go through the same docs the app edits: the server makes the change
//! as a Yjs update, stores it, and relays it to everyone who has the page open.

pub mod caller;
pub mod confluence;
pub mod confluence_xml;
pub mod databases;
pub mod groups;
pub mod notion;
pub mod pages;
pub mod permissions;
pub mod reminders;
pub mod store;

use axum::extract::{Path, Query, State};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityScheme};
use utoipa::{IntoParams, Modify, OpenApi, ToSchema};
use uuid::Uuid;

use crate::AppState;
use crate::error::ApiResult;
use caller::Caller;

/// An error: a stable code for programs and a message for people.
#[derive(Debug, Serialize, ToSchema)]
pub struct ErrorBody {
    pub error: String,
    pub message: String,
}

/// ms since 1970 as RFC 3339 (UTC, to the millisecond).
pub fn rfc3339(ms: f64) -> String {
    let t = time::OffsetDateTime::from_unix_timestamp_nanos((ms * 1_000_000.0) as i128)
        .unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    t.format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Me {
    /// Who the caller acts as.
    pub user_id: Uuid,
    pub name: String,
    /// A bot of a workspace token.
    pub bot: bool,
    /// The workspace the token is for (null for a session, which may use any of the user's).
    pub workspace_id: Option<Uuid>,
    pub can_write: bool,
}

#[utoipa::path(
    get,
    path = "/api/v1/me",
    tag = "workspace",
    responses((status = 200, body = Me), (status = 401, body = ErrorBody)),
    security(("token" = []))
)]
/// Who this token acts as, and where.
pub async fn me(State(state): State<AppState>, caller: Caller) -> ApiResult<Json<Me>> {
    let db = state.db()?;
    let (name, bot): (String, bool) =
        doctree_db::sqlx::query_as("SELECT name, bot FROM app_user WHERE id = $1")
            .bind(caller.user)
            .fetch_one(db)
            .await?;
    Ok(Json(Me {
        user_id: caller.user,
        name,
        bot,
        workspace_id: caller.token_workspace,
        can_write: caller.can_write,
    }))
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct Preferences {
    /// `system` (follow the device), `light` or `dark`. The apps show it on every device.
    pub appearance: String,
}

#[utoipa::path(
    get,
    path = "/api/v1/me/preferences",
    tag = "workspace",
    responses((status = 200, body = Preferences), (status = 401, body = ErrorBody)),
    security(("token" = []))
)]
/// The caller's preferences.
pub async fn preferences(
    State(state): State<AppState>,
    caller: Caller,
) -> ApiResult<Json<Preferences>> {
    Ok(Json(Preferences {
        appearance: doctree_db::user_appearance(state.db()?, caller.user).await?,
    }))
}

#[utoipa::path(
    patch,
    path = "/api/v1/me/preferences",
    tag = "workspace",
    request_body = Preferences,
    responses((status = 200, body = Preferences), (status = 400, body = ErrorBody), (status = 401, body = ErrorBody)),
    security(("token" = []))
)]
/// Change the caller's preferences (a read-only token cannot).
pub async fn set_preferences(
    State(state): State<AppState>,
    caller: Caller,
    Json(body): Json<Preferences>,
) -> ApiResult<Json<Preferences>> {
    if !caller.can_write {
        return Err(crate::error::ApiError::forbidden());
    }
    let appearance = crate::auth::appearance_of(&body.appearance)?;
    doctree_db::set_user_appearance(state.db()?, caller.user, appearance).await?;
    Ok(Json(Preferences {
        appearance: appearance.into(),
    }))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Member {
    pub user_id: Uuid,
    pub name: String,
    pub email: String,
    /// owner, admin, member or guest.
    pub role: String,
    pub bot: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct RoleChange {
    /// `admin` or `member`.
    pub role: String,
}

#[utoipa::path(
    patch,
    path = "/api/v1/workspaces/{workspace}/members/{user}",
    tag = "workspace",
    params(("workspace" = Uuid, Path), ("user" = Uuid, Path)),
    request_body = RoleChange,
    responses(
        (status = 200, body = Member),
        (status = 400, body = ErrorBody, description = "Not admin or member, or the person is the owner, a guest or a bot"),
        (status = 403, body = ErrorBody, description = "Only the owner changes roles")
    ),
    security(("token" = []))
)]
/// Make a member an admin, or an admin a member again. Owner only.
pub async fn set_role(
    State(state): State<AppState>,
    caller: Caller,
    Path((workspace, user)): Path<(Uuid, Uuid)>,
    Json(body): Json<RoleChange>,
) -> ApiResult<Json<Member>> {
    use crate::error::ApiError;
    caller.check_write(&state, workspace).await?;
    if crate::workspaces::require_role(&state, workspace, caller.user).await? != "owner" {
        return Err(ApiError::forbidden());
    }
    let db = state.db()?;
    let Some(before) = doctree_db::set_member_role(db, workspace, user, &body.role).await? else {
        return Err(ApiError::bad_request(
            "bad_role",
            "Only members and admins change roles, to \"admin\" or \"member\".",
        ));
    };
    let m = doctree_db::members(db, workspace)
        .await?
        .into_iter()
        .find(|m| m.user_id == user)
        .ok_or_else(ApiError::forbidden)?;
    if before != body.role {
        crate::audit::record(
            &state,
            workspace,
            Some(caller.user),
            "member.role_changed",
            serde_json::json!({"user": user, "email": m.email, "from": before, "to": body.role}),
        )
        .await;
    }
    Ok(Json(Member {
        user_id: m.user_id,
        name: m.name,
        email: m.email,
        role: m.role,
        bot: m.bot,
    }))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct OwnerChange {
    /// The member or admin who becomes the owner.
    pub user_id: Uuid,
}

#[utoipa::path(
    put,
    path = "/api/v1/workspaces/{workspace}/owner",
    tag = "workspace",
    params(("workspace" = Uuid, Path)),
    request_body = OwnerChange,
    responses(
        (status = 204, description = "They own it now; the caller is an admin"),
        (status = 400, body = ErrorBody, description = "Not a member or admin of the workspace, a bot, or the caller"),
        (status = 403, body = ErrorBody, description = "Only the owner hands the workspace over")
    ),
    security(("token" = []))
)]
/// Hand the workspace over to a member or admin. The owner becomes an admin.
/// Owner only, and not with an API token.
pub async fn transfer_owner(
    State(state): State<AppState>,
    caller: Caller,
    Path(workspace): Path<Uuid>,
    Json(body): Json<OwnerChange>,
) -> ApiResult<axum::http::StatusCode> {
    use crate::error::ApiError;
    caller.check_write(&state, workspace).await?;
    if caller.token_workspace.is_some()
        || crate::workspaces::require_role(&state, workspace, caller.user).await? != "owner"
    {
        return Err(ApiError::forbidden());
    }
    let db = state.db()?;
    if !doctree_db::transfer_owner(db, workspace, caller.user, body.user_id).await? {
        return Err(ApiError::bad_request(
            "bad_owner",
            "Hand the workspace over to one of its members or admins.",
        ));
    }
    let email = doctree_db::members(db, workspace)
        .await?
        .into_iter()
        .find(|m| m.user_id == body.user_id)
        .map(|m| m.email);
    crate::access::changed(&state, workspace);
    crate::audit::record(
        &state,
        workspace,
        Some(caller.user),
        "member.made_owner",
        serde_json::json!({"user": body.user_id, "email": email}),
    )
    .await;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

#[utoipa::path(
    delete,
    path = "/api/v1/workspaces/{workspace}/members/{user}",
    tag = "workspace",
    params(("workspace" = Uuid, Path), ("user" = Uuid, Path)),
    responses(
        (status = 204, description = "Removed (or left)"),
        (status = 400, body = ErrorBody, description = "The owner, or a bot (delete its token instead)"),
        (status = 403, body = ErrorBody, description = "Admins remove members and guests; the owner removes anyone"),
        (status = 404, body = ErrorBody, description = "Not in the workspace")
    ),
    security(("token" = []))
)]
/// Take someone out of the workspace, or leave it (your own id). Their groups,
/// restricted pages' entries, shared pages, personal API tokens, reminders and
/// inbox go with it; their private pages stay, for if they are invited again.
/// Their open connections close.
pub async fn remove_member(
    State(state): State<AppState>,
    caller: Caller,
    Path((workspace, user)): Path<(Uuid, Uuid)>,
) -> ApiResult<axum::http::StatusCode> {
    use crate::error::ApiError;
    caller.check_write(&state, workspace).await?;
    let mine = crate::workspaces::require_role(&state, workspace, caller.user).await?;
    let db = state.db()?;
    let target = doctree_db::members(db, workspace)
        .await?
        .into_iter()
        .find(|m| m.user_id == user)
        .ok_or_else(|| {
            ApiError::not_found("not_a_member", "This person is not in the workspace.")
        })?;
    let leaving = user == caller.user;
    if target.role == "owner" {
        return Err(ApiError::bad_request(
            "owner",
            "The owner cannot leave or be removed.",
        ));
    }
    if target.bot {
        return Err(ApiError::bad_request(
            "bot",
            "A bot goes with its API token: delete the token instead.",
        ));
    }
    let allowed = leaving
        || mine == "owner"
        || (mine == "admin" && matches!(target.role.as_str(), "member" | "guest"));
    if !allowed {
        return Err(ApiError::new(
            axum::http::StatusCode::FORBIDDEN,
            "cannot_remove",
            "Admins remove members and guests; only the owner removes admins.",
        ));
    }
    let mut tx = db.begin().await?;
    let removed = doctree_db::remove_member(&mut tx, workspace, user).await?;
    tx.commit().await?;
    if removed.is_none() {
        return Err(ApiError::not_found(
            "not_a_member",
            "This person is not in the workspace.",
        ));
    }
    crate::access::changed(&state, workspace);
    crate::audit::record(
        &state,
        workspace,
        Some(caller.user),
        if leaving {
            "member.left"
        } else {
            "member.removed"
        },
        serde_json::json!({"user": user, "email": target.email, "role": target.role}),
    )
    .await;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/api/v1/workspaces/{workspace}/members",
    tag = "workspace",
    params(("workspace" = Uuid, Path)),
    responses((status = 200, body = Vec<Member>), (status = 403, body = ErrorBody)),
    security(("token" = []))
)]
/// The workspace's members, for person fields.
pub async fn members(
    State(state): State<AppState>,
    caller: Caller,
    Path(workspace): Path<Uuid>,
) -> ApiResult<Json<Vec<Member>>> {
    caller.check(&state, workspace).await?;
    Ok(Json(
        doctree_db::members(state.db()?, workspace)
            .await?
            .into_iter()
            .map(|m| Member {
                user_id: m.user_id,
                name: m.name,
                email: m.email,
                role: m.role,
                bot: m.bot,
            })
            .collect(),
    ))
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct SearchQuery {
    /// Words to find; the last may be the start of a word.
    pub q: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SearchHit {
    pub page_id: Uuid,
    pub name: String,
    /// Some text around the match.
    pub snippet: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SearchResults {
    pub hits: Vec<SearchHit>,
}

#[utoipa::path(
    get,
    path = "/api/v1/workspaces/{workspace}/search",
    tag = "workspace",
    params(("workspace" = Uuid, Path), SearchQuery),
    responses((status = 200, body = SearchResults)),
    security(("token" = []))
)]
/// Pages whose text matches, best first (at most 30). Text is indexed a few seconds after it changes.
pub async fn search(
    State(state): State<AppState>,
    caller: Caller,
    Path(workspace): Path<Uuid>,
    Query(q): Query<SearchQuery>,
) -> ApiResult<Json<SearchResults>> {
    caller.check(&state, workspace).await?;
    let Some(tsquery) = crate::search::to_tsquery(&q.q) else {
        return Ok(Json(SearchResults { hits: vec![] }));
    };
    let found = doctree_db::search(state.db()?, workspace, caller.user, &tsquery, 30).await?;
    let store = store::Store {
        state: &state,
        workspace,
        user: caller.user,
    };
    let folders = pages::Folders::load(&store).await?;
    let hits = found
        .into_iter()
        .filter_map(|h| {
            let id = h.oid.to_string();
            let (f, _) = folders.find(&id)?;
            if f.is_trashed(&id) {
                return None;
            }
            Some(SearchHit {
                page_id: h.oid,
                name: f.pages[&id].name.clone(),
                snippet: h.snippet.replace(['\u{2}', '\u{3}'], ""),
            })
        })
        .collect();
    Ok(Json(SearchResults { hits }))
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct PreviewQuery {
    /// An http(s) address.
    pub url: String,
}

#[utoipa::path(
    get,
    path = "/api/v1/workspaces/{workspace}/link-preview",
    tag = "workspace",
    params(("workspace" = Uuid, Path), PreviewQuery),
    responses(
        (status = 200, body = crate::preview::LinkPreview),
        (status = 400, body = ErrorBody, description = "Not a public http(s) address"),
        (status = 502, body = ErrorBody, description = "The site did not answer well")
    ),
    security(("token" = []))
)]
/// A web page's title, description, picture and icon, for bookmarks.
pub async fn link_preview(
    State(state): State<AppState>,
    caller: Caller,
    Path(workspace): Path<Uuid>,
    Query(q): Query<PreviewQuery>,
) -> ApiResult<Json<crate::preview::LinkPreview>> {
    use crate::error::ApiError;
    use crate::preview::PreviewError;
    caller.check(&state, workspace).await?;
    if !state.limits.allow(
        &format!("preview:{}", caller.user),
        60,
        std::time::Duration::from_secs(60),
    ) {
        return Err(ApiError::new(
            axum::http::StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "Too many previews. Wait a little and try again.",
        ));
    }
    match crate::preview::preview(&q.url).await {
        Ok(p) => Ok(Json(p)),
        Err(PreviewError::BadUrl) => Err(ApiError::bad_request(
            "bad_url",
            "Give an http or https address (on the usual ports).",
        )),
        Err(PreviewError::Blocked) => Err(ApiError::bad_request(
            "blocked_url",
            "That address is not a public web site.",
        )),
        Err(PreviewError::Unreachable(why)) => Err(ApiError::new(
            axum::http::StatusCode::BAD_GATEWAY,
            "unreachable",
            format!("Could not read the page: {why}."),
        )),
    }
}

struct TokenAuth;

impl Modify for TokenAuth {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        let components = openapi.components.get_or_insert_with(Default::default);
        components.add_security_scheme(
            "token",
            SecurityScheme::Http(
                HttpBuilder::new()
                    .scheme(HttpAuthScheme::Bearer)
                    .description(Some(
                        "An API token from Settings → API tokens (dt_…), or a session's access token.",
                    ))
                    .build(),
            ),
        );
    }
}

#[derive(OpenApi)]
#[openapi(
    info(
        title = "Doctree API",
        version = "1",
        description = "Read and write a Doctree workspace: pages as Markdown, databases with their rows. \
Changes show at once to everyone who has the page open. Errors are `{\"error\": code, \"message\": text}`."
    ),
    paths(
        me,
        preferences,
        set_preferences,
        members,
        set_role,
        remove_member,
        transfer_owner,
        groups::list,
        groups::create,
        groups::rename,
        groups::delete,
        groups::add_member,
        groups::remove_member,
        search,
        link_preview,
        crate::backup::backup,
        crate::audit::list,
        crate::webhooks::list,
        crate::webhooks::create,
        crate::webhooks::update,
        crate::webhooks::delete,
        crate::webhooks::deliveries,
        crate::webhooks::test,
        crate::backup::restore,
        pages::list,
        pages::get,
        pages::export,
        pages::create,
        notion::import,
        confluence::import,
        pages::update,
        pages::trash,
        pages::restore,
        pages::replace_content,
        permissions::scopes,
        permissions::get,
        permissions::set,
        pages::append_content,
        databases::get,
        databases::rows,
        databases::row,
        databases::row_body,
        databases::replace_row_body,
        databases::append_row_body,
        databases::create_rows,
        databases::update_row,
        databases::delete_row,
        databases::create_field,
        databases::update_field,
        databases::delete_field,
        databases::create_view,
        databases::update_view,
        databases::delete_view,
        reminders::list,
        reminders::create,
        reminders::delete,
    ),
    modifiers(&TokenAuth),
    tags(
        (name = "workspace", description = "Who you are, members and search"),
        (name = "groups", description = "Groups of members, for restricted pages"),
        (name = "pages", description = "The page tree and documents"),
        (name = "permissions", description = "Restricted pages: who may open, comment on and edit them"),
        (name = "databases", description = "Fields, views and rows"),
        (name = "reminders", description = "Your reminders about pages and dates in rows"),
    )
)]
pub struct ApiDoc;

async fn openapi() -> Json<utoipa::openapi::OpenApi> {
    Json(ApiDoc::openapi())
}

/// The routes, to nest at `/api/v1`.
pub fn routes() -> Router<AppState> {
    let ws = "/workspaces/{workspace}";
    Router::new()
        .route("/openapi.json", get(openapi))
        .route("/me", get(me))
        .route("/me/preferences", get(preferences).patch(set_preferences))
        .route(&format!("{ws}/members"), get(members))
        .route(
            &format!("{ws}/members/{{user}}"),
            patch(set_role).delete(remove_member),
        )
        .route(&format!("{ws}/owner"), axum::routing::put(transfer_owner))
        .route(
            &format!("{ws}/groups"),
            get(groups::list).post(groups::create),
        )
        .route(
            &format!("{ws}/groups/{{group}}"),
            patch(groups::rename).delete(groups::delete),
        )
        .route(
            &format!("{ws}/groups/{{group}}/members/{{user}}"),
            axum::routing::put(groups::add_member).delete(groups::remove_member),
        )
        .route(&format!("{ws}/search"), get(search))
        .route(&format!("{ws}/link-preview"), get(link_preview))
        .route(&format!("{ws}/backup"), get(crate::backup::backup))
        .route(&format!("{ws}/audit"), get(crate::audit::list))
        .route(
            &format!("{ws}/webhooks"),
            get(crate::webhooks::list).post(crate::webhooks::create),
        )
        .route(
            &format!("{ws}/webhooks/{{webhook}}"),
            patch(crate::webhooks::update).delete(crate::webhooks::delete),
        )
        .route(
            &format!("{ws}/webhooks/{{webhook}}/deliveries"),
            get(crate::webhooks::deliveries),
        )
        .route(
            &format!("{ws}/webhooks/{{webhook}}/test"),
            post(crate::webhooks::test),
        )
        .route(
            "/workspaces/restore",
            post(crate::backup::restore).layer(axum::extract::DefaultBodyLimit::disable()),
        )
        .route(&format!("{ws}/pages"), get(pages::list).post(pages::create))
        .route(
            &format!("{ws}/import/notion"),
            post(notion::import).layer(axum::extract::DefaultBodyLimit::max(notion::MAX_EXPORT)),
        )
        .route(
            &format!("{ws}/import/confluence"),
            post(confluence::import)
                .layer(axum::extract::DefaultBodyLimit::max(confluence::MAX_EXPORT)),
        )
        .route(
            &format!("{ws}/pages/{{page}}"),
            get(pages::get).patch(pages::update).delete(pages::trash),
        )
        .route(&format!("{ws}/pages/{{page}}/export"), get(pages::export))
        .route(
            &format!("{ws}/pages/{{page}}/restore"),
            post(pages::restore),
        )
        .route(&format!("{ws}/scopes"), get(permissions::scopes))
        .route(
            &format!("{ws}/pages/{{page}}/permissions"),
            get(permissions::get).put(permissions::set),
        )
        .route(
            &format!("{ws}/pages/{{page}}/content"),
            post(pages::append_content).put(pages::replace_content),
        )
        .route(&format!("{ws}/databases/{{database}}"), get(databases::get))
        .route(
            &format!("{ws}/databases/{{database}}/rows"),
            get(databases::rows).post(databases::create_rows),
        )
        .route(
            &format!("{ws}/databases/{{database}}/rows/{{row}}"),
            get(databases::row)
                .patch(databases::update_row)
                .delete(databases::delete_row),
        )
        .route(
            &format!("{ws}/databases/{{database}}/rows/{{row}}/body"),
            get(databases::row_body)
                .put(databases::replace_row_body)
                .post(databases::append_row_body),
        )
        .route(
            &format!("{ws}/databases/{{database}}/fields"),
            post(databases::create_field),
        )
        .route(
            &format!("{ws}/databases/{{database}}/fields/{{field}}"),
            axum::routing::patch(databases::update_field).delete(databases::delete_field),
        )
        .route(
            &format!("{ws}/databases/{{database}}/views"),
            post(databases::create_view),
        )
        .route(
            &format!("{ws}/databases/{{database}}/views/{{view}}"),
            axum::routing::patch(databases::update_view).delete(databases::delete_view),
        )
        .route(
            &format!("{ws}/reminders"),
            get(reminders::list).post(reminders::create),
        )
        .route(
            &format!("{ws}/reminders/{{reminder}}"),
            axum::routing::delete(reminders::delete),
        )
}
