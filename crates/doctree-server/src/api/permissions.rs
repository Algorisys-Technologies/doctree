//! Restricted pages: who may open a page and everything under it.
//!
//! Restricting a page moves its subtree out of the folder doc it is in, into a
//! folder doc of its own that only the people and groups on its list (and the
//! workspace's owner and admins) may open, and tags each of its docs with it.
//! Unrestricting moves it back. Owners, admins and anyone who may edit a page
//! manage its list.

use std::collections::HashMap;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use doctree_collab::folder;
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;
use uuid::Uuid;
use yrs::Transact;

use super::ErrorBody;
use super::caller::Caller;
use super::pages::Folders;
use super::store::{Place, Store, now_ms};
use crate::AppState;
use crate::access::AccessLevel;
use crate::error::{ApiError, ApiResult};

/// Most people and groups on one list.
const MAX_LIST: usize = 500;

/// A restricted page the caller may open, and where it shows in the tree.
#[derive(Debug, Serialize, ToSchema)]
pub struct ScopeView {
    pub page_id: Uuid,
    /// The folder doc holding its subtree.
    pub folder_id: Uuid,
    /// The folder doc it shows in: the workspace's (its id), or another restricted page's.
    pub parent_folder: Uuid,
    /// The page it shows under; null: the top of that folder.
    pub parent_id: Option<Uuid>,
    /// Its order among the restricted pages shown under the same page.
    pub position: f64,
    pub access: AccessLevel,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ScopeList {
    pub scopes: Vec<ScopeView>,
}

/// Someone, or a group, on a restricted page's list.
#[derive(Debug, Serialize, ToSchema)]
pub struct Grant {
    /// `person` or `group`.
    pub kind: String,
    pub id: Uuid,
    pub name: String,
    /// A person's email.
    pub email: Option<String>,
    pub level: AccessLevel,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Permissions {
    pub page_id: Uuid,
    /// The page has its own list.
    pub restricted: bool,
    /// The restricted page above it whose list says who may open it, if any.
    pub restricted_by: Option<Uuid>,
    /// The list that applies (its own, or `restricted_by`'s). Empty: every member.
    pub access: Vec<Grant>,
    /// For a restricted page inside another restricted page: that page.
    pub outer: Option<Uuid>,
    /// People also need to be able to open `outer` (and the levels of both
    /// count: the lower one applies).
    pub inherit: bool,
    /// What the caller may do with the page.
    pub your_access: AccessLevel,
    /// Whether the caller may change who may open it.
    pub can_manage: bool,
}

/// Someone, or a group, to put on a list: a person by id or email, or a group by id.
#[derive(Debug, Deserialize, ToSchema)]
pub struct GrantInput {
    pub user_id: Option<Uuid>,
    pub email: Option<String>,
    pub group_id: Option<Uuid>,
    pub level: AccessLevel,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct PermissionsChange {
    /// true: only the people and groups in `access` (and owners and admins)
    /// may open the page and everything under it. false: as the page above it.
    pub restricted: bool,
    #[serde(default)]
    pub access: Vec<GrantInput>,
    /// With `restricted`: people also need to be able to open the restricted
    /// page this one is inside, if any. Left out: unchanged (new: false).
    #[serde(default)]
    pub inherit: Option<bool>,
}

fn store<'a>(state: &'a AppState, workspace: Uuid, user: Uuid) -> Store<'a> {
    Store {
        state,
        workspace,
        user,
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/workspaces/{workspace}/scopes",
    tag = "permissions",
    params(("workspace" = Uuid, Path)),
    responses((status = 200, body = ScopeList), (status = 403, body = ErrorBody)),
    security(("token" = []))
)]
/// The restricted pages the caller may open (the app opens their folder docs).
pub async fn scopes(
    State(state): State<AppState>,
    caller: Caller,
    Path(workspace): Path<Uuid>,
) -> ApiResult<Json<ScopeList>> {
    caller.check(&state, workspace).await?;
    let scopes = doctree_db::readable_scopes(state.db()?, workspace, caller.user)
        .await?
        .into_iter()
        .filter_map(|(s, level)| {
            Some(ScopeView {
                page_id: s.page_id,
                folder_id: s.folder_oid,
                parent_folder: s.parent_folder,
                parent_id: s.parent_id,
                position: s.position,
                access: AccessLevel::parse(&level)?,
            })
        })
        .collect();
    Ok(Json(ScopeList { scopes }))
}

/// A list as people and groups with their names.
async fn grants(state: &AppState, workspace: Uuid, scope: Uuid) -> ApiResult<Vec<Grant>> {
    let db = state.db()?;
    let people: HashMap<Uuid, doctree_db::Member> = doctree_db::members(db, workspace)
        .await?
        .into_iter()
        .map(|m| (m.user_id, m))
        .collect();
    let groups: HashMap<Uuid, String> = doctree_db::groups(db, workspace)
        .await?
        .into_iter()
        .map(|g| (g.id, g.name))
        .collect();
    Ok(doctree_db::scope_access(db, scope)
        .await?
        .into_iter()
        .filter_map(|a| {
            let level = AccessLevel::parse(&a.level)?;
            match (a.user_id, a.group_id) {
                (Some(u), _) => people.get(&u).map(|m| Grant {
                    kind: "person".into(),
                    id: u,
                    name: m.name.clone(),
                    email: Some(m.email.clone()),
                    level,
                }),
                (None, Some(g)) => groups.get(&g).map(|name| Grant {
                    kind: "group".into(),
                    id: g,
                    name: name.clone(),
                    email: None,
                    level,
                }),
                _ => None,
            }
        })
        .collect())
}

/// Whether the caller may change who may open pages of `place`.
async fn may_manage(
    state: &AppState,
    workspace: Uuid,
    user: Uuid,
    level: AccessLevel,
) -> ApiResult<bool> {
    let role = crate::workspaces::require_role(state, workspace, user).await?;
    Ok(crate::workspaces::is_admin(&role) || level == AccessLevel::Edit)
}

#[utoipa::path(
    get,
    path = "/api/v1/workspaces/{workspace}/pages/{page}/permissions",
    tag = "permissions",
    params(("workspace" = Uuid, Path), ("page" = Uuid, Path)),
    responses((status = 200, body = Permissions), (status = 404, body = ErrorBody)),
    security(("token" = []))
)]
/// Who may open a page: its own list, the list of a restricted page above
/// it, or (empty) every member.
pub async fn get(
    State(state): State<AppState>,
    caller: Caller,
    Path((workspace, page)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<Permissions>> {
    caller.check(&state, workspace).await?;
    let store = store(&state, workspace, caller.user);
    let folders = Folders::load(&store).await?;
    let (_, place, _) = folders.live(page)?;
    let level = folders.level(place);
    let scope = place.scope();
    let access = match scope {
        Some(s) => grants(&state, workspace, s).await?,
        None => Vec::new(),
    };
    let db = state.db()?;
    let (outer, inherit) = match doctree_db::scope(db, workspace, page).await? {
        Some(own) => (
            doctree_db::scope_of_folder(db, own.parent_folder)
                .await?
                .map(|s| s.page_id),
            doctree_db::scope_inherits(db, page).await?,
        ),
        None => (None, false),
    };
    Ok(Json(Permissions {
        page_id: page,
        restricted: scope == Some(page),
        restricted_by: scope.filter(|s| *s != page),
        access,
        outer,
        inherit,
        your_access: level,
        can_manage: !place.is_private()
            && may_manage(&state, workspace, caller.user, level).await?,
    }))
}

/// A list as given, checked: members (not guests) by id or email, and the
/// workspace's groups. The person changing it stays on it with Edit, so they
/// do not shut themselves out (owners and admins always may open it).
async fn list_input(
    state: &AppState,
    workspace: Uuid,
    user: Uuid,
    input: &[GrantInput],
) -> ApiResult<Vec<doctree_db::AccessEntry>> {
    if input.len() > MAX_LIST {
        return Err(ApiError::bad_request(
            "too_many",
            format!("A list has at most {MAX_LIST} people and groups."),
        ));
    }
    let db = state.db()?;
    let members: Vec<doctree_db::Member> = doctree_db::members(db, workspace)
        .await?
        .into_iter()
        .filter(|m| m.role != "guest")
        .collect();
    let groups: Vec<Uuid> = doctree_db::groups(db, workspace)
        .await?
        .into_iter()
        .map(|g| g.id)
        .collect();
    let mut people: HashMap<Uuid, AccessLevel> = HashMap::new();
    let mut by_group: HashMap<Uuid, AccessLevel> = HashMap::new();
    for g in input {
        match (g.user_id, g.email.as_deref(), g.group_id) {
            (None, None, Some(group)) => {
                if !groups.contains(&group) {
                    return Err(ApiError::bad_request(
                        "no_group",
                        "There is no such group in this workspace.",
                    ));
                }
                let l = by_group.entry(group).or_insert(g.level);
                *l = (*l).max(g.level);
            }
            (id, email, None) if id.is_some() || email.is_some() => {
                let found = members.iter().find(|m| {
                    id == Some(m.user_id)
                        || email.is_some_and(|e| m.email.eq_ignore_ascii_case(e.trim()))
                });
                let Some(m) = found else {
                    return Err(ApiError::bad_request(
                        "not_a_member",
                        format!(
                            "\"{}\" is not a member of this workspace (guests are shared single pages instead).",
                            email
                                .map(str::to_owned)
                                .or(id.map(|i| i.to_string()))
                                .unwrap_or_default()
                        ),
                    ));
                };
                let l = people.entry(m.user_id).or_insert(g.level);
                *l = (*l).max(g.level);
            }
            _ => {
                return Err(ApiError::bad_request(
                    "bad_grant",
                    "Give each entry a user_id or email, or a group_id, and a level.",
                ));
            }
        }
    }
    people.insert(user, AccessLevel::Edit);
    let mut out: Vec<doctree_db::AccessEntry> = people
        .into_iter()
        .map(|(u, l)| doctree_db::AccessEntry {
            user_id: Some(u),
            group_id: None,
            level: l.as_str().into(),
        })
        .collect();
    out.extend(by_group.into_iter().map(|(g, l)| doctree_db::AccessEntry {
        user_id: None,
        group_id: Some(g),
        level: l.as_str().into(),
    }));
    Ok(out)
}

/// The scope a place is in (None: the workspace's tree).
fn scope_of(place: Place) -> Option<Uuid> {
    place.scope()
}

#[utoipa::path(
    put,
    path = "/api/v1/workspaces/{workspace}/pages/{page}/permissions",
    tag = "permissions",
    params(("workspace" = Uuid, Path), ("page" = Uuid, Path)),
    request_body = PermissionsChange,
    responses(
        (status = 200, body = Permissions),
        (status = 400, body = ErrorBody, description = "A private page, or an entry that is not a member or group"),
        (status = 403, body = ErrorBody, description = "Only owners, admins and people who may edit the page"),
        (status = 404, body = ErrorBody)
    ),
    security(("token" = []))
)]
/// Restrict a page (and everything under it) to people and groups, change
/// its list, or open it to everyone who may open the page above it again.
/// Owners, admins and people who may edit the page.
pub async fn set(
    State(state): State<AppState>,
    caller: Caller,
    Path((workspace, page)): Path<(Uuid, Uuid)>,
    Json(body): Json<PermissionsChange>,
) -> ApiResult<Json<Permissions>> {
    caller.check_write(&state, workspace).await?;
    let user = caller.user;
    let store = store(&state, workspace, user);
    let folders = Folders::load(&store).await?;
    let (_, place, meta) = folders.live(page)?;
    if place.is_private() {
        return Err(ApiError::bad_request(
            "private_page",
            "A private page is yours alone already. Move it to the workspace to share it.",
        ));
    }
    let forbidden = || {
        ApiError::new(
            StatusCode::FORBIDDEN,
            "cannot_manage",
            "Only the workspace's owner and admins, and people who may edit this page, change who may open it.",
        )
    };
    if !may_manage(&state, workspace, user, folders.level(place)).await? {
        return Err(forbidden());
    }
    let is_root = place.scope() == Some(page);
    let db = state.db()?;
    let name = meta.name.clone();
    match (body.restricted, is_root) {
        // A new list for a restricted page.
        (true, true) => {
            let list = list_input(&state, workspace, user, &body.access).await?;
            let mut tx = db.begin().await?;
            doctree_db::set_scope_access(&mut tx, page, &list).await?;
            if let Some(inherit) = body.inherit {
                doctree_db::set_scope_inherit(&mut tx, page, inherit).await?;
            }
            tx.commit().await?;
            crate::access::changed(&state, workspace);
            audit(
                &state,
                workspace,
                user,
                "page.access_changed",
                page,
                &name,
                list.len(),
            )
            .await;
        }
        // Restrict a page: move its subtree to a folder doc of its own.
        (true, false) => {
            let list = list_input(&state, workspace, user, &body.access).await?;
            let from = folders.folder_oid(place);
            let (f, _, _) = folders.live(page)?;
            let parent = f
                .parent
                .get(&page.to_string())
                .filter(|p| **p != from.to_string())
                .and_then(|p| p.parse::<Uuid>().ok());
            let scope = match doctree_db::scope(db, workspace, page).await? {
                // Restricted before, but the move did not finish: finish it.
                Some(s) => {
                    let mut tx = db.begin().await?;
                    doctree_db::set_scope_access(&mut tx, page, &list).await?;
                    tx.commit().await?;
                    s
                }
                None => {
                    let s = doctree_db::Scope {
                        page_id: page,
                        // A new folder doc each time: one left from an earlier restriction
                        // is deleted, and devices may still hold copies of it.
                        folder_oid: Uuid::new_v4(),
                        parent_folder: from,
                        parent_id: parent,
                        position: now_ms(),
                    };
                    let mut tx = db.begin().await?;
                    doctree_db::create_scope(&mut tx, workspace, &s, &list, user).await?;
                    if let Some(inherit) = body.inherit {
                        doctree_db::set_scope_inherit(&mut tx, page, inherit).await?;
                    }
                    tx.commit().await?;
                    s
                }
            };
            // Connections learn of the new restricted page before its docs move in.
            crate::access::changed(&state, workspace);
            move_subtree(&store, page, from, scope.folder_oid, None).await?;
            place_subtree(
                &state,
                &store,
                workspace,
                scope.folder_oid,
                page,
                Some(page),
                user,
            )
            .await?;
            audit(
                &state,
                workspace,
                user,
                "page.restricted",
                page,
                &name,
                list.len(),
            )
            .await;
        }
        // Open it again: move its subtree back to where it shows.
        (false, true) => {
            let scope = doctree_db::scope(db, workspace, page)
                .await?
                .ok_or_else(super::pages::no_page)?;
            let outer = folders
                .place_of_folder(scope.parent_folder)
                .ok_or_else(forbidden)?;
            crate::access::require(Some(folders.level(outer)), AccessLevel::Edit)?;
            let parent = scope.parent_id.filter(|p| {
                folders
                    .find(&p.to_string())
                    .is_some_and(|(f, at)| at == outer && !f.is_trashed(&p.to_string()))
            });
            move_subtree(&store, page, scope.folder_oid, scope.parent_folder, parent).await?;
            let mut tx = db.begin().await?;
            let moved = doctree_db::delete_scope(
                &mut tx,
                workspace,
                page,
                scope.parent_folder,
                scope_of(outer),
            )
            .await?;
            tx.commit().await?;
            crate::access::changed(&state, workspace);
            for oid in moved.iter().chain([&scope.folder_oid]) {
                state.hub.publish(
                    workspace,
                    crate::hub::Event {
                        origin: 0,
                        oid: *oid,
                        frame: axum::body::Bytes::new(),
                        to: None,
                    },
                );
            }
            audit(&state, workspace, user, "page.unrestricted", page, &name, 0).await;
        }
        // Not restricted, and to stay so.
        (false, false) => {}
    }
    get(State(state), caller, Path((workspace, page))).await
}

