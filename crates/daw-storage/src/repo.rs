// SPDX-License-Identifier: AGPL-3.0-or-later

//! Project repository: open/save the exported view and store CRDT segments.
//!
//! `project.json` is the exported view and the only mutable file. Everything
//! under `.dawol/collab/` is content addressed and immutable, so concurrent
//! writers never need a single-writer lock: they upload different file names.

use daw_model::{Project, ProjectError};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::compaction::{CompactionLease, CompactionPolicy, CompactionReason, CompactionStatus};
use crate::oplog::MAX_UPDATE_BYTES;
use crate::{
    etag_for, segment_name, StorageError, StorageProvider, UpdateMeta, UpdateSegmentHeader,
};

/// Exported view name at the project root.
pub const PROJECT_FILE: &str = "project.json";
/// Directory holding immutable update segments.
pub const UPDATES_DIR: &str = ".dawol/collab/updates";
/// Directory holding snapshot segments.
pub const SNAPSHOTS_DIR: &str = ".dawol/collab/snapshots";
/// Directory holding compactor leases.
pub const LEASES_DIR: &str = ".dawol/collab/leases";
/// Hard limit for the exported view (design §2).
pub const MAX_PROJECT_BYTES: usize = 8 << 20;
/// Lease objects are tiny; reject anything implausible.
pub const MAX_LEASE_BYTES: usize = 4 << 10;

const MAGIC: &[u8] = b"DAWOLCRDT1\n";

/// Repository operations failed.
#[derive(Debug, thiserror::Error)]
pub enum RepoError {
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error("project json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("project is invalid: {0}")]
    Project(#[from] ProjectError),
    #[error("repository root must not be empty")]
    EmptyRoot,
    #[error("{0} must not be empty")]
    EmptyField(&'static str),
    #[error("project.json is too large: {0} bytes (limit {MAX_PROJECT_BYTES})")]
    ProjectTooLarge(usize),
    #[error("update seq must be at least 1")]
    SeqOutOfRange,
    #[error("lease token must be at least 1")]
    LeaseTokenOutOfRange,
    #[error("lease is too large: {0} bytes (limit {MAX_LEASE_BYTES})")]
    LeaseTooLarge(usize),
    #[error("update payload is empty or exceeds {MAX_UPDATE_BYTES} bytes")]
    UpdateSize,
    #[error("malformed update segment: {0}")]
    MalformedSegment(String),
    #[error("update payload hash mismatch: {0}")]
    PayloadHashMismatch(String),
}

/// A successfully opened project plus the ETag to use for the next write.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedProject {
    pub project: Project,
    pub etag: String,
}

/// A persisted compactor lease plus the ETag for conditional replacement.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedCompactionLease {
    pub lease: CompactionLease,
    pub etag: String,
}

/// One immutable snapshot available to the replay callback.
#[derive(Debug, Clone, PartialEq)]
pub struct SnapshotCandidate {
    pub path: String,
    pub payload: Vec<u8>,
}

/// Inputs for rebuilding an exported view when `project.json` is missing.
///
/// Every snapshot is returned so the caller can pick the one whose version
/// vector is reachable; the storage layer does not guess from a hash name.
#[derive(Debug, Clone, PartialEq)]
pub struct RecoveryPlan {
    pub snapshots: Vec<SnapshotCandidate>,
    pub update_paths: Vec<String>,
    pub updates: Vec<DecodedUpdate>,
}

/// Mutable state shared by open/save and segment upload.
pub struct ProjectRepo {
    storage: Box<dyn StorageProvider>,
    root: String,
}

impl ProjectRepo {
    /// Binds a storage backend to a project directory. The directory is not
    /// created here; `project.json` may not exist yet.
    pub fn new(
        storage: Box<dyn StorageProvider>,
        root: impl Into<String>,
    ) -> Result<Self, RepoError> {
        let root = root.into().trim().trim_matches('/').to_string();
        if root.is_empty() {
            return Err(RepoError::EmptyRoot);
        }
        Ok(Self { storage, root })
    }

    #[must_use]
    pub fn root(&self) -> &str {
        &self.root
    }

    #[must_use]
    pub fn project_path(&self) -> String {
        self.join(PROJECT_FILE)
    }

