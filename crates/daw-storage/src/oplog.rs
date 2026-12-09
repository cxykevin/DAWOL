// SPDX-License-Identifier: AGPL-3.0-or-later

//! Local offline op log.
//!
//! The browser persists these entries in IndexedDB; this module only owns the
//! deterministic merge window and the idempotent dedupe rule. An entry is
//! keyed by `(docId, clientId, seq)`, so replaying the same update after a
//! reconnect or a crash cannot apply it twice.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::StorageError;

/// Maximum encoded size of a single update segment.
pub const MAX_UPDATE_BYTES: usize = 256 << 10;

/// One pending local update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpLogEntry {
    #[serde(rename = "docId")]
    pub doc_id: String,
    #[serde(rename = "clientId")]
    pub client_id: String,
    pub seq: u64,
    pub vv: String,
    #[serde(with = "bytes_as_array")]
    pub update: Vec<u8>,
}

mod bytes_as_array {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], ser: S) -> Result<S::Ok, S::Error> {
        ser.serialize_bytes(bytes)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(de: D) -> Result<Vec<u8>, D::Error> {
        <Vec<u8>>::deserialize(de)
    }
}

impl OpLogEntry {
    /// Builds an entry, rejecting empty identifiers and oversized updates.
    pub fn new(
        doc_id: impl Into<String>,
        client_id: impl Into<String>,
        seq: u64,
        vv: impl Into<String>,
        update: Vec<u8>,
    ) -> Result<Self, StorageError> {
        let entry = Self {
            doc_id: doc_id.into(),
            client_id: client_id.into(),
            seq,
            vv: vv.into(),
            update,
        };
        entry.validate()?;
        Ok(entry)
    }

    /// Validates the identity fields and update size.
    pub fn validate(&self) -> Result<(), StorageError> {
        if self.doc_id.trim().is_empty() || self.client_id.trim().is_empty() {
            return Err(StorageError::InvalidPath("op log identity is empty".into()));
        }
        if self.seq == 0 {
            return Err(StorageError::InvalidPath("op log seq must be >= 1".into()));
        }
        if self.update.is_empty() || self.update.len() > MAX_UPDATE_BYTES {
            return Err(StorageError::InvalidPath(
                "op log update size out of range".into(),
            ));
        }
        Ok(())
    }

    #[must_use]
    pub fn key(&self) -> (String, String, u64) {
        (self.doc_id.clone(), self.client_id.clone(), self.seq)
    }
}

/// Injected persistence for one local op log.
///
/// Browser builds implement this over IndexedDB; tests use
/// `MemoryOpLogStore`.
pub trait OpLogStore {
    fn load(&self, doc_id: &str, client_id: &str) -> Result<Option<Vec<u8>>, StorageError>;
    fn save(&mut self, doc_id: &str, client_id: &str, bytes: &[u8]) -> Result<(), StorageError>;
    fn remove(&mut self, doc_id: &str, client_id: &str) -> Result<(), StorageError>;
}

fn check_identity(doc_id: &str, client_id: &str) -> Result<(), StorageError> {
    if doc_id.trim().is_empty() || client_id.trim().is_empty() {
        return Err(StorageError::InvalidPath("op log identity is empty".into()));
    }
    Ok(())
}

/// In-memory `OpLogStore` for tests and the local mode.
#[derive(Debug, Default)]
pub struct MemoryOpLogStore {
    entries: BTreeMap<(String, String), Vec<u8>>,
}

impl MemoryOpLogStore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl OpLogStore for MemoryOpLogStore {
    fn load(&self, doc_id: &str, client_id: &str) -> Result<Option<Vec<u8>>, StorageError> {
        check_identity(doc_id, client_id)?;
        Ok(self
            .entries
            .get(&(doc_id.to_string(), client_id.to_string()))
            .cloned())
    }

    fn save(&mut self, doc_id: &str, client_id: &str, bytes: &[u8]) -> Result<(), StorageError> {
        check_identity(doc_id, client_id)?;
        self.entries
            .insert((doc_id.to_string(), client_id.to_string()), bytes.to_vec());
        Ok(())
    }

    fn remove(&mut self, doc_id: &str, client_id: &str) -> Result<(), StorageError> {
        check_identity(doc_id, client_id)?;
        self.entries
            .remove(&(doc_id.to_string(), client_id.to_string()));
        Ok(())
    }
}

/// In-memory pending window with idempotent append and ack.
#[derive(Debug, Clone, Default)]
pub struct OpLog {
    pending: Vec<OpLogEntry>,
    seen: BTreeSet<(String, String, u64)>,
}

impl OpLog {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends an entry unless its key was already seen. Returns whether it
    /// was appended; duplicates are a successful no-op.
    pub fn append(&mut self, entry: OpLogEntry) -> Result<bool, StorageError> {
        entry.validate()?;
        if !self.seen.insert(entry.key()) {
            return Ok(false);
        }
        self.pending.push(entry);
        Ok(true)
    }

