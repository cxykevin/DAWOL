// SPDX-License-Identifier: AGPL-3.0-or-later

//! Minimal, deterministic collaboration primitives for M0.
//!
//! The production document will use Loro.  This module deliberately exposes
//! the same concepts the transport and UI need now: version vectors, note
//! operations, tombstones and a transport trait.  It is good enough to test
//! convergence and offline merge without pulling the CRDT runtime into every
//! crate.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, VecDeque};

use daw_model::Note;
use serde::{Deserialize, Serialize};

/// Per-client logical clocks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionVector {
    clocks: BTreeMap<String, u64>,
}

impl VersionVector {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn get(&self, client_id: &str) -> u64 {
        self.clocks.get(client_id).copied().unwrap_or(0)
    }

    pub fn increment(&mut self, client_id: &str) -> u64 {
        let clock = self.clocks.entry(client_id.to_string()).or_insert(0);
        *clock += 1;
        *clock
    }

    pub fn observe(&mut self, client_id: &str, clock: u64) {
        let entry = self.clocks.entry(client_id.to_string()).or_insert(0);
        *entry = (*entry).max(clock);
    }

    pub fn merge(&mut self, other: &Self) {
        for (client_id, clock) in &other.clocks {
            self.observe(client_id, *clock);
        }
    }

    /// Whether this vector has observed every operation in `other`.
    #[must_use]
    pub fn covers(&self, other: &Self) -> bool {
        other
            .clocks
            .iter()
            .all(|(client_id, clock)| self.get(client_id) >= *clock)
    }

    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(&self.clocks).unwrap_or_default()
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, CollabError> {
        let clocks = serde_json::from_slice(bytes).map_err(CollabError::Json)?;
        Ok(Self { clocks })
    }
}

/// A note-level operation.  `logical_clock` is assigned by the author.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum NoteOp {
    Upsert { note: Note, logical_clock: u64 },
    Delete { note_id: String, logical_clock: u64 },
}

/// In-memory note document with tombstones.  Deletion wins when the tombstone
/// clock is at least the note clock; otherwise the newer edit wins.
#[derive(Debug, Clone, Default)]
pub struct CollabDoc {
    notes: BTreeMap<String, Note>,
    clocks: BTreeMap<String, u64>,
    tombstones: BTreeMap<String, u64>,
    pub version: VersionVector,
    seq: BTreeMap<String, u64>,
}

impl CollabDoc {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Applies an operation authored by `client_id` and advances the vector.
    pub fn apply_local(&mut self, client_id: &str, op: NoteOp) -> NoteOp {
        let clock = self.version.increment(client_id);
        let seq = self.seq.entry(client_id.to_string()).or_insert(0);
        *seq += 1;
        match op {
            NoteOp::Upsert { note, .. } => {
                let note_id = note.id.clone();
                if self
                    .tombstones
                    .get(&note_id)
                    .is_some_and(|tombstone| *tombstone >= clock)
                {
                    NoteOp::Delete {
                        note_id,
                        logical_clock: clock,
                    }
                } else {
                    self.clocks.insert(note_id.clone(), clock);
                    self.notes.insert(note_id, note.clone());
                    NoteOp::Upsert {
                        note,
                        logical_clock: clock,
                    }
                }
            }
            NoteOp::Delete { note_id, .. } => {
                let clock = self.version.get(client_id);
                self.notes.remove(&note_id);
                self.tombstones.insert(note_id.clone(), clock);
                self.clocks.insert(note_id.clone(), clock);
                NoteOp::Delete {
                    note_id,
                    logical_clock: clock,
                }
            }
        }
    }

    /// Merges another replica into this one.
    pub fn merge(&mut self, other: &Self) {
        self.version.merge(&other.version);
        for (note_id, note) in &other.notes {
            let local_clock = self.clocks.get(note_id).copied().unwrap_or(0);
            let remote_clock = other.clocks.get(note_id).copied().unwrap_or(0);
            if remote_clock > local_clock {
                self.notes.insert(note_id.clone(), note.clone());
                self.clocks.insert(note_id.clone(), remote_clock);
            }
        }
        for (note_id, clock) in &other.tombstones {
            let local = self.tombstones.get(note_id).copied().unwrap_or(0);
            if *clock > local {
                self.tombstones.insert(note_id.clone(), *clock);
                self.notes.remove(note_id);
                self.clocks.insert(note_id.clone(), *clock);
            }
        }
        for (note_id, clock) in &self.tombstones {
            if self.clocks.get(note_id).copied().unwrap_or(0) <= *clock {
                self.notes.remove(note_id);
            }
        }
    }

