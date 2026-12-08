//! In-process fan-out of live updates: one broadcast channel per workspace.
//!
//! Durability lives in Postgres; this only carries frames to sockets that are
//! open right now. A socket that falls too far behind is told to reconnect and
//! catches up through the normal state-vector exchange.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use tokio::sync::broadcast;
use uuid::Uuid;

/// One encoded Envelope for every socket attached to `oid`, except the sender's.
/// With `to`, for that person's sockets only, attached to `oid` or not.
#[derive(Debug)]
pub struct Event {
    pub origin: u64,
    pub oid: Uuid,
    pub frame: Bytes,
    pub to: Option<Uuid>,
}

const CAPACITY: usize = 1024;

#[derive(Default)]
pub struct Hub {
    channels: Mutex<HashMap<Uuid, broadcast::Sender<Arc<Event>>>>,
}

impl Hub {
    pub fn subscribe(&self, workspace: Uuid) -> broadcast::Receiver<Arc<Event>> {
        let mut channels = self.channels.lock().expect("hub lock");
        channels
            .entry(workspace)
            .or_insert_with(|| broadcast::channel(CAPACITY).0)
            .subscribe()
    }

    pub fn publish(&self, workspace: Uuid, event: Event) {
        let channels = self.channels.lock().expect("hub lock");
        if let Some(tx) = channels.get(&workspace) {
            let _ = tx.send(Arc::new(event));
        }
    }

    /// Call after dropping a receiver: forgets the channel once nobody listens.
    pub fn leave(&self, workspace: Uuid) {
        let mut channels = self.channels.lock().expect("hub lock");
        if channels
            .get(&workspace)
            .is_some_and(|tx| tx.receiver_count() == 0)
        {
            channels.remove(&workspace);
        }
    }
}
