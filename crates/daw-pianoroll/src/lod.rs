// SPDX-License-Identifier: AGPL-3.0-or-later

//! Viewport culling and level-of-detail for the piano roll.
//!
//! `NoteIndex` already limits work to notes that intersect the visible tick
//! window.  This module turns those indices into a compact 32-byte instance
//! stream for a GPU/Canvas backend.  When a view is dense, it aggregates notes
//! into 8×8 logical-pixel tiles so the number of paint commands stays bounded
//! by screen area rather than note count.

use std::collections::{BTreeMap, BTreeSet};

use daw_model::Note;

use crate::viewport::Viewport;

/// Notes above this visible count use tile LOD.
pub const TILE_NOTE_THRESHOLD: usize = 50_000;
/// Below this horizontal zoom the roll uses tile LOD.
pub const TILE_PX_PER_TICK_THRESHOLD: f64 = 0.05;
/// Tile edge in logical pixels.
pub const TILE_SIZE: f32 = 8.0;

/// Selected notes are always drawn individually, even in tile mode.
pub const FLAG_SELECTED: u32 = 1 << 0;
/// Hovered notes are drawn individually, even in tile mode.
pub const FLAG_HOVERED: u32 = 1 << 1;
/// Draft or remote note overlay.
pub const FLAG_OVERLAY: u32 = 1 << 2;

/// Detail level for one frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lod {
    /// One instance per note.
    Notes,
    /// One instance per 8×8 screen tile.
    Tiles,
}

impl Lod {
    /// Chooses LOD from horizontal zoom and the number of visible notes.
    #[must_use]
    pub fn for_view(px_per_tick: f64, visible_notes: usize) -> Self {
        if visible_notes > TILE_NOTE_THRESHOLD || px_per_tick < TILE_PX_PER_TICK_THRESHOLD {
            Self::Tiles
        } else {
            Self::Notes
        }
    }
}

/// A 32-byte note rectangle consumed by the render backend.
///
/// Layout: `rect[4] + color + flags + velocity + 7 pad`, matching the design
/// budget.  In tile mode `flags` carries the number of aggregated notes and
/// `velocity` is zero.
#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(C)]
pub struct NoteInstance {
    pub rect: [f32; 4],
    pub color: u32,
    pub flags: u32,
    pub velocity: u8,
    _pad: [u8; 7],
}

impl NoteInstance {
    #[must_use]
    pub fn note(rect: [f32; 4], color: u32, flags: u32, velocity: u8) -> Self {
        Self {
            rect,
            color,
            flags,
            velocity,
            _pad: [0; 7],
        }
    }

    #[must_use]
    pub fn is_selected(self) -> bool {
        self.flags & FLAG_SELECTED != 0
    }

    #[must_use]
    pub fn tile_count(self) -> u32 {
        self.flags
    }
}

/// Absolute logical rectangle of a note, clipped to `clip`.
///
/// `pitch_top` is the MIDI pitch shown at `y = clip[1]`; each semitone is
/// `row_height` pixels.  Notes outside the clip return `None`.
#[must_use]
pub fn note_rect(
    note: &Note,
    viewport: &Viewport,
    pitch_top: u8,
    row_height: f64,
    clip: [f32; 4],
) -> Option<[f32; 4]> {
    if row_height <= 0.0 || !row_height.is_finite() {
        return None;
    }
    let x0 = viewport.tick_to_x(note.tick) as f32;
    let x1 = viewport.tick_to_x(note.tick.saturating_add(note.dur)) as f32;
    let y0 = clip[1] + (f32::from(pitch_top) - f32::from(note.pitch)) * row_height as f32;
    let y1 = y0 + row_height as f32;
    let rect = intersect([x0, y0, x1, y1], clip);
    (rect[2] > rect[0] && rect[3] > rect[1]).then_some(rect)
}

/// Builds note or tile instances for `indices`.
///
/// `clip` is `[x0, y0, x1, y1]` in absolute logical pixels.  `color` is packed
/// `0xRRGGBBAA`.  Selected and hovered notes bypass tile aggregation.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn build_instances(
    notes: &[Note],
    indices: &[usize],
    viewport: &Viewport,
    pitch_top: u8,
    row_height: f64,
    clip: [f32; 4],
    color: u32,
    selected: &BTreeSet<String>,
    hovered: Option<&str>,
) -> Vec<NoteInstance> {
    let lod = Lod::for_view(viewport.px_per_tick, indices.len());
    let mut result = Vec::new();
    let mut tiles: BTreeMap<(i32, i32), (u32, [f32; 4])> = BTreeMap::new();

    for &index in indices {
        let Some(note) = notes.get(index) else {
            continue;
        };
        let Some(rect) = note_rect(note, viewport, pitch_top, row_height, clip) else {
            continue;
        };
        let is_selected = selected.contains(&note.id);
        let is_hovered = hovered.is_some_and(|id| id == note.id);
        if lod == Lod::Notes || is_selected || is_hovered {
            let flags = if is_selected { FLAG_SELECTED } else { 0 }
                | if is_hovered { FLAG_HOVERED } else { 0 };
            result.push(NoteInstance::note(rect, color, flags, note.velocity));
            continue;
        }

        let cx = (rect[0] + rect[2]) * 0.5;
        let cy = (rect[1] + rect[3]) * 0.5;
        let key = (
            ((cx - clip[0]) / TILE_SIZE).floor() as i32,
            ((cy - clip[1]) / TILE_SIZE).floor() as i32,
        );
        let tile = tiles.entry(key).or_insert((0, [0.0; 4]));
        tile.0 = tile.0.saturating_add(1);
        if tile.0 == 1 {
            let x0 = clip[0] + key.0 as f32 * TILE_SIZE;
            let y0 = clip[1] + key.1 as f32 * TILE_SIZE;
            tile.1 = intersect([x0, y0, x0 + TILE_SIZE, y0 + TILE_SIZE], clip);
        }
    }

    for (count, rect) in tiles.into_values() {
        result.push(NoteInstance::note(rect, color, count, 0));
    }
    result
}