    /// Reads and validates `project.json`; `None` means the project is new.
    pub fn load(&self) -> Result<Option<LoadedProject>, RepoError> {
        let path = self.project_path();
        let Some(bytes) = self.storage.get(&path)? else {
            return Ok(None);
        };
        let project: Project = serde_json::from_slice(&bytes)?;
        project.validate()?;
        Ok(Some(LoadedProject {
            project,
            etag: etag_for(&bytes),
        }))
    }

    /// Writes the exported view.
    ///
    /// `expected_etag` must be the ETag returned by `load`; `None` is
    /// create-only and succeeds only when no `project.json` exists.
    ///
    /// `rev` belongs to the stored document, not to the caller: the base
    /// revision is read from the current object and the new object is written
    /// with `rev + 1`. The write itself is still guarded by `If-Match` (or
    /// `If-None-Match: *`), so a stale writer is rejected and the stored
    /// revision only advances when the write actually lands.
    pub fn save(
        &mut self,
        project: &Project,
        expected_etag: Option<&str>,
    ) -> Result<String, RepoError> {
        self.save_view(project, expected_etag, None)
    }

    /// Writes the exported view with an explicit collaboration version vector.
    ///
    /// `vv` must not be empty; the stored `project.json` carries it so older
    /// tools and render requests can see which CRDT state produced the view.
    pub fn save_with_vv(
        &mut self,
        project: &Project,
        expected_etag: Option<&str>,
        vv: &str,
    ) -> Result<String, RepoError> {
        if vv.trim().is_empty() {
            return Err(RepoError::EmptyField("vv"));
        }
        self.save_view(project, expected_etag, Some(vv))
    }

    fn save_view(
        &mut self,
        project: &Project,
        expected_etag: Option<&str>,
        vv: Option<&str>,
    ) -> Result<String, RepoError> {
        project.validate()?;
        let path = self.project_path();

        let base_rev = match self.storage.get(&path)? {
            Some(bytes) => {
                if expected_etag.is_none() {
                    return Err(StorageError::PreconditionFailed.into());
                }
                serde_json::from_slice::<Project>(&bytes)?.rev
            }
            None => {
                if expected_etag.is_some() {
                    return Err(StorageError::PreconditionFailed.into());
                }
                0
            }
        };

        let mut next = project.clone();
        next.rev = base_rev.saturating_add(1);
        if let Some(vv) = vv {
            next.vv = vv.to_string();
        }
        // Serializing a fixed revision guarantees a byte change on every save,
        // even when the caller passes an unchanged project.
        let bytes = serde_json::to_vec(&next)?;
        if bytes.len() > MAX_PROJECT_BYTES {
            return Err(RepoError::ProjectTooLarge(bytes.len()));
        }

        let etag = match expected_etag {
            Some(etag) => self.storage.put(&path, &bytes, Some(etag))?,
            None => self.storage.put_if_absent(&path, &bytes)?,
        };
        Ok(etag)
    }

    /// Stores an immutable update segment. Re-uploading the same payload is a
    /// successful no-op (412 on WebDAV is verified by `put_if_absent`).
    pub fn append_update(
        &mut self,
        doc_id: &str,
        author: &str,
        seq: u64,
        vv: &str,
        payload: &[u8],
    ) -> Result<String, RepoError> {
        self.append_update_with_meta(doc_id, author, seq, vv, payload, &UpdateMeta::default())
    }

    /// Stores an immutable update segment carrying CRDT parents and creation
    /// time.  The payload remains opaque; Loro integration supplies it.
    pub fn append_update_with_meta(
        &mut self,
        doc_id: &str,
        author: &str,
        seq: u64,
        vv: &str,
        payload: &[u8],
        meta: &UpdateMeta,
    ) -> Result<String, RepoError> {
        for (value, field) in [(doc_id, "docId"), (author, "author"), (vv, "vv")] {
            if value.trim().is_empty() {
                return Err(RepoError::EmptyField(field));
            }
        }
        if seq == 0 {
            return Err(RepoError::SeqOutOfRange);
        }
        if payload.is_empty() || payload.len() > MAX_UPDATE_BYTES {
            return Err(RepoError::UpdateSize);
        }
        let header = UpdateSegmentHeader::new_with_meta(doc_id, author, seq, vv, payload, meta);
        let encoded = encode_update_segment(&header, payload)?;
        let relative = segment_name(payload);
        let path = self.join(&relative);
        self.storage.put_if_absent(&path, &encoded)?;
        Ok(path)
    }