/// Copy a page's subtree into another folder doc (under `parent`, or at its
/// top), then remove it from the first: a failure in between leaves a copy.
async fn move_subtree(
    store: &Store<'_>,
    page: Uuid,
    from: Uuid,
    to: Uuid,
    parent: Option<Uuid>,
) -> ApiResult<()> {
    let id = page.to_string();
    let source = store.read(from).await?.ok_or_else(super::pages::no_page)?;
    let tree =
        folder::copy_subtree(&source.doc.transact(), &id).ok_or_else(super::pages::no_page)?;
    let under = parent.unwrap_or(to).to_string();
    store
        .edit(to, |doc| {
            let maps = folder::folder_maps(doc);
            let mut txn = doc.transact_mut();
            // Twice restricted (an unfinished move): replace what is there.
            if folder::read_folder(&txn).pages.contains_key(&id) {
                folder::remove_subtree(&mut txn, &maps, &id);
            }
            folder::put_subtree(&mut txn, &maps, &tree, &under, None);
            Ok(())
        })
        .await?;
    store
        .edit(from, |doc| {
            let maps = folder::folder_maps(doc);
            folder::remove_subtree(&mut doc.transact_mut(), &maps, &id);
            Ok(())
        })
        .await
}

/// Tag the docs of a page's subtree (in folder doc `folder`) with `scope`.
async fn place_subtree(
    state: &AppState,
    store: &Store<'_>,
    workspace: Uuid,
    folder_oid: Uuid,
    page: Uuid,
    scope: Option<Uuid>,
    user: Uuid,
) -> ApiResult<()> {
    let Some(loaded) = store.read(folder_oid).await? else {
        return Ok(());
    };
    let data = folder::read_folder(&loaded.doc.transact());
    let pages: Vec<(Uuid, String)> = data
        .subtree(&page.to_string())
        .into_iter()
        .filter_map(|id| {
            let kind = data.pages.get(&id)?.kind.clone();
            Some((id.parse().ok()?, kind))
        })
        .collect();
    let pages: Vec<(Uuid, &str)> = pages.iter().map(|(o, k)| (*o, k.as_str())).collect();
    let docs = crate::access::with_parts(state, workspace, &pages).await?;
    crate::access::place(state, workspace, &docs, scope, user).await?;
    Ok(())
}

async fn audit(
    state: &AppState,
    workspace: Uuid,
    user: Uuid,
    action: &str,
    page: Uuid,
    name: &str,
    entries: usize,
) {
    crate::audit::record(
        state,
        workspace,
        Some(user),
        action,
        json!({"page": page, "page_name": name, "entries": entries}),
    )
    .await;
}
