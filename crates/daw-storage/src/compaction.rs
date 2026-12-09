// SPDX-License-Identifier: AGPL-3.0-or-later

//! Compaction policy and compactor lease state.
//!
//! The policy is pure logic: callers pass update counts, bytes and logical
//! time.  The lease manager is in-memory; `ProjectRepo::{load,save,delete}_lease`
//! persists the same record under `.dawol/collab/leases/` with ETag guards.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Compaction threshold: maximum update segments.
pub const DEFAULT_MAX_UPDATE_SEGMENTS: usize = 200;
/// Compaction threshold: maximum update bytes (16 MiB).
pub const DEFAULT_MAX_UPDATE_BYTES: usize = 16 << 20;
/// Compaction interval (5 minutes).
pub const DEFAULT_COMPACTION_INTERVAL_MS: u64 = 5 * 60 * 1_000;
/// Compactor lease TTL (30 seconds).
pub const DEFAULT_LEASE_TTL_MS: u64 = 30_000;

/// Why compaction is due.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactionReason {
    /// Update segment count reached the threshold.
    SegmentCount,
    /// Update bytes reached the threshold.
    ByteSize,
    /// The periodic interval elapsed with pending updates.
    Interval,
}

/// Observed update/snapshot counts for one project.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompactionStatus {
    pub update_segments: usize,
    pub update_bytes: usize,
    pub snapshots: usize,
}

/// Thresholds that decide when a compactor should run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionPolicy {
    max_update_segments: usize,
    max_update_bytes: usize,
    interval_ms: u64,
}

impl Default for CompactionPolicy {
    fn default() -> Self {
        Self {
            max_update_segments: DEFAULT_MAX_UPDATE_SEGMENTS,
            max_update_bytes: DEFAULT_MAX_UPDATE_BYTES,
            interval_ms: DEFAULT_COMPACTION_INTERVAL_MS,
        }
    }
}

impl CompactionPolicy {
    #[must_use]
    pub fn new(max_update_segments: usize, max_update_bytes: usize, interval_ms: u64) -> Self {
        Self {
            max_update_segments,
            max_update_bytes,
            interval_ms: interval_ms.max(1),
        }
    }

    /// Returns why compaction is due, or `None` when it is not.
    ///
    /// At least one update segment must exist; a clean project never
    /// compacts just because time passed.
    #[must_use]
    pub fn due(
        &self,
        status: &CompactionStatus,
        now_ms: u64,
        last_compaction_ms: Option<u64>,
    ) -> Option<CompactionReason> {
        if status.update_segments == 0 {
            return None;
        }
        if status.update_segments >= self.max_update_segments {
            return Some(CompactionReason::SegmentCount);
        }
        if status.update_bytes >= self.max_update_bytes {
            return Some(CompactionReason::ByteSize);
        }
        let interval_due =
            last_compaction_ms.is_none_or(|last| now_ms.saturating_sub(last) >= self.interval_ms);
        if interval_due {
            Some(CompactionReason::Interval)
        } else {
            None
        }
    }

    #[must_use]
    pub fn max_update_segments(&self) -> usize {
        self.max_update_segments
    }

    #[must_use]
    pub fn max_update_bytes(&self) -> usize {
        self.max_update_bytes
    }

    #[must_use]
    pub fn interval_ms(&self) -> u64 {
        self.interval_ms
    }
}

/// A compactor lease held by one owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactionLease {
    #[serde(rename = "docId")]
    pub doc_id: String,
    pub owner: String,
    pub token: u64,
    #[serde(rename = "expiresAt")]
    pub expires_at_ms: u64,
}

impl CompactionLease {
    #[must_use]
    pub fn is_expired(&self, now_ms: u64) -> bool {
        now_ms >= self.expires_at_ms
    }
}

/// Lease acquisition/renewal/release failures.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum LeaseError {
    #[error("{0} must not be empty")]
    EmptyField(&'static str),
    #[error("lease held by {owner} until {expires_at_ms}")]
    Held { owner: String, expires_at_ms: u64 },
    #[error("lease token mismatch")]
    TokenMismatch,
    #[error("lease is not held")]
    NotHeld,
}

/// In-memory compactor lease registry, keyed by document id.
#[derive(Debug, Default)]
pub struct CompactionLeaseManager {
    leases: BTreeMap<String, CompactionLease>,
    next_token: u64,
}

impl CompactionLeaseManager {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Acquires or renews a lease. Expired leases are reclaimed in place.
    pub fn acquire(
        &mut self,
        doc_id: &str,
        owner: &str,
        now_ms: u64,
        ttl_ms: u64,
    ) -> Result<CompactionLease, LeaseError> {
        if doc_id.trim().is_empty() {
            return Err(LeaseError::EmptyField("docId"));
        }
        if owner.trim().is_empty() {
            return Err(LeaseError::EmptyField("owner"));
        }
        if let Some(existing) = self.leases.get(doc_id) {
            if !existing.is_expired(now_ms) && existing.owner != owner {
                return Err(LeaseError::Held {
                    owner: existing.owner.clone(),
                    expires_at_ms: existing.expires_at_ms,
                });
            }
            if existing.is_expired(now_ms) {
                self.leases.remove(doc_id);
            }
        }
        self.next_token = self.next_token.saturating_add(1);
        let lease = CompactionLease {
            doc_id: doc_id.to_string(),
            owner: owner.to_string(),
            token: self.next_token,
            expires_at_ms: now_ms.saturating_add(ttl_ms.max(1)),
        };
        self.leases.insert(doc_id.to_string(), lease.clone());
        Ok(lease)
    }

