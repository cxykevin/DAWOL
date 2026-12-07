// SPDX-License-Identifier: AGPL-3.0-or-later

//! Aggregate collaboration state consumed by the transport bar and avatars.

use std::collections::BTreeMap;

use crate::connection::ConnectionState;
use crate::presence::PeerPresence;

#[derive(Debug, Clone, PartialEq)]
struct PeerEntry {
    presence: PeerPresence,
    updated_at_ms: u64,
}

/// Everything the collaboration UI needs for one document.
///
/// `CollabView` stores the last presence snapshot per client together with the
/// local clock value at which it arrived.  Expiry is evaluated lazily, so a
/// frame that stops receiving updates simply drops the peer after its TTL.
#[derive(Debug, Clone, PartialEq)]
pub struct CollabView {
    local_client_id: String,
    connection: ConnectionState,
    unsynced_changes: u32,
    peers: BTreeMap<String, PeerEntry>,
}

impl CollabView {
    /// Creates an offline view for the local client.
    #[must_use]
    pub fn new(local_client_id: impl Into<String>) -> Self {
        Self {
            local_client_id: local_client_id.into(),
            connection: ConnectionState::Offline,
            unsynced_changes: 0,
            peers: BTreeMap::new(),
        }
    }

    #[must_use]
    pub fn local_client_id(&self) -> &str {
        &self.local_client_id
    }

    #[must_use]
    pub fn connection(&self) -> ConnectionState {
        self.connection
    }

    pub fn set_connection(&mut self, state: ConnectionState) {
        self.connection = state;
    }

    /// Whether the document is read-only for this client.
    #[must_use]
    pub fn is_read_only(&self) -> bool {
        self.connection.is_read_only()
    }

    /// Whether local edits are allowed.
    #[must_use]
    pub fn allows_edits(&self) -> bool {
        self.connection.allows_edits()
    }

