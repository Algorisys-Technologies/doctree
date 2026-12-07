//! Background compaction: folds each doc's update log into its stored state, so
//! loading a doc reads one state plus a short tail.

use std::time::Duration;

use doctree_db::PgPool;

const EVERY: Duration = Duration::from_secs(30);
/// Compact a doc once it has this many pending updates...
const MAX_PENDING: i64 = 100;
/// ...or once it has been quiet this long.
const IDLE_SECS: f64 = 60.0;
/// A page keeps a version of itself at most this often while it changes.
pub const VERSION_EVERY_SECS: f64 = 600.0;

pub fn spawn(db: PgPool) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(EVERY);
        loop {
            tick.tick().await;
            if let Err(err) = run_once(&db, MAX_PENDING, IDLE_SECS).await {
                tracing::warn!("compaction pass failed: {err}");
            }
            // Then the search text of pages that changed (and of those never indexed).
            loop {
                match crate::search::index_pass(&db).await {
                    Ok(n) if n > 0 => continue,
                    Ok(_) => break,
                    Err(err) => {
                        tracing::warn!("search indexing failed: {err}");
                        break;
                    }
                }
            }
        }
    });
}

/// One pass over the docs that need it. Returns how many were compacted.
pub async fn run_once(db: &PgPool, max_pending: i64, idle_secs: f64) -> anyhow::Result<usize> {
    let mut done = 0;
    for oid in doctree_db::compaction_candidates(db, max_pending, idle_secs).await? {
        let mut tx = db.begin().await?;
        let Some((state, updates)) = doctree_db::lock_for_compaction(&mut tx, oid).await? else {
            // Deleted: late updates from a socket that was still attached go too.
            doctree_db::drop_updates(&mut tx, oid).await?;
            tx.commit().await?;
            continue;
        };
        if updates.is_empty() {
            continue;
        }
        let seqs: Vec<i64> = updates.iter().map(|(seq, _)| *seq).collect();
        let logs: Vec<Vec<u8>> = updates.into_iter().map(|(_, u)| u).collect();
        let compacted =
            match tokio::task::spawn_blocking(move || doctree_collab::compact(&state, &logs))
                .await?
            {
                Ok(c) => c,
                Err(err) => {
                    // Updates are validated on the way in, so this means a bug; keep the log.
                    tracing::error!(%oid, "cannot compact: {err}");
                    continue;
                }
            };
        doctree_db::finish_compaction(
            &mut tx,
            oid,
            &compacted.state,
            &compacted.state_vector,
            &seqs,
        )
        .await?;
        // Pages only (the query checks the kind); other docs have no history.
        doctree_db::save_version(&mut tx, oid, &compacted.state, VERSION_EVERY_SECS).await?;
        tx.commit().await?;
        done += 1;
    }
    Ok(done)
}