    /// Lists stored update segments (full paths, sorted).
    pub fn list_updates(&self) -> Result<Vec<String>, RepoError> {
        Ok(self.storage.list(&self.join(UPDATES_DIR))?)
    }

    /// Stores a full-state snapshot. Snapshots are immutable and content
    /// addressed by payload hash plus a truncated version-vector hash.
    pub fn save_snapshot(&mut self, vv: &str, payload: &[u8]) -> Result<String, RepoError> {
        if vv.trim().is_empty() {
            return Err(RepoError::EmptyField("vv"));
        }
        if payload.is_empty() || payload.len() > MAX_UPDATE_BYTES {
            return Err(RepoError::UpdateSize);
        }
        let digest = hex::encode(Sha256::digest(payload));
        let vv_digest = hex::encode(Sha256::digest(vv.as_bytes()));
        let relative = format!("{SNAPSHOTS_DIR}/{digest}-{}.crdt", &vv_digest[..16]);
        let path = self.join(&relative);
        self.storage.put_if_absent(&path, payload)?;
        Ok(path)
    }

    /// Lists stored snapshots (full paths, sorted).
    pub fn list_snapshots(&self) -> Result<Vec<String>, RepoError> {
        Ok(self.storage.list(&self.join(SNAPSHOTS_DIR))?)
    }

    fn lease_path(&self, doc_id: &str) -> Result<String, RepoError> {
        let doc_id = doc_id.trim();
        if doc_id.is_empty() {
            return Err(RepoError::EmptyField("docId"));
        }
        if doc_id.contains('/')
            || doc_id.contains('\\')
            || doc_id.contains("..")
            || doc_id.ends_with('.')
            || doc_id.ends_with(' ')
        {
            return Err(StorageError::InvalidPath(doc_id.to_string()).into());
        }
        Ok(self.join(&format!("{LEASES_DIR}/{doc_id}.json")))
    }

    /// Reads a persisted compactor lease and its ETag.
    pub fn load_lease(&self, doc_id: &str) -> Result<Option<LoadedCompactionLease>, RepoError> {
        let doc_id = doc_id.trim();
        let path = self.lease_path(doc_id)?;
        let Some(bytes) = self.storage.get(&path)? else {
            return Ok(None);
        };
        let lease: CompactionLease = serde_json::from_slice(&bytes)?;
        if lease.doc_id != doc_id {
            return Err(RepoError::MalformedSegment("lease docId mismatch".into()));
        }
        Ok(Some(LoadedCompactionLease {
            lease,
            etag: etag_for(&bytes),
        }))
    }

    /// Writes a compactor lease with `If-None-Match` / `If-Match` semantics.
    pub fn save_lease(
        &mut self,
        lease: &CompactionLease,
        expected_etag: Option<&str>,
    ) -> Result<String, RepoError> {
        let doc_id = lease.doc_id.trim();
        let path = self.lease_path(doc_id)?;
        if lease.owner.trim().is_empty() {
            return Err(RepoError::EmptyField("owner"));
        }
        if lease.token == 0 {
            return Err(RepoError::LeaseTokenOutOfRange);
        }
        if lease.expires_at_ms == 0 {
            return Err(RepoError::EmptyField("expiresAt"));
        }
        let mut stored = lease.clone();
        stored.doc_id = doc_id.to_string();
        let bytes = serde_json::to_vec(&stored)?;
        if bytes.len() > MAX_LEASE_BYTES {
            return Err(RepoError::LeaseTooLarge(bytes.len()));
        }
        let etag = match expected_etag {
            Some(etag) => self.storage.put(&path, &bytes, Some(etag))?,
            None => self.storage.put_if_absent(&path, &bytes)?,
        };
        Ok(etag)
    }

