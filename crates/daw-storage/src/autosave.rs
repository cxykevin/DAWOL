// SPDX-License-Identifier: AGPL-3.0-or-later

//! Deterministic idle/debounce scheduler for auto-save.
//!
//! The scheduler owns only logical time.  It neither sleeps nor spawns a
//! timer; callers pass the current monotonic milliseconds and act on the
//! returned flush reason.

use daw_model::Project;

use crate::repo::{ProjectRepo, RepoError};

/// Why a flush is due.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlushReason {
    /// No edit for the configured idle window.
    Idle,
    /// Continuous edits hit the maximum age.
    MaxAge,
    /// Focus loss / visibility change / explicit save requested a flush.
    Immediate,
}

/// Auto-save state machine with idle and maximum-age bounds.
#[derive(Debug, Clone)]
pub struct AutoSave {
    idle_ms: u64,
    max_ms: u64,
    last_edit_ms: Option<u64>,
    dirty_since_ms: Option<u64>,
    immediate: bool,
}

impl AutoSave {
    /// Creates a scheduler.  An idle window of zero is clamped to 1 ms and a
    /// maximum age below the idle window is clamped to the idle window.
    #[must_use]
    pub fn new(idle_ms: u64, max_ms: u64) -> Self {
        let idle_ms = idle_ms.max(1);
        let max_ms = max_ms.max(idle_ms);
        Self {
            idle_ms,
            max_ms,
            last_edit_ms: None,
            dirty_since_ms: None,
            immediate: false,
        }
    }

    /// Records an edit.  The first edit starts the maximum-age window.
    pub fn mark_dirty(&mut self, now_ms: u64) {
        if self.dirty_since_ms.is_none() {
            self.dirty_since_ms = Some(now_ms);
        }
        self.last_edit_ms = Some(now_ms);
    }

    /// Requests an immediate flush, e.g. on focus loss or page hide.
    pub fn request_flush(&mut self) {
        self.immediate = true;
    }

    /// Returns why a flush is due, or `None` while the content is clean or
    /// still inside the idle window.
    #[must_use]
    pub fn due(&self, now_ms: u64) -> Option<FlushReason> {
        if !self.is_dirty() {
            return None;
        }
        if self.immediate {
            return Some(FlushReason::Immediate);
        }
        let last_edit = self.last_edit_ms.unwrap_or(now_ms);
        let dirty_since = self.dirty_since_ms.unwrap_or(now_ms);
        let idle_elapsed = now_ms.saturating_sub(last_edit);
        let age_elapsed = now_ms.saturating_sub(dirty_since);
        if age_elapsed >= self.max_ms {
            Some(FlushReason::MaxAge)
        } else if idle_elapsed >= self.idle_ms {
            Some(FlushReason::Idle)
        } else {
            None
        }
    }

    /// Clears all dirty and immediate state after a successful flush.
    pub fn mark_flushed(&mut self) {
        self.last_edit_ms = None;
        self.dirty_since_ms = None;
        self.immediate = false;
    }

    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.dirty_since_ms.is_some()
    }

    #[must_use]
    pub fn idle_ms(&self) -> u64 {
        self.idle_ms
    }

    #[must_use]
    pub fn max_ms(&self) -> u64 {
        self.max_ms
    }
}

/// Couples the idle/max-age scheduler to `ProjectRepo::save`.
///
/// The coordinator owns the repository and the last successfully written
/// ETag, so callers only supply the current project. A failed save leaves the
/// scheduler dirty for a later retry.
pub struct AutoSaveCoordinator {
    repo: ProjectRepo,
    scheduler: AutoSave,
    etag: Option<String>,
}

impl AutoSaveCoordinator {
    /// Creates a coordinator and remembers the ETag of an existing view.
    pub fn new(repo: ProjectRepo, idle_ms: u64, max_ms: u64) -> Result<Self, RepoError> {
        let etag = repo.load()?.map(|loaded| loaded.etag);
        Ok(Self {
            repo,
            scheduler: AutoSave::new(idle_ms, max_ms),
            etag,
        })
    }

    #[must_use]
    pub fn repo(&self) -> &ProjectRepo {
        &self.repo
    }

