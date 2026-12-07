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
        Ok(Self { conn: Mutex::new(conn) })
    }

    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        // A panic while holding the lock leaves the connection usable.
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn load(&self, oid: &str) -> rusqlite::Result<Vec<Vec<u8>>> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached("SELECT data FROM doc_update WHERE oid = ?1 ORDER BY id")?;
        stmt.query_map(params![oid], |row| row.get(0))?.collect()
    }

    pub fn append(&self, oid: &str, data: &[u8]) -> rusqlite::Result<()> {
        self.conn()
            .prepare_cached("INSERT INTO doc_update (oid, data) VALUES (?1, ?2)")?
            .execute(params![oid, data])?;
        Ok(())
    }

    pub fn compact(&self, oid: &str, state: &[u8]) -> rusqlite::Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM doc_update WHERE oid = ?1", params![oid])?;
        tx.execute("INSERT INTO doc_update (oid, data) VALUES (?1, ?2)", params![oid, state])?;
        tx.commit()
    }

    pub fn remove(&self, oid: &str) -> rusqlite::Result<()> {
        self.conn().execute("DELETE FROM doc_update WHERE oid = ?1", params![oid])?;
        Ok(())
    }
}

/// Frame a list of byte strings as `[u32 LE length][bytes]...` for one binary IPC response.
pub fn frame(chunks: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::with_capacity(chunks.iter().map(|c| c.len() + 4).sum());
    for c in chunks {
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
        store.append("a", &[1]).unwrap();
        store.append("a", &[2, 2]).unwrap();
        store.append("b", &[9]).unwrap();
        assert_eq!(store.load("a").unwrap(), vec![vec![1], vec![2, 2]]);
        store.compact("a", &[7, 7, 7]).unwrap();
        assert_eq!(store.load("a").unwrap(), vec![vec![7, 7, 7]]);
        store.remove("a").unwrap();
        assert!(store.load("a").unwrap().is_empty());
        assert_eq!(store.load("b").unwrap(), vec![vec![9]]);
    }

    #[test]
    fn framing() {
        assert_eq!(frame(&[vec![5], vec![]]), vec![1, 0, 0, 0, 5, 0, 0, 0, 0]);
    }
}
