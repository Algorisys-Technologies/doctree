//! Wire types for Doctree's realtime sync protocol. See `proto/sync.proto`.

pub mod sync {
    include!(concat!(env!("OUT_DIR"), "/doctree.sync.v1.rs"));
}

pub use sync::{Envelope, envelope::Body};
