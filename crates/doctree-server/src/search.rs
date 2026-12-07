//! Full-text search over the text of a workspace's pages. The compactor keeps
//! each page's plain text in `collab_text`; this reads it.

use axum::Json;
use axum::extract::{Path, Query, State};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::AppState;
use crate::auth::AuthUser;
use crate::error::ApiResult;

#[derive(Deserialize)]
pub struct SearchQuery {
    q: String,
}

#[derive(Serialize)]
pub struct SearchResults {
    hits: Vec<doctree_db::SearchHit>,
}

/// `GET /api/workspaces/{id}/search?q=…`: members only, best matches first.
pub async fn search(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path(workspace): Path<Uuid>,
    Query(query): Query<SearchQuery>,
) -> ApiResult<Json<SearchResults>> {
    crate::guests::require_member(&state, workspace, user).await?;
    let Some(tsquery) = to_tsquery(&query.q) else {
        return Ok(Json(SearchResults { hits: vec![] }));
    };
    let hits = doctree_db::search(state.db()?, workspace, user, &tsquery, 30).await?;
    Ok(Json(SearchResults { hits }))
}

/// Words of what was typed, all required, the last one as a prefix (the user
/// may still be typing it). Only letters and digits get through, so the
/// result is always valid `to_tsquery` input.
pub fn to_tsquery(input: &str) -> Option<String> {
    let words: Vec<String> = input
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .take(12)
        .map(|w| w.to_lowercase())
        .collect();
    let last = words.len().checked_sub(1)?;
    Some(
        words
            .iter()
            .enumerate()
            .map(|(i, w)| {
                if i == last {
                    format!("{w}:*")
                } else {
                    w.clone()
                }
            })
            .collect::<Vec<_>>()
            .join(" & "),
    )
}

/// Any of the words (whole words, at most 12), for a ranked search that
/// tolerates words the pages do not use.
pub fn to_tsquery_any(input: &str) -> Option<String> {
    let words: Vec<String> = input
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .take(12)
        .map(|w| w.to_lowercase())
        .collect();
    (!words.is_empty()).then(|| words.join(" | "))
}

/// Index the text of pages that changed since they were last indexed.
pub async fn index_pass(db: &doctree_db::PgPool) -> anyhow::Result<usize> {
    let stale = doctree_db::stale_texts(db, 50).await?;
    let n = stale.len();
    for (oid, workspace, state) in stale {
        let text =
            match tokio::task::spawn_blocking(move || doctree_collab::plain_text(&state)).await? {
                Ok(t) => t,
                Err(err) => {
                    tracing::error!(%oid, "cannot read text: {err}");
                    String::new()
                }
            };
        doctree_db::set_text(db, oid, workspace, &text).await?;
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::to_tsquery;

    #[test]
    fn queries_are_words_and_a_prefix() {
        assert_eq!(to_tsquery("Trip  plans").as_deref(), Some("trip & plans:*"));
        assert_eq!(
            to_tsquery("o'brien & (x | !y)").as_deref(),
            Some("o & brien & x & y:*")
        );
        assert_eq!(to_tsquery("  ¿?  ").as_deref(), None);
        assert_eq!(to_tsquery("Ünïcode").as_deref(), Some("ünïcode:*"));
        assert_eq!(
            super::to_tsquery_any("Q3 budget, travel?").as_deref(),
            Some("q3 | budget | travel")
        );
        assert_eq!(super::to_tsquery_any(" - "), None);
    }
}
