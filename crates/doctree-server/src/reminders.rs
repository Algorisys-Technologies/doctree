//! Reminders: tell a person about a page at a time, or about a row a while
//! before the date in one of its date cells.
//!
//! A worker does two things every few seconds. It re-reads the date of rows
//! that changed since their reminders last looked (so a date moved on any
//! device, or through the API, moves the reminder). And it fires reminders
//! that are due: an inbox entry and an email, once, even with several servers.

use std::time::Duration;

use doctree_db::Reminder;
use time::OffsetDateTime;

use crate::AppState;
use crate::mail::Email;

/// How often the worker looks.
const EVERY: Duration = Duration::from_secs(15);
const BATCH: i64 = 200;

/// The time a reminder is due for a date cell: `YYYY-MM-DD` at `at_minute`
/// local time, `YYYY-MM-DDTHH:MM` local time, or a full RFC 3339 time;
/// minus `before_minutes`. None: no date, or one that cannot be read.
pub fn due_at(
    cell: &str,
    at_minute: i32,
    before_minutes: i32,
    time_zone: &str,
) -> Option<OffsetDateTime> {
    let tz = zone(time_zone)?;
    let cell = cell.trim();
    let at = if let Ok(ts) = cell.parse::<jiff::Timestamp>() {
        ts
    } else if cell.len() > 10 {
        cell.parse::<jiff::civil::DateTime>()
            .ok()?
            .to_zoned(tz)
            .ok()?
            .timestamp()
    } else {
        let date = cell.parse::<jiff::civil::Date>().ok()?;
        let minute = at_minute.clamp(0, 24 * 60 - 1);
        date.at((minute / 60) as i8, (minute % 60) as i8, 0, 0)
            .to_zoned(tz)
            .ok()?
            .timestamp()
    };
    OffsetDateTime::from_unix_timestamp(at.as_second() - i64::from(before_minutes) * 60).ok()
}

/// A time zone by IANA name: the system's database, else the copy built in.
/// (Some systems leave out old names browsers still give, like Asia/Calcutta.)
fn zone(name: &str) -> Option<jiff::tz::TimeZone> {
    jiff::tz::TimeZone::get(name)
        .or_else(|_| jiff::tz::TimeZoneDatabase::bundled().get(name))
        .ok()
}

/// Whether a time zone name is known.
pub fn known_zone(name: &str) -> bool {
    zone(name).is_some()
}

/// The date in a row's cell, read from its doc.
pub fn row_date(state: &[u8], updates: &[Vec<u8>], field: &str) -> Option<String> {
    let doc = doctree_collab::open_doc(state, updates).ok()?;
    let row = doctree_collab::database::read_row(&yrs::Transact::transact(&doc));
    row.cells.get(field)?.as_str().map(str::to_owned)
}

/// Re-read the dates of reminders whose rows changed. Returns how many.
pub async fn refresh_pass(db: &doctree_db::PgPool) -> anyhow::Result<usize> {
    // Read before looking, so a change made meanwhile is seen next time.
    let checked = OffsetDateTime::now_utc();
    let stale = doctree_db::reminders_to_refresh(db, BATCH).await?;
    let n = stale.len();
    for (r, state, updates) in stale {
        let field = r.field_id.clone().unwrap_or_default();
        let due = tokio::task::spawn_blocking(move || {
            row_date(&state, &updates, &field)
                .and_then(|d| due_at(&d, r.at_minute, r.before_minutes, &r.time_zone))
        })
        .await?;
        doctree_db::set_remind_at(db, r.id, due, checked).await?;
    }
    Ok(n)
}

