//! Comments on pages, and each person's inbox.
//!
//! A thread is tied to a range of a page's text by two Yjs relative positions
//! that the app encodes; the server stores them as given and never reads them.
//! The page's doc is not touched, so anyone who can open a page may comment on
//! it, guests who may only read it included.
//!
//! Mentioning someone puts the comment in their inbox and sends them an email.
//! A new comment in a thread also goes to the inbox of everyone taking part in
//! it (no email). Only people who can open the page are told.

use std::collections::{HashMap, HashSet};

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::AppState;
use crate::access::AccessLevel;
use crate::auth::{AuthUser, too_many};
use crate::error::{ApiError, ApiResult};
use crate::mail::Email;
use doctree_proto::sync::Changed;
use doctree_proto::sync::changed::Topic;
use doctree_proto::{Body, Envelope};
use prost::Message as _;

const MAX_BODY: usize = 10_000;
const MAX_QUOTE: usize = 1_000;
const MAX_ANCHOR: usize = 1_024;
const MAX_MENTIONS: usize = 20;
/// Comments a person may write in an hour.
const COMMENTS_PER_HOUR: usize = 300;
/// Mention emails one person may get in an hour; past that, only the inbox.
const MENTION_MAILS_PER_HOUR: usize = 20;
const INBOX_SIZE: i64 = 100;

// ---- live -----------------------------------------------------------------

/// Tell open sockets that a page's comments changed: those that have the page
/// attached (so they may open it) fetch them again.
fn comments_changed(state: &AppState, workspace: Uuid, oid: Uuid) {
    push_changed(state, workspace, oid, Topic::Comments, None);
}

/// Tell a person's open sockets that their inbox changed.
pub(crate) fn inbox_changed(state: &AppState, workspace: Uuid, user: Uuid) {
    push_changed(state, workspace, Uuid::nil(), Topic::Inbox, Some(user));
}

fn push_changed(state: &AppState, workspace: Uuid, oid: Uuid, topic: Topic, to: Option<Uuid>) {
    let frame = Envelope {
        body: Some(Body::Changed(Changed {
            oid: if oid.is_nil() {
                Vec::new()
            } else {
                oid.as_bytes().to_vec()
            },
            topic: topic as i32,
        })),
    };
    state.hub.publish(
        workspace,
        crate::hub::Event {
            origin: 0,
            oid,
            frame: frame.encode_to_vec().into(),
            to,
        },
    );
}

// ---- access ---------------------------------------------------------------

/// What `user` may do with page `oid` of `workspace`, for its comments: a
/// member as `access::doc_level` says (not someone else's private page, and a
/// restricted page at their level); a guest, if the page is shared with them
/// (directly or under a shared page), may comment. None: they may not open it.
pub async fn page_level(
    state: &AppState,
    workspace: Uuid,
    user: Uuid,
    oid: Uuid,
) -> ApiResult<Option<AccessLevel>> {
    let db = state.db()?;
    let Some(role) = doctree_db::member_role(db, workspace, user).await? else {
        return Ok(None);
    };
    let Some(head) = doctree_db::collab_head(db, oid).await? else {
        return Ok(None);
    };
    if head.workspace_id != workspace || head.kind != "document" {
        return Ok(None);
    }
    if role != "guest" {
        return crate::access::doc_level(state, head.owner_id, head.scope_id, user).await;
    }
    if head.owner_id.is_some() {
        return Ok(None);
    }
    let view = crate::guests::guest_view(state, workspace, user).await?;
    let access = crate::guests::guest_access(state, workspace, &view).await?;
    Ok(access.get(&oid.to_string()).map(|&w| {
        if w {
            AccessLevel::Edit
        } else {
            AccessLevel::Comment
        }
    }))
}

/// Whether `user` may open page `oid`, and so read its comments.
pub async fn may_open_page(
    state: &AppState,
    workspace: Uuid,
    user: Uuid,
    oid: Uuid,
) -> ApiResult<bool> {
    Ok(page_level(state, workspace, user, oid).await?.is_some())
}

/// A page `user` may open, at `need` or above (comments: Comment to write).
async fn require_page(
    state: &AppState,
    workspace: Uuid,
    user: Uuid,
    oid: Uuid,
    need: AccessLevel,
) -> ApiResult<()> {
    match page_level(state, workspace, user, oid).await? {
        None => Err(ApiError::not_found("no_page", "There is no such page.")),
        level => crate::access::require(level, need).map(|_| ()),
    }
}

