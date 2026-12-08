// SPDX-License-Identifier: AGPL-3.0-or-later

//! Deterministic idle/debounce scheduler for auto-save.
//!
//! The scheduler owns only logical time.  It neither sleeps nor spawns a
//! timer; callers pass the current monotonic milliseconds and act on the
//! returned flush reason.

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
