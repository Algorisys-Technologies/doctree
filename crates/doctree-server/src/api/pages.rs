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
use super::store::{NewDoc, Place, Store, new_doc, now_ms};
use super::{ErrorBody, rfc3339};
use crate::AppState;
use crate::access::AccessLevel;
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
    /// In a restricted page's subtree: only the people and groups on its list see it.
    pub restricted: bool,
    /// What the caller may do with it.
    pub access: AccessLevel,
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

/// A restricted page's folder doc, as the caller may see it.
pub(super) struct ScopeFolder {
    pub data: FolderData,
    pub scope: doctree_db::Scope,
    pub level: AccessLevel,
}

/// The folders a member sees: the workspace's, their own private one, and the
/// restricted pages' they may open (each shown under its parent page).
pub(super) struct Folders {
    pub shared: FolderData,
    pub private: Option<FolderData>,
    pub scopes: Vec<ScopeFolder>,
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
        let mut scopes = Vec::new();
        for (scope, level) in
            doctree_db::readable_scopes(store.state.db()?, store.workspace, store.user).await?
        {
            let Some(level) = AccessLevel::parse(&level) else {
                continue;
            };
            if let Some(l) = store.read(scope.folder_oid).await? {
                scopes.push(ScopeFolder {
                    data: folder::read_folder(&l.doc.transact()),
                    scope,
                    level,
                });
            }
        }
        Ok(Self {
            shared,
            private,
            scopes,
            workspace: store.workspace,
            private_root,
        })
    }

    /// The folder holding a page, and where it lives.
    pub fn find(&self, id: &str) -> Option<(&FolderData, Place)> {
        if self.shared.pages.contains_key(id) {
            return Some((&self.shared, Place::Shared));
        }
        if let Some(p) = self.private.as_ref().filter(|p| p.pages.contains_key(id)) {
            return Some((p, Place::Private(self.private_root)));
        }
        self.scopes
            .iter()
            .find(|s| s.data.pages.contains_key(id))
            .map(|s| (&s.data, Place::Scope(s.scope.page_id)))
    }

    /// A live page (not trashed) with where it lives, or 404.
    pub fn live(&self, id: Uuid) -> ApiResult<(&FolderData, Place, &folder::FolderPage)> {
        let id = id.to_string();
        match self.find(&id) {
            Some((f, place)) if !f.is_trashed(&id) => Ok((f, place, &f.pages[&id])),
            _ => Err(no_page()),
        }
    }

    pub fn name_of(&self, id: &str) -> Option<&str> {
        self.find(id).map(|(f, _)| f.pages[id].name.as_str())
    }

    pub(super) fn scope(&self, page: Uuid) -> Option<&ScopeFolder> {
        self.scopes.iter().find(|s| s.scope.page_id == page)
    }

    /// The folder doc of a place.
    pub(super) fn folder_oid(&self, place: Place) -> Uuid {
        match place {
            Place::Shared => self.workspace,
            Place::Private(_) => self.private_root,
            Place::Scope(s) => self.scope(s).map_or(s, |f| f.scope.folder_oid),
        }
    }

    /// The root id of a place's folder: its top pages are this one's children.
    pub(super) fn root_of(&self, place: Place) -> String {
        self.folder_oid(place).to_string()
    }

    /// What the caller may do with pages of a place.
    pub(super) fn level(&self, place: Place) -> AccessLevel {
        match place {
            Place::Scope(s) => self.scope(s).map_or(AccessLevel::View, |f| f.level),
            _ => AccessLevel::Edit,
        }
    }

    /// The place a folder doc is the folder of, if the caller sees it.
    pub(super) fn place_of_folder(&self, folder: Uuid) -> Option<Place> {
        if folder == self.workspace {
            return Some(Place::Shared);
        }
        if folder == self.private_root && self.private.is_some() {
            return Some(Place::Private(self.private_root));
        }
        self.scopes
            .iter()
            .find(|s| s.scope.folder_oid == folder)
            .map(|s| Place::Scope(s.scope.page_id))
    }

    /// Where a restricted page shows: under its parent page when the caller
    /// sees that page, else at the top.
    fn mount_of(&self, s: &ScopeFolder) -> Option<String> {
        let parent = s.scope.parent_id?.to_string();
        let place = self.place_of_folder(s.scope.parent_folder)?;
        let (f, at) = self.find(&parent)?;
        (at == place && !f.is_trashed(&parent)).then_some(parent)
    }

    fn data(&self, place: Place) -> Option<&FolderData> {
        match place {
            Place::Shared => Some(&self.shared),
            Place::Private(_) => self.private.as_ref(),
            Place::Scope(s) => self.scope(s).map(|f| &f.data),
        }
    }

    /// A page's children in the tree: those in its folder, then restricted
    /// pages shown under it (by position).
    fn children(&self, place: Place, id: &str) -> Vec<(Place, String)> {
        let mut out: Vec<(Place, String)> = self
            .data(place)
            .and_then(|f| f.children.get(id))
            .map(|kids| kids.iter().map(|k| (place, k.clone())).collect())
            .unwrap_or_default();
        let top = id == self.root_of(Place::Shared);
        for s in &self.scopes {
            let mount = self.mount_of(s);
            // Shown under its parent, or at the top when the caller does not see the parent.
            if mount.as_deref() == Some(id) || (top && mount.is_none()) {
                out.push((Place::Scope(s.scope.page_id), s.scope.page_id.to_string()));
            }
        }
        out
    }

    fn view(&self, folder: &FolderData, place: Place, id: &str) -> Page {
        let p = &folder.pages[id];
        let parent = match place {
            Place::Scope(s) if s.to_string() == id => self.scope(s).and_then(|f| self.mount_of(f)),
            _ => folder
                .parent
                .get(id)
                .filter(|p| **p != self.root_of(place))
                .cloned(),
        };
        Page {
            id: id.to_owned(),
            parent_id: parent,
            name: p.name.clone(),
            kind: p.kind.clone(),
            icon: p.icon.clone(),
            private: place.is_private(),
            restricted: place.scope().is_some(),
            access: self.level(place),
            created_at: p.created_at.map(rfc3339),
            created_by: p.created_by.clone(),
            markdown: None,
        }
    }

    /// Every live page, parents before children, in the tree's order:
    /// the workspace's tree (restricted pages under their parents), then the
    /// caller's private pages.
    fn walk_all(&self, out: &mut Vec<Page>) {
        let mut seen = std::collections::HashSet::new();
        let mut stack: Vec<(Place, String)> =
            self.children(Place::Shared, &self.root_of(Place::Shared));
        if self.private.is_some() {
            let private = Place::Private(self.private_root);
            stack.extend(self.children(private, &self.root_of(private)));
        }
        stack.reverse();
        while let Some((place, id)) = stack.pop() {
            let Some(folder) = self.data(place) else {
                continue;
            };
            if !seen.insert(id.clone())
                || folder.trash.contains_key(&id)
                || !folder.pages.contains_key(&id)
            {
                continue;
            }
            out.push(self.view(folder, place, &id));
            let mut kids = self.children(place, &id);
            kids.reverse();
            stack.extend(kids);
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
    folders.walk_all(&mut pages);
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
    let (f, place, meta) = folders.live(page)?;
    let mut view = folders.view(f, place, &meta.id);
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
    let (parent, place) = match body.parent_id {
        Some(p) => {
            let (_, place, meta) = folders.live(p)?;
            if meta.kind == "database" {
                return Err(ApiError::bad_request(
                    "bad_parent",
                    "Pages cannot go under a database; add rows to it instead.",
                ));
            }
            (p.to_string(), place)
        }
        None if body.private => {
            let place = Place::Private(caller.user);
            (folders.root_of(place), place)
        }
        None => (folders.root_of(Place::Shared), Place::Shared),
    };
    crate::access::require(Some(folders.level(place)), AccessLevel::Edit)?;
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
    store.create(vec![doc], place).await?;
    let folder_oid = match place {
        Place::Private(_) => ensure_private_folder(&store, &folders).await?,
        _ => folders.folder_oid(place),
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
    let (f, place, _) = folders.live(id)?;
    Ok((
        StatusCode::CREATED,
        Json(folders.view(f, place, &id.to_string())),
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
    let (f, place, _) = folders.live(page)?;
    crate::access::require(Some(folders.level(place)), AccessLevel::Edit)?;
    let id = page.to_string();
    // A restricted page is the top of its own folder doc, and shows in another:
    // it moves there (its scope's parent changes), not in its own folder.
    let mount = folders
        .scope(page)
        .filter(|_| place.scope() == Some(page))
        .map(|s| s.scope.clone());
    let home = match &mount {
        Some(s) => folders
            .place_of_folder(s.parent_folder)
            .ok_or_else(no_page)?,
        None => place,
    };
    if body.parent_id.is_some() || body.to_top {
        crate::access::require(Some(folders.level(home)), AccessLevel::Edit)?;
    }
    let target = match (body.parent_id, body.to_top) {
        (Some(p), _) => {
            let (_, p_place, meta) = folders.live(p)?;
            if p_place != home {
                return Err(ApiError::bad_request(
                    "cross_folder",
                    "Moving a page between shared, private and restricted pages is done in the app.",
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
        (None, true) => Some(folders.root_of(home)),
        (None, false) => None,
    };
    let after = body.after_id.map(|a| a.to_string());
    let name = body.name.as_deref().map(|n| clip(n, MAX_NAME));
    let icon = body.icon.as_deref().map(|i| clip(i, 16));
    let folder_oid = folders.folder_oid(place);
    let move_here = if mount.is_some() {
        None
    } else {
        target.clone()
    };
    store
        .edit(folder_oid, |doc| {
            let maps = folder::folder_maps(doc);
            let mut txn = doc.transact_mut();
            folder::update_page(&mut txn, &maps, &id, name.as_deref(), icon.as_deref());
            if let Some(to) = &move_here {
                folder::move_page(&mut txn, &maps, &id, to, after.as_deref());
            }
            Ok(())
        })
        .await?;
    if let (Some(_), Some(to)) = (&mount, &target) {
        // Shown last among the parent's children.
        let parent = (to != &folders.root_of(home))
            .then(|| to.parse())
            .transpose()
            .map_err(|_| no_page())?;
        doctree_db::move_scope(state.db()?, workspace, page, parent, now_ms()).await?;
        crate::access::changed(&state, workspace);
    }
    let folders = Folders::load(&store).await?;
    let (f, place, _) = folders.live(page)?;
    Ok(Json(folders.view(f, place, &id)))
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
    let Some((f, place)) = folders.find(&id) else {
        return Err(no_page());
    };
    if trashed && f.is_trashed(&id) || !trashed && !f.trash.contains_key(&id) {
        return Err(no_page());
    }
    crate::access::require(Some(folders.level(place)), AccessLevel::Edit)?;
    let folder_oid = folders.folder_oid(place);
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
    let (f, place, meta) = folders.live(page)?;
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
            store.create(vec![d], place).await?;
        }
    }
    let mut view = folders.view(f, place, &meta.id);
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
