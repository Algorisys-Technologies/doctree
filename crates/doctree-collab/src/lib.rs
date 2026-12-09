//! Server-side document logic on top of `yrs`.
//!
//! The server never keeps documents in memory long term. It stores a compacted
//! state per document plus a log of updates, and uses these helpers to merge the
//! log into the state and to answer sync requests.

mod awareness;
pub mod csv;
pub mod database;
pub mod folder;
pub mod formula;
pub mod markdown;
mod shared;
mod table;
mod text;
pub use awareness::{AwarenessEntry, awareness_entries, awareness_removal};
pub use shared::{
    PageMeta, SharedPage, SharedView, database_rows, live_pages, page_meta, shared_view,
};
pub use table::{Column, Table, Values, cell_text, database_table, row_values};
pub use text::page_json;
pub use text::{PageContent, page_content, plain_text};

use yrs::updates::decoder::Decode;
use yrs::updates::encoder::Encode;
use yrs::{Any, ArrayPrelim, Doc, Map, MapPrelim, ReadTxn, StateVector, Transact, Update};

#[derive(Debug, thiserror::Error)]
pub enum CollabError {
    #[error("invalid update: {0}")]
    InvalidUpdate(String),
    #[error("invalid state vector: {0}")]
    InvalidStateVector(String),
}

/// A document's compacted state: the full state as one v1 update, and its state vector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Compacted {
    pub state: Vec<u8>,
    pub state_vector: Vec<u8>,
}

fn load(state: &[u8], updates: &[Vec<u8>]) -> Result<Doc, CollabError> {
    let doc = Doc::new();
    {
        let mut txn = doc.transact_mut();
        for bytes in std::iter::once(state).chain(updates.iter().map(Vec::as_slice)) {
            if bytes.is_empty() {
                continue;
            }
            let update =
                Update::decode_v1(bytes).map_err(|e| CollabError::InvalidUpdate(e.to_string()))?;
            txn.apply_update(update)
                .map_err(|e| CollabError::InvalidUpdate(e.to_string()))?;
        }
    }
    Ok(doc)
}

/// A doc from its stored state and pending updates, for reading or editing.
pub fn open_doc(state: &[u8], updates: &[Vec<u8>]) -> Result<Doc, CollabError> {
    load(state, updates)
}

/// The docs of a page's synced blocks (see [`markdown::synced_blocks`]).
pub fn synced_refs(state: &[u8], updates: &[Vec<u8>]) -> Result<Vec<String>, CollabError> {
    let doc = load(state, updates)?;
    let txn = doc.transact();
    Ok(txn
        .get_xml_fragment("content")
        .map(|content| markdown::synced_blocks(&content, &txn))
        .unwrap_or_default())
}

/// Merge a log of updates into a stored state. `state` may be empty for a new doc.
pub fn compact(state: &[u8], updates: &[Vec<u8>]) -> Result<Compacted, CollabError> {
    let doc = load(state, updates)?;
    let txn = doc.transact();
    Ok(Compacted {
        state: txn.encode_state_as_update_v1(&StateVector::default()),
        state_vector: txn.state_vector().encode_v1(),
    })
}

/// What a peer with `remote_sv` is missing, given our state and pending updates.
pub fn diff(state: &[u8], updates: &[Vec<u8>], remote_sv: &[u8]) -> Result<Vec<u8>, CollabError> {
    let sv = StateVector::decode_v1(remote_sv)
        .map_err(|e| CollabError::InvalidStateVector(e.to_string()))?;
    let doc = load(state, updates)?;
    Ok(doc.transact().encode_state_as_update_v1(&sv))
}

/// The server's answer to a client's SyncRequest, from one load of the doc:
/// what the client is missing, and the server's own state vector (so the client
/// can send back what the server is missing).
pub fn sync_reply(
    state: &[u8],
    updates: &[Vec<u8>],
    remote_sv: &[u8],
) -> Result<(Vec<u8>, Vec<u8>), CollabError> {
    let sv = StateVector::decode_v1(remote_sv)
        .map_err(|e| CollabError::InvalidStateVector(e.to_string()))?;
    let doc = load(state, updates)?;
    let txn = doc.transact();
    Ok((
        txn.encode_state_as_update_v1(&sv),
        txn.state_vector().encode_v1(),
    ))
}

/// A top-level page to create in a new workspace's folder doc.
pub struct SeedPage<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub kind: &'a str,
}