    /// Renews a lease owned by `owner` with a matching token.
    pub fn renew(
        &mut self,
        doc_id: &str,
        owner: &str,
        token: u64,
        now_ms: u64,
        ttl_ms: u64,
    ) -> Result<CompactionLease, LeaseError> {
        let Some(lease) = self.leases.get(doc_id).cloned() else {
            return Err(LeaseError::NotHeld);
        };
        if lease.is_expired(now_ms) {
            self.leases.remove(doc_id);
            return Err(LeaseError::NotHeld);
        }
        if lease.owner != owner || lease.token != token {
            return Err(LeaseError::TokenMismatch);
        }
        let renewed = CompactionLease {
            expires_at_ms: now_ms.saturating_add(ttl_ms.max(1)),
            ..lease
        };
        self.leases.insert(doc_id.to_string(), renewed.clone());
        Ok(renewed)
    }

    /// Releases a lease owned by `owner` with a matching token.
    pub fn release(&mut self, doc_id: &str, owner: &str, token: u64) -> Result<(), LeaseError> {
        let Some(lease) = self.leases.get(doc_id) else {
            return Err(LeaseError::NotHeld);
        };
        if lease.owner != owner || lease.token != token {
            return Err(LeaseError::TokenMismatch);
        }
        self.leases.remove(doc_id);
        Ok(())
    }

    /// Removes all expired leases and returns how many were reclaimed.
    pub fn reap_expired(&mut self, now_ms: u64) -> usize {
        let before = self.leases.len();
        self.leases.retain(|_, lease| !lease.is_expired(now_ms));
        before - self.leases.len()
    }

    #[must_use]
    pub fn current(&self, doc_id: &str, now_ms: u64) -> Option<&CompactionLease> {
        self.leases
            .get(doc_id)
            .filter(|lease| !lease.is_expired(now_ms))
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.leases.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.leases.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(segments: usize, bytes: usize) -> CompactionStatus {
        CompactionStatus {
            update_segments: segments,
            update_bytes: bytes,
            snapshots: 0,
        }
    }

    #[test]
    fn policy_triggers_on_segment_count() {
        let policy = CompactionPolicy::new(3, 1024, 60_000);
        assert_eq!(
            policy.due(&status(3, 1), 0, Some(0)),
            Some(CompactionReason::SegmentCount)
        );
        assert_eq!(policy.due(&status(2, 1), 0, Some(0)), None);
    }

    #[test]
    fn policy_triggers_on_bytes_and_interval() {
        let policy = CompactionPolicy::new(200, 64, 1_000);
        assert_eq!(
            policy.due(&status(1, 64), 10, Some(0)),
            Some(CompactionReason::ByteSize)
        );
        assert_eq!(
            policy.due(&status(1, 1), 1_000, Some(0)),
            Some(CompactionReason::Interval)
        );
        assert_eq!(policy.due(&status(1, 1), 999, Some(0)), None);
        assert_eq!(policy.due(&status(0, 0), 10_000, None), None);
    }

    #[test]
    fn lease_rejects_second_owner_and_recovers_after_expiry() {
        let mut leases = CompactionLeaseManager::new();
        let lease = leases.acquire("doc", "a", 0, DEFAULT_LEASE_TTL_MS).unwrap();
        assert_eq!(
            leases.acquire("doc", "b", 1, DEFAULT_LEASE_TTL_MS),
            Err(LeaseError::Held {
                owner: "a".to_string(),
                expires_at_ms: 30_000
            })
        );
        assert_eq!(leases.reap_expired(30_000), 1);
        assert!(leases.current("doc", 30_000).is_none());
        let next = leases
            .acquire("doc", "b", 30_001, DEFAULT_LEASE_TTL_MS)
            .unwrap();
        assert!(next.token > lease.token);
    }

    #[test]
    fn lease_renews_and_releases_with_token() {
        let mut leases = CompactionLeaseManager::new();
        let lease = leases.acquire("doc", "a", 0, 1_000).unwrap();
        assert_eq!(
            leases.renew("doc", "a", lease.token + 1, 10, 1_000),
            Err(LeaseError::TokenMismatch)
        );
        let renewed = leases.renew("doc", "a", lease.token, 500, 1_000).unwrap();
        assert_eq!(renewed.expires_at_ms, 1_500);
        assert_eq!(
            leases.renew("doc", "a", lease.token, 1_500, 1_000),
            Err(LeaseError::NotHeld)
        );
        let lease = leases.acquire("doc", "a", 2_000, 1_000).unwrap();
        leases.release("doc", "a", lease.token).unwrap();
        assert!(leases.is_empty());
        assert_eq!(
            leases.release("doc", "a", lease.token),
            Err(LeaseError::NotHeld)
        );
    }
}