/// A thread of `workspace` that `user` may see, on a page they may use at `need`.
async fn require_thread(
    state: &AppState,
    workspace: Uuid,
    user: Uuid,
    thread: Uuid,
    need: AccessLevel,
) -> ApiResult<doctree_db::ThreadRow> {
    let missing = || ApiError::not_found("no_thread", "There is no such comment.");
    let t = doctree_db::thread(state.db()?, thread)
        .await?
        .ok_or_else(missing)?;
    if t.workspace_id != workspace {
        return Err(missing());
    }
    match page_level(state, workspace, user, t.oid).await? {
        None => return Err(missing()),
        level => crate::access::require(level, need)?,
    };
    Ok(t)
}

// ---- what the app gets ----------------------------------------------------

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || s.len() > MAX_ANCHOR * 2 {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommentOut {
    id: Uuid,
    author_id: Option<Uuid>,
    body: String,
    mentions: Vec<Uuid>,
    #[serde(with = "time::serde::rfc3339")]
    created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    edited_at: Option<OffsetDateTime>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadOut {
    id: Uuid,
    /// Yjs relative positions, as hex.
    anchor_start: String,
    anchor_end: String,
    quote: String,
    created_by: Option<Uuid>,
    #[serde(with = "time::serde::rfc3339")]
    created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    resolved_at: Option<OffsetDateTime>,
    resolved_by: Option<Uuid>,
    comments: Vec<CommentOut>,
}

#[derive(Serialize)]
pub struct Threads {
    threads: Vec<ThreadOut>,
    /// The names of everyone the threads mention or were written by.
    people: HashMap<Uuid, String>,
}

fn comment_out(c: doctree_db::CommentRow) -> CommentOut {
    CommentOut {
        id: c.id,
        author_id: c.author_id,
        body: c.body,
        mentions: c.mentions,
        created_at: c.created_at,
        edited_at: c.edited_at,
    }
}

async fn threads_out(state: &AppState, oid: Uuid) -> ApiResult<Threads> {
    let db = state.db()?;
    let rows = doctree_db::threads_of(db, oid).await?;
    let mut comments: HashMap<Uuid, Vec<CommentOut>> = HashMap::new();
    let mut ids: HashSet<Uuid> = HashSet::new();
    for c in doctree_db::comments_of(db, oid).await? {
        ids.extend(c.author_id);
        ids.extend(c.mentions.iter().copied());
        comments
            .entry(c.thread_id)
            .or_default()
            .push(comment_out(c));
    }
    let threads = rows
        .into_iter()
        .map(|t| {
            ids.extend(t.created_by);
            ids.extend(t.resolved_by);
            ThreadOut {
                anchor_start: hex(&t.anchor_start),
                anchor_end: hex(&t.anchor_end),
                comments: comments.remove(&t.id).unwrap_or_default(),
                id: t.id,
                quote: t.quote,
                created_by: t.created_by,
                created_at: t.created_at,
                resolved_at: t.resolved_at,
                resolved_by: t.resolved_by,
            }
        })
        .collect();
    let ids: Vec<Uuid> = ids.into_iter().collect();
    let people = doctree_db::display_names(db, &ids)
        .await?
        .into_iter()
        .collect();
    Ok(Threads { threads, people })
}

// ---- writing ----------------------------------------------------------------

fn clean_body(body: &str) -> ApiResult<String> {
    let body = body.trim();
    if body.is_empty() {
        return Err(ApiError::bad_request(
            "empty_comment",
            "Write something first.",
        ));
    }
    if body.chars().count() > MAX_BODY {
        return Err(ApiError::bad_request(
            "comment_too_long",
            format!("A comment can be at most {MAX_BODY} characters."),
        ));
    }
    Ok(body.to_owned())
}

fn count_comment(state: &AppState, user: Uuid) -> ApiResult<()> {
    if state.limits.allow(
        &format!("comments:{user}"),
        COMMENTS_PER_HOUR,
        std::time::Duration::from_secs(3600),
    ) {
        Ok(())
    } else {
        Err(too_many())
    }
}

/// The mentioned people who can open the page (others are dropped), without duplicates.
async fn valid_mentions(
    state: &AppState,
    workspace: Uuid,
    oid: Uuid,
    mentions: &[Uuid],
) -> ApiResult<Vec<Uuid>> {
    let mut out = Vec::new();
    for &m in mentions.iter().take(MAX_MENTIONS) {
        if !out.contains(&m) && may_open_page(state, workspace, m, oid).await? {
            out.push(m);
        }
    }
    Ok(out)
}

/// The page's name in the workspace's tree, for emails.
pub(crate) async fn page_name(state: &AppState, workspace: Uuid, oid: Uuid) -> String {
    let view =
        crate::guests::view_for(state, workspace, HashMap::from([(oid.to_string(), true)])).await;
    match view.ok().and_then(|v| v.roots.into_iter().next()) {
        Some(p) if !p.name.is_empty() => p.name,
        _ => "Untitled".to_owned(),
    }
}

/// Inbox entries (and emails, for mentions) for a new comment, or for people
/// newly mentioned in an edited one. `participants` get a "reply" entry.
#[allow(clippy::too_many_arguments)]
async fn tell(
    state: &AppState,
    workspace: Uuid,
    oid: Uuid,
    thread: Uuid,
    comment: Uuid,
    actor: Uuid,
    body: &str,
    mentioned: &[Uuid],
    participants: &[Uuid],
) -> ApiResult<()> {
    let db = state.db()?;
    let mut to: Vec<doctree_db::NewNotification> = mentioned
        .iter()
        .filter(|&&u| u != actor)
        .map(|&user| doctree_db::NewNotification {
            user,
            kind: "mention",
        })
        .collect();
    for &user in participants {
        if user != actor
            && !mentioned.contains(&user)
            && may_open_page(state, workspace, user, oid).await?
        {
            to.push(doctree_db::NewNotification {
                user,
                kind: "reply",
            });
        }
    }
    if to.is_empty() {
        return Ok(());
    }
    let mut tx = db.begin().await?;
    doctree_db::notify(&mut tx, workspace, oid, thread, comment, actor, &to).await?;
    tx.commit().await?;
    for n in &to {
        inbox_changed(state, workspace, n.user);
    }

    let mention_ids: Vec<Uuid> = to
        .iter()
        .filter(|n| n.kind == "mention")
        .map(|n| n.user)
        .collect();
    if mention_ids.is_empty() {
        return Ok(());
    }
    let who = doctree_db::display_names(db, &[actor])
        .await?
        .into_iter()
        .next()
        .map(|(_, n)| n)
        .unwrap_or_else(|| "Someone".to_owned());
    let page = page_name(state, workspace, oid).await;
    let link = state
        .mailer
        .link(&format!("/w/{workspace}/p/{oid}?thread={thread}"));
    for user in mention_ids {
        let Some(person) = doctree_db::user_by_id(db, user).await? else {
            continue;
        };
        if !state.limits.allow(
            &format!("mention-mail:{user}"),
            MENTION_MAILS_PER_HOUR,
            std::time::Duration::from_secs(3600),
        ) {
            continue;
        }
        let quoted: String = body.lines().map(|l| format!("> {l}\n")).collect();
        state.mailer.send(Email {
            to: person.email,
            subject: format!("{who} mentioned you on \"{page}\""),
            body: format!(
                "{who} mentioned you in a comment on \"{page}\":\n\n{quoted}\nReply here:\n\n{link}\n"
            ),
        });
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewThread {
    anchor_start: String,
    anchor_end: String,
    #[serde(default)]
    quote: String,
    body: String,
    #[serde(default)]
    mentions: Vec<Uuid>,
}

#[derive(Serialize)]
pub struct Created {
    thread: Uuid,
    comment: Uuid,
}

/// `GET /api/workspaces/{id}/docs/{oid}/comments`: every thread on a page, oldest first.
pub async fn list(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path((workspace, oid)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<Threads>> {
    require_page(&state, workspace, user, oid, AccessLevel::View).await?;
    Ok(Json(threads_out(&state, oid).await?))
}

/// `POST /api/workspaces/{id}/docs/{oid}/comments`: start a thread.
pub async fn create(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path((workspace, oid)): Path<(Uuid, Uuid)>,
    Json(req): Json<NewThread>,
) -> ApiResult<Json<Created>> {
    require_page(&state, workspace, user, oid, AccessLevel::Comment).await?;
    let body = clean_body(&req.body)?;
    let (Some(start), Some(end)) = (unhex(&req.anchor_start), unhex(&req.anchor_end)) else {
        return Err(ApiError::bad_request(
            "bad_anchor",
            "The comment's place in the page is not valid.",
        ));
    };
    if start.is_empty() || end.is_empty() {
        return Err(ApiError::bad_request(
            "bad_anchor",
            "The comment's place in the page is not valid.",
        ));
    }
    count_comment(&state, user)?;
    let quote: String = req.quote.trim().chars().take(MAX_QUOTE).collect();
    let mentions = valid_mentions(&state, workspace, oid, &req.mentions).await?;
    let thread = Uuid::new_v4();
    let comment = Uuid::new_v4();
    let db = state.db()?;
    let mut tx = db.begin().await?;
    doctree_db::create_thread(
        &mut tx,
        doctree_db::NewThread {
            id: thread,
            workspace,
            oid,
            anchor_start: &start,
            anchor_end: &end,
            quote: &quote,
            created_by: user,
        },
    )
    .await?;
    doctree_db::add_comment(&mut tx, comment, thread, user, &body, &mentions).await?;
    tx.commit().await?;
    tell(
        &state,
        workspace,
        oid,
        thread,
        comment,
        user,
        &body,
        &mentions,
        &[],
    )
    .await?;
    comments_changed(&state, workspace, oid);
    comment_event(&state, workspace, oid, thread, comment, user, &body).await;
    Ok(Json(Created { thread, comment }))
}

/// Webhooks hear of comments on pages everyone in the workspace may open.
async fn comment_event(
    state: &AppState,
    workspace: Uuid,
    page: Uuid,
    thread: Uuid,
    comment: Uuid,
    by: Uuid,
    body: &str,
) {
    let Ok(db) = state.db() else {
        return;
    };
    if doctree_db::shared_docs(db, &[page])
        .await
        .map_or(true, |d| d.is_empty())
    {
        return;
    }
    crate::webhooks::emit(
        state,
        workspace,
        "comment.created",
        serde_json::json!({"page": page, "thread": thread, "comment": comment, "by": by, "body": body}),
    )
    .await;
}

#[derive(Deserialize)]
pub struct NewComment {
    body: String,
    #[serde(default)]
    mentions: Vec<Uuid>,
}

/// `POST /api/workspaces/{id}/comments/{thread}`: reply in a thread.
pub async fn reply(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path((workspace, thread)): Path<(Uuid, Uuid)>,
    Json(req): Json<NewComment>,
) -> ApiResult<Json<Created>> {
    let t = require_thread(&state, workspace, user, thread, AccessLevel::Comment).await?;
    let body = clean_body(&req.body)?;
    count_comment(&state, user)?;
    let mentions = valid_mentions(&state, workspace, t.oid, &req.mentions).await?;
    let db = state.db()?;
    let participants = doctree_db::thread_participants(db, thread).await?;
    let comment = Uuid::new_v4();
    let mut tx = db.begin().await?;
    doctree_db::add_comment(&mut tx, comment, thread, user, &body, &mentions).await?;
    tx.commit().await?;
    // A reply opens a resolved thread again.
    if t.resolved_at.is_some() {
        doctree_db::set_resolved(db, thread, None).await?;
    }
    tell(
        &state,
        workspace,
        t.oid,
        thread,
        comment,
        user,
        &body,
        &mentions,
        &participants,
    )
    .await?;
    comments_changed(&state, workspace, t.oid);
    comment_event(&state, workspace, t.oid, thread, comment, user, &body).await;
    Ok(Json(Created { thread, comment }))
}

#[derive(Deserialize)]
pub struct Resolve {
    resolved: bool,
}

/// `PATCH /api/workspaces/{id}/comments/{thread}`: resolve a thread, or open it again.
pub async fn resolve(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path((workspace, thread)): Path<(Uuid, Uuid)>,
    Json(req): Json<Resolve>,
) -> ApiResult<StatusCode> {
    let t = require_thread(&state, workspace, user, thread, AccessLevel::Comment).await?;
    doctree_db::set_resolved(state.db()?, thread, req.resolved.then_some(user)).await?;
    comments_changed(&state, workspace, t.oid);
    Ok(StatusCode::NO_CONTENT)
}

/// A comment of a thread that `user` may see, and that they wrote.
async fn own_comment(
    state: &AppState,
    workspace: Uuid,
    user: Uuid,
    thread: Uuid,
    comment: Uuid,
) -> ApiResult<(doctree_db::ThreadRow, doctree_db::CommentRow)> {
    let t = require_thread(state, workspace, user, thread, AccessLevel::Comment).await?;
    let c = doctree_db::comment(state.db()?, comment)
        .await?
        .filter(|c| c.thread_id == thread)
        .ok_or_else(|| ApiError::not_found("no_comment", "There is no such comment."))?;
    if c.author_id != Some(user) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "not_yours",
            "Only its author can change a comment.",
        ));
    }
    Ok((t, c))
}

/// `PATCH /api/workspaces/{id}/comments/{thread}/{comment}`: edit your own comment.
pub async fn edit(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path((workspace, thread, comment)): Path<(Uuid, Uuid, Uuid)>,
    Json(req): Json<NewComment>,
) -> ApiResult<StatusCode> {
    let (t, old) = own_comment(&state, workspace, user, thread, comment).await?;
    let body = clean_body(&req.body)?;
    count_comment(&state, user)?;
    let mentions = valid_mentions(&state, workspace, t.oid, &req.mentions).await?;
    doctree_db::edit_comment(state.db()?, comment, &body, &mentions).await?;
    // Only people mentioned for the first time hear about it.
    let added: Vec<Uuid> = mentions
        .iter()
        .copied()
        .filter(|m| !old.mentions.contains(m))
        .collect();
    tell(
        &state,
        workspace,
        t.oid,
        thread,
        comment,
        user,
        &body,
        &added,
        &[],
    )
    .await?;
    comments_changed(&state, workspace, t.oid);
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /api/workspaces/{id}/comments/{thread}/{comment}`: delete your own
/// comment; the thread goes with its last comment.
pub async fn delete(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path((workspace, thread, comment)): Path<(Uuid, Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    let (t, _) = own_comment(&state, workspace, user, thread, comment).await?;
    doctree_db::delete_comment(state.db()?, comment, thread).await?;
    comments_changed(&state, workspace, t.oid);
    Ok(StatusCode::NO_CONTENT)
}

// ---- inbox --------------------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Inbox {
    notifications: Vec<doctree_db::Notification>,
    unread: i64,
}

#[derive(Deserialize)]
pub struct InboxQuery {
    /// Only the unread count, for the sidebar's badge.
    #[serde(default)]
    count: bool,
}

/// `GET /api/workspaces/{id}/inbox`: the latest notifications, newest first.
/// Entries for pages the person can no longer open are left out.
pub async fn inbox(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path(workspace): Path<Uuid>,
    Query(q): Query<InboxQuery>,
) -> ApiResult<Json<Inbox>> {
    crate::workspaces::require_role(&state, workspace, user).await?;
    let db = state.db()?;
    let unread = doctree_db::unread_count(db, user, workspace).await?;
    if q.count {
        return Ok(Json(Inbox {
            notifications: Vec::new(),
            unread,
        }));
    }
    let mut notifications = Vec::new();
    let mut seen: HashMap<Uuid, bool> = HashMap::new();
    for n in doctree_db::notifications(db, user, workspace, INBOX_SIZE).await? {
        let ok = match seen.get(&n.oid) {
            Some(&ok) => ok,
            None => {
                let ok = may_open_page(&state, workspace, user, n.oid).await?;
                seen.insert(n.oid, ok);
                ok
            }
        };
        if ok {
            notifications.push(n);
        }
    }
    Ok(Json(Inbox {
        notifications,
        unread,
    }))
}

#[derive(Deserialize)]
pub struct MarkRead {
    /// Mark these; with neither `ids` nor `thread`, everything.
    ids: Option<Vec<i64>>,
    thread: Option<Uuid>,
}

/// `POST /api/workspaces/{id}/inbox/read`.
pub async fn mark_read(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path(workspace): Path<Uuid>,
    Json(req): Json<MarkRead>,
) -> ApiResult<StatusCode> {
    crate::workspaces::require_role(&state, workspace, user).await?;
    doctree_db::mark_read(state.db()?, user, workspace, req.ids.as_deref(), req.thread).await?;
    // The person's other tabs and devices update their badge.
    inbox_changed(&state, workspace, user);
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trips() {
        let bytes = vec![0, 1, 0xab, 0xff];
        assert_eq!(unhex(&hex(&bytes)), Some(bytes));
        assert_eq!(unhex("abc"), None);
        assert_eq!(unhex("zz"), None);
    }
}
