//! Guests see only the pages shared with them, and what is under those.
//! Members and owners share a page by email; the link makes the person a
//! guest (never demoting a member) and records the grant.

use std::collections::HashMap;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::AppState;
use crate::auth::{AuthUser, allow_mail, new_token, normalize_email, too_many};
use crate::error::{ApiError, ApiResult};
use crate::hub::Event;
use crate::mail::Email;
use crate::workspaces::require_role;

const PAGE_INVITE_TTL: Duration = Duration::days(7);
const INVITES_PER_DAY: usize = 100;

/// Owners and members: everyone who sees the whole workspace.
pub async fn require_member(state: &AppState, workspace: Uuid, user: Uuid) -> ApiResult<String> {
    let role = require_role(state, workspace, user).await?;
    if role == "guest" {
        Err(ApiError::forbidden())
    } else {
        Ok(role)
    }
}

/// What `grants` give access to, computed from the workspace's folder doc and
/// restricted pages' folder docs (a restricted page and the pages under it are
/// in its own folder doc).
pub async fn view_for(
    state: &AppState,
    workspace: Uuid,
    grants: HashMap<String, bool>,
) -> ApiResult<doctree_collab::SharedView> {
    let mut view = doctree_collab::SharedView::default();
    for (_, part) in views_by_folder(state, workspace, &grants).await? {
        for (id, can_write) in part.access {
            *view.access.entry(id).or_insert(false) |= can_write;
        }
        view.roots.extend(part.roots);
    }
    Ok(view)
}

/// `grants` in each folder doc that has some of them, with the restricted page
/// it holds (None: the workspace's own folder).
async fn views_by_folder(
    state: &AppState,
    workspace: Uuid,
    grants: &HashMap<String, bool>,
) -> ApiResult<Vec<(Option<Uuid>, doctree_collab::SharedView)>> {
    if grants.is_empty() {
        return Ok(Vec::new());
    }
    let db = state.db()?;
    let mut folders = vec![(None, workspace)];
    folders.extend(
        doctree_db::workspace_scopes(db, workspace)
            .await?
            .into_iter()
            .map(|s| (Some(s.page_id), s.folder_oid)),
    );
    let mut out = Vec::new();
    for (scope, folder) in folders {
        // Updates first, then the head: see `doctree_db::pending_updates`.
        let updates = doctree_db::pending_updates(db, folder).await?;
        let Some(head) = doctree_db::collab_head(db, folder).await? else {
            continue;
        };
        let logs: Vec<Vec<u8>> = updates.into_iter().map(|(_, u)| u).collect();
        let grants = grants.clone();
        let part = tokio::task::spawn_blocking(move || {
            doctree_collab::shared_view(&head.state, &logs, &grants)
        })
        .await
        .map_err(ApiError::internal)?
        .map_err(ApiError::internal)?;
        if !part.roots.is_empty() {
            out.push((scope, part));
        }
    }
    Ok(out)
}

/// A guest's view of the workspace.
pub async fn guest_view(
    state: &AppState,
    workspace: Uuid,
    user: Uuid,
) -> ApiResult<doctree_collab::SharedView> {
    let grants = doctree_db::grants_of(state.db()?, workspace, user).await?;
    view_for(state, workspace, grants).await
}

