// SPDX-License-Identifier: AGPL-3.0-or-later

//! Storage abstraction and content-addressed assets.
//!
//! WebDAV is the durable backend; `MemoryStorage` exists for tests and for the
//! local mode.  ETags are always strong content hashes so `If-Match` means the
//! same thing on every WebDAV implementation.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use daw_model::{AssetKind, AssetRef};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub mod autosave;
pub mod compaction;
pub mod oplog;
pub mod repo;
pub mod webdav;

pub use autosave::{AutoSave, AutoSaveCoordinator, FlushReason};
pub use compaction::{
    CompactionLease, CompactionLeaseManager, CompactionPolicy, CompactionReason, CompactionStatus,
    LeaseError, DEFAULT_COMPACTION_INTERVAL_MS, DEFAULT_LEASE_TTL_MS, DEFAULT_MAX_UPDATE_BYTES,
    DEFAULT_MAX_UPDATE_SEGMENTS,
};
pub use oplog::{MemoryOpLogStore, OpLog, OpLogEntry, OpLogStore, MAX_UPDATE_BYTES};
pub use repo::{
    decode_update_segment, encode_update_segment, DecodedUpdate, LoadedCompactionLease,
    LoadedProject, ProjectRepo, RecoveryPlan, RepoError, SnapshotCandidate, LEASES_DIR,
    MAX_LEASE_BYTES, MAX_PROJECT_BYTES, PROJECT_FILE, SNAPSHOTS_DIR, UPDATES_DIR,
};
pub use webdav::{DavRequest, DavResponse, DavTransport, WebDavSf2Source, WebDavStorage};

/// Storage failures shared by WebDAV and the local cache.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum StorageError {
    #[error("resource not found: {0}")]
    NotFound(String),
    #[error("precondition failed")]
    PreconditionFailed,
    #[error("missing asset: {0}")]
    MissingAsset(String),
    #[error("asset hash mismatch: {0}")]
    HashMismatch(String),
    #[error("invalid range")]
    InvalidRange,
    #[error("invalid path: {0}")]
    InvalidPath(String),
    #[error("storage backend error: {0}")]
    Backend(String),
}

/// Minimal synchronous storage interface.
pub trait StorageProvider {
    fn get(&self, path: &str) -> Result<Option<Vec<u8>>, StorageError>;
    fn put(
        &mut self,
        path: &str,
        bytes: &[u8],
        if_match: Option<&str>,
    ) -> Result<String, StorageError>;

