//! Pages: the tree, documents as Markdown, and creating, moving and trashing.

use std::collections::HashMap;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use doctree_collab::folder::{self, FolderData, NewPage};
use doctree_collab::markdown::{self, MarkdownOptions, escape_text};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;
use yrs::{Doc, Transact};

use super::caller::Caller;
use super::databases::{FieldInput, new_field};
use super::store::{NewDoc, Store, new_doc, now_ms};
use super::{ErrorBody, rfc3339};
use crate::AppState;
use crate::error::{ApiError, ApiResult};

/// A page in the tree.
#[derive(Debug, Serialize, ToSchema)]
pub struct Page {
    pub id: String,
    /// The page it is under; null at the top of the workspace (or of the caller's private pages).
    pub parent_id: Option<String>,
    pub name: String,
    /// `space`, `document` or `database`.
    pub kind: String,
    pub icon: String,
    /// Only the caller can see it.
    pub private: bool,
    pub created_at: Option<String>,
    pub created_by: Option<String>,
    /// A document's content (in `GET /pages/{page}` only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub markdown: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PageList {
    /// Every page not in the trash, parents before their children, in the tree's order.
    pub pages: Vec<Page>,
}

/// The two folders a member sees: the workspace's, and their own private one.
pub(super) struct Folders {
    pub shared: FolderData,
    pub private: Option<FolderData>,
    pub workspace: Uuid,
    pub private_root: Uuid,
}

impl Folders {
    pub async fn load(store: &Store<'_>) -> ApiResult<Self> {
        let shared = store
            .read(store.workspace)
            .await?
            .map(|l| folder::read_folder(&l.doc.transact()))
            .unwrap_or_default();
        let private_root = crate::private::private_folder_id(store.workspace, store.user);
        let private = store
            .read(private_root)
            .await?
            .filter(|l| l.owner == Some(store.user))
            .map(|l| folder::read_folder(&l.doc.transact()));
        Ok(Self {
            shared,
            private,
            workspace: store.workspace,
            private_root,
        })
    }

    /// The folder holding a page, and whether it is the private one.
    pub fn find(&self, id: &str) -> Option<(&FolderData, bool)> {
        if self.shared.pages.contains_key(id) {
            return Some((&self.shared, false));
        }
        self.private
            .as_ref()
            .filter(|p| p.pages.contains_key(id))
            .map(|p| (p, true))
    }

    /// A live page (not trashed) with what it is, or 404.
    pub fn live(&self, id: Uuid) -> ApiResult<(&FolderData, bool, &folder::FolderPage)> {
        let id = id.to_string();
        match self.find(&id) {
            Some((f, private)) if !f.is_trashed(&id) => Ok((f, private, &f.pages[&id])),
            _ => Err(no_page()),
        }
    }

    pub fn name_of(&self, id: &str) -> Option<&str> {
        self.find(id).map(|(f, _)| f.pages[id].name.as_str())
    }

    pub(super) fn root_of(&self, private: bool) -> String {
        if private {
            self.private_root
        } else {
            self.workspace
        }
        .to_string()
    }

    fn view(&self, folder: &FolderData, private: bool, id: &str) -> Page {
        let p = &folder.pages[id];
        let parent = folder
            .parent
            .get(id)
            .filter(|p| **p != self.root_of(private))
            .cloned();
        Page {
            id: id.to_owned(),
            parent_id: parent,
            name: p.name.clone(),
            kind: p.kind.clone(),
            icon: p.icon.clone(),
            private,
            created_at: p.created_at.map(rfc3339),
            created_by: p.created_by.clone(),
            markdown: None,
        }
    }

    fn walk(&self, folder: &FolderData, private: bool, out: &mut Vec<Page>) {
        let mut stack: Vec<String> = folder
            .children
            .get(&self.root_of(private))
            .cloned()
            .unwrap_or_default();
        stack.reverse();
        let mut seen = std::collections::HashSet::new();
        while let Some(id) = stack.pop() {
            if !seen.insert(id.clone())
                || folder.trash.contains_key(&id)
                || !folder.pages.contains_key(&id)
            {
                continue;
            }
            out.push(self.view(folder, private, &id));
            if let Some(kids) = folder.children.get(&id) {
                stack.extend(kids.iter().rev().cloned());
            }
        }
    }
}