/// Fire reminders that are due. Returns how many.
pub async fn fire_pass(state: &AppState) -> anyhow::Result<usize> {
    let db = state.db().map_err(api)?;
    let mut tx = db.begin().await?;
    let due = doctree_db::take_due_reminders(&mut tx, BATCH).await?;
    let mut told = Vec::new();
    for r in due {
        // Only about pages the person may still open (they may have left, or the page gone private).
        if crate::comments::may_open_page(state, r.workspace_id, r.user_id, r.page_id)
            .await
            .map_err(api)?
        {
            doctree_db::notify_reminder(&mut tx, &r).await?;
            told.push(r);
        }
    }
    tx.commit().await?;
    let n = told.len();
    for r in told {
        crate::comments::inbox_changed(state, r.workspace_id, r.user_id);
        if let Err(err) = email(state, &r).await {
            tracing::warn!(reminder = %r.id, "cannot email a reminder: {err}");
        }
    }
    Ok(n)
}

async fn email(state: &AppState, r: &Reminder) -> anyhow::Result<()> {
    let db = state.db().map_err(api)?;
    let Some(person) = doctree_db::user_by_id(db, r.user_id).await? else {
        return Ok(());
    };
    let page = crate::comments::page_name(state, r.workspace_id, r.page_id).await;
    let row = if r.oid == r.page_id {
        String::new()
    } else {
        format!("?row={}", r.oid)
    };
    let link = state
        .mailer
        .link(&format!("/w/{}/p/{}{row}", r.workspace_id, r.page_id));
    let what = if r.note.is_empty() {
        String::new()
    } else {
        format!("{}\n\n", r.note)
    };
    state.mailer.send(Email {
        to: person.email,
        subject: format!("Reminder: \"{page}\""),
        body: format!(
            "You asked to be reminded about \"{page}\".\n\n{what}Open it here:\n\n{link}\n"
        ),
    });
    Ok(())
}

fn api(e: crate::error::ApiError) -> anyhow::Error {
    anyhow::anyhow!("{}: {}", e.code, e.message)
}

/// Run the worker for as long as the server runs.
pub fn spawn(state: AppState) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(EVERY);
        loop {
            tick.tick().await;
            let Ok(db) = state.db() else { return };
            loop {
                match refresh_pass(db).await {
                    Ok(n) if n as i64 >= BATCH => continue,
                    Ok(_) => break,
                    Err(err) => {
                        tracing::warn!("reminder refresh failed: {err}");
                        break;
                    }
                }
            }
            if let Err(err) = fire_pass(&state).await {
                tracing::warn!("firing reminders failed: {err}");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(s: &str) -> OffsetDateTime {
        OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339).unwrap()
    }

    #[test]
    fn dates_are_read_in_the_persons_time_zone() {
        // 9:00 in Kolkata is 3:30 UTC.
        assert_eq!(
            due_at("2026-12-24", 540, 0, "Asia/Kolkata"),
            Some(utc("2026-12-24T03:30:00Z"))
        );
        // A day before, in New York (EST, UTC-5).
        assert_eq!(
            due_at("2026-12-24", 540, 24 * 60, "America/New_York"),
            Some(utc("2026-12-23T14:00:00Z"))
        );
        // Summer time: London is UTC+1 in July.
        assert_eq!(
            due_at("2026-07-01", 600, 0, "Europe/London"),
            Some(utc("2026-07-01T09:00:00Z"))
        );
        // A time in the cell wins over `at_minute`; a full timestamp is taken as it is.
        assert_eq!(
            due_at("2026-12-24T18:15", 540, 15, "Asia/Kolkata"),
            Some(utc("2026-12-24T12:30:00Z"))
        );
        assert_eq!(
            due_at("2026-12-24T10:00:00Z", 540, 0, "Asia/Kolkata"),
            Some(utc("2026-12-24T10:00:00Z"))
        );
        assert_eq!(due_at("soon", 540, 0, "Asia/Kolkata"), None);
        assert_eq!(due_at("2026-12-24", 540, 0, "Mars/Olympus"), None);
        assert!(known_zone("UTC") && !known_zone("Nowhere"));
        // Browsers may give old names (Chrome: Asia/Calcutta).
        for old in ["Asia/Calcutta", "Asia/Saigon", "US/Eastern", "Europe/Kiev"] {
            assert!(known_zone(old), "{old}");
        }
    }
}
