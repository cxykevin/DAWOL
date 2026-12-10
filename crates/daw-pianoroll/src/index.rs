// SPDX-License-Identifier: AGPL-3.0-or-later

//! Pitch-bucketed note index with an interval query.
//!
//! Layout per pitch bucket:
//!
//! ```text
//! entries:        [ (start, end), ... ] sorted by (start, end, note index)
//! prefix_max_end: [ max(end[0..=0]), max(end[0..=1]), ... ]
//! ```
//!
//! A query first finds the notes starting before `tick_hi`, then uses the
//! prefix maxima to skip every note whose bucket prefix cannot reach
//! `tick_lo`.  The result is the set of notes whose half-open interval
//! `[tick, tick + dur)` intersects `[tick_lo, tick_hi)`.

use daw_model::Note;

/// Number of MIDI pitch buckets.
pub const PITCH_COUNT: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Entry {
    note: usize,
    start: u64,
    end: u64,
}

#[derive(Debug, Clone, Default)]
struct Bucket {
    entries: Vec<Entry>,
    prefix_max_end: Vec<u64>,
}

impl Bucket {
    fn rebuild_prefix(&mut self) {
        self.prefix_max_end.clear();
        self.prefix_max_end.reserve(self.entries.len());
        let mut max_end = 0u64;
        for entry in &self.entries {
            max_end = max_end.max(entry.end);
            self.prefix_max_end.push(max_end);
        }
    }
}

/// Immutable index over a slice of notes.
///
/// Returned `usize` values are indices into the slice passed to
/// [`NoteIndex::build`], not ids.
#[derive(Debug, Clone, Default)]
pub struct NoteIndex {
    buckets: Vec<Bucket>,
    note_count: usize,
}

impl NoteIndex {
    /// Builds the index.  Notes are bucketed by pitch, sorted by start tick,
    /// and each bucket gets a prefix maximum of note ends.
    #[must_use]
    pub fn build(notes: &[Note]) -> Self {
        let mut buckets = vec![Bucket::default(); PITCH_COUNT];
        for (index, note) in notes.iter().enumerate() {
            let pitch = (note.pitch as usize).min(PITCH_COUNT - 1);
            let start = note.tick;
            buckets[pitch].entries.push(Entry {
                note: index,
                start,
                end: start.saturating_add(note.dur),
            });
        }
        for bucket in &mut buckets {
            bucket
                .entries
                .sort_unstable_by_key(|entry| (entry.start, entry.end, entry.note));
            bucket.rebuild_prefix();
        }
        Self {
            buckets,
            note_count: notes.len(),
        }
    }