pub(super) fn no_page() -> ApiError {
    ApiError::not_found("no_page", "There is no such page.")
}

/// The Markdown of a page, its synced blocks' content included.
pub(super) async fn page_markdown(
    store: &Store<'_>,
    doc: &Doc,
    folders: &Folders,
) -> ApiResult<String> {
    let refs: Vec<Uuid> = {
        let content = doc.get_or_insert_xml_fragment("content");
        let txn = doc.transact();
        markdown::synced_blocks(&content, &txn)
            .iter()
            .filter_map(|r| Uuid::parse_str(r).ok())
            .collect()
    };
    let mut synced = HashMap::new();
    if !refs.is_empty() {
        // Only synced blocks' docs: a page's id in a synced block's place shows nothing.
        let kinds = doctree_db::collab_kinds(store.state.db()?, &refs).await?;
        let blocks: Vec<Uuid> = refs
            .into_iter()
            .filter(|r| {
                kinds
                    .get(r)
                    .is_some_and(|(ws, k)| *ws == store.workspace && k == "block")
            })
            .collect();
        for (oid, block) in store.read_many(&blocks, Doc::clone).await? {
            // A synced block inside a synced block is not followed.
            synced.insert(
                oid.to_string(),
                document_markdown(&block, folders, &HashMap::new()),
            );
        }
    }
    Ok(document_markdown(doc, folders, &synced))
}

/// The Markdown of a document, with mentions of pages as their names and
/// synced blocks as `synced` has them (by doc id).
pub(super) fn document_markdown(
    doc: &Doc,
    folders: &Folders,
    synced: &HashMap<String, String>,
) -> String {
    let content = doc.get_or_insert_xml_fragment("content");
    let txn = doc.transact();
    let mention = |kind: &str, id: &str, label: &str| {
        Some(escape_text(if kind == "page" {
            folders
                .name_of(id)
                .filter(|n| !n.is_empty())
                .unwrap_or(label)
        } else {
            label
        }))
    };
    let embed = |kind: &str, id: &str| {
        if kind == "synced" {
            synced
                .get(id)
                .map(|md| md.trim_end().to_owned())
                .unwrap_or_default()
        } else if kind == "page" {
            format!(
                "📄 {}",
                escape_text(
                    folders
                        .name_of(id)
                        .filter(|n| !n.is_empty())
                        .unwrap_or("Untitled")
                )
            )
        } else {
            String::new()
        }
    };
    markdown::content_markdown(
        &content,
        &txn,
        &MarkdownOptions {
            embed: &embed,
            mention: &mention,
        },
    )
}

#[utoipa::path(
    get,
    path = "/api/v1/workspaces/{workspace}/pages",
    tag = "pages",
    params(("workspace" = Uuid, Path, description = "Workspace id")),
    responses((status = 200, body = PageList), (status = 403, body = ErrorBody)),
    security(("token" = []))
)]
/// The page tree, flat.
pub async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Path(workspace): Path<Uuid>,
) -> ApiResult<Json<PageList>> {
    caller.check(&state, workspace).await?;
    let store = Store {
        state: &state,
        workspace,
        user: caller.user,
    };
    let folders = Folders::load(&store).await?;
    let mut pages = Vec::new();
    folders.walk(&folders.shared, false, &mut pages);
    if let Some(p) = &folders.private {
        folders.walk(p, true, &mut pages);
    }
    Ok(Json(PageList { pages }))
}