    /// Writes an immutable object if the path is free. Replaying identical
    /// bytes is a successful no-op; different bytes are a precondition error.
    /// WebDAV adapters should send `If-None-Match: *` and treat 412 as success
    /// only after verifying the existing bytes.
    fn put_if_absent(&mut self, path: &str, bytes: &[u8]) -> Result<String, StorageError> {
        match self.get(path)? {
            Some(existing) if existing == bytes => Ok(etag_for(bytes)),
            Some(_) => Err(StorageError::PreconditionFailed),
            None => self.put(path, bytes, None),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<String>, StorageError>;
    fn delete(&mut self, path: &str) -> Result<(), StorageError>;

    /// Deletes a path only when its current ETag matches. A missing path is a
    /// successful no-op so lease release stays idempotent. Backends with
    /// native conditional DELETE should override this to avoid a check/delete
    /// race.
    fn delete_if_match(&mut self, path: &str, if_match: &str) -> Result<(), StorageError> {
        match self.get(path)? {
            None => Ok(()),
            Some(bytes) if etag_for(&bytes) == if_match => self.delete(path),
            Some(_) => Err(StorageError::PreconditionFailed),
        }
    }
}

/// Strong ETag from the full content hash.
#[must_use]
pub fn etag_for(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    format!("\"sha256:{}\"", hex::encode(digest))
}

/// In-memory storage with `If-Match` semantics.
#[derive(Debug, Default)]
pub struct MemoryStorage {
    files: BTreeMap<String, Vec<u8>>,
}

impl MemoryStorage {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl StorageProvider for MemoryStorage {
    fn get(&self, path: &str) -> Result<Option<Vec<u8>>, StorageError> {
        Ok(self.files.get(path).cloned())
    }

    fn put(
        &mut self,
        path: &str,
        bytes: &[u8],
        if_match: Option<&str>,
    ) -> Result<String, StorageError> {
        let etag = etag_for(bytes);
        if let Some(expected) = if_match {
            match self.files.get(path) {
                Some(current) if etag_for(current) != expected => {
                    return Err(StorageError::PreconditionFailed);
                }
                None => return Err(StorageError::PreconditionFailed),
                _ => {}
            }
        }
        self.files.insert(path.to_string(), bytes.to_vec());
        Ok(etag)
    }

    fn list(&self, path: &str) -> Result<Vec<String>, StorageError> {
        let prefix = if path.ends_with('/') {
            path.to_string()
        } else {
            format!("{path}/")
        };
        Ok(self
            .files
            .keys()
            .filter(|key| key.starts_with(&prefix))
            .cloned()
            .collect())
    }

    fn delete(&mut self, path: &str) -> Result<(), StorageError> {
        self.files
            .remove(path)
            .map(|_| ())
            .ok_or_else(|| StorageError::NotFound(path.to_string()))
    }

    fn delete_if_match(&mut self, path: &str, if_match: &str) -> Result<(), StorageError> {
        let Some(current) = self.files.get(path) else {
            return Ok(());
        };
        if etag_for(current) != if_match {
            return Err(StorageError::PreconditionFailed);
        }
        self.files.remove(path);
        Ok(())
    }
}

/// A canonical WebDAV path under a mount root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebDavPath(String);

impl WebDavPath {
    /// Joins a relative path to a mount root and rejects escapes.
    pub fn parse(base: &str, relative: &str) -> Result<Self, StorageError> {
        let base = base.trim_end_matches('/');
        if base.is_empty() {
            return Err(StorageError::InvalidPath(base.to_string()));
        }
        let relative = relative.trim_start_matches('/');
        if relative.is_empty() {
            return Err(StorageError::InvalidPath(relative.to_string()));
        }
        let lower = relative.to_ascii_lowercase();
        if lower.contains("%2f") || relative.contains('\\') || relative.contains('\0') {
            return Err(StorageError::InvalidPath(relative.to_string()));
        }
        for component in relative.split('/') {
            if component.is_empty()
                || component == "."
                || component == ".."
                || component.ends_with('.')
                || component.ends_with(' ')
            {
                return Err(StorageError::InvalidPath(relative.to_string()));
            }
        }
        Ok(Self(format!("{base}/{relative}")))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    #[must_use]
    pub fn into_string(self) -> String {
        self.0
    }
}

/// Optional metadata carried by an update segment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpdateMeta {
    /// Content-addressed parent segment hashes.
    pub parents: Vec<String>,
    /// RFC 3339 creation time; may be empty when the caller has no clock.
    pub created_at: String,
}

impl UpdateMeta {
    #[must_use]
    pub fn new(parents: Vec<String>, created_at: &str) -> Self {
        Self {
            parents,
            created_at: created_at.to_string(),
        }
    }
}

/// Header stored at the front of an immutable CRDT update segment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateSegmentHeader {
    pub format: String,
    pub version: u32,
    #[serde(rename = "docId")]
    pub doc_id: String,
    pub author: String,
    pub seq: u64,
    pub vv: String,
    #[serde(default)]
    pub parents: Vec<String>,
    #[serde(rename = "createdAt")]
    pub created_at: String,
    #[serde(rename = "payloadSha256")]
    pub payload_sha256: String,
}

impl UpdateSegmentHeader {
    #[must_use]
    pub fn new(doc_id: &str, author: &str, seq: u64, vv: &str, payload: &[u8]) -> Self {
        Self::new_with_meta(doc_id, author, seq, vv, payload, &UpdateMeta::default())
    }

    /// New header with explicit parents and creation time.
    #[must_use]
    pub fn new_with_meta(
        doc_id: &str,
        author: &str,
        seq: u64,
        vv: &str,
        payload: &[u8],
        meta: &UpdateMeta,
    ) -> Self {
        let digest = Sha256::digest(payload);
        Self {
            format: "dawol.crdt.update".to_string(),
            version: 1,
            doc_id: doc_id.to_string(),
            author: author.to_string(),
            seq,
            vv: vv.to_string(),
            parents: meta.parents.clone(),
            created_at: meta.created_at.clone(),
            payload_sha256: hex::encode(digest),
        }
    }
}

/// Content-addressed file name for an update segment.
#[must_use]
pub fn segment_name(payload: &[u8]) -> String {
    let digest = Sha256::digest(payload);
    format!(".dawol/collab/updates/{}.crdt", hex::encode(digest))
}

/// Byte range, end exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RangeRequest {
    pub start: usize,
    pub end: usize,
}

impl RangeRequest {
    #[must_use]
    pub fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }
}

