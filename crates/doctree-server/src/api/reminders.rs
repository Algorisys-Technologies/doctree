//! Reminders, the caller's own: about a page at a time, or about a row a
//! while before a date in it. They arrive in the inbox and by email.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use super::caller::Caller;
use super::pages::Folders;
use super::store::Store;
use super::{ErrorBody, databases};
use crate::AppState;
use crate::error::{ApiError, ApiResult};

/// Reminders one person may have waiting in a workspace.
const MAX_WAITING: usize = 500;

#[derive(Debug, Serialize, ToSchema)]
pub struct Reminder {
    pub id: Uuid,
    /// The page it opens: the page itself, or a row's database.
    pub page_id: Uuid,
    /// The page, or the row.
    pub oid: Uuid,
    /// For a row: the date field it follows.
    pub field_id: Option<String>,
    /// For a row: how long before the date.
    pub before_minutes: i32,
    /// For a row whose date has no time: when in the day, in minutes after midnight.
    pub at_minute: i32,
    pub time_zone: String,
    pub note: String,
    /// When it is due (null: the row's date is empty).
    pub remind_at: Option<String>,
    /// When it was sent (null: still to come).
    pub fired_at: Option<String>,
}

fn rfc(t: OffsetDateTime) -> String {
    t.format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

fn view(r: doctree_db::Reminder) -> Reminder {
    Reminder {
        id: r.id,
        page_id: r.page_id,
        oid: r.oid,
        field_id: r.field_id,
        before_minutes: r.before_minutes,
        at_minute: r.at_minute,
        time_zone: r.time_zone,
        note: r.note,
        remind_at: r.remind_at.map(rfc),
        fired_at: r.fired_at.map(rfc),
    }
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct ListQuery {
    /// Only those about this page or row.
    pub oid: Option<Uuid>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ReminderList {
    pub reminders: Vec<Reminder>,
}

#[utoipa::path(
    get,
    path = "/api/v1/workspaces/{workspace}/reminders",
    tag = "reminders",
    params(("workspace" = Uuid, Path), ListQuery),
    responses((status = 200, body = ReminderList)),
    security(("token" = []))
)]
/// Your reminders: those to come first, then those sent.
pub async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Path(workspace): Path<Uuid>,
    Query(q): Query<ListQuery>,
) -> ApiResult<Json<ReminderList>> {
    caller.check(&state, workspace).await?;
    let found = doctree_db::reminders(state.db()?, workspace, caller.user, q.oid).await?;
    Ok(Json(ReminderList {
        reminders: found.into_iter().map(view).collect(),
    }))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewReminder {
    /// A page, or a row (then give `database_id` and `field_id`).
    pub oid: Uuid,
    /// For a row: its database.
    pub database_id: Option<Uuid>,
    /// For a row: the date field (id or name) to follow.
    pub field_id: Option<String>,
    /// For a row: how long before the date (default 0, at most a year).
    #[serde(default)]
    pub before_minutes: i32,
    /// For a row whose date has no time: when in the day (default 540, 9:00).
    pub at_minute: Option<i32>,
    /// For a page: when (RFC 3339).
    pub remind_at: Option<String>,
    /// IANA name, like `Asia/Kolkata`; dates are read in it.
    pub time_zone: String,
    #[serde(default)]
    pub note: String,
}

#[utoipa::path(
    post,
    path = "/api/v1/workspaces/{workspace}/reminders",
    tag = "reminders",
    params(("workspace" = Uuid, Path)),
    request_body = NewReminder,
    responses((status = 201, body = Reminder), (status = 400, body = ErrorBody), (status = 404, body = ErrorBody)),
    security(("token" = []))
)]
/// Ask to be reminded. A row's reminder follows its date: move the date, and the reminder moves.
pub async fn create(
    State(state): State<AppState>,
    caller: Caller,
    Path(workspace): Path<Uuid>,
    Json(body): Json<NewReminder>,
) -> ApiResult<(StatusCode, Json<Reminder>)> {
    caller.check_write(&state, workspace).await?;
    let bad = |m: &str| ApiError::bad_request("bad_reminder", m.to_owned());
    if !crate::reminders::known_zone(&body.time_zone) {
        return Err(bad(
            "`time_zone` must be an IANA time zone, like \"Europe/Paris\".",
        ));
    }
    if !(0..=366 * 24 * 60).contains(&body.before_minutes) {
        return Err(bad("`before_minutes` is between 0 and a year."));
    }
    let at_minute = body.at_minute.unwrap_or(540);
    if !(0..24 * 60).contains(&at_minute) {
        return Err(bad("`at_minute` is between 0 and 1439."));
    }
    let note: String = body.note.trim().chars().take(1000).collect();
    let db = state.db()?;
    if doctree_db::reminders(db, workspace, caller.user, None)
        .await?
        .iter()
        .filter(|r| r.fired_at.is_none())
        .count()
        >= MAX_WAITING
    {
        return Err(bad(
            "You have too many reminders waiting. Delete some first.",
        ));
    }
    let store = Store {
        state: &state,
        workspace,
        user: caller.user,
    };
    let (page, field, remind_at) = match body.database_id {
        None => {
            Folders::load(&store).await?.live(body.oid)?;
            // A page might be readable in the tree yet private to someone else.
            store.read(body.oid).await?;
            let at = body
                .remind_at
                .as_deref()
                .and_then(|t| {
                    OffsetDateTime::parse(t, &time::format_description::well_known::Rfc3339).ok()
                })
                .ok_or_else(|| bad("A page's reminder needs `remind_at`, an RFC 3339 time."))?;
            (body.oid, None, Some(at))
        }
        Some(database) => {
            let opened = databases::open(&store, database).await?;
            if !opened.schema.rows.contains_key(&body.oid.to_string()) {
                return Err(ApiError::not_found(
                    "no_row",
                    "There is no such row in this database.",
                ));
            }
            let field = body
                .field_id
                .as_deref()
                .and_then(|k| opened.schema.find_field(k))
                .filter(|f| f.kind == "date")
                .ok_or_else(|| {
                    bad("A row's reminder needs `field_id`, a date field of the database.")
                })?
                .id
                .clone();
            let date = match store.read(body.oid).await? {
                Some(loaded) => {
                    doctree_collab::database::read_row(&yrs::Transact::transact(&loaded.doc))
                        .cells
                        .get(&field)
                        .and_then(|v| v.as_str().map(str::to_owned))
                }
                None => None,
            };
            let due = date.and_then(|d| {
                crate::reminders::due_at(&d, at_minute, body.before_minutes, &body.time_zone)
            });
            (database, Some(field), due)
        }
    };
    let made = doctree_db::create_reminder(
        db,
        &doctree_db::NewReminder {
            id: Uuid::new_v4(),
            workspace,
            user: caller.user,
            page,
            oid: body.oid,
            field: field.as_deref(),
            before_minutes: body.before_minutes,
            at_minute,
            time_zone: &body.time_zone,
            note: &note,
            remind_at,
        },
    )
    .await?;
    Ok((StatusCode::CREATED, Json(view(made))))
}

#[utoipa::path(
    delete,
    path = "/api/v1/workspaces/{workspace}/reminders/{reminder}",
    tag = "reminders",
    params(("workspace" = Uuid, Path), ("reminder" = Uuid, Path)),
    responses((status = 204), (status = 404, body = ErrorBody)),
    security(("token" = []))
)]
/// Delete one of your reminders.
pub async fn delete(
    State(state): State<AppState>,
    caller: Caller,
    Path((workspace, id)): Path<(Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    caller.check(&state, workspace).await?;
    if doctree_db::delete_reminder(state.db()?, workspace, caller.user, id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found(
            "no_reminder",
            "You have no such reminder.",
        ))
    }
}