#[utoipa::path(
    get,
    path = "/api/v1/workspaces/{workspace}/pages/{page}",
    tag = "pages",
    params(("workspace" = Uuid, Path), ("page" = Uuid, Path)),
    responses((status = 200, body = Page), (status = 404, body = ErrorBody)),
    security(("token" = []))
)]
/// A page; a document comes with its content as Markdown.
pub async fn get(
    State(state): State<AppState>,
    caller: Caller,
    Path((workspace, page)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<Page>> {
    caller.check(&state, workspace).await?;
    let store = Store {
        state: &state,
        workspace,
        user: caller.user,
    };
    let folders = Folders::load(&store).await?;
    let (f, private, meta) = folders.live(page)?;
    let mut view = folders.view(f, private, &meta.id);
    if meta.kind == "document" {
        let md = match store.read(page).await? {
            Some(l) => page_markdown(&store, &l.doc, &folders).await?,
            None => String::new(),
        };
        view.markdown = Some(md);
    }
    Ok(Json(view))
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
pub struct ExportQuery {
    /// `html` (a standalone page, pictures included) or `markdown`.
    pub format: Option<String>,
}

#[utoipa::path(
    get,
    path = "/api/v1/workspaces/{workspace}/pages/{page}/export",
    tag = "pages",
    params(("workspace" = Uuid, Path), ("page" = Uuid, Path), ExportQuery),
    responses(
        (status = 200, description = "The page as a file to save", content_type = "text/html"),
        (status = 400, body = ErrorBody, description = "Not a document, or an unknown format"),
        (status = 404, body = ErrorBody)
    ),
    security(("token" = []))
)]
/// A document as a file: standalone HTML (to read, print or save as PDF) or Markdown.
pub async fn export(
    State(state): State<AppState>,
    caller: Caller,
    Path((workspace, page)): Path<(Uuid, Uuid)>,
    axum::extract::Query(q): axum::extract::Query<ExportQuery>,
) -> ApiResult<axum::response::Response> {
    use axum::http::{HeaderValue, header};
    use axum::response::IntoResponse;
    caller.check(&state, workspace).await?;
    let html = match q.format.as_deref().unwrap_or("html") {
        "html" => true,
        "markdown" | "md" => false,
        _ => {
            return Err(ApiError::bad_request(
                "bad_format",
                "Ask for format=html or format=markdown.",
            ));
        }
    };
    let store = Store {
        state: &state,
        workspace,
        user: caller.user,
    };
    let folders = Folders::load(&store).await?;
    let (_, _, meta) = folders.live(page)?;
    if meta.kind != "document" {
        return Err(ApiError::bad_request(
            "not_a_document",
            "Only documents are exported this way: read a database's rows instead.",
        ));
    }
    let name = folders.name_of(&meta.id).unwrap_or_default().to_owned();
    let md = match store.read(page).await? {
        Some(l) => page_markdown(&store, &l.doc, &folders).await?,
        None => String::new(),
    };
    let stem: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == ' ' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect::<String>()
        .trim()
        .chars()
        .take(80)
        .collect();
    let stem = if stem.is_empty() {
        "Untitled".to_owned()
    } else {
        stem
    };
    let (body, kind, ext) = if html {
        let pictures =
            crate::export::stored_pictures(&state, workspace, &crate::export::pictures(&md)).await;
        (
            crate::export::page_html(&name, &md, &pictures),
            "text/html; charset=utf-8",
            "html",
        )
    } else {
        (
            format!("# {}\n\n{md}", escape_text(&name)),
            "text/markdown; charset=utf-8",
            "md",
        )
    };
    let mut res = body.into_response();
    let headers = res.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
    if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{stem}.{ext}\"")) {
        headers.insert(header::CONTENT_DISPOSITION, v);
    }
    // Opened from the API's address, it must not run as the app's page.
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'none'; img-src data: https: http:; style-src 'unsafe-inline'; sandbox",
        ),
    );
    Ok(res)
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewPageBody {
    /// The page to put it under. Without one it goes at the top: of the
    /// workspace, or of the caller's private pages with `private`.
    pub parent_id: Option<Uuid>,
    #[serde(default)]
    pub private: bool,
    pub name: String,
    /// `document` (the default) or `database`.
    #[serde(default = "document")]
    pub kind: String,
    #[serde(default)]
    pub icon: String,
    /// A document's content.
    pub markdown: Option<String>,
    /// A database's fields besides its title (`Name`).
    #[serde(default)]
    pub fields: Vec<FieldInput>,
    /// The title field's name, for a database (default `Name`).
    pub title_field: Option<String>,
}

fn document() -> String {
    "document".into()
}

