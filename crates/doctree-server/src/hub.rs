//! In-process fan-out of live updates: one broadcast channel per workspace.
//!
//! Durability lives in Postgres; this only carries frames to sockets that are
//! open right now. A socket that falls too far behind is told to reconnect and
//! catches up through the normal state-vector exchange.
//!
//! The hub knows which sockets have each doc open, and publishes a doc's
//! updates only when another socket has it open: a client writing thousands
//! of new rows (an import) then fills nobody's channel, its own included.

use std::collections::{HashMap, HashSet};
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

const CAPACITY: usize = 8192;

#[derive(Default)]
pub struct Hub {
    channels: Mutex<HashMap<Uuid, broadcast::Sender<Arc<Event>>>>,
    /// Which connections have each doc open.
    watchers: Mutex<HashMap<Uuid, HashSet<u64>>>,
}

impl Hub {
    pub fn subscribe(&self, workspace: Uuid) -> broadcast::Receiver<Arc<Event>> {
        let mut channels = self.channels.lock().expect("hub lock");
        channels
            .entry(workspace)
            .or_insert_with(|| broadcast::channel(CAPACITY).0)
            .subscribe()
    }

    /// Connection `conn` opened `oid`.
    pub fn watch(&self, oid: Uuid, conn: u64) {
        let mut watchers = self.watchers.lock().expect("hub lock");
        watchers.entry(oid).or_default().insert(conn);
    }

    /// Connection `conn` closed `oid` (or went away).
    pub fn unwatch(&self, oid: Uuid, conn: u64) {
        let mut watchers = self.watchers.lock().expect("hub lock");
        if let Some(w) = watchers.get_mut(&oid) {
            w.remove(&conn);
            if w.is_empty() {
                watchers.remove(&oid);
            }
        }
    }

    /// Whether a connection other than `origin` has `oid` open.
    pub fn watched_by_others(&self, oid: Uuid, origin: u64) -> bool {
        let watchers = self.watchers.lock().expect("hub lock");
        watchers
            .get(&oid)
            .is_some_and(|w| w.iter().any(|&c| c != origin))
    }

    pub fn publish(&self, workspace: Uuid, event: Event) {
        // An update or cursors for one doc reach only sockets with it open.
        // Kept for everyone: the folder (guests recheck their access when it
        // changes), messages to one person, and access changes (empty frames).
        let for_watchers = event.to.is_none() && !event.frame.is_empty() && event.oid != workspace;
        if for_watchers && !self.watched_by_others(event.oid, event.origin) {
            return;
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn event(origin: u64, oid: Uuid, to: Option<Uuid>, frame: &'static [u8]) -> Event {
        Event {
            origin,
            oid,
            frame: Bytes::from_static(frame),
            to,
        }
    }

    #[test]
    fn updates_go_only_where_another_socket_has_the_doc_open() {
        let hub = Hub::default();
        let ws = Uuid::new_v4();
        let doc = Uuid::new_v4();
        let mut rx = hub.subscribe(ws);

        // Nobody else has it open: nothing is sent, not even to the sender.
        hub.watch(doc, 1);
        hub.publish(ws, event(1, doc, None, b"u"));
        assert!(rx.try_recv().is_err());

        // Another socket opens it: updates flow.
        hub.watch(doc, 2);
        hub.publish(ws, event(1, doc, None, b"u"));
        assert_eq!(rx.try_recv().unwrap().oid, doc);

        // It closes it again.
        hub.unwatch(doc, 2);
        hub.publish(ws, event(1, doc, None, b"u"));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn folder_changes_messages_to_one_person_and_access_changes_always_go() {
        let hub = Hub::default();
        let ws = Uuid::new_v4();
        let doc = Uuid::new_v4();
        let mut rx = hub.subscribe(ws);
        hub.publish(ws, event(1, ws, None, b"folder"));
        hub.publish(ws, event(1, doc, Some(Uuid::new_v4()), b"inbox"));
        hub.publish(ws, event(0, doc, None, b""));
        for _ in 0..3 {
            assert!(rx.try_recv().is_ok());
        }
    }

    #[test]
    fn a_burst_of_unwatched_updates_does_not_make_anyone_lag() {
        let hub = Hub::default();
        let ws = Uuid::new_v4();
        let mut rx = hub.subscribe(ws);
        for _ in 0..(CAPACITY * 3) {
            let row = Uuid::new_v4();
            hub.watch(row, 1);
            hub.publish(ws, event(1, row, None, b"u"));
        }
        assert!(matches!(
            rx.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
    }
}
