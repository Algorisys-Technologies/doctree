//! Durable local storage for Yjs docs: one SQLite table of updates per doc,
//! oldest first. Mirrors `DocStore` in `packages/doctree-sync`.

use std::path::Path;
use std::sync::Mutex;

use rusqlite::{Connection, params};

pub struct DocStore {
    conn: Mutex<Connection>,
}

impl DocStore {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS doc_update (
                 id   INTEGER PRIMARY KEY AUTOINCREMENT,
                 oid  TEXT NOT NULL,
                 data BLOB NOT NULL
             );
             CREATE INDEX IF NOT EXISTS doc_update_oid ON doc_update(oid, id);",
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        // A panic while holding the lock leaves the connection usable.
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The stored rows for a doc as `(key, update)`, oldest first.
    pub fn load(&self, oid: &str) -> rusqlite::Result<Vec<(i64, Vec<u8>)>> {
        let conn = self.conn();
        let mut stmt =
            conn.prepare_cached("SELECT id, data FROM doc_update WHERE oid = ?1 ORDER BY id")?;
        stmt.query_map(params![oid], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect()
    }

    /// Append one update; returns its key.
    pub fn append(&self, oid: &str, data: &[u8]) -> rusqlite::Result<i64> {
        let conn = self.conn();
        conn.prepare_cached("INSERT INTO doc_update (oid, data) VALUES (?1, ?2)")?
            .execute(params![oid, data])?;
        Ok(conn.last_insert_rowid())
    }

    /// Replace exactly the rows `replaces` (merged into `state` by the caller)
    /// with one row. Rows another window wrote meanwhile stay.
    pub fn compact(&self, oid: &str, state: &[u8], replaces: &[i64]) -> rusqlite::Result<i64> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        {
            let mut del = tx.prepare_cached("DELETE FROM doc_update WHERE oid = ?1 AND id = ?2")?;
            for id in replaces {
                del.execute(params![oid, id])?;
            }
        }
        tx.execute(
            "INSERT INTO doc_update (oid, data) VALUES (?1, ?2)",
            params![oid, state],
        )?;
        let id = tx.last_insert_rowid();
        tx.commit()?;
        Ok(id)
    }

    pub fn remove(&self, oid: &str) -> rusqlite::Result<()> {
        self.conn()
            .execute("DELETE FROM doc_update WHERE oid = ?1", params![oid])?;
        Ok(())
    }
}

/// Frame rows as `[i64 LE key][u32 LE length][bytes]...` for one binary IPC response.
pub fn frame(rows: &[(i64, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rows.iter().map(|(_, c)| c.len() + 12).sum());
    for (key, c) in rows {
        out.extend_from_slice(&key.to_le_bytes());
        out.extend_from_slice(&(c.len() as u32).to_le_bytes());
        out.extend_from_slice(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_load_compact_remove() {
        let dir = tempfile::tempdir().unwrap();
        let store = DocStore::open(&dir.path().join("t.db")).unwrap();
        let data = |rows: Vec<(i64, Vec<u8>)>| rows.into_iter().map(|(_, d)| d).collect::<Vec<_>>();
        let k1 = store.append("a", &[1]).unwrap();
        let k2 = store.append("a", &[2, 2]).unwrap();
        store.append("b", &[9]).unwrap();
        assert_eq!(data(store.load("a").unwrap()), vec![vec![1], vec![2, 2]]);
        // Another window appended after we loaded: compaction keeps its row.
        store.append("a", &[3]).unwrap();
        store.compact("a", &[7, 7, 7], &[k1, k2]).unwrap();
        assert_eq!(data(store.load("a").unwrap()), vec![vec![3], vec![7, 7, 7]]);
        store.remove("a").unwrap();
        assert!(store.load("a").unwrap().is_empty());
        assert_eq!(data(store.load("b").unwrap()), vec![vec![9]]);
    }

    #[test]
    fn framing() {
        assert_eq!(
            frame(&[(2, vec![5])]),
            vec![2, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 5]
        );
    }
}