/// The longest name or icon kept.
const MAX_NAME: usize = 500;
/// The most Markdown taken at once.
pub(super) const MAX_MARKDOWN: usize = 1_000_000;

fn clip(s: &str, max: usize) -> String {
    s.trim().chars().take(max).collect()
}

pub(super) fn markdown_blocks(md: &str) -> ApiResult<Vec<markdown::Block>> {
    if md.len() > MAX_MARKDOWN {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "too_large",
            "Send at most 1 MB of Markdown at once.",
        ));
    }
    Ok(markdown::markdown_blocks(md, &["page"]))
}

#[utoipa::path(
    post,
    path = "/api/v1/workspaces/{workspace}/pages",
    tag = "pages",
    params(("workspace" = Uuid, Path)),
    request_body = NewPageBody,
    responses((status = 201, body = Page), (status = 400, body = ErrorBody)),
    security(("token" = []))
)]
/// Make a document (from Markdown) or a database (with fields).
pub async fn create(
    State(state): State<AppState>,
    caller: Caller,
    Path(workspace): Path<Uuid>,
    Json(body): Json<NewPageBody>,
) -> ApiResult<(StatusCode, Json<Page>)> {
    caller.check_write(&state, workspace).await?;
    let store = Store {
        state: &state,
        workspace,
        user: caller.user,
    };
    let folders = Folders::load(&store).await?;
    let (parent, private) = match body.parent_id {
        Some(p) => {
            let (_, private, meta) = folders.live(p)?;
            if meta.kind == "database" {
                return Err(ApiError::bad_request(
                    "bad_parent",
                    "Pages cannot go under a database; add rows to it instead.",
                ));
            }
            (p.to_string(), private)
        }
        None => (folders.root_of(body.private), body.private),
    };
    let id = Uuid::new_v4();
    let user = caller.user.to_string();
    let now = now_ms();
    let doc = match body.kind.as_str() {
        "document" => {
            let blocks = markdown_blocks(body.markdown.as_deref().unwrap_or(""))?;
            new_doc(id, "document", |doc| {
                let content = doc.get_or_insert_xml_fragment("content");
                markdown::write_blocks(&mut doc.transact_mut(), &content, 0, &blocks);
            })
        }
        "database" => {
            let mut fields = Vec::new();
            for f in &body.fields {
                fields.push(new_field(f, None)?);
            }
            let title = clip(body.title_field.as_deref().unwrap_or("Name"), MAX_NAME);
            new_doc(id, "database", |doc| {
                let maps = doctree_collab::database::database_maps(doc);
                let mut txn = doc.transact_mut();
                doctree_collab::database::init_database(
                    &mut txn,
                    &maps,
                    if title.is_empty() { "Name" } else { &title },
                );
                for f in &fields {
                    doctree_collab::database::add_field(&mut txn, &maps, f);
                }
            })
        }
        _ => {
            return Err(ApiError::bad_request(
                "bad_kind",
                "A page's kind is \"document\" or \"database\".",
            ));
        }
    };
    let kind: &'static str = doc.kind;
    store
        .create(vec![doc], private.then_some(caller.user))
        .await?;
    let folder_oid = if private {
        ensure_private_folder(&store, &folders).await?
    } else {
        workspace
    };
    let name = clip(&body.name, MAX_NAME);
    let icon = clip(&body.icon, 16);
    store
        .edit(folder_oid, |doc| {
            let f = folder::folder_maps(doc);
            let page = NewPage {
                id: &id.to_string(),
                parent: &parent,
                name: &name,
                kind,
                icon: &icon,
                after: None,
            };
            folder::add_page(&mut doc.transact_mut(), &f, &page, &user, now);
            Ok(())
        })
        .await?;
    let folders = Folders::load(&store).await?;
    let (f, private, _) = folders.live(id)?;
    Ok((
        StatusCode::CREATED,
        Json(folders.view(f, private, &id.to_string())),
    ))
}