    /// Removes an acknowledged entry. The key stays in `seen`, so a replayed
    /// segment is still ignored after the ack.
    pub fn ack(&mut self, doc_id: &str, client_id: &str, seq: u64) -> bool {
        let before = self.pending.len();
        self.pending
            .retain(|e| !(e.doc_id == doc_id && e.client_id == client_id && e.seq == seq));
        before != self.pending.len()
    }

    #[must_use]
    pub fn pending(&self) -> &[OpLogEntry] {
        &self.pending
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.pending.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    /// Serializes only the pending entries; acks already removed them.
    pub fn to_bytes(&self) -> Result<Vec<u8>, StorageError> {
        serde_json::to_vec(&self.pending).map_err(|e| StorageError::Backend(e.to_string()))
    }

    /// Restores a persisted window, rebuilding the dedupe set.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, StorageError> {
        let pending: Vec<OpLogEntry> =
            serde_json::from_slice(bytes).map_err(|e| StorageError::Backend(e.to_string()))?;
        let mut log = Self::new();
        for entry in pending {
            log.append(entry)?;
        }
        Ok(log)
    }

    /// Persists the pending window through an injected store.
    pub fn persist_to<S: OpLogStore + ?Sized>(
        &self,
        store: &mut S,
        doc_id: &str,
        client_id: &str,
    ) -> Result<(), StorageError> {
        let bytes = self.to_bytes()?;
        store.save(doc_id, client_id, &bytes)
    }

    /// Loads a window from an injected store, or starts empty.
    pub fn load_from<S: OpLogStore + ?Sized>(
        store: &S,
        doc_id: &str,
        client_id: &str,
    ) -> Result<Self, StorageError> {
        match store.load(doc_id, client_id)? {
            Some(bytes) => Self::from_bytes(&bytes),
            None => Ok(Self::new()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(client: &str, seq: u64, update: &[u8]) -> OpLogEntry {
        OpLogEntry::new("prj_1", client, seq, "vv", update.to_vec()).unwrap()
    }

    #[test]
    fn duplicate_keys_are_ignored() {
        let mut log = OpLog::new();
        assert!(log.append(entry("c1", 1, b"a")).unwrap());
        assert!(!log.append(entry("c1", 1, b"a")).unwrap());
        assert!(!log
            .append(entry("c1", 1, b"replayed-different-bytes"))
            .unwrap());
        assert!(log.append(entry("c2", 1, b"b")).unwrap());
        assert_eq!(log.len(), 2);
    }

    #[test]
    fn ack_removes_but_keeps_dedupe() {
        let mut log = OpLog::new();
        log.append(entry("c1", 1, b"a")).unwrap();
        assert!(log.ack("prj_1", "c1", 1));
        assert!(log.is_empty());
        assert!(!log.ack("prj_1", "c1", 1));
        assert!(!log.append(entry("c1", 1, b"a")).unwrap());
    }

    #[test]
    fn round_trips_through_bytes() {
        let mut log = OpLog::new();
        log.append(entry("c1", 1, b"a")).unwrap();
        log.append(entry("c1", 2, b"bb")).unwrap();
        log.ack("prj_1", "c1", 1);
        let restored = OpLog::from_bytes(&log.to_bytes().unwrap()).unwrap();
        assert_eq!(restored.pending(), log.pending());
        assert_eq!(restored.pending()[0].seq, 2);
    }

    #[test]
    fn rejects_bad_entries() {
        assert!(OpLogEntry::new("", "c1", 1, "vv", b"a".to_vec()).is_err());
        assert!(OpLogEntry::new("prj_1", "c1", 0, "vv", b"a".to_vec()).is_err());
        assert!(OpLogEntry::new("prj_1", "c1", 1, "vv", Vec::new()).is_err());
        assert!(OpLogEntry::new("prj_1", "c1", 1, "vv", vec![0; MAX_UPDATE_BYTES + 1]).is_err());
    }

    #[test]
    fn memory_store_round_trips_oplog() {
        let mut store = MemoryOpLogStore::new();
        let mut log = OpLog::new();
        log.append(entry("c1", 1, b"a")).unwrap();
        log.append(entry("c2", 1, b"b")).unwrap();
        log.persist_to(&mut store, "prj_1", "local").unwrap();

        let restored = OpLog::load_from(&store, "prj_1", "local").unwrap();
        assert_eq!(restored.pending(), log.pending());

        log.ack("prj_1", "c1", 1);
        log.persist_to(&mut store, "prj_1", "local").unwrap();
        let restored = OpLog::load_from(&store, "prj_1", "local").unwrap();
        assert_eq!(restored.len(), 1);
        assert_eq!(restored.pending()[0].client_id, "c2");

        store.remove("prj_1", "local").unwrap();
        assert!(OpLog::load_from(&store, "prj_1", "local")
            .unwrap()
            .is_empty());
    }

    #[test]
    fn store_rejects_empty_identity() {
        let mut store = MemoryOpLogStore::new();
        assert!(store.save("", "c", b"x").is_err());
        assert!(store.save("d", " ", b"x").is_err());
        assert!(store.load("", "c").is_err());
        assert!(store.remove("d", "").is_err());
    }
}