    /// Error code to show when a write is attempted, if writes are blocked.
    #[must_use]
    pub fn write_blocked(&self) -> Option<&'static str> {
        if self.is_read_only() {
            Some("E_READONLY")
        } else {
            None
        }
    }

    #[must_use]
    pub fn unsynced_changes(&self) -> u32 {
        self.unsynced_changes
    }

    pub fn set_unsynced_changes(&mut self, count: u32) {
        self.unsynced_changes = count;
    }

    /// Records the newest presence snapshot for a peer.
    ///
    /// Returns the previous presence for that client, if any.
    pub fn upsert_peer(&mut self, presence: PeerPresence, now_ms: u64) -> Option<PeerPresence> {
        self.peers
            .insert(
                presence.client_id.clone(),
                PeerEntry {
                    presence,
                    updated_at_ms: now_ms,
                },
            )
            .map(|entry| entry.presence)
    }

    /// Removes a peer immediately (for example on a disconnect message).
    pub fn remove_peer(&mut self, client_id: &str) -> bool {
        self.peers.remove(client_id).is_some()
    }

    /// Removes every expired peer and returns how many were dropped.
    pub fn prune_expired(&mut self, now_ms: u64) -> usize {
        let expired: Vec<String> = self
            .peers
            .iter()
            .filter(|(_, entry)| entry.presence.is_expired(entry.updated_at_ms, now_ms))
            .map(|(client_id, _)| client_id.clone())
            .collect();
        for client_id in &expired {
            self.peers.remove(client_id);
        }
        expired.len()
    }

    /// Presence for one client, or `None` when missing or expired.
    #[must_use]
    pub fn peer(&self, client_id: &str, now_ms: u64) -> Option<&PeerPresence> {
        self.peers
            .get(client_id)
            .filter(|entry| !entry.presence.is_expired(entry.updated_at_ms, now_ms))
            .map(|entry| &entry.presence)
    }

    /// All live peers, including the local client if it was inserted.
    #[must_use]
    pub fn alive_peers(&self, now_ms: u64) -> Vec<&PeerPresence> {
        self.peers
            .values()
            .filter(|entry| !entry.presence.is_expired(entry.updated_at_ms, now_ms))
            .map(|entry| &entry.presence)
            .collect()
    }

    /// Number of live peers.
    #[must_use]
    pub fn peer_count(&self, now_ms: u64) -> usize {
        self.alive_peers(now_ms).len()
    }

    /// Live peers other than the local client, in client-id order.
    #[must_use]
    pub fn remote_peers(&self, now_ms: u64) -> Vec<&PeerPresence> {
        self.alive_peers(now_ms)
            .into_iter()
            .filter(|peer| peer.client_id != self.local_client_id)
            .collect()
    }

    /// Number of live peers excluding the local client.
    #[must_use]
    pub fn remote_peer_count(&self, now_ms: u64) -> usize {
        self.remote_peers(now_ms).len()
    }

    /// Removes every peer regardless of TTL.
    pub fn clear_peers(&mut self) {
        self.peers.clear();
    }

    /// Status line for the transport bar.
    ///
    /// Offline and reconnecting states include the number of locally queued
    /// changes, which the design requires to stay visible to the user.
    #[must_use]
    pub fn status_text(&self) -> String {
        match (self.connection, self.unsynced_changes) {
            (ConnectionState::Offline, 0) => ConnectionState::Offline.label().to_string(),
            (ConnectionState::Offline, count) => {
                format!("离线（未同步 {count} 项）")
            }
            (ConnectionState::Reconnecting, 0) => ConnectionState::Reconnecting.label().to_string(),
            (ConnectionState::Reconnecting, count) => {
                format!("重连中（未同步 {count} 项）")
            }
            (state, _) => state.label().to_string(),
        }
    }

    /// Aggregate badge shown on a parent project for a child document.
    #[must_use]
    pub fn aggregate_subproject_badge(&self, doc_name: &str, now_ms: u64) -> String {
        format!("子工程 {doc_name} 有 {} 人", self.remote_peer_count(now_ms))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presence::{PeerColor, PeerPresence};

    fn peer(client_id: &str, ttl_ms: u32) -> PeerPresence {
        PeerPresence::new(client_id, client_id, PeerColor::default()).with_ttl(ttl_ms)
    }

    #[test]
    fn peer_expires_after_ttl_and_is_pruned() {
        let mut view = CollabView::new("local");
        view.upsert_peer(peer("remote", 1_000), 10_000);

        assert_eq!(view.peer_count(10_999), 1);
        assert!(view.peer("remote", 10_999).is_some());
        assert_eq!(view.prune_expired(10_999), 0);

        assert_eq!(view.peer_count(11_000), 0);
        assert!(view.peer("remote", 11_000).is_none());
        assert_eq!(view.prune_expired(11_000), 1);
        assert!(view.alive_peers(11_000).is_empty());
    }

    #[test]
    fn refreshing_a_peer_resets_its_ttl() {
        let mut view = CollabView::new("local");
        view.upsert_peer(peer("remote", 1_000), 1_000);
        let old = view.upsert_peer(peer("remote", 1_000), 1_500);
        assert!(old.is_some());

        assert_eq!(view.prune_expired(2_400), 0);
        assert_eq!(view.peer_count(2_400), 1);
        assert_eq!(view.prune_expired(2_500), 1);
    }

    #[test]
    fn read_only_blocks_writes_but_offline_does_not() {
        let mut view = CollabView::new("local");
        assert!(view.allows_edits());
        assert_eq!(view.write_blocked(), None);

        view.set_connection(ConnectionState::ReadOnly);
        assert!(view.is_read_only());
        assert!(!view.allows_edits());
        assert_eq!(view.write_blocked(), Some("E_READONLY"));

        view.set_connection(ConnectionState::Offline);
        assert!(view.allows_edits());
        assert_eq!(view.write_blocked(), None);
    }

    #[test]
    fn offline_status_reports_queued_changes() {
        let mut view = CollabView::new("local");
        assert_eq!(view.status_text(), "离线");
        view.set_unsynced_changes(3);
        assert_eq!(view.unsynced_changes(), 3);
        assert_eq!(view.status_text(), "离线（未同步 3 项）");

        view.set_connection(ConnectionState::Reconnecting);
        assert_eq!(view.status_text(), "重连中（未同步 3 项）");
        view.set_connection(ConnectionState::Online);
        assert_eq!(view.status_text(), "在线");
    }

    #[test]
    fn aggregate_badge_counts_remote_peers_only() {
        let mut view = CollabView::new("local");
        view.upsert_peer(peer("local", 10_000), 0);
        view.upsert_peer(peer("a", 10_000), 0);
        view.upsert_peer(peer("b", 10_000), 0);
        assert_eq!(view.peer_count(0), 3);
        assert_eq!(view.remote_peer_count(0), 2);
        assert_eq!(
            view.aggregate_subproject_badge("Drums", 0),
            "子工程 Drums 有 2 人"
        );

        assert!(view.remove_peer("a"));
        assert!(!view.remove_peer("missing"));
        assert_eq!(view.remote_peer_count(0), 1);
        view.clear_peers();
        assert_eq!(view.peer_count(0), 0);
    }
}