/// The caller's private folder doc, made if they never had one.
pub(super) async fn ensure_private_folder(store: &Store<'_>, folders: &Folders) -> ApiResult<Uuid> {
    if folders.private.is_none() {
        let db = store.state.db()?;
        doctree_db::ensure_collab(db, folders.private_root, store.workspace, "folder").await?;
        doctree_db::own_folder(db, folders.private_root, store.user).await?;
    }
    Ok(folders.private_root)
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct PageChange {
    pub name: Option<String>,
    pub icon: Option<String>,
    /// Move it under this page (in the same folder: shared or private).
    pub parent_id: Option<Uuid>,
    /// With `parent_id`: after this page among the new parent's children (else last).
    pub after_id: Option<Uuid>,
    /// With no `parent_id`: move it to the top level.
    #[serde(default)]
    pub to_top: bool,
}

#[utoipa::path(
    patch,
    path = "/api/v1/workspaces/{workspace}/pages/{page}",
    tag = "pages",
    params(("workspace" = Uuid, Path), ("page" = Uuid, Path)),
    request_body = PageChange,
    responses((status = 200, body = Page), (status = 400, body = ErrorBody), (status = 404, body = ErrorBody)),
    security(("token" = []))
)]
/// Rename a page, change its icon, or move it.
pub async fn update(
    State(state): State<AppState>,
    caller: Caller,
    Path((workspace, page)): Path<(Uuid, Uuid)>,
    Json(body): Json<PageChange>,
) -> ApiResult<Json<Page>> {
    caller.check_write(&state, workspace).await?;
    let store = Store {
        state: &state,
        workspace,
        user: caller.user,
    };
    let folders = Folders::load(&store).await?;
    let (f, private, _) = folders.live(page)?;
    let id = page.to_string();
    let target = match (body.parent_id, body.to_top) {
        (Some(p), _) => {
            let (_, p_private, meta) = folders.live(p)?;
            if p_private != private {
                return Err(ApiError::bad_request(
                    "cross_folder",
                    "Moving a page between private and shared pages is done in the app.",
                ));
            }
            if p == page || f.is_ancestor(&id, &p.to_string()) {
                return Err(ApiError::bad_request(
                    "bad_parent",
                    "A page cannot go under itself.",
                ));
            }
            if meta.kind == "database" {
                return Err(ApiError::bad_request(
                    "bad_parent",
                    "Pages cannot go under a database.",
                ));
            }
            Some(p.to_string())
        }
        (None, true) => Some(folders.root_of(private)),
        (None, false) => None,
    };
    let after = body.after_id.map(|a| a.to_string());
    let name = body.name.as_deref().map(|n| clip(n, MAX_NAME));
    let icon = body.icon.as_deref().map(|i| clip(i, 16));
    let folder_oid = if private {
        folders.private_root
    } else {
        workspace
    };
    store
        .edit(folder_oid, |doc| {
            let maps = folder::folder_maps(doc);
            let mut txn = doc.transact_mut();
            folder::update_page(&mut txn, &maps, &id, name.as_deref(), icon.as_deref());
            if let Some(to) = &target {
                folder::move_page(&mut txn, &maps, &id, to, after.as_deref());
            }
            Ok(())
        })
        .await?;
    let folders = Folders::load(&store).await?;
    let (f, private, _) = folders.live(page)?;
    Ok(Json(folders.view(f, private, &id)))
}

async fn set_trashed(
    state: &AppState,
    caller: &Caller,
    workspace: Uuid,
    page: Uuid,
    trashed: bool,
) -> ApiResult<()> {
    caller.check_write(state, workspace).await?;
    let store = Store {
        state,
        workspace,
        user: caller.user,
    };
    let folders = Folders::load(&store).await?;
    let id = page.to_string();
    let Some((f, private)) = folders.find(&id) else {
        return Err(no_page());
    };
    if trashed && f.is_trashed(&id) || !trashed && !f.trash.contains_key(&id) {
        return Err(no_page());
    }
    let folder_oid = if private {
        folders.private_root
    } else {
        workspace
    };
    let user = caller.user.to_string();
    store
        .edit(folder_oid, |doc| {
            let maps = folder::folder_maps(doc);
            let mut txn = doc.transact_mut();
            if trashed {
                folder::move_to_trash(&mut txn, &maps, &id, &user, now_ms());
            } else {
                folder::restore(&mut txn, &maps, &id);
            }
            Ok(())
        })
        .await
}