    /// Number of indexed notes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.note_count
    }

    /// Whether the index contains no notes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.note_count == 0
    }

    /// Number of notes stored in one pitch bucket.
    #[must_use]
    pub fn bucket_len(&self, pitch: u8) -> usize {
        self.buckets[(pitch as usize).min(PITCH_COUNT - 1)]
            .entries
            .len()
    }

    /// Returns indices of notes in `[pitch_lo, pitch_hi]` whose half-open tick
    /// interval intersects `[tick_lo, tick_hi)`.
    ///
    /// The result is sorted by note index, so callers get a stable draw order
    /// independent of bucket layout.  An inverted pitch range or an empty tick
    /// window yields an empty result.
    #[must_use]
    pub fn query(&self, pitch_lo: u8, pitch_hi: u8, tick_lo: u64, tick_hi: u64) -> Vec<usize> {
        if pitch_lo > pitch_hi || pitch_lo as usize >= PITCH_COUNT || tick_lo >= tick_hi {
            return Vec::new();
        }
        let first_pitch = pitch_lo as usize;
        let last_pitch = (pitch_hi as usize).min(PITCH_COUNT - 1);
        let mut result = Vec::new();
        for bucket in &self.buckets[first_pitch..=last_pitch] {
            let starts_before_window = bucket
                .entries
                .partition_point(|entry| entry.start < tick_hi);
            if starts_before_window == 0 {
                continue;
            }
            let first_candidate = bucket.prefix_max_end[..starts_before_window]
                .partition_point(|&max_end| max_end <= tick_lo);
            for entry in &bucket.entries[first_candidate..starts_before_window] {
                if entry.end > tick_lo {
                    result.push(entry.note);
                }
            }
        }
        result.sort_unstable();
        result
    }

    /// Indices of every note in a pitch bucket that starts in `[tick_lo, tick_hi)`.
    ///
    /// This ignores duration and is meant for diagnostics; use
    /// [`NoteIndex::query`] for visibility tests.
    #[must_use]
    pub fn starts_in(&self, pitch: u8, tick_lo: u64, tick_hi: u64) -> Vec<usize> {
        if tick_lo >= tick_hi {
            return Vec::new();
        }
        let bucket = &self.buckets[(pitch as usize).min(PITCH_COUNT - 1)];
        let start = bucket
            .entries
            .partition_point(|entry| entry.start < tick_lo);
        let end = bucket
            .entries
            .partition_point(|entry| entry.start < tick_hi);
        bucket.entries[start..end]
            .iter()
            .map(|entry| entry.note)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(id: &str, pitch: u8, tick: u64, dur: u64) -> Note {
        Note {
            id: id.to_string(),
            pitch,
            tick,
            dur,
            velocity: 100,
            lyric: String::new(),
            phoneme: String::new(),
            technique: String::new(),
        }
    }

    #[test]
    fn buckets_are_sorted_by_start_tick() {
        let notes = [
            note("c", 60, 300, 10),
            note("a", 60, 100, 10),
            note("b", 60, 200, 10),
            note("other", 61, 50, 10),
        ];
        let index = NoteIndex::build(&notes);
        assert_eq!(index.len(), 4);
        assert_eq!(index.bucket_len(60), 3);
        assert_eq!(index.bucket_len(61), 1);
        assert_eq!(index.bucket_len(62), 0);
        assert_eq!(index.starts_in(60, 0, 1000), vec![1, 2, 0]);
    }

    #[test]
    fn query_returns_only_intersecting_notes() {
        let notes = [
            note("before", 60, 0, 10),
            note("overlap", 60, 5, 10),
            note("window", 60, 20, 5),
            note("after", 60, 40, 5),
            note("pitch", 61, 20, 5),
        ];
        let index = NoteIndex::build(&notes);
        assert_eq!(index.query(60, 60, 5, 25), vec![0, 1, 2]);
        assert_eq!(index.query(60, 60, 10, 20), vec![1]);
        assert_eq!(index.query(60, 61, 20, 21), vec![2, 4]);
        assert!(index.query(60, 60, 25, 25).is_empty());
        assert!(index.query(200, 255, 0, 100).is_empty());
        assert!(index.query(61, 60, 0, 100).is_empty());
        assert!(index.query(60, 60, 50, 40).is_empty());
    }

    #[test]
    fn prefix_max_end_keeps_long_notes_alive() {
        let notes = [
            note("long", 60, 0, 10_000),
            note("short", 60, 9_000, 4),
            note("short2", 60, 9_500, 4),
        ];
        let index = NoteIndex::build(&notes);
        assert_eq!(index.query(60, 60, 9_800, 9_900), vec![0]);
        assert_eq!(index.query(60, 60, 10_000, 10_100), Vec::<usize>::new());
        assert_eq!(index.query(60, 60, 9_499, 9_501), vec![0, 2]);
    }

    #[test]
    fn ten_thousand_notes_return_only_the_visible_set() {
        let notes: Vec<Note> = (0..10_000)
            .map(|i| Note {
                id: format!("n{i}"),
                pitch: (i % PITCH_COUNT) as u8,
                tick: (i as u64 / PITCH_COUNT as u64) * 8,
                dur: 4,
                velocity: 100,
                lyric: String::new(),
                phoneme: String::new(),
                technique: String::new(),
            })
            .collect();
        let index = NoteIndex::build(&notes);
        let visible = index.query(60, 60, 0, 64);
        let expected: Vec<usize> = notes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.pitch == 60 && n.tick < 64 && n.tick.saturating_add(n.dur) > 0)
            .map(|(i, _)| i)
            .collect();

        assert_eq!(visible, expected);
        assert!(visible.len() < 100, "query leaked {} notes", visible.len());
        for &i in &visible {
            let n = &notes[i];
            assert_eq!(n.pitch, 60);
            assert!(n.tick < 64);
        }
    }
}