    #[must_use]
    pub fn notes(&self) -> Vec<&Note> {
        self.notes.values().collect()
    }

    #[must_use]
    pub fn note(&self, id: &str) -> Option<&Note> {
        self.notes.get(id)
    }

    #[must_use]
    pub fn tombstones(&self) -> &BTreeMap<String, u64> {
        &self.tombstones
    }

    /// Number of operations authored by one client.
    #[must_use]
    pub fn seq(&self, client_id: &str) -> u64 {
        self.seq.get(client_id).copied().unwrap_or(0)
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.notes.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.notes.is_empty()
    }
}

/// Error type for the M0 collaboration primitives.
#[derive(Debug, thiserror::Error)]
pub enum CollabError {
    #[error("invalid version vector: {0}")]
    Json(serde_json::Error),
    #[error("transport closed")]
    Closed,
}

/// Transport abstraction; the WebSocket/BroadcastChannel implementations live
/// in `daw-app`.
pub trait CollabTransport {
    fn send(&mut self, message: Vec<u8>) -> Result<(), CollabError>;
    fn poll(&mut self) -> Option<Vec<u8>>;
    fn close(&mut self);
}

/// In-memory transport used by tests and the local two-tab path.
#[derive(Debug, Default)]
pub struct MemoryTransport {
    inbox: VecDeque<Vec<u8>>,
    closed: bool,
}

impl MemoryTransport {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Pushes a message as if it arrived from the network.
    pub fn push_incoming(&mut self, message: Vec<u8>) {
        self.inbox.push_back(message);
    }
}

impl CollabTransport for MemoryTransport {
    fn send(&mut self, _message: Vec<u8>) -> Result<(), CollabError> {
        if self.closed {
            return Err(CollabError::Closed);
        }
        Ok(())
    }

    fn poll(&mut self) -> Option<Vec<u8>> {
        self.inbox.pop_front()
    }

    fn close(&mut self) {
        self.closed = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(id: &str, velocity: u8) -> Note {
        Note::new(id, 60, 0, 240, velocity)
    }

    #[test]
    fn version_vector_merges_and_covers() {
        let mut a = VersionVector::new();
        a.increment("a");
        a.increment("a");
        let mut b = VersionVector::new();
        b.increment("b");
        b.merge(&a);
        assert_eq!(b.get("a"), 2);
        assert!(b.covers(&a));
        let bytes = b.to_bytes();
        assert_eq!(VersionVector::from_bytes(&bytes).unwrap(), b);
    }

    #[test]
    fn concurrent_replicas_converge() {
        let mut a = CollabDoc::new();
        let mut b = CollabDoc::new();
        a.apply_local(
            "a",
            NoteOp::Upsert {
                note: note("n1", 80),
                logical_clock: 1,
            },
        );
        b.apply_local(
            "b",
            NoteOp::Upsert {
                note: note("n2", 90),
                logical_clock: 1,
            },
        );
        let a2 = a.clone();
        a.merge(&b);
        b.merge(&a2);
        assert_eq!(a.len(), 2);
        assert_eq!(b.len(), 2);
        assert_eq!(a.notes(), b.notes());
    }

    #[test]
    fn delete_wins_over_older_note() {
        let mut a = CollabDoc::new();
        a.apply_local(
            "a",
            NoteOp::Upsert {
                note: note("n1", 80),
                logical_clock: 1,
            },
        );
        a.apply_local(
            "a",
            NoteOp::Delete {
                note_id: "n1".to_string(),
                logical_clock: 2,
            },
        );
        assert!(a.note("n1").is_none());
        assert_eq!(a.tombstones().get("n1"), Some(&2));
    }

    #[test]
    fn memory_transport_round_trips_messages() {
        let mut transport = MemoryTransport::new();
        transport.push_incoming(vec![1, 2, 3]);
        assert_eq!(transport.poll(), Some(vec![1, 2, 3]));
        transport.close();
        assert!(transport.send(vec![4]).is_err());
    }
}