/// Everything a guest may open, with whether they may edit it: the shared pages,
/// for shared databases, their rows and the rows' bodies, and the synced blocks
/// shown on shared pages (editable where one of those pages is).
pub async fn guest_access(
    state: &AppState,
    workspace: Uuid,
    view: &doctree_collab::SharedView,
) -> ApiResult<HashMap<String, bool>> {
    let mut access = view.access.clone();
    let mut databases = Vec::new();
    let mut documents = Vec::new();
    let mut stack: Vec<&doctree_collab::SharedPage> = view.roots.iter().collect();
    while let Some(page) = stack.pop() {
        if page.kind == "database" {
            databases.push((page.id.clone(), page.can_write));
        } else {
            documents.push((page.id.clone(), page.can_write));
        }
        stack.extend(page.children.iter());
    }
    let db = state.db()?;
    // Synced blocks: their docs are the workspace's, shared through the pages that show them.
    for (id, can_write) in documents {
        let Ok(oid) = Uuid::parse_str(&id) else {
            continue;
        };
        let updates = doctree_db::pending_updates(db, oid).await?;
        let Some(head) = doctree_db::collab_head(db, oid).await? else {
            continue;
        };
        if head.workspace_id != workspace || head.kind != "document" {
            continue;
        }
        let logs: Vec<Vec<u8>> = updates.into_iter().map(|(_, u)| u).collect();
        let refs =
            tokio::task::spawn_blocking(move || doctree_collab::synced_refs(&head.state, &logs))
                .await
                .map_err(ApiError::internal)?
                .unwrap_or_default();
        let refs: Vec<Uuid> = refs
            .iter()
            .filter_map(|r| Uuid::parse_str(r).ok())
            .collect();
        let kinds = doctree_db::collab_kinds(db, &refs).await?;
        for r in refs {
            // Only synced blocks' docs: another page's id in a synced block's place gives nothing.
            // A new one (no doc yet) is made as a synced block when the guest opens it.
            match kinds.get(&r) {
                None => {}
                Some((ws, kind)) if *ws == workspace && kind == "block" => {}
                Some(_) => continue,
            }
            let entry = access.entry(r.to_string()).or_insert(false);
            *entry |= can_write;
        }
    }
    for (id, can_write) in databases {
        let Ok(oid) = Uuid::parse_str(&id) else {
            continue;
        };
        let updates = doctree_db::pending_updates(db, oid).await?;
        let Some(head) = doctree_db::collab_head(db, oid).await? else {
            continue;
        };
        // Only this workspace's databases: a page id could name another workspace's doc.
        if head.workspace_id != workspace || head.kind != "database" {
            continue;
        }
        let logs: Vec<Vec<u8>> = updates.into_iter().map(|(_, u)| u).collect();
        let rows =
            tokio::task::spawn_blocking(move || doctree_collab::database_rows(&head.state, &logs))
                .await
                .map_err(ApiError::internal)?
                .map_err(ApiError::internal)?;
        for row in rows {
            let Ok(row_id) = Uuid::parse_str(&row) else {
                continue;
            };
            // A row's body: uuidv5("body", rowId), as the client makes it.
            access.insert(Uuid::new_v5(&row_id, b"body").to_string(), can_write);
            access.insert(row, can_write);
        }
    }
    Ok(access)
}

/// Tell guest connections of `workspace` to check what they may still see.
pub fn access_changed(state: &AppState, workspace: Uuid) {
    // An empty frame on the folder's id: guests recheck, everyone else ignores it.
    state.hub.publish(
        workspace,
        Event {
            origin: 0,
            oid: workspace,
            frame: Bytes::new(),
            to: None,
        },
    );
}

/// For guests: the pages shared with them.
pub async fn shared(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path(workspace): Path<Uuid>,
) -> ApiResult<Json<Vec<doctree_collab::SharedPage>>> {
    if require_role(&state, workspace, user).await? != "guest" {
        return Err(ApiError::bad_request(
            "not_a_guest",
            "Members see the whole workspace.",
        ));
    }
    Ok(Json(guest_view(&state, workspace, user).await?.roots))
}

#[derive(Serialize)]
pub struct PageAccess {
    guests: Vec<doctree_db::PageGuest>,
    invites: Vec<doctree_db::PageInvite>,
}

/// Refuse unless a member may use `page` at `need`: a restricted page's list
/// counts. Not found when they cannot open it at all.
async fn require_page(
    state: &AppState,
    workspace: Uuid,
    user: Uuid,
    page: Uuid,
    need: crate::access::AccessLevel,
) -> ApiResult<()> {
    require_member(state, workspace, user).await?;
    let not_found = || ApiError::not_found("page_not_found", "There is no such page.");
    // Pages have no doc until first opened: find the folder doc they are in.
    let found =
        views_by_folder(state, workspace, &HashMap::from([(page.to_string(), true)])).await?;
    let level = match found.first() {
        Some((scope, _)) => crate::access::doc_level(state, None, *scope, user).await?,
        None => match doctree_db::collab_head(state.db()?, page).await? {
            Some(head) if head.workspace_id != workspace => return Err(not_found()),
            Some(head) => {
                crate::access::doc_level(state, head.owner_id, head.scope_id, user).await?
            }
            // Gone: nothing to show but what was left behind.
            None => Some(crate::access::AccessLevel::Edit),
        },
    };
    match level {
        None => Err(not_found()),
        level => crate::access::require(level, need).map(|_| ()),
    }
}

