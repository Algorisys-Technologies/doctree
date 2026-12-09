//! Groups: named sets of a workspace's members, given access to restricted
//! pages together. Every member sees them (to share pages with a group);
//! owners and admins make, rename and delete them and say who is in them.

use std::collections::HashMap;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;
use uuid::Uuid;

use super::ErrorBody;
use super::caller::Caller;
use crate::AppState;
use crate::error::{ApiError, ApiResult};

/// Most groups in a workspace.
const MAX_GROUPS: usize = 500;
const MAX_NAME: usize = 100;

#[derive(Debug, Serialize, ToSchema)]
pub struct GroupMember {
    pub user_id: Uuid,
    pub name: String,
    pub email: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Group {
    pub id: Uuid,
    pub name: String,
    pub members: Vec<GroupMember>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct GroupList {
    pub groups: Vec<Group>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewGroup {
    pub name: String,
    /// Members to put in it, by id or email.
    #[serde(default)]
    pub members: Vec<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct GroupChange {
    pub name: String,
}

fn no_group() -> ApiError {
    ApiError::not_found("no_group", "There is no such group.")
}

fn group_name(name: &str) -> ApiResult<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME {
        return Err(ApiError::bad_request(
            "bad_name",
            format!("A group's name is 1 to {MAX_NAME} characters."),
        ));
    }
    Ok(name.to_owned())
}

fn name_taken(name: &str) -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "name_taken",
        format!("There is a group called \"{name}\" already."),
    )
}

/// Only owners and admins change groups; API tokens need write access.
async fn require_admin(state: &AppState, caller: &Caller, workspace: Uuid) -> ApiResult<()> {
    caller.check_write(state, workspace).await?;
    let role = crate::workspaces::require_role(state, workspace, caller.user).await?;
    if !crate::workspaces::is_admin(&role) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "admins_only",
            "Only the workspace's owner and admins manage groups.",
        ));
    }
    Ok(())
}

/// The workspace's members who may be in groups (not guests), by id.
async fn people(state: &AppState, workspace: Uuid) -> ApiResult<HashMap<Uuid, doctree_db::Member>> {
    Ok(doctree_db::members(state.db()?, workspace)
        .await?
        .into_iter()
        .filter(|m| m.role != "guest")
        .map(|m| (m.user_id, m))
        .collect())
}

fn view(g: doctree_db::Group, people: &HashMap<Uuid, doctree_db::Member>) -> Group {
    Group {
        id: g.id,
        name: g.name,
        members: g
            .members
            .iter()
            .filter_map(|id| people.get(id))
            .map(|m| GroupMember {
                user_id: m.user_id,
                name: m.name.clone(),
                email: m.email.clone(),
            })
            .collect(),
    }
}

async fn one(state: &AppState, workspace: Uuid, group: Uuid) -> ApiResult<Group> {
    let people = people(state, workspace).await?;
    doctree_db::groups(state.db()?, workspace)
        .await?
        .into_iter()
        .find(|g| g.id == group)
        .map(|g| view(g, &people))
        .ok_or_else(no_group)
}

/// After a change to who is in which group: access to restricted pages may have changed.
async fn changed(
    state: &AppState,
    workspace: Uuid,
    actor: Uuid,
    action: &str,
    detail: serde_json::Value,
) {
    crate::audit::record(state, workspace, Some(actor), action, detail).await;
    crate::access::changed(state, workspace);
}

#[utoipa::path(
    get,
    path = "/api/v1/workspaces/{workspace}/groups",
    tag = "groups",
    params(("workspace" = Uuid, Path)),
    responses((status = 200, body = GroupList), (status = 403, body = ErrorBody)),
    security(("token" = []))
)]
/// The workspace's groups and who is in them.
pub async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Path(workspace): Path<Uuid>,
) -> ApiResult<Json<GroupList>> {
    caller.check(&state, workspace).await?;
    let people = people(&state, workspace).await?;
    let groups = doctree_db::groups(state.db()?, workspace)
        .await?
        .into_iter()
        .map(|g| view(g, &people))
        .collect();
    Ok(Json(GroupList { groups }))
}

#[utoipa::path(
    post,
    path = "/api/v1/workspaces/{workspace}/groups",
    tag = "groups",
    params(("workspace" = Uuid, Path)),
    request_body = NewGroup,
    responses(
        (status = 201, body = Group),
        (status = 400, body = ErrorBody),
        (status = 403, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "The name is taken")
    ),
    security(("token" = []))
)]
/// Make a group, with members if given. Owners and admins.
pub async fn create(
    State(state): State<AppState>,
    caller: Caller,
    Path(workspace): Path<Uuid>,
    Json(body): Json<NewGroup>,
) -> ApiResult<(StatusCode, Json<Group>)> {
    require_admin(&state, &caller, workspace).await?;
    let name = group_name(&body.name)?;
    let db = state.db()?;
    let people = people(&state, workspace).await?;
    let mut members = Vec::new();
    for who in &body.members {
        let found = who
            .parse::<Uuid>()
            .ok()
            .filter(|id| people.contains_key(id))
            .or_else(|| {
                people
                    .values()
                    .find(|m| m.email.eq_ignore_ascii_case(who.trim()))
                    .map(|m| m.user_id)
            })
            .ok_or_else(|| {
                ApiError::bad_request(
                    "not_a_member",
                    format!("\"{who}\" is not a member of this workspace."),
                )
            })?;
        members.push(found);
    }
    if doctree_db::groups(db, workspace).await?.len() >= MAX_GROUPS {
        return Err(ApiError::bad_request(
            "too_many_groups",
            format!("A workspace has at most {MAX_GROUPS} groups."),
        ));
    }
    let id = Uuid::new_v4();
    doctree_db::create_group(db, workspace, id, &name, caller.user)
        .await?
        .ok_or_else(|| name_taken(&name))?;
    for user in &members {
        doctree_db::add_group_member(db, workspace, id, *user).await?;
    }
    changed(
        &state,
        workspace,
        caller.user,
        "group.created",
        json!({"group": id, "name": name, "members": members.len()}),
    )
    .await;
    Ok((StatusCode::CREATED, Json(one(&state, workspace, id).await?)))
}