fn intersect(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let x0 = a[0].max(b[0]);
    let y0 = a[1].max(b[1]);
    let x1 = a[2].min(b[2]);
    let y1 = a[3].min(b[3]);
    if x1 <= x0 || y1 <= y0 {
        [0.0; 4]
    } else {
        [x0, y0, x1, y1]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(id: &str, pitch: u8, tick: u64) -> Note {
        Note::new(id, pitch, tick, 240, 100)
    }

    #[test]
    fn instance_is_32_bytes() {
        assert_eq!(std::mem::size_of::<NoteInstance>(), 32);
    }

    #[test]
    fn culling_and_flags_are_stable() {
        let notes = [note("a", 60, 0), note("b", 60, 480), note("c", 61, 480)];
        let viewport = Viewport::with_origin(0.25, 0.0, 0.0);
        let selected = BTreeSet::from(["b".to_string()]);
        let instances = build_instances(
            &notes,
            &[0, 1, 2],
            &viewport,
            64,
            12.0,
            [0.0, 0.0, 500.0, 100.0],
            0x11223344,
            &selected,
            Some("a"),
        );
        assert_eq!(instances.len(), 3);
        assert!(instances[0].flags & FLAG_HOVERED != 0);
        assert!(instances[1].flags & FLAG_SELECTED != 0);
        assert_eq!(instances[2].rect[0], 120.0);
    }

    #[test]
    fn dense_views_collapse_to_tiles() {
        let notes: Vec<Note> = (0..10_000)
            .map(|i| note(&format!("n{i}"), 60, i as u64 * 2))
            .collect();
        let indices: Vec<usize> = (0..notes.len()).collect();
        let viewport = Viewport::with_origin(0.01, 0.0, 0.0);
        let instances = build_instances(
            &notes,
            &indices,
            &viewport,
            64,
            12.0,
            [0.0, 0.0, 200.0, 100.0],
            0x11223344,
            &BTreeSet::new(),
            None,
        );
        assert!(instances.len() <= 26 * 13, "tiles: {}", instances.len());
        assert!(instances.iter().all(|i| i.velocity == 0));
        assert!(instances.iter().any(|i| i.flags > 1));
    }

    #[test]
    fn selected_note_survives_tile_lod() {
        let notes = [note("selected", 60, 0)];
        let selected = BTreeSet::from(["selected".to_string()]);
        let viewport = Viewport::with_origin(0.01, 0.0, 0.0);
        let instances = build_instances(
            &notes,
            &[0],
            &viewport,
            64,
            12.0,
            [0.0, 0.0, 200.0, 100.0],
            0x11223344,
            &selected,
            None,
        );
        assert_eq!(instances.len(), 1);
        assert!(instances[0].is_selected());
    }

    #[test]
    fn hundred_thousand_notes_stay_bounded() {
        let notes: Vec<Note> = (0..100_000)
            .map(|i| note(&format!("n{i}"), (i % 128) as u8, i as u64 * 3))
            .collect();
        let index = crate::NoteIndex::build(&notes);
        let visible = index.query(60, 60, 0, 2_000);
        assert!(visible.len() < 1_000, "visible={}", visible.len());
        let indices: Vec<usize> = (0..notes.len()).collect();
        let viewport = Viewport::with_origin(0.01, 0.0, 0.0);
        let instances = build_instances(
            &notes,
            &indices,
            &viewport,
            64,
            8.0,
            [0.0, 0.0, 320.0, 200.0],
            0x11223344,
            &BTreeSet::new(),
            None,
        );
        assert!(instances.len() <= 40 * 25, "tiles={}", instances.len());
    }

    #[test]
    fn note_rect_clips_outside_notes() {
        let n = note("a", 0, 0);
        let viewport = Viewport::with_origin(0.25, 0.0, 0.0);
        assert!(note_rect(&n, &viewport, 64, 12.0, [0.0, 300.0, 100.0, 400.0]).is_none());
    }
}