#[utoipa::path(
    delete,
    path = "/api/v1/workspaces/{workspace}/pages/{page}",
    tag = "pages",
    params(("workspace" = Uuid, Path), ("page" = Uuid, Path)),
    responses((status = 204), (status = 404, body = ErrorBody)),
    security(("token" = []))
)]
/// Move a page (and everything under it) to the trash.
pub async fn trash(
    State(state): State<AppState>,
    caller: Caller,
    Path((workspace, page)): Path<(Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    set_trashed(&state, &caller, workspace, page, true).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/api/v1/workspaces/{workspace}/pages/{page}/restore",
    tag = "pages",
    params(("workspace" = Uuid, Path), ("page" = Uuid, Path)),
    responses((status = 204), (status = 404, body = ErrorBody)),
    security(("token" = []))
)]
/// Take a page out of the trash.
pub async fn restore(
    State(state): State<AppState>,
    caller: Caller,
    Path((workspace, page)): Path<(Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    set_trashed(&state, &caller, workspace, page, false).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct ContentBody {
    pub markdown: String,
}

async fn write_content(
    state: &AppState,
    caller: &Caller,
    workspace: Uuid,
    page: Uuid,
    md: &str,
    replace: bool,
) -> ApiResult<Page> {
    caller.check_write(state, workspace).await?;
    let store = Store {
        state,
        workspace,
        user: caller.user,
    };
    let folders = Folders::load(&store).await?;
    let (f, private, meta) = folders.live(page)?;
    if meta.kind != "document" {
        return Err(ApiError::bad_request(
            "not_a_document",
            "Only documents have Markdown content.",
        ));
    }
    let blocks = markdown_blocks(md)?;
    let fill = |doc: &Doc| {
        let content = doc.get_or_insert_xml_fragment("content");
        let mut txn = doc.transact_mut();
        if replace {
            markdown::clear_content(&mut txn, &content);
        }
        let at = yrs::XmlFragment::len(&content, &txn);
        markdown::write_blocks(&mut txn, &content, at, &blocks);
    };
    match store.read(page).await? {
        Some(_) => {
            store
                .edit(page, |doc| {
                    fill(doc);
                    Ok(())
                })
                .await?
        }
        // A page whose doc was never opened: make it.
        None => {
            let d: NewDoc = new_doc(page, "document", fill);
            store
                .create(vec![d], private.then_some(caller.user))
                .await?;
        }
    }
    let mut view = folders.view(f, private, &meta.id);
    view.markdown = match store.read(page).await? {
        Some(l) => Some(page_markdown(&store, &l.doc, &folders).await?),
        None => None,
    };
    Ok(view)
}

#[utoipa::path(
    put,
    path = "/api/v1/workspaces/{workspace}/pages/{page}/content",
    tag = "pages",
    params(("workspace" = Uuid, Path), ("page" = Uuid, Path)),
    request_body = ContentBody,
    responses((status = 200, body = Page), (status = 400, body = ErrorBody)),
    security(("token" = []))
)]
/// Replace a document's content with Markdown.
pub async fn replace_content(
    State(state): State<AppState>,
    caller: Caller,
    Path((workspace, page)): Path<(Uuid, Uuid)>,
    Json(body): Json<ContentBody>,
) -> ApiResult<Json<Page>> {
    Ok(Json(
        write_content(&state, &caller, workspace, page, &body.markdown, true).await?,
    ))
}

#[utoipa::path(
    post,
    path = "/api/v1/workspaces/{workspace}/pages/{page}/content",
    tag = "pages",
    params(("workspace" = Uuid, Path), ("page" = Uuid, Path)),
    request_body = ContentBody,
    responses((status = 200, body = Page), (status = 400, body = ErrorBody)),
    security(("token" = []))
)]
/// Add Markdown at the end of a document.
pub async fn append_content(
    State(state): State<AppState>,
    caller: Caller,
    Path((workspace, page)): Path<(Uuid, Uuid)>,
    Json(body): Json<ContentBody>,
) -> ApiResult<Json<Page>> {
    Ok(Json(
        write_content(&state, &caller, workspace, page, &body.markdown, false).await?,
    ))
}