#[utoipa::path(
    patch,
    path = "/api/v1/workspaces/{workspace}/groups/{group}",
    tag = "groups",
    params(("workspace" = Uuid, Path), ("group" = Uuid, Path)),
    request_body = GroupChange,
    responses(
        (status = 200, body = Group),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody, description = "The name is taken")
    ),
    security(("token" = []))
)]
/// Rename a group. Owners and admins.
pub async fn rename(
    State(state): State<AppState>,
    caller: Caller,
    Path((workspace, group)): Path<(Uuid, Uuid)>,
    Json(body): Json<GroupChange>,
) -> ApiResult<Json<Group>> {
    require_admin(&state, &caller, workspace).await?;
    let name = group_name(&body.name)?;
    let before = one(&state, workspace, group).await?.name;
    match doctree_db::rename_group(state.db()?, workspace, group, &name).await {
        Ok(true) => {}
        Ok(false) => return Err(no_group()),
        Err(doctree_db::sqlx::Error::Database(e)) if e.is_unique_violation() => {
            return Err(name_taken(&name));
        }
        Err(e) => return Err(e.into()),
    }
    if before != name {
        crate::audit::record(
            &state,
            workspace,
            Some(caller.user),
            "group.renamed",
            json!({"group": group, "from": before, "name": name}),
        )
        .await;
    }
    Ok(Json(one(&state, workspace, group).await?))
}

#[utoipa::path(
    delete,
    path = "/api/v1/workspaces/{workspace}/groups/{group}",
    tag = "groups",
    params(("workspace" = Uuid, Path), ("group" = Uuid, Path)),
    responses((status = 204), (status = 404, body = ErrorBody)),
    security(("token" = []))
)]
/// Delete a group: its members lose what it gave them. Owners and admins.
pub async fn delete(
    State(state): State<AppState>,
    caller: Caller,
    Path((workspace, group)): Path<(Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    require_admin(&state, &caller, workspace).await?;
    let name = doctree_db::delete_group(state.db()?, workspace, group)
        .await?
        .ok_or_else(no_group)?;
    changed(
        &state,
        workspace,
        caller.user,
        "group.deleted",
        json!({"group": group, "name": name}),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    put,
    path = "/api/v1/workspaces/{workspace}/groups/{group}/members/{user}",
    tag = "groups",
    params(("workspace" = Uuid, Path), ("group" = Uuid, Path), ("user" = Uuid, Path)),
    responses(
        (status = 200, body = Group),
        (status = 404, body = ErrorBody, description = "No such group, or not a member (guests are not put in groups)")
    ),
    security(("token" = []))
)]
/// Put a member in a group. Owners and admins.
pub async fn add_member(
    State(state): State<AppState>,
    caller: Caller,
    Path((workspace, group, user)): Path<(Uuid, Uuid, Uuid)>,
) -> ApiResult<Json<Group>> {
    require_admin(&state, &caller, workspace).await?;
    let before = one(&state, workspace, group).await?;
    if !doctree_db::add_group_member(state.db()?, workspace, group, user).await? {
        return Err(ApiError::not_found(
            "not_a_member",
            "Only the workspace's members (not guests) are put in groups.",
        ));
    }
    let after = one(&state, workspace, group).await?;
    if after.members.len() != before.members.len() {
        let email = after
            .members
            .iter()
            .find(|m| m.user_id == user)
            .map(|m| m.email.clone());
        changed(
            &state,
            workspace,
            caller.user,
            "group.member_added",
            json!({"group": group, "name": after.name, "user": user, "email": email}),
        )
        .await;
    }
    Ok(Json(after))
}

#[utoipa::path(
    delete,
    path = "/api/v1/workspaces/{workspace}/groups/{group}/members/{user}",
    tag = "groups",
    params(("workspace" = Uuid, Path), ("group" = Uuid, Path), ("user" = Uuid, Path)),
    responses((status = 200, body = Group), (status = 404, body = ErrorBody)),
    security(("token" = []))
)]
/// Take someone out of a group. Owners and admins.
pub async fn remove_member(
    State(state): State<AppState>,
    caller: Caller,
    Path((workspace, group, user)): Path<(Uuid, Uuid, Uuid)>,
) -> ApiResult<Json<Group>> {
    require_admin(&state, &caller, workspace).await?;
    let before = one(&state, workspace, group).await?;
    if !doctree_db::remove_group_member(state.db()?, workspace, group, user).await? {
        return Err(ApiError::not_found(
            "not_in_group",
            "They are not in this group.",
        ));
    }
    let email = before
        .members
        .iter()
        .find(|m| m.user_id == user)
        .map(|m| m.email.clone());
    changed(
        &state,
        workspace,
        caller.user,
        "group.member_removed",
        json!({"group": group, "name": before.name, "user": user, "email": email}),
    )
    .await;
    Ok(Json(one(&state, workspace, group).await?))
}
