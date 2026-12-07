//! Wire types for Doctree's realtime sync protocol. See `proto/sync.proto`.

pub mod sync {
    include!(concat!(env!("OUT_DIR"), "/doctree.sync.v1.rs"));
}

pub use sync::{Envelope, envelope::Body};

#[cfg(test)]
mod tests {
    use super::sync::{CollabKind, Update};
    use super::*;
    use prost::Message;

    /// The TypeScript codec (packages/doctree-sync/src/proto.test.ts) checks the same bytes.
    #[test]
    fn wire_format_is_pinned() {
        let env = Envelope {
            body: Some(Body::Update(Update {
                oid: vec![1; 16],
                kind: CollabKind::Document as i32,
                seq: 300,
                update: vec![9, 8, 7],
            })),
        };
        let hex: String = env
            .encode_to_vec()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(hex, FIXTURE);
    }

    const FIXTURE: &str = "121c0a1001010101010101010101010101010101100318ac022203090807";
}