/// The first state of a workspace's folder doc: `pages` under the root `root_id`.
///
/// The layout must match the TypeScript `Folder` (packages/doctree-model):
/// `pages: Map<id, Map<prop, value>>` and `children: Map<parentId, Array<id>>`.
/// The server writes this once, when it creates the workspace, so two devices
/// signing in at the same time never both create the starting spaces.
pub fn folder_seed(
    root_id: &str,
    pages: &[SeedPage<'_>],
    created_by: &str,
    now_ms: f64,
) -> Compacted {
    let doc = Doc::new();
    let page_map = doc.get_or_insert_map("pages");
    let children = doc.get_or_insert_map("children");
    {
        let mut txn = doc.transact_mut();
        for page in pages {
            let props = MapPrelim::from([
                ("name", Any::from(page.name)),
                ("kind", Any::from(page.kind)),
                ("icon", Any::from("")),
                ("createdAt", Any::from(now_ms)),
                ("createdBy", Any::from(created_by)),
            ]);
            page_map.insert(&mut txn, page.id, props);
        }
        let ids: Vec<Any> = pages.iter().map(|p| Any::from(p.id)).collect();
        children.insert(&mut txn, root_id, ArrayPrelim::from(ids));
    }
    let txn = doc.transact();
    Compacted {
        state: txn.encode_state_as_update_v1(&StateVector::default()),
        state_vector: txn.state_vector().encode_v1(),
    }
}

/// Check that bytes are a well-formed v1 update before accepting them.
pub fn validate_update(bytes: &[u8]) -> Result<(), CollabError> {
    Update::decode_v1(bytes)
        .map(|_| ())
        .map_err(|e| CollabError::InvalidUpdate(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use yrs::types::ToJson;

    #[test]
    fn folder_seed_has_the_typescript_layout() {
        let seed = folder_seed(
            "root",
            &[
                SeedPage {
                    id: "a",
                    name: "General",
                    kind: "space",
                },
                SeedPage {
                    id: "b",
                    name: "Private",
                    kind: "space",
                },
            ],
            "user",
            1.0,
        );
        let doc = load(&seed.state, &[]).unwrap();
        let (pages, children) = (
            doc.get_or_insert_map("pages"),
            doc.get_or_insert_map("children"),
        );
        let txn = doc.transact();
        let json = pages.to_json(&txn).to_string();
        assert!(
            json.contains("name: General") && json.contains("kind: space"),
            "{json}"
        );
        let children = children.to_json(&txn).to_string();
        assert_eq!(children, "{root: [a, b]}");
    }
    use yrs::{GetString, Text};

    fn edit(doc: &Doc, at: u32, s: &str) -> Vec<u8> {
        let text = doc.get_or_insert_text("t");
        let before = doc.transact().state_vector();
        text.insert(&mut doc.transact_mut(), at, s);
        doc.transact().encode_state_as_update_v1(&before)
    }

    fn read(state: &[u8]) -> String {
        let doc = load(state, &[]).unwrap();
        let text = doc.get_or_insert_text("t");
        text.get_string(&doc.transact())
    }

    #[test]
    fn compacting_a_log_equals_applying_it() {
        let client = Doc::new();
        let u1 = edit(&client, 0, "hello");
        let u2 = edit(&client, 5, " world");
        let c = compact(&[], &[u1, u2]).unwrap();
        assert_eq!(read(&c.state), "hello world");

        let u3 = edit(&client, 11, "!");
        let c2 = compact(&c.state, &[u3]).unwrap();
        assert_eq!(read(&c2.state), "hello world!");
    }

    #[test]
    fn diff_sends_only_what_the_peer_lacks() {
        let client = Doc::new();
        let u1 = edit(&client, 0, "abc");
        let c = compact(&[], &[u1]).unwrap();

        // A peer that already has everything gets an empty-ish diff that changes nothing.
        let none = diff(&c.state, &[], &c.state_vector).unwrap();
        let merged = compact(&c.state, &[none]).unwrap();
        assert_eq!(merged.state_vector, c.state_vector);

        // A fresh peer gets the whole document.
        let empty_sv = StateVector::default().encode_v1();
        let all = diff(&c.state, &[], &empty_sv).unwrap();
        assert_eq!(read(&all), "abc");
    }

    #[test]
    fn garbage_is_rejected() {
        assert!(validate_update(&[0xff, 0x01, 0x02]).is_err());
    }
}