    /// Deletes a lease, optionally guarded by the ETag returned by `load_lease`.
    pub fn delete_lease(
        &mut self,
        doc_id: &str,
        expected_etag: Option<&str>,
    ) -> Result<(), RepoError> {
        let path = self.lease_path(doc_id.trim())?;
        if let Some(expected) = expected_etag {
            return self
                .storage
                .delete_if_match(&path, expected)
                .map_err(Into::into);
        }
        match self.storage.delete(&path) {
            Ok(()) | Err(StorageError::NotFound(_)) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    /// Counts update segments, encoded update bytes and snapshots.
    ///
    /// Bytes are the actual encoded segment sizes, including the header, so a
    /// WebDAV byte quota and this status agree.
    pub fn compaction_status(&self) -> Result<CompactionStatus, RepoError> {
        let update_paths = self.list_updates()?;
        let mut update_bytes = 0usize;
        for path in &update_paths {
            update_bytes = update_bytes.saturating_add(self.read(path)?.len());
        }
        Ok(CompactionStatus {
            update_segments: update_paths.len(),
            update_bytes,
            snapshots: self.list_snapshots()?.len(),
        })
    }

    /// Returns why the policy wants compaction for this project.
    pub fn compaction_due(
        &self,
        policy: &CompactionPolicy,
        now_ms: u64,
        last_compaction_ms: Option<u64>,
    ) -> Result<Option<CompactionReason>, RepoError> {
        let status = self.compaction_status()?;
        Ok(policy.due(&status, now_ms, last_compaction_ms))
    }

    /// Collects deterministic recovery inputs when `project.json` is absent.
    ///
    /// All snapshots are returned and sorted by path; the replay callback
    /// selects the reachable one using its own version vector. Snapshot names
    /// carry hashes, not a clock, so storage must not guess chronology.
    /// Updates are ordered by `(seq, author, path)` and remain opaque CRDT
    /// bytes for the caller to merge.
    pub fn recovery_plan(&self) -> Result<Option<RecoveryPlan>, RepoError> {
        let mut snapshots = Vec::new();
        for path in self.list_snapshots()? {
            let payload = self.read(&path)?;
            snapshots.push(SnapshotCandidate { path, payload });
        }
        snapshots.sort_by(|left, right| left.path.cmp(&right.path));

        let mut entries = Vec::new();
        for path in self.list_updates()? {
            entries.push((path.clone(), self.read_update(&path)?));
        }
        if snapshots.is_empty() && entries.is_empty() {
            return Ok(None);
        }
        entries.sort_by(|(left_path, left), (right_path, right)| {
            left.header
                .seq
                .cmp(&right.header.seq)
                .then_with(|| left.header.author.cmp(&right.header.author))
                .then_with(|| left_path.cmp(right_path))
        });
        let (update_paths, updates): (Vec<_>, Vec<_>) = entries.into_iter().unzip();
        Ok(Some(RecoveryPlan {
            snapshots,
            update_paths,
            updates,
        }))
    }

    /// Opens `project.json`, or rebuilds the exported view from a recovery
    /// plan via `replay` when the view is missing.
    ///
    /// The callback receives every snapshot candidate plus every update
    /// segment; it is responsible for selecting a reachable snapshot, Loro
    /// deserialization / merging, and setting the exported view's `rev`/`vv`.
    /// The rebuilt view is validated but not written back; the caller decides
    /// when to export it.
    pub fn open_with_recovery<F>(&self, replay: F) -> Result<Option<LoadedProject>, RepoError>
    where
        F: FnOnce(&RecoveryPlan) -> Result<Project, RepoError>,
    {
        if let Some(loaded) = self.load()? {
            return Ok(Some(loaded));
        }
        let Some(plan) = self.recovery_plan()? else {
            return Ok(None);
        };
        let project = replay(&plan)?;
        project.validate()?;
        let bytes = serde_json::to_vec(&project)?;
        if bytes.len() > MAX_PROJECT_BYTES {
            return Err(RepoError::ProjectTooLarge(bytes.len()));
        }
        Ok(Some(LoadedProject {
            project,
            etag: etag_for(&bytes),
        }))
    }

    /// Reads any stored object by full path.
    pub fn read(&self, path: &str) -> Result<Vec<u8>, RepoError> {
        self.storage
            .get(path)?
            .ok_or_else(|| StorageError::NotFound(path.to_string()).into())
    }

    /// Decodes a stored update segment, verifying the header and payload hash.
    pub fn read_update(&self, path: &str) -> Result<DecodedUpdate, RepoError> {
        let bytes = self.read(path)?;
        decode_update_segment(&bytes)
    }

    fn join(&self, relative: &str) -> String {
        format!("{}/{relative}", self.root)
    }
}

/// Decoded immutable update segment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DecodedUpdate {
    pub header: UpdateSegmentHeader,
    #[serde(with = "raw_bytes")]
    pub payload: Vec<u8>,
}

mod raw_bytes {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], ser: S) -> Result<S::Ok, S::Error> {
        ser.serialize_bytes(bytes)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(de: D) -> Result<Vec<u8>, D::Error> {
        <Vec<u8>>::deserialize(de)
    }
}

/// Encodes `magic | u32 header length | header JSON | payload`.
pub fn encode_update_segment(
    header: &UpdateSegmentHeader,
    payload: &[u8],
) -> Result<Vec<u8>, RepoError> {
    let header_bytes = serde_json::to_vec(header)?;
    let header_len = u32::try_from(header_bytes.len())
        .map_err(|_| RepoError::MalformedSegment("header too large".into()))?;
    let mut out = Vec::with_capacity(MAGIC.len() + 4 + header_bytes.len() + payload.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&header_len.to_be_bytes());
    out.extend_from_slice(&header_bytes);
    out.extend_from_slice(payload);
    Ok(out)
}

/// Decodes and verifies an update segment.
pub fn decode_update_segment(bytes: &[u8]) -> Result<DecodedUpdate, RepoError> {
    let rest = bytes
        .strip_prefix(MAGIC)
        .ok_or_else(|| RepoError::MalformedSegment("missing magic".into()))?;
    if rest.len() < 4 {
        return Err(RepoError::MalformedSegment("missing header length".into()));
    }
    let header_len = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
    let body = &rest[4..];
    if header_len > body.len() {
        return Err(RepoError::MalformedSegment(
            "header length out of range".into(),
        ));
    }
    let (header_bytes, payload) = body.split_at(header_len);
    let header: UpdateSegmentHeader = serde_json::from_slice(header_bytes)?;
    if header.format != "dawol.crdt.update" || header.version != 1 {
        return Err(RepoError::MalformedSegment(format!(
            "unexpected format {} v{}",
            header.format, header.version
        )));
    }
    let digest = hex::encode(Sha256::digest(payload));
    if digest != header.payload_sha256 {
        return Err(RepoError::PayloadHashMismatch(header.payload_sha256));
    }
    Ok(DecodedUpdate {
        header,
        payload: payload.to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use daw_model::Project;

    use super::*;
    use crate::MemoryStorage;

    #[derive(Clone, Default)]
    struct Shared(#[allow(dead_code)] Rc<RefCell<MemoryStorage>>);

    impl StorageProvider for Shared {
        fn get(&self, path: &str) -> Result<Option<Vec<u8>>, StorageError> {
            self.0.borrow().get(path)
        }
        fn put(
            &mut self,
            path: &str,
            bytes: &[u8],
            if_match: Option<&str>,
        ) -> Result<String, StorageError> {
            self.0.borrow_mut().put(path, bytes, if_match)
        }
        fn list(&self, path: &str) -> Result<Vec<String>, StorageError> {
            self.0.borrow().list(path)
        }
        fn delete(&mut self, path: &str) -> Result<(), StorageError> {
            self.0.borrow_mut().delete(path)
        }
    }

    fn repo(root: &str) -> ProjectRepo {
        ProjectRepo::new(Box::new(MemoryStorage::new()), root).unwrap()
    }

    #[test]
    fn project_roundtrip_and_stale_etag() {
        let mut repo = repo("projects/p1");
        assert!(repo.load().unwrap().is_none());

        let first = repo.save(&Project::demo(), None).unwrap();
        let loaded = repo.load().unwrap().expect("project");
        assert_eq!(loaded.etag, first);
        assert_eq!(loaded.project.rev, 1);
        assert_eq!(loaded.project.tracks, Project::demo().tracks);
        assert_eq!(loaded.project.tempo, Project::demo().tempo);

        assert!(matches!(
            repo.save(&Project::demo(), Some(r#""sha256:nope""#)),
            Err(RepoError::Storage(StorageError::PreconditionFailed))
        ));
        let second = repo.save(&Project::demo(), Some(&first)).unwrap();
        assert_ne!(first, second);
        assert_eq!(repo.load().unwrap().unwrap().etag, second);
    }

    #[test]
    fn exported_view_stays_readable_without_crdt() {
        let mut repo = repo("projects/p2");
        repo.save(&Project::demo(), None).unwrap();
        let raw = repo.read(&repo.project_path()).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(value["format"], "dawol.project");
        assert_eq!(value["version"], 3);
        assert_eq!(value["id"], "prj_demo");
        assert_eq!(value["tracks"].as_array().unwrap().len(), 1);
        assert_eq!(value["rev"], 1);
    }

    #[test]
    fn invalid_project_is_rejected_before_write() {
        let mut repo = repo("projects/p3");
        let mut project = Project::demo();
        project.id = "  ".into();
        assert!(matches!(
            repo.save(&project, None),
            Err(RepoError::Project(_))
        ));
        assert!(repo.load().unwrap().is_none());
        assert!(repo.list_updates().unwrap().is_empty());
    }

    #[test]
    fn updates_are_immutable_and_content_addressed() {
        let mut repo = repo("projects/p4");
        let a = repo
            .append_update("prj_1", "c1", 1, "vv1", b"update-a")
            .unwrap();
        let a_again = repo
            .append_update("prj_1", "c1", 1, "vv1", b"update-a")
            .unwrap();
        assert_eq!(a, a_again);
        let b = repo
            .append_update("prj_1", "c2", 1, "vv2", b"update-b")
            .unwrap();
        assert_ne!(a, b);
        assert_eq!(repo.list_updates().unwrap().len(), 2);

        let decoded = repo.read_update(&a).unwrap();
        assert_eq!(decoded.payload, b"update-a");
        assert_eq!(decoded.header.doc_id, "prj_1");
        assert_eq!(repo.read_update(&b).unwrap().header.author, "c2");

        assert!(matches!(
            repo.append_update("prj_1", "c1", 2, "", b"x"),
            Err(RepoError::EmptyField("vv"))
        ));
        assert!(matches!(
            repo.append_update("prj_1", "c1", 2, "vv", &[]),
            Err(RepoError::UpdateSize)
        ));
        assert!(matches!(
            repo.append_update("prj_1", "c1", 2, "vv", &vec![0; MAX_UPDATE_BYTES + 1],),
            Err(RepoError::UpdateSize)
        ));
    }

    #[test]
    fn snapshot_plus_updates_rebuilds_state() {
        let mut repo = repo("projects/p5");
        let snap = repo.save_snapshot("vv-base", b"snap").unwrap();
        let u1 = repo.append_update("prj_1", "c1", 1, "vv1", b"+u1").unwrap();
        let u2 = repo.append_update("prj_1", "c2", 1, "vv2", b"+u2").unwrap();

        let mut rebuilt = repo.read(&snap).unwrap();
        for path in [u1, u2] {
            rebuilt.extend_from_slice(&repo.read_update(&path).unwrap().payload);
        }
        assert_eq!(rebuilt, b"snap+u1+u2");
        assert_eq!(repo.list_snapshots().unwrap().len(), 1);

        // Identical snapshot bytes and vv are idempotent.
        assert_eq!(repo.save_snapshot("vv-base", b"snap").unwrap(), snap);
        assert!(matches!(
            repo.save_snapshot("", b"x"),
            Err(RepoError::EmptyField("vv"))
        ));
    }

    #[test]
    fn concurrent_writers_need_no_lock() {
        let storage = Shared::default();
        let mut a = ProjectRepo::new(Box::new(storage.clone()), "projects/p6").unwrap();
        let mut b = ProjectRepo::new(Box::new(storage), "projects/p6").unwrap();

        let from_a = a.append_update("prj_1", "client-a", 1, "va", b"a").unwrap();
        let from_b = b.append_update("prj_1", "client-b", 1, "vb", b"b").unwrap();
        assert_ne!(from_a, from_b);
        assert_eq!(a.list_updates().unwrap().len(), 2);
        assert_eq!(b.list_updates().unwrap().len(), 2);

        // The mutable view still uses conditional writes: `None` is only a
        // create, so the second writer must reload first and then pass If-Match.
        let win = a.save(&Project::demo(), None).unwrap();
        let reloaded = b.load().unwrap().expect("project");
        assert_eq!(reloaded.etag, win);

        // A reloaded editor proves its base ETag: a stale one is rejected.
        assert!(matches!(
            b.save(&Project::demo(), Some(r#""sha256:stale""#)),
            Err(RepoError::Storage(StorageError::PreconditionFailed))
        ));
        let merged = b.save(&Project::demo(), Some(&win)).unwrap();
        assert_ne!(win, merged);
    }

    #[test]
    fn updates_carry_parents_and_created_at() {
        let mut repo = repo("projects/p7");
        let parents = vec!["sha256:parent".to_string()];
        let path = repo
            .append_update_with_meta(
                "prj_1",
                "c1",
                3,
                "vv",
                b"payload",
                &UpdateMeta::new(parents.clone(), "2026-12-08T00:00:00Z"),
            )
            .unwrap();
        let decoded = repo.read_update(&path).unwrap();
        assert_eq!(decoded.header.seq, 3);
        assert_eq!(decoded.header.parents, parents);
        assert_eq!(decoded.header.created_at, "2026-12-08T00:00:00Z");
        assert!(matches!(
            repo.append_update("prj_1", "c1", 0, "vv", b"zero"),
            Err(RepoError::SeqOutOfRange)
        ));
    }

    #[test]
    fn recovery_plan_collects_snapshot_and_sorted_updates() {
        let mut repo = repo("projects/p8");
        let snapshot = repo.save_snapshot("vv-base", b"snap").unwrap();
        let second = repo
            .append_update("prj_1", "c2", 2, "vv2", b"second")
            .unwrap();
        let first = repo
            .append_update("prj_1", "c1", 1, "vv1", b"first")
            .unwrap();

        let plan = repo.recovery_plan().unwrap().expect("plan");
        assert_eq!(plan.snapshots.len(), 1);
        assert_eq!(plan.snapshots[0].path, snapshot);
        assert_eq!(plan.snapshots[0].payload, b"snap");
        assert_eq!(plan.update_paths, vec![first, second]);
        assert_eq!(plan.updates[0].header.seq, 1);
        assert_eq!(plan.updates[1].header.seq, 2);
    }

    #[test]
    fn open_with_recovery_rebuilds_only_when_view_missing() {
        let mut repo = repo("projects/p9");
        let mut replayed = false;
        let empty = repo
            .open_with_recovery(|_| {
                replayed = true;
                Ok(Project::demo())
            })
            .unwrap();
        assert!(empty.is_none());
        assert!(!replayed);

        repo.save_snapshot("vv-base", b"snap").unwrap();
        let mut calls = 0;
        let recovered = repo
            .open_with_recovery(|plan| {
                calls += 1;
                assert_eq!(plan.snapshots[0].payload, b"snap");
                Ok(Project::demo())
            })
            .unwrap()
            .expect("recovered project");
        assert_eq!(calls, 1);
        assert_eq!(recovered.project.id, "prj_demo");
        assert!(recovered.etag.starts_with("\"sha256:"));

        repo.save(&Project::demo(), None).unwrap();
        let loaded = repo
            .open_with_recovery(|_| {
                calls += 1;
                Ok(Project::demo())
            })
            .unwrap()
            .expect("stored project");
        assert_eq!(calls, 1);
        assert_eq!(loaded.project.rev, 1);
    }

    #[test]
    fn exported_view_carries_explicit_vv() {
        let mut repo = repo("projects/p10");
        repo.save_with_vv(&Project::demo(), None, "AAEC").unwrap();
        let value: serde_json::Value =
            serde_json::from_slice(&repo.read(&repo.project_path()).unwrap()).unwrap();
        assert_eq!(value["vv"], "AAEC");
        let loaded = repo.load().unwrap().expect("project");
        assert_eq!(loaded.project.vv, "AAEC");
        assert!(matches!(
            repo.save_with_vv(&Project::demo(), Some(&loaded.etag), " "),
            Err(RepoError::EmptyField("vv"))
        ));
    }

    #[test]
    fn recovery_plan_returns_all_snapshots_sorted() {
        let mut repo = repo("projects/p11");
        let first = repo.save_snapshot("vv-1", b"one").unwrap();
        let second = repo.save_snapshot("vv-2", b"two").unwrap();
        let mut expected = vec![(first, b"one".to_vec()), (second, b"two".to_vec())];
        expected.sort_by(|left, right| left.0.cmp(&right.0));

        let plan = repo.recovery_plan().unwrap().expect("plan");
        let actual: Vec<(String, Vec<u8>)> = plan
            .snapshots
            .iter()
            .map(|snapshot| (snapshot.path.clone(), snapshot.payload.clone()))
            .collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn compaction_status_counts_updates_bytes_and_snapshots() {
        let mut repo = repo("projects/p12");
        let first = repo.append_update("prj_1", "c1", 1, "vv1", b"a").unwrap();
        let second = repo.append_update("prj_1", "c2", 1, "vv2", b"bb").unwrap();
        repo.save_snapshot("vv-base", b"snap").unwrap();

        let status = repo.compaction_status().unwrap();
        assert_eq!(status.update_segments, 2);
        assert_eq!(status.snapshots, 1);
        let expected_bytes = repo.read(&first).unwrap().len() + repo.read(&second).unwrap().len();
        assert_eq!(status.update_bytes, expected_bytes);

        let policy = CompactionPolicy::new(2, usize::MAX, 60_000);
        assert_eq!(
            repo.compaction_due(&policy, 0, Some(0)).unwrap(),
            Some(CompactionReason::SegmentCount)
        );

        let empty = self::repo("projects/p13");
        assert_eq!(
            empty.compaction_status().unwrap(),
            CompactionStatus::default()
        );
        assert!(empty.compaction_due(&policy, 0, None).unwrap().is_none());
    }

    #[test]
    fn lease_roundtrip_is_conditional() {
        let mut repo = repo("projects/lease1");
        let lease = CompactionLease {
            doc_id: "doc1".to_string(),
            owner: "c1".to_string(),
            token: 1,
            expires_at_ms: 30_000,
        };
        let first = repo.save_lease(&lease, None).unwrap();
        let loaded = repo.load_lease("doc1").unwrap().expect("lease");
        assert_eq!(loaded.lease, lease);
        assert_eq!(loaded.etag, first);

        let mut renewed = lease.clone();
        renewed.expires_at_ms = 60_000;
        assert!(matches!(
            repo.save_lease(&renewed, Some(r#""sha256:nope""#)),
            Err(RepoError::Storage(StorageError::PreconditionFailed))
        ));
        let second = repo.save_lease(&renewed, Some(&first)).unwrap();
        assert_ne!(first, second);
        assert_eq!(
            repo.load_lease("doc1")
                .unwrap()
                .unwrap()
                .lease
                .expires_at_ms,
            60_000
        );

        assert!(matches!(
            repo.delete_lease("doc1", Some(&first)),
            Err(RepoError::Storage(StorageError::PreconditionFailed))
        ));
        repo.delete_lease("doc1", Some(&second)).unwrap();
        assert!(repo.load_lease("doc1").unwrap().is_none());

        let escaped = CompactionLease {
            doc_id: "../other".to_string(),
            owner: "c1".to_string(),
            token: 2,
            expires_at_ms: 30_000,
        };
        assert!(repo.save_lease(&escaped, None).is_err());
    }

    #[test]
    fn detects_corrupted_segments() {
        let header = UpdateSegmentHeader::new("prj_1", "c1", 1, "vv", b"payload");
        let encoded = encode_update_segment(&header, b"payload").unwrap();
        assert_eq!(decode_update_segment(&encoded).unwrap().payload, b"payload");

        let mut truncated = encoded.clone();
        truncated.truncate(MAGIC.len() + 2);
        assert!(matches!(
            decode_update_segment(&truncated),
            Err(RepoError::MalformedSegment(_))
        ));

        let mut tampered = encoded.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 0xff;
        assert!(matches!(
            decode_update_segment(&tampered),
            Err(RepoError::PayloadHashMismatch(_))
        ));
        assert!(matches!(
            decode_update_segment(b"not-a-segment"),
            Err(RepoError::MalformedSegment(_))
        ));
    }
}