pub async fn page_access(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path((workspace, page)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<PageAccess>> {
    require_page(
        &state,
        workspace,
        user,
        page,
        crate::access::AccessLevel::View,
    )
    .await?;
    let db = state.db()?;
    Ok(Json(PageAccess {
        guests: doctree_db::page_guests(db, workspace, page).await?,
        invites: doctree_db::page_invites(db, workspace, page).await?,
    }))
}

#[derive(Deserialize)]
pub struct PageInvite {
    email: String,
    #[serde(default)]
    can_write: bool,
}

/// Share a page with someone by email.
pub async fn invite_to_page(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path((workspace, page)): Path<(Uuid, Uuid)>,
    Json(body): Json<PageInvite>,
) -> ApiResult<StatusCode> {
    require_member(&state, workspace, user).await?;
    let db = state.db()?;
    let email = normalize_email(&body.email)?;
    // The page must exist (and not be in the trash). A restricted page is
    // shared only by those who may edit it.
    let found = views_by_folder(
        &state,
        workspace,
        &HashMap::from([(page.to_string(), true)]),
    )
    .await?;
    let not_found = || ApiError::not_found("page_not_found", "There is no such page.");
    let Some((scope, view)) = found.into_iter().next() else {
        return Err(not_found());
    };
    if scope.is_some() {
        match crate::access::doc_level(&state, None, scope, user).await? {
            None => return Err(not_found()),
            level => {
                crate::access::require(level, crate::access::AccessLevel::Edit)?;
            }
        }
    }
    let Some(shared) = view.roots.first() else {
        return Err(not_found());
    };
    let page_name = if shared.name.is_empty() {
        "Untitled".to_owned()
    } else {
        shared.name.clone()
    };
    let is_member = doctree_db::members(db, workspace)
        .await?
        .into_iter()
        .any(|m| m.email.eq_ignore_ascii_case(&email) && m.role != "guest");
    if is_member {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "already_member",
            "This person is a member and sees every page.",
        ));
    }
    if !state.limits.allow(
        &format!("invites:{user}"),
        INVITES_PER_DAY,
        std::time::Duration::from_secs(86_400),
    ) {
        return Err(too_many());
    }
    allow_mail(&state, &email)?;

    let inviter = doctree_db::user_by_id(db, user)
        .await?
        .ok_or_else(ApiError::unauthorized)?;
    let (token, token_hash) = new_token();
    doctree_db::create_email_token(
        db,
        doctree_db::NewEmailToken {
            token_hash: &token_hash,
            purpose: doctree_db::EmailPurpose::Invite,
            email: &email,
            workspace: Some(workspace),
            invited_by: Some(user),
            page: Some(page),
            can_write: body.can_write,
            expires_at: OffsetDateTime::now_utc() + PAGE_INVITE_TTL,
        },
    )
    .await?;
    let who = if inviter.name.is_empty() {
        inviter.email.clone()
    } else {
        inviter.name.clone()
    };
    let what = if body.can_write { "edit" } else { "view" };
    crate::audit::record(
        &state,
        workspace,
        Some(user),
        "guest.invited",
        serde_json::json!({"email": email, "page": page, "page_name": page_name, "can_write": body.can_write}),
    )
    .await;
    state.mailer.send(Email {
        to: email,
        subject: format!("{who} shared \"{page_name}\" with you on Doctree"),
        body: format!(
            "{who} ({}) invited you to {what} \"{page_name}\" on Doctree.\n\n\
             Open it here:\n\n{}\n\n\
             The link works once, for {} days. If you were not expecting it, ignore this email.\n",
            inviter.email,
            state.mailer.link(&format!("/invite/{token}")),
            PAGE_INVITE_TTL.whole_days(),
        ),
    });
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct RevokeAccess {
    user: Option<Uuid>,
    email: Option<String>,
}

/// Stop sharing a page with a guest (`?user=`), or cancel an invitation (`?email=`).
pub async fn revoke_page_access(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path((workspace, page)): Path<(Uuid, Uuid)>,
    Query(q): Query<RevokeAccess>,
) -> ApiResult<StatusCode> {
    require_page(
        &state,
        workspace,
        user,
        page,
        crate::access::AccessLevel::Edit,
    )
    .await?;
    let db = state.db()?;
    if let Some(guest) = q.user {
        doctree_db::revoke_grant(db, workspace, page, guest).await?;
        access_changed(&state, workspace);
        crate::audit::record(
            &state,
            workspace,
            Some(user),
            "guest.removed",
            serde_json::json!({"page": page, "user": guest}),
        )
        .await;
    }
    if let Some(email) = q.email {
        doctree_db::revoke_page_invites(db, workspace, page, email.trim()).await?;
        crate::audit::record(
            &state,
            workspace,
            Some(user),
            "guest.removed",
            serde_json::json!({"page": page, "email": email.trim()}),
        )
        .await;
    }
    Ok(StatusCode::NO_CONTENT)
}