    #[must_use]
    pub fn etag(&self) -> Option<&str> {
        self.etag.as_deref()
    }

    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.scheduler.is_dirty()
    }

    pub fn mark_dirty(&mut self, now_ms: u64) {
        self.scheduler.mark_dirty(now_ms);
    }

    pub fn request_flush(&mut self) {
        self.scheduler.request_flush();
    }

    /// Saves when the scheduler says a flush is due.
    ///
    /// Returns the new ETag, or `None` when the content is clean or the idle
    /// window has not elapsed. `FlushReason` itself is intentionally not
    /// returned; callers act on the save, not on the timer reason.
    pub fn flush_if_due(
        &mut self,
        now_ms: u64,
        project: &Project,
    ) -> Result<Option<String>, RepoError> {
        if self.scheduler.due(now_ms).is_none() {
            return Ok(None);
        }
        let etag = self.repo.save(project, self.etag.as_deref())?;
        self.etag = Some(etag.clone());
        self.scheduler.mark_flushed();
        Ok(Some(etag))
    }
}

#[cfg(test)]
mod tests {
    use daw_model::Project;

    use super::*;
    use crate::MemoryStorage;

    #[test]
    fn does_not_flush_before_idle() {
        let mut save = AutoSave::new(2_000, 15_000);
        save.mark_dirty(1_000);
        assert_eq!(save.due(1_999), None);
        assert_eq!(save.due(2_999), None);
        assert_eq!(save.due(3_000), Some(FlushReason::Idle));
    }

    #[test]
    fn flushes_after_idle_and_resets() {
        let mut save = AutoSave::new(2_000, 15_000);
        save.mark_dirty(1_000);
        assert_eq!(save.due(3_000), Some(FlushReason::Idle));
        save.mark_flushed();
        assert!(!save.is_dirty());
        assert_eq!(save.due(10_000), None);
    }

    #[test]
    fn max_age_caps_continuous_edits() {
        let mut save = AutoSave::new(2_000, 15_000);
        for now in (1_000..=16_000).step_by(1_000) {
            save.mark_dirty(now);
        }
        assert_eq!(save.due(16_000), Some(FlushReason::MaxAge));
    }

    #[test]
    fn immediate_flush_wins_over_windows() {
        let mut save = AutoSave::new(2_000, 15_000);
        save.mark_dirty(1_000);
        save.request_flush();
        assert_eq!(save.due(1_001), Some(FlushReason::Immediate));
        save.mark_flushed();
        assert_eq!(save.due(1_002), None);
    }

    #[test]
    fn coordinator_saves_after_idle_and_tracks_etag() {
        let repo = ProjectRepo::new(Box::new(MemoryStorage::new()), "projects/auto1").unwrap();
        let mut coordinator = AutoSaveCoordinator::new(repo, 2_000, 15_000).unwrap();
        assert!(coordinator.etag().is_none());

        coordinator.mark_dirty(1_000);
        assert_eq!(
            coordinator.flush_if_due(2_999, &Project::demo()).unwrap(),
            None
        );
        assert!(coordinator.is_dirty());

        let first = coordinator
            .flush_if_due(3_000, &Project::demo())
            .unwrap()
            .expect("save");
        assert_eq!(coordinator.etag(), Some(first.as_str()));
        assert!(!coordinator.is_dirty());
        let loaded = coordinator.repo().load().unwrap().expect("project");
        assert_eq!(loaded.project.rev, 1);
        assert_eq!(loaded.etag, first);
    }

    #[test]
    fn coordinator_immediate_save_and_failure_keeps_dirty() {
        let repo = ProjectRepo::new(Box::new(MemoryStorage::new()), "projects/auto2").unwrap();
        let mut coordinator = AutoSaveCoordinator::new(repo, 2_000, 15_000).unwrap();
        let first = coordinator.flush_if_due(1_000, &Project::demo()).unwrap();
        assert!(first.is_none(), "clean scheduler must not save");

        coordinator.mark_dirty(2_000);
        coordinator.request_flush();
        let second = coordinator
            .flush_if_due(2_001, &Project::demo())
            .unwrap()
            .expect("immediate save");
        assert_eq!(coordinator.repo().load().unwrap().unwrap().project.rev, 1);

        coordinator.mark_dirty(3_000);
        coordinator.request_flush();
        let third = coordinator
            .flush_if_due(3_001, &Project::demo())
            .unwrap()
            .expect("second save");
        assert_ne!(second, third);
        assert_eq!(coordinator.repo().load().unwrap().unwrap().project.rev, 2);

        let mut bad = Project::demo();
        bad.id = "  ".into();
        coordinator.mark_dirty(4_000);
        coordinator.request_flush();
        assert!(coordinator.flush_if_due(4_001, &bad).is_err());
        assert!(coordinator.is_dirty());
    }
}
