//! Pages published to the web. A member publishes a page and gets a link with
//! an unguessable slug; anyone with the link can read the page, with no
//! account. Readers get the page's content as it is now (ProseMirror JSON,
//! never the doc's history), and the pictures in it.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

use crate::AppState;
use crate::auth::AuthUser;
use crate::error::{ApiError, ApiResult};

/// Reads of one published page allowed per minute (it is public: this caps the load).
const READS_PER_MINUTE: usize = 600;

#[derive(Serialize)]
pub struct Slug {
    slug: String,
}

fn new_slug() -> String {
    let mut buf = [0u8; 16];
    getrandom::fill(&mut buf).expect("the OS random source failed");
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

/// `POST /workspaces/{id}/pages/{page}/publish`: publish a page (or get its link again).
pub async fn publish(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path((workspace, page)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<Slug>> {
    crate::guests::require_member(&state, workspace, user).await?;
    let db = state.db()?;
    let head = doctree_db::collab_head(db, page)
        .await?
        .filter(|h| h.workspace_id == workspace)
        .ok_or_else(|| ApiError::not_found("page_not_found", "No such page."))?;
    if head.kind != "document" {
        return Err(ApiError::bad_request(
            "not_a_document",
            "Only pages of text can be published.",
        ));
    }
    // Publishing shows the page to anyone: only those who may edit it do.
    let level = crate::access::doc_level(&state, head.owner_id, head.scope_id, user).await?;
    if level.is_none() {
        return Err(ApiError::not_found("page_not_found", "No such page."));
    }
    crate::access::require(level, crate::access::AccessLevel::Edit)?;
    let slug = doctree_db::publish(db, page, workspace, &new_slug(), user).await?;
    crate::audit::record(
        &state,
        workspace,
        Some(user),
        "page.published",
        serde_json::json!({"page": page, "slug": slug}),
    )
    .await;
    Ok(Json(Slug { slug }))
}

/// `DELETE /workspaces/{id}/pages/{page}/publish`: take a page off the web.
pub async fn unpublish(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path((workspace, page)): Path<(Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    crate::guests::require_member(&state, workspace, user).await?;
    doctree_db::unpublish(state.db()?, page, workspace).await?;
    crate::audit::record(
        &state,
        workspace,
        Some(user),
        "page.unpublished",
        serde_json::json!({"page": page}),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
pub struct PublishedPage {
    oid: Uuid,
    slug: String,
}

/// `GET /workspaces/{id}/published`: the workspace's published pages.
pub async fn list(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path(workspace): Path<Uuid>,
) -> ApiResult<Json<Vec<PublishedPage>>> {
    crate::guests::require_member(&state, workspace, user).await?;
    let pages = doctree_db::published_in(state.db()?, workspace).await?;
    Ok(Json(
        pages
            .into_iter()
            .map(|p| PublishedPage {
                oid: p.oid,
                slug: p.slug,
            })
            .collect(),
    ))
}

#[derive(Serialize)]
pub struct PublicPage {
    name: String,
    icon: String,
    doc: Value,
    /// The content of the page's synced blocks, by doc id.
    synced: std::collections::HashMap<String, Value>,
}

/// Synced blocks a published page shows at most.
const MAX_SYNCED: usize = 100;

/// The doc ids of the synced blocks in a page's JSON, once each.
fn synced_refs(doc: &Value, out: &mut Vec<Uuid>) {
    match doc {
        Value::Object(node) => {
            let attrs = node.get("attrs");
            let attr = |k: &str| attrs.and_then(|a| a.get(k)).and_then(Value::as_str);
            if node.get("type").and_then(Value::as_str) == Some("embed")
                && attr("kind") == Some("synced")
                && let Some(id) = attr("ref").and_then(|r| Uuid::parse_str(r).ok())
                && !out.contains(&id)
            {
                out.push(id);
            }
            if let Some(c) = node.get("content") {
                synced_refs(c, out);
            }
        }
        Value::Array(items) => items.iter().for_each(|i| synced_refs(i, out)),
        _ => {}
    }
}

/// The content of the synced blocks a page shows, as the publisher may read them.
async fn synced_content(
    state: &AppState,
    published: &doctree_db::Published,
    doc: &Value,
) -> ApiResult<std::collections::HashMap<String, Value>> {
    let mut refs = Vec::new();
    synced_refs(doc, &mut refs);
    refs.truncate(MAX_SYNCED);
    let db = state.db()?;
    let mut out = std::collections::HashMap::new();
    for oid in refs {
        let updates = doctree_db::pending_updates(db, oid).await?;
        let Some(head) = doctree_db::collab_head(db, oid).await? else {
            continue;
        };
        // Only synced blocks' docs of this workspace: never another page in their place.
        if head.workspace_id != published.workspace_id
            || head.kind != "block"
            || crate::access::doc_level(state, head.owner_id, head.scope_id, published.published_by)
                .await?
                .is_none()
        {
            continue;
        }
        let logs: Vec<Vec<u8>> = updates.into_iter().map(|(_, u)| u).collect();
        let json =
            tokio::task::spawn_blocking(move || doctree_collab::page_json(&head.state, &logs))
                .await
                .map_err(ApiError::internal)?
                .map_err(ApiError::internal)?;
        out.insert(oid.to_string(), json);
    }
    Ok(out)
}

/// The published page behind a slug, if it may still be shown.
async fn find(state: &AppState, slug: &str) -> ApiResult<(doctree_db::Published, PublicPage)> {
    let gone = || ApiError::not_found("not_published", "This page is not published.");
    if slug.len() > 64
        || !state.limits.allow(
            &format!("public:{slug}"),
            READS_PER_MINUTE,
            std::time::Duration::from_secs(60),
        )
    {
        return Err(if slug.len() > 64 {
            gone()
        } else {
            crate::auth::too_many()
        });
    }
    let db = state.db()?;
    let published = doctree_db::published_by_slug(db, slug)
        .await?
        .ok_or_else(gone)?;
    // Still a member (who left cannot keep publishing), and still allowed to open the page.
    if doctree_db::member_role(db, published.workspace_id, published.published_by)
        .await?
        .is_none_or(|r| r == "guest")
    {
        return Err(gone());
    }
    let updates = doctree_db::pending_updates(db, published.oid).await?;
    let head = doctree_db::collab_head(db, published.oid)
        .await?
        .ok_or_else(gone)?;
    if crate::access::doc_level(state, head.owner_id, head.scope_id, published.published_by)
        .await?
        .is_none()
    {
        return Err(gone());
    }
    // The name comes from the folder the page is in: the workspace's, the
    // publisher's private one, or its restricted page's.
    let oid = published.oid.to_string();
    let mut meta = None;
    let mut folders = vec![
        published.workspace_id,
        crate::private::private_folder_id(published.workspace_id, published.published_by),
    ];
    if let Some(scope) = head.scope_id
        && let Some(s) = doctree_db::scope(db, published.workspace_id, scope).await?
    {
        folders.insert(0, s.folder_oid);
    }
    for folder in folders {
        let folder_updates: Vec<Vec<u8>> = doctree_db::pending_updates(db, folder)
            .await?
            .into_iter()
            .map(|(_, u)| u)
            .collect();
        let Some(folder_head) = doctree_db::collab_head(db, folder).await? else {
            continue;
        };
        let id = oid.clone();
        let found = tokio::task::spawn_blocking(move || {
            doctree_collab::page_meta(&folder_head.state, &folder_updates, &id)
        })
        .await
        .map_err(ApiError::internal)?
        .map_err(ApiError::internal)?;
        if found.is_some() {
            meta = found;
            break;
        }
    }
    let meta = meta.filter(|m| !m.trashed).ok_or_else(gone)?;
    let logs: Vec<Vec<u8>> = updates.into_iter().map(|(_, u)| u).collect();
    let doc = tokio::task::spawn_blocking(move || doctree_collab::page_json(&head.state, &logs))
        .await
        .map_err(ApiError::internal)?
        .map_err(ApiError::internal)?;
    let synced = synced_content(state, &published, &doc).await?;
    Ok((
        published,
        PublicPage {
            name: meta.name,
            icon: meta.icon,
            doc,
            synced,
        },
    ))
}

/// `GET /public/{slug}`: a published page, for anyone.
pub async fn read(State(state): State<AppState>, Path(slug): Path<String>) -> ApiResult<Response> {
    let (_, page) = find(&state, &slug).await?;
    let mut headers = HeaderMap::new();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    Ok((headers, Json(page)).into_response())
}

/// `GET /public/{slug}/files/{file}`: a picture of a published page (only one the page shows).
pub async fn file(
    State(state): State<AppState>,
    Path((slug, file)): Path<(String, Uuid)>,
) -> ApiResult<Response> {
    let (published, page) = find(&state, &slug).await?;
    let src = format!("doctree-file:{}/{file}", published.workspace_id);
    if !shows_file(&page.doc, &src) && !page.synced.values().any(|d| shows_file(d, &src)) {
        return Err(ApiError::not_found("file_not_found", "No such file."));
    }
    let row = doctree_db::file(state.db()?, published.workspace_id, file)
        .await?
        .ok_or_else(|| ApiError::not_found("file_not_found", "No such file."))?;
    // Short: unpublishing should take effect soon.
    crate::files::serve(&state, &row, "public, max-age=300").await
}

/// Whether an image or file block of the page has this `src`.
fn shows_file(doc: &Value, src: &str) -> bool {
    match doc {
        Value::Object(node) => {
            (matches!(
                node.get("type").and_then(Value::as_str),
                Some("image" | "file")
            ) && node
                .get("attrs")
                .and_then(|a| a.get("src"))
                .and_then(Value::as_str)
                == Some(src))
                || node.get("content").is_some_and(|c| shows_file(c, src))
        }
        Value::Array(items) => items.iter().any(|i| shows_file(i, src)),
        _ => false,
    }
}
