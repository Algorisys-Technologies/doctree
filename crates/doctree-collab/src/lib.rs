//! Server-side document logic on top of `yrs`.
//!
//! The server never keeps documents in memory long term. It stores a compacted
//! state per document plus a log of updates, and uses these helpers to merge the
//! log into the state and to answer sync requests.

use yrs::updates::decoder::Decode;
use yrs::updates::encoder::Encode;
use yrs::{Doc, ReadTxn, StateVector, Transact, Update};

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
pub fn diff(
    state: &[u8],
    updates: &[Vec<u8>],
    remote_sv: &[u8],
) -> Result<Vec<u8>, CollabError> {
    let sv = StateVector::decode_v1(remote_sv)
        .map_err(|e| CollabError::InvalidStateVector(e.to_string()))?;
    let doc = load(state, updates)?;
    Ok(doc.transact().encode_state_as_update_v1(&sv))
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