/// SoundFont/sample bytes fetched lazily from WebDAV.
pub trait Sf2Source {
    fn asset_ref(&self) -> &AssetRef;
    fn fetch_range(&mut self, range: RangeRequest) -> Result<Vec<u8>, StorageError>;
    fn finish(self) -> Result<Vec<u8>, StorageError>;
}

/// In-memory soundfont source for tests and cached assets.
#[derive(Debug)]
pub struct MemorySf2Source {
    asset: AssetRef,
    bytes: Vec<u8>,
}

impl MemorySf2Source {
    #[must_use]
    pub fn new(asset: AssetRef, bytes: Vec<u8>) -> Self {
        Self { asset, bytes }
    }

    /// Helper used by tests and import flows.
    #[must_use]
    pub fn asset_for(bytes: &[u8]) -> AssetRef {
        let digest = Sha256::digest(bytes);
        AssetRef {
            sha256: hex::encode(digest),
            kind: AssetKind::Sf2,
            bytes: bytes.len() as u64,
            license: None,
        }
    }
}

impl Sf2Source for MemorySf2Source {
    fn asset_ref(&self) -> &AssetRef {
        &self.asset
    }

    fn fetch_range(&mut self, range: RangeRequest) -> Result<Vec<u8>, StorageError> {
        if range.start > range.end || range.end > self.bytes.len() {
            return Err(StorageError::InvalidRange);
        }
        Ok(self.bytes[range.start..range.end].to_vec())
    }

    fn finish(self) -> Result<Vec<u8>, StorageError> {
        let digest = Sha256::digest(&self.bytes);
        if hex::encode(digest) != self.asset.sha256 {
            return Err(StorageError::HashMismatch(self.asset.sha256));
        }
        Ok(self.bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn if_match_prevents_lost_updates() {
        let mut storage = MemoryStorage::new();
        let first = storage.put("p/project.json", b"one", None).unwrap();
        assert!(matches!(
            storage.put("p/project.json", b"two", Some("\"sha256:nope\"")),
            Err(StorageError::PreconditionFailed)
        ));
        let second = storage.put("p/project.json", b"two", Some(&first)).unwrap();
        assert_ne!(first, second);
        assert_eq!(
            storage.get("p/project.json").unwrap(),
            Some(b"two".to_vec())
        );
    }

    #[test]
    fn webdav_path_rejects_escapes() {
        assert_eq!(
            WebDavPath::parse("/dav/user/", "projects/p/project.json")
                .unwrap()
                .as_str(),
            "/dav/user/projects/p/project.json"
        );
        for bad in ["../x", "a/%2F/b", "a\\b", "a/./b", "a/..", "a/b.", "a/b "] {
            assert!(WebDavPath::parse("/dav", bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn sf2_range_and_hash_are_checked() {
        let bytes = b"RIFF....sf2".to_vec();
        let asset = MemorySf2Source::asset_for(&bytes);
        let mut source = MemorySf2Source::new(asset.clone(), bytes.clone());
        assert_eq!(
            source.fetch_range(RangeRequest::new(0, 4)).unwrap(),
            b"RIFF"
        );
        assert!(source.fetch_range(RangeRequest::new(0, 999)).is_err());
        assert_eq!(source.finish().unwrap(), bytes);
        let bad = MemorySf2Source::new(asset, b"other".to_vec());
        assert!(matches!(bad.finish(), Err(StorageError::HashMismatch(_))));
    }

    #[test]
    fn update_segment_name_is_content_addressed() {
        let payload = b"crdt";
        let name = segment_name(payload);
        assert!(name.starts_with(".dawol/collab/updates/"));
        assert!(name.ends_with(".crdt"));
        let header = UpdateSegmentHeader::new("doc", "client", 1, "vv", payload);
        assert_eq!(header.payload_sha256.len(), 64);
    }
}
