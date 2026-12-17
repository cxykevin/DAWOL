// SPDX-License-Identifier: AGPL-3.0-or-later

//! Collaborative piano-roll interaction state.
//!
//! The editor owns a local note array, an index for culling, selection and a
//! small undo history.  Remote edits are deliberately applied through
//! [`PianoRoll::apply_remote`], which never enters the local undo stack.

use std::collections::BTreeSet;

use daw_model::{Note, PPQ};

use crate::index::NoteIndex;
use crate::lod::{build_instances, note_rect, NoteInstance};
use crate::viewport::Viewport;

/// Highest tick accepted by the editor (1024 bars of 4/4).
pub const MAX_TICK: u64 = PPQ as u64 * 4 * 1024;
/// Default pitch at the top of the roll.
pub const DEFAULT_PITCH_TOP: u8 = 84;
/// Default semitone row height in logical pixels.
pub const DEFAULT_ROW_HEIGHT: f64 = 14.0;
/// Default velocity for a newly created note.
pub const DEFAULT_VELOCITY: u8 = 100;

/// Snap grids from the design: 1/4 through 1/32 plus eighth-note triplets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapGrid {
    Quarter,
    Eighth,
    Sixteenth,
    ThirtySecond,
    TripletEighth,
}

impl SnapGrid {
    /// Grid size in ticks.
    #[must_use]
    pub fn ticks(self, ppq: u32) -> u64 {
        let ppq = u64::from(ppq.max(1));
        match self {
            Self::Quarter => ppq,
            Self::Eighth => (ppq / 2).max(1),
            Self::Sixteenth => (ppq / 4).max(1),
            Self::ThirtySecond => (ppq / 8).max(1),
            Self::TripletEighth => (ppq / 3).max(1),
        }
    }

    /// Short label used in the piano-roll hint line.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Quarter => "1/4",
            Self::Eighth => "1/8",
            Self::Sixteenth => "1/16",
            Self::ThirtySecond => "1/32",
            Self::TripletEighth => "1/8T",
        }
    }

    /// Next grid in the design's cycle.
    #[must_use]
    pub fn next(self) -> Self {
        match self {
            Self::Quarter => Self::Eighth,
            Self::Eighth => Self::Sixteenth,
            Self::Sixteenth => Self::ThirtySecond,
            Self::ThirtySecond => Self::TripletEighth,
            Self::TripletEighth => Self::Quarter,
        }
    }
}

/// Snapping configuration.  `threshold_px` is the design's 6 px magnet.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapConfig {
    pub grid: SnapGrid,
    pub threshold_px: f64,
}

impl Default for SnapConfig {
    fn default() -> Self {
        Self {
            grid: SnapGrid::Sixteenth,
            threshold_px: 6.0,
        }
    }
}

impl SnapConfig {
    /// Snaps when the nearest grid point is within the pixel threshold.
    /// `alt` bypasses snapping, matching the design's temporary override.
    #[must_use]
    pub fn snap(&self, tick: u64, ppq: u32, px_per_tick: f64, alt: bool) -> u64 {
        self.snap_with(self.grid, tick, ppq, px_per_tick, alt)
    }

    /// Snaps with an explicit grid; useful for a modifier key.
    #[must_use]
    pub fn snap_with(
        &self,
        grid: SnapGrid,
        tick: u64,
        ppq: u32,
        px_per_tick: f64,
        alt: bool,
    ) -> u64 {
        if alt {
            return tick.min(MAX_TICK);
        }
        let step = grid.ticks(ppq).max(1);
        let nearest = (tick.saturating_add(step / 2) / step) * step;
        let distance = tick.abs_diff(nearest) as f64 * px_per_tick.max(0.000_1);
        if distance <= self.threshold_px {
            nearest.min(MAX_TICK)
        } else {
            tick.min(MAX_TICK)
        }
    }

    /// Always snaps to the nearest grid point.
    #[must_use]
    pub fn snap_force(&self, tick: u64, ppq: u32) -> u64 {
        let step = self.grid.ticks(ppq).max(1);
        ((tick.saturating_add(step / 2) / step) * step).min(MAX_TICK)
    }

    /// Snaps to the start of the grid cell containing `tick`.  Note creation
    /// uses this so clicking the second half of a cell does not jump to the
    /// next cell.
    #[must_use]
    pub fn snap_floor(&self, tick: u64, ppq: u32) -> u64 {
        let step = self.grid.ticks(ppq).max(1);
        (tick / step * step).min(MAX_TICK)
    }
}

/// A note hit in the roll.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteHit {
    pub note_id: String,
    /// True when the pointer is within the resize handle at the note end.
    pub resize: bool,
}

/// Drag interaction currently being previewed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragKind {
    Move,
    Resize,
    Create,
}

/// Primary piano-roll tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    /// Click empty space to draw, drag notes to move/resize.
    Draw,
    /// Click notes to select, drag empty space for a marquee.
    Select,
}

impl Tool {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Draw => "画笔",
            Self::Select => "选择",
        }
    }

    #[must_use]
    pub fn cycle(self) -> Self {
        match self {
            Self::Draw => Self::Select,
            Self::Select => Self::Draw,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Marquee {
    origin_tick: u64,
    origin_pitch: u8,
    current_tick: u64,
    current_pitch: u8,
    additive: bool,
}

/// One reversible note edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub before: Option<Note>,
    pub after: Option<Note>,
}

impl Change {
    #[must_use]
    pub fn insert(note: Note) -> Self {
        Self {
            before: None,
            after: Some(note),
        }
    }

    #[must_use]
    pub fn delete(note: Note) -> Self {
        Self {
            before: Some(note),
            after: None,
        }
    }

    #[must_use]
    pub fn update(before: Note, after: Note) -> Self {
        Self {
            before: Some(before),
            after: Some(after),
        }
    }

    #[must_use]
    pub fn note_id(&self) -> Option<&str> {
        self.after
            .as_ref()
            .or(self.before.as_ref())
            .map(|note| note.id.as_str())
    }

    /// Reverses this edit, used when an undo is broadcast to peers.
    #[must_use]
    pub fn inverse(&self) -> Self {
        Self {
            before: self.after.clone(),
            after: self.before.clone(),
        }
    }
}

#[derive(Debug, Clone)]
struct DragDraft {
    kind: DragKind,
    origin_tick: u64,
    origin_pitch: u8,
    origin_x: f32,
    origin_y: f64,
    moved: bool,
    base: Vec<Note>,
    preview: Vec<Note>,
}

/// Editable piano roll for one clip.
#[derive(Debug, Clone)]
pub struct PianoRoll {
    notes: Vec<Note>,
    index: NoteIndex,
    pub viewport: Viewport,
    pub pitch_top: u8,
    pub row_height: f64,
    pub selection: BTreeSet<String>,
    pub hovered: Option<String>,
    pub remote_selection: BTreeSet<String>,
    pub snap: SnapConfig,
    pub tool: Tool,
    marquee: Option<Marquee>,
    id_prefix: String,
    undo: Vec<Vec<Change>>,
    redo: Vec<Vec<Change>>,
    draft: Option<DragDraft>,
    clipboard: Vec<Note>,
    pending_changes: Vec<Change>,
    next_id: u64,
}

impl Default for PianoRoll {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl PianoRoll {
    #[must_use]
    pub fn new(notes: Vec<Note>) -> Self {
        let next_id = notes.len() as u64 + 1;
        let mut roll = Self {
            notes,
            index: NoteIndex::default(),
            viewport: Viewport::default(),
            pitch_top: DEFAULT_PITCH_TOP,
            row_height: DEFAULT_ROW_HEIGHT,
            selection: BTreeSet::new(),
            hovered: None,
            remote_selection: BTreeSet::new(),
            snap: SnapConfig::default(),
            tool: Tool::Draw,
            marquee: None,
            id_prefix: "note".to_string(),
            undo: Vec::new(),
            redo: Vec::new(),
            draft: None,
            clipboard: Vec::new(),
            pending_changes: Vec::new(),
            next_id,
        };
        roll.rebuild();
        roll
    }

    #[must_use]
    pub fn notes(&self) -> &[Note] {
        &self.notes
    }

    #[must_use]
    pub fn index(&self) -> &NoteIndex {
        &self.index
    }

    #[must_use]
    pub fn note(&self, id: &str) -> Option<&Note> {
        self.notes.iter().find(|note| note.id == id)
    }

    #[must_use]
    pub fn selected_notes(&self) -> Vec<Note> {
        self.notes
            .iter()
            .filter(|note| self.selection.contains(&note.id))
            .cloned()
            .collect()
    }

    #[must_use]
    pub fn history_len(&self) -> usize {
        self.undo.len()
    }

    #[must_use]
    pub fn redo_len(&self) -> usize {
        self.redo.len()
    }

    pub fn set_viewport(&mut self, viewport: Viewport) {
        self.viewport = viewport;
    }

    pub fn set_pitch_top(&mut self, pitch_top: u8) {
        self.pitch_top = pitch_top.min(127);
    }

    pub fn set_notes(&mut self, notes: Vec<Note>) {
        self.notes = notes;
        self.selection.clear();
        self.hovered = None;
        self.remote_selection.clear();
        self.undo.clear();
        self.redo.clear();
        self.draft = None;
        self.pending_changes.clear();
        self.next_id = self.notes.len() as u64 + 1;
        self.rebuild();
    }

    pub fn select_only(&mut self, id: impl Into<String>) {
        self.selection.clear();
        self.selection.insert(id.into());
    }

    pub fn toggle_select(&mut self, id: &str) {
        if !self.selection.remove(id) {
            self.selection.insert(id.to_string());
        }
    }

    pub fn clear_selection(&mut self) {
        self.selection.clear();
    }

    /// Selects every note in the clip.
    pub fn select_all(&mut self) {
        self.selection = self.notes.iter().map(|note| note.id.clone()).collect();
    }

    /// Switches tool, cancelling any in-flight draft/marquee.
    pub fn set_tool(&mut self, tool: Tool) {
        if self.tool != tool {
            self.tool = tool;
            self.draft = None;
            self.marquee = None;
        }
    }

    /// Starts a select-tool gesture.  Returns true when a marquee is active;
    /// a click on a note just updates the selection.
    pub fn begin_select(&mut self, x: f32, y: f64, additive: bool) -> bool {
        let Some(pitch) = self.pitch_at_y(y) else {
            return false;
        };
        let tick = self.tick_at_x(x);
        if let Some(hit) = self.hit(x, y) {
            if additive {
                self.toggle_select(&hit.note_id);
            } else {
                self.select_only(hit.note_id);
            }
            self.marquee = None;
            return false;
        }
        if !additive {
            self.selection.clear();
        }
        self.marquee = Some(Marquee {
            origin_tick: tick,
            origin_pitch: pitch,
            current_tick: tick,
            current_pitch: pitch,
            additive,
        });
        true
    }

    /// Updates the marquee; returns false when no marquee is active.
    pub fn update_select(&mut self, x: f32, y: f64) -> bool {
        let tick = self.tick_at_x(x);
        let pitch = self.pitch_at_y(y);
        let Some(marquee) = self.marquee.as_mut() else {
            return false;
        };
        marquee.current_tick = tick;
        if let Some(pitch) = pitch {
            marquee.current_pitch = pitch;
        }
        true
    }

    /// Commits the marquee as a selection, returning the selected note count.
    pub fn commit_select(&mut self) -> usize {
        let Some(marquee) = self.marquee.take() else {
            return 0;
        };
        let tick_lo = marquee.origin_tick.min(marquee.current_tick);
        let tick_hi = marquee
            .origin_tick
            .max(marquee.current_tick)
            .saturating_add(1);
        let pitch_lo = marquee.origin_pitch.min(marquee.current_pitch);
        let pitch_hi = marquee.origin_pitch.max(marquee.current_pitch);
        let indices = self.index.query(pitch_lo, pitch_hi, tick_lo, tick_hi);
        if !marquee.additive {
            self.selection.clear();
        }
        for index in indices {
            if let Some(note) = self.notes.get(index) {
                self.selection.insert(note.id.clone());
            }
        }
        self.selection.len()
    }

    /// Cancels an in-flight marquee; returns true when one was active.
    pub fn cancel_select(&mut self) -> bool {
        self.marquee.take().is_some()
    }

    #[must_use]
    pub fn marquee_active(&self) -> bool {
        self.marquee.is_some()
    }

    /// Rectangle of the active marquee in absolute logical pixels.
    #[must_use]
    pub fn marquee_rect(&self, clip: [f32; 4]) -> Option<[f32; 4]> {
        let marquee = self.marquee?;
        let tick_lo = marquee.origin_tick.min(marquee.current_tick);
        let tick_hi = marquee.origin_tick.max(marquee.current_tick);
        let x0 = self.viewport.tick_to_x(tick_lo) as f32;
        let x1 = self.viewport.tick_to_x(tick_hi) as f32;
        let pitch_hi = marquee.origin_pitch.max(marquee.current_pitch);
        let pitch_lo = marquee.origin_pitch.min(marquee.current_pitch);
        let y0 =
            clip[1] + (f32::from(self.pitch_top) - f32::from(pitch_hi)) * self.row_height as f32;
        let y1 = clip[1]
            + (f32::from(self.pitch_top) - f32::from(pitch_lo) + 1.0) * self.row_height as f32;
        let x = x0.min(x1);
        let y = y0.min(y1);
        Some([x, y, (x0.max(x1) - x).max(1.0), (y0.max(y1) - y).max(1.0)])
    }

    /// Scrolls the visible pitch window by semitones.
    pub fn scroll_pitch(&mut self, delta: i32) {
        self.pitch_top = (i32::from(self.pitch_top) + delta).clamp(0, 127) as u8;
    }

    /// Replaces a note's lyric/phoneme/technique as one undoable change.
    pub fn set_note_text(
        &mut self,
        note_id: &str,
        lyric: impl Into<String>,
        phoneme: impl Into<String>,
        technique: impl Into<String>,
    ) -> bool {
        let Some(before) = self.note(note_id).cloned() else {
            return false;
        };
        let mut after = before.clone();
        after.lyric = lyric.into();
        after.phoneme = phoneme.into();
        after.technique = technique.into();
        if after == before {
            return false;
        }
        self.commit_changes(vec![Change::update(before, after)], true)
    }

    /// Copies the current selection into the editor clipboard.
    pub fn copy_selected(&mut self) -> usize {
        self.clipboard = self.selected_notes();
        self.clipboard.len()
    }

    /// Pastes the clipboard as one undoable transaction.  `at` places the
    /// earliest copied note at that tick; `None` offsets by one grid step.
    pub fn paste(&mut self, at: Option<u64>) -> usize {
        if self.clipboard.is_empty() {
            return 0;
        }
        let source = self.clipboard.clone();
        let source_start = source.iter().map(|note| note.tick).min().unwrap_or(0);
        let delta = match at {
            Some(tick) => {
                i64::try_from(tick.min(MAX_TICK)).unwrap_or(i64::MAX)
                    - i64::try_from(source_start).unwrap_or(i64::MAX)
            }
            None => self.snap.grid.ticks(PPQ) as i64,
        };
        let changes: Vec<Change> = source
            .into_iter()
            .map(|mut note| {
                note.id = self.fresh_id();
                note.tick = shift_tick(note.tick, delta);
                note.dur = note.dur.min(MAX_TICK.saturating_sub(note.tick)).max(1);
                Change::insert(note)
            })
            .collect();
        let ids: BTreeSet<String> = changes
            .iter()
            .filter_map(|change| change.after.as_ref().map(|note| note.id.clone()))
            .collect();
        let count = changes.len();
        if self.commit_changes(changes, true) {
            self.selection = ids;
            count
        } else {
            0
        }
    }

    /// Advances the snap grid through the five design grids.
    pub fn cycle_snap(&mut self) -> SnapGrid {
        self.snap.grid = self.snap.grid.next();
        self.snap.grid
    }

    #[must_use]
    pub fn snap_label(&self) -> &'static str {
        self.snap.grid.label()
    }

    /// Drains edits that should be broadcast to collaborators.  Remote edits
    /// and plain selection changes never enter this queue.
    pub fn drain_changes(&mut self) -> Vec<Change> {
        std::mem::take(&mut self.pending_changes)
    }

    /// Pixel y of a pitch, relative to the roll top.
    #[must_use]
    pub fn pitch_y(&self, pitch: u8) -> f32 {
        (f32::from(self.pitch_top) - f32::from(pitch)) * self.row_height as f32
    }

    /// Pitch under a y coordinate relative to the roll top.
    #[must_use]
    pub fn pitch_at_y(&self, y: f64) -> Option<u8> {
        if self.row_height <= 0.0 {
            return None;
        }
        let row = (y / self.row_height).floor();
        if !(0.0..=127.0).contains(&row) {
            return None;
        }
        let pitch = f64::from(self.pitch_top) - row;
        (0.0..=127.0)
            .contains(&pitch)
            .then_some(pitch.round() as u8)
    }

    #[must_use]
    pub fn tick_at_x(&self, x: f32) -> u64 {
        self.viewport.x_to_tick_u64(f64::from(x)).min(MAX_TICK)
    }

    #[must_use]
    pub fn note_rect(&self, note: &Note, clip: [f32; 4]) -> Option<[f32; 4]> {
        note_rect(note, &self.viewport, self.pitch_top, self.row_height, clip)
    }

    /// Finds a note under a point.  The resize handle is 6 logical pixels.
    #[must_use]
    pub fn hit(&self, x: f32, y: f64) -> Option<NoteHit> {
        let pitch = self.pitch_at_y(y)?;
        let tick = self.tick_at_x(x);
        let indices = self.index.query(pitch, pitch, tick, tick.saturating_add(1));
        for index in indices {
            let note = &self.notes[index];
            if tick < note.tick || tick >= note.tick.saturating_add(note.dur) {
                continue;
            }
            let end_x = self.viewport.tick_to_x(note.tick.saturating_add(note.dur)) as f32;
            return Some(NoteHit {
                note_id: note.id.clone(),
                resize: f64::from(x) >= f64::from(end_x) - 6.0,
            });
        }
        None
    }

    /// Visible notes for a clip, in note-index order.
    #[must_use]
    pub fn visible_indices(&self, clip: [f32; 4]) -> Vec<usize> {
        let tick_lo = self.tick_at_x(clip[0]);
        let tick_hi = self.tick_at_x(clip[2]).saturating_add(1);
        let rows = ((clip[3] - clip[1]) / self.row_height as f32)
            .floor()
            .clamp(0.0, 127.0) as u8;
        let top = self.pitch_top;
        let bottom = top.saturating_sub(rows);
        self.index.query(bottom, top, tick_lo, tick_hi)
    }

    /// Instance stream for one clip.  Selected and hovered notes bypass LOD.
    #[must_use]
    pub fn instances(&self, clip: [f32; 4], color: u32) -> Vec<NoteInstance> {
        let indices = self.visible_indices(clip);
        build_instances(
            &self.notes,
            &indices,
            &self.viewport,
            self.pitch_top,
            self.row_height,
            clip,
            color,
            &self.selection,
            self.hovered.as_deref(),
        )
    }

    /// Starts a move/resize draft, or a create draft on an empty pixel.
    pub fn begin_drag(&mut self, x: f32, y: f64, _alt: bool, copy: bool) -> Option<DragKind> {
        let tick = self.tick_at_x(x);
        let pitch = self.pitch_at_y(y)?;
        let hit = self.hit(x, y);
        let draft = if let Some(hit) = hit {
            let selected = self
                .selection
                .contains(&hit.note_id)
                .then(|| self.selected_notes())
                .filter(|notes| !notes.is_empty())
                .unwrap_or_else(|| {
                    self.select_only(hit.note_id.clone());
                    self.selected_notes()
                });
            let kind = if hit.resize {
                DragKind::Resize
            } else {
                DragKind::Move
            };
            let base = if copy {
                selected
                    .into_iter()
                    .map(|note| self.copy_note(note))
                    .collect()
            } else {
                selected
            };
            if copy {
                self.selection = base.iter().map(|note| note.id.clone()).collect();
            }
            let preview = base.clone();
            DragDraft {
                kind,
                origin_tick: tick,
                origin_pitch: pitch,
                origin_x: x,
                origin_y: y,
                moved: false,
                base,
                preview,
            }
        } else {
            let id = self.fresh_id();
            let start = self.snap.snap_floor(tick, PPQ);
            let note = Note::new(
                id.clone(),
                pitch,
                start,
                self.snap.grid.ticks(PPQ),
                DEFAULT_VELOCITY,
            );
            self.selection.clear();
            self.selection.insert(id);
            DragDraft {
                kind: DragKind::Create,
                origin_tick: start,
                origin_pitch: pitch,
                origin_x: x,
                origin_y: y,
                moved: false,
                base: Vec::new(),
                preview: vec![note],
            }
        };
        let kind = draft.kind;
        self.draft = Some(draft);
        Some(kind)
    }

    /// Updates only the draft overlay; the model is untouched until commit.
    pub fn update_drag(&mut self, x: f32, y: f64, alt: bool, ppq: u32) -> bool {
        self.update_drag_with(x, y, false, false, alt, ppq)
    }

    /// Updates a drag with SynthV-style axis locks. `horizontal` keeps the
    /// pitch fixed, `vertical` keeps the start tick fixed, and `no_snap`
    /// disables grid snapping.
    pub fn update_drag_with(
        &mut self,
        x: f32,
        y: f64,
        horizontal: bool,
        vertical: bool,
        no_snap: bool,
        ppq: u32,
    ) -> bool {
        let Some(mut draft) = self.draft.take() else {
            return false;
        };
        if !draft.moved {
            let dx = f64::from(x - draft.origin_x);
            let dy = y - draft.origin_y;
            if dx.hypot(dy) < 3.0 {
                self.draft = Some(draft);
                return false;
            }
            draft.moved = true;
        }
        let tick = self.tick_at_x(x);
        let pitch = self.pitch_at_y(y).unwrap_or(draft.origin_pitch);
        match draft.kind {
            DragKind::Move => {
                let anchor = draft.base.first().map_or(0, |note| note.tick);
                let raw = if vertical || tick == draft.origin_tick {
                    anchor
                } else if tick > draft.origin_tick {
                    anchor.saturating_add(tick - draft.origin_tick)
                } else {
                    anchor.saturating_sub(draft.origin_tick - tick)
                };
                let target = if vertical {
                    anchor
                } else {
                    self.snap.snap(raw, ppq, self.viewport.px_per_tick, no_snap)
                };
                let delta_tick = i64::try_from(target).unwrap_or(i64::MAX)
                    - i64::try_from(anchor).unwrap_or(i64::MAX);
                let delta_pitch = if horizontal {
                    0
                } else {
                    i32::from(pitch) - i32::from(draft.origin_pitch)
                };
                draft.preview = draft
                    .base
                    .iter()
                    .cloned()
                    .map(|mut note| {
                        note.tick = shift_tick(note.tick, delta_tick);
                        note.pitch = shift_pitch(note.pitch, delta_pitch);
                        note
                    })
                    .collect();
            }
            DragKind::Resize => {
                let end = self.snap.snap_force(tick, ppq);
                let start = draft.base.first().map_or(end, |note| note.tick);
                let dur = end.saturating_sub(start).max(self.snap.grid.ticks(ppq));
                draft.preview = draft
                    .base
                    .iter()
                    .cloned()
                    .map(|mut note| {
                        note.dur = dur.min(MAX_TICK.saturating_sub(note.tick)).max(1);
                        note
                    })
                    .collect();
            }
            DragKind::Create => {
                let end = self.snap.snap_floor(tick, ppq);
                let start = draft.origin_tick.min(end);
                let dur = draft
                    .origin_tick
                    .abs_diff(end)
                    .max(self.snap.grid.ticks(ppq));
                if let Some(note) = draft.preview.first_mut() {
                    note.tick = start;
                    note.dur = dur.min(MAX_TICK.saturating_sub(start)).max(1);
                }
            }
        }
        self.draft = Some(draft);
        true
    }

    /// Commits the draft as one local undo transaction.
    pub fn commit_drag(&mut self) -> usize {
        let Some(draft) = self.draft.take() else {
            return 0;
        };
        let changes: Vec<Change> = if draft.kind == DragKind::Create {
            draft.preview.into_iter().map(Change::insert).collect()
        } else {
            draft
                .preview
                .iter()
                .cloned()
                .map(|after| {
                    let before = draft.base.iter().find(|note| note.id == after.id).cloned();
                    match before {
                        Some(before) if before != after => Change::update(before, after),
                        Some(_) => Change::update(after.clone(), after),
                        None => Change::insert(after),
                    }
                })
                .collect()
        };
        let changes: Vec<Change> = changes
            .into_iter()
            .filter(|change| change.before.as_ref() != change.after.as_ref())
            .collect();
        let count = changes.len();
        if self.commit_changes(changes, true) {
            count
        } else {
            0
        }
    }

    pub fn cancel_drag(&mut self) {
        self.draft = None;
    }

    #[must_use]
    pub fn draft_kind(&self) -> Option<DragKind> {
        self.draft.as_ref().map(|draft| draft.kind)
    }

    #[must_use]
    pub fn draft_notes(&self) -> &[Note] {
        self.draft
            .as_ref()
            .map_or(&[], |draft| draft.preview.as_slice())
    }

    pub fn delete_selected(&mut self) -> usize {
        let changes: Vec<Change> = self
            .selected_notes()
            .into_iter()
            .map(Change::delete)
            .collect();
        let count = changes.len();
        if self.commit_changes(changes, true) {
            self.selection.clear();
            count
        } else {
            0
        }
    }

    pub fn set_velocity_selected(&mut self, velocity: u8) -> bool {
        let velocity = velocity.clamp(1, 127);
        let changes: Vec<Change> = self
            .selected_notes()
            .into_iter()
            .map(|before| {
                let mut after = before.clone();
                after.velocity = velocity;
                Change::update(before, after)
            })
            .collect();
        self.commit_changes(changes, true)
    }

    /// Selects the next/previous note in timeline order, wrapping at the ends.
    pub fn select_relative(&mut self, direction: i32) -> bool {
        if self.notes.is_empty() {
            return false;
        }
        let current = self
            .notes
            .iter()
            .position(|note| self.selection.contains(&note.id))
            .map_or(0, |index| index as i64);
        let len = self.notes.len() as i64;
        let next = (current + i64::from(direction)).clamp(0, len - 1) as usize;
        self.select_only(self.notes[next].id.clone());
        true
    }

    /// Selects every note whose start lies between the current anchor and
    /// `id`, matching SynthV's Shift-click range selection.
    pub fn select_range_to(&mut self, id: &str) -> bool {
        let Some(target) = self.note(id).cloned() else {
            return false;
        };
        let anchor = self
            .selected_notes()
            .first()
            .map_or(target.tick, |note| note.tick);
        let (lo, hi) = if anchor <= target.tick {
            (anchor, target.tick)
        } else {
            (target.tick, anchor)
        };
        let ids: BTreeSet<String> = self
            .notes
            .iter()
            .filter(|note| note.tick >= lo && note.tick <= hi)
            .map(|note| note.id.clone())
            .collect();
        if ids.is_empty() {
            return false;
        }
        self.selection = ids;
        true
    }

    /// Snaps selected note starts and ends to the current grid.
    pub fn quantize_selected(&mut self) -> usize {
        let grid = self.snap.grid.ticks(PPQ).max(1);
        let changes: Vec<Change> = self
            .selected_notes()
            .into_iter()
            .map(|before| {
                let mut after = before.clone();
                let start = self.snap.snap_force(before.tick, PPQ);
                let end = self
                    .snap
                    .snap_force(before.tick.saturating_add(before.dur), PPQ);
                after.tick = start;
                after.dur = end.saturating_sub(start).max(grid);
                Change::update(before, after)
            })
            .collect();
        let count = changes.len();
        if self.commit_changes(changes, true) {
            count
        } else {
            0
        }
    }

    pub fn move_selected(&mut self, delta_tick: i64, delta_pitch: i32) -> bool {
        let changes: Vec<Change> = self
            .selected_notes()
            .into_iter()
            .map(|before| {
                let mut after = before.clone();
                after.tick = shift_tick(after.tick, delta_tick);
                after.pitch = shift_pitch(after.pitch, delta_pitch);
                Change::update(before, after)
            })
            .collect();
        self.commit_changes(changes, true)
    }

    pub fn resize_selected(&mut self, delta_tick: i64) -> bool {
        let changes: Vec<Change> = self
            .selected_notes()
            .into_iter()
            .map(|before| {
                let mut after = before.clone();
                let next = shift_tick(after.tick.saturating_add(after.dur), delta_tick);
                after.dur = next.saturating_sub(after.tick).max(1);
                Change::update(before, after)
            })
            .collect();
        self.commit_changes(changes, true)
    }

    pub fn insert_note(&mut self, pitch: u8, tick: u64, dur: u64, velocity: u8) -> String {
        let id = self.fresh_id();
        let note = Note::new(
            id.clone(),
            pitch.min(127),
            self.snap.snap_floor(tick, PPQ),
            dur.max(1),
            velocity.clamp(1, 127),
        );
        let _ = self.commit_changes(vec![Change::insert(note)], true);
        id
    }

    /// Applies a remote note edit without adding it to the local undo stack.
    pub fn apply_remote(&mut self, note: Note) -> bool {
        let before = self.note(&note.id).cloned();
        let change = match before {
            Some(before) if before == note => return false,
            Some(before) => Change::update(before, note),
            None => Change::insert(note),
        };
        self.commit_changes(vec![change], false)
    }

    /// Applies a remote deletion without adding it to the local undo stack.
    pub fn remove_remote(&mut self, note_id: &str) -> bool {
        let Some(before) = self.note(note_id).cloned() else {
            return false;
        };
        self.commit_changes(vec![Change::delete(before)], false)
    }

    pub fn undo(&mut self) -> bool {
        let Some(changes) = self.undo.pop() else {
            return false;
        };
        for change in changes.iter().rev() {
            let target = change.before.as_ref();
            self.apply_target(change.note_id().unwrap_or_default(), target);
        }
        self.pending_changes
            .extend(changes.iter().rev().map(Change::inverse));
        self.redo.push(changes);
        self.rebuild();
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(changes) = self.redo.pop() else {
            return false;
        };
        for change in &changes {
            self.apply_target(change.note_id().unwrap_or_default(), change.after.as_ref());
        }
        self.pending_changes.extend(changes.iter().cloned());
        self.undo.push(changes);
        self.rebuild();
        true
    }

    fn copy_note(&mut self, note: Note) -> Note {
        let mut copy = note;
        copy.id = self.fresh_id();
        copy
    }

    pub fn set_id_prefix(&mut self, prefix: impl Into<String>) {
        let prefix = prefix.into();
        if !prefix.is_empty() {
            self.id_prefix = prefix;
        }
    }

    fn fresh_id(&mut self) -> String {
        loop {
            let id = format!("{}-{}", self.id_prefix, self.next_id);
            self.next_id = self.next_id.saturating_add(1);
            if !self.notes.iter().any(|note| note.id == id) {
                return id;
            }
        }
    }

    fn commit_changes(&mut self, changes: Vec<Change>, record: bool) -> bool {
        if changes.is_empty() {
            return false;
        }
        if changes
            .iter()
            .any(|change| change.after.as_ref().is_some_and(|note| !valid_note(note)))
        {
            return false;
        }
        for change in &changes {
            let id = change.note_id().unwrap_or_default().to_string();
            self.apply_target(&id, change.after.as_ref());
        }
        self.rebuild();
        if record {
            self.pending_changes.extend(changes.iter().cloned());
            self.undo.push(changes);
            self.redo.clear();
            true
        } else {
            self.redo.clear();
            true
        }
    }

    fn apply_target(&mut self, note_id: &str, target: Option<&Note>) {
        if note_id.is_empty() {
            return;
        }
        if let Some(note) = target {
            if let Some(existing) = self.notes.iter_mut().find(|note| note.id == note_id) {
                *existing = note.clone();
            } else {
                self.notes.push(note.clone());
            }
        } else {
            self.notes.retain(|note| note.id != note_id);
        }
    }

    fn rebuild(&mut self) {
        self.notes.sort_unstable_by(|a, b| {
            (a.tick, a.pitch, a.id.as_str()).cmp(&(b.tick, b.pitch, b.id.as_str()))
        });
        self.index = NoteIndex::build(&self.notes);
        let ids: BTreeSet<String> = self.notes.iter().map(|note| note.id.clone()).collect();
        self.selection.retain(|id| ids.contains(id));
        self.remote_selection.retain(|id| ids.contains(id));
        if self.hovered.as_ref().is_some_and(|id| !ids.contains(id)) {
            self.hovered = None;
        }
    }
}

fn valid_note(note: &Note) -> bool {
    note.pitch <= 127
        && note.velocity > 0
        && note.velocity <= 127
        && note.dur > 0
        && note.tick <= MAX_TICK
        && note.tick.saturating_add(note.dur) <= MAX_TICK
}

fn shift_tick(tick: u64, delta: i64) -> u64 {
    if delta >= 0 {
        tick.saturating_add(delta as u64).min(MAX_TICK)
    } else {
        tick.saturating_sub(delta.unsigned_abs())
    }
}

fn shift_pitch(pitch: u8, delta: i32) -> u8 {
    (i32::from(pitch) + delta).clamp(0, 127) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(id: &str, pitch: u8, tick: u64) -> Note {
        Note::new(id, pitch, tick, 240, 100)
    }

    #[test]
    fn snap_grids_and_pixel_threshold() {
        let config = SnapConfig {
            grid: SnapGrid::Sixteenth,
            threshold_px: 6.0,
        };
        assert_eq!(SnapGrid::Quarter.ticks(960), 960);
        assert_eq!(SnapGrid::TripletEighth.ticks(960), 320);
        assert_eq!(config.snap(238, 960, 1.0, false), 240);
        let tight = SnapConfig {
            grid: SnapGrid::Sixteenth,
            threshold_px: 1.0,
        };
        assert_eq!(tight.snap(238, 960, 1.0, false), 238);
        assert_eq!(config.snap(238, 960, 1.0, true), 238);
        assert_eq!(config.snap_force(238, 960), 240);
        assert_eq!(config.snap_floor(238, 960), 0);
        assert_eq!(config.snap_floor(960, 960), 960);
        assert_eq!(config.snap_floor(1_199, 960), 960);
    }

    #[test]
    fn hit_test_uses_index_and_resize_edge() {
        let mut roll = PianoRoll::new(vec![note("a", 60, 0), note("b", 62, 480)]);
        roll.set_viewport(Viewport::with_origin(1.0, 0.0, 100.0));
        roll.set_pitch_top(64);
        let y = f64::from(roll.pitch_y(60)) + 2.0;
        let hit = roll.hit(101.0, y).unwrap();
        assert_eq!(hit.note_id, "a");
        assert!(!hit.resize);
        let edge = roll.hit(100.0 + 239.0, y).unwrap();
        assert!(edge.resize);
    }

    #[test]
    fn move_and_resize_are_one_undo_transaction() {
        let mut roll = PianoRoll::new(vec![note("a", 60, 0)]);
        roll.select_only("a");
        assert!(roll.move_selected(480, 2));
        assert_eq!(roll.note("a").unwrap().tick, 480);
        assert_eq!(roll.note("a").unwrap().pitch, 62);
        assert_eq!(roll.history_len(), 1);
        assert!(roll.undo());
        assert_eq!(roll.note("a").unwrap(), &note("a", 60, 0));
        assert!(roll.redo());
        assert_eq!(roll.note("a").unwrap().tick, 480);
    }

    #[test]
    fn quantize_aligns_starts_and_ends_to_grid() {
        let mut roll = PianoRoll::new(vec![Note::new("a", 60, 260, 100, 100), note("b", 62, 480)]);
        roll.select_only("a");
        assert_eq!(roll.quantize_selected(), 1);
        let a = roll.note("a").unwrap();
        assert_eq!(a.tick, 240);
        assert_eq!(a.dur, 240);
        assert!(roll.undo());
        assert_eq!(roll.note("a").unwrap().tick, 260);
    }

    #[test]
    fn tab_and_shift_click_selection_follow_timeline_order() {
        let mut roll = PianoRoll::new(vec![
            note("a", 60, 0),
            note("b", 62, 480),
            note("c", 64, 960),
        ]);
        roll.select_only("a");
        assert!(roll.select_relative(1));
        assert_eq!(roll.selected_notes()[0].id, "b");
        assert!(roll.select_relative(-1));
        assert_eq!(roll.selected_notes()[0].id, "a");
        assert!(roll.select_range_to("c"));
        assert_eq!(roll.selection.len(), 3);
    }

    #[test]
    fn axis_locked_drags_keep_pitch_or_tick() {
        let mut roll = PianoRoll::new(vec![note("a", 60, 0)]);
        roll.set_viewport(Viewport::with_origin(1.0, 0.0, 100.0));
        roll.set_pitch_top(64);
        let y = f64::from(roll.pitch_y(60)) + 2.0;
        assert!(roll.begin_drag(100.0, y, false, false).is_some());
        assert!(roll.update_drag_with(340.0, y + 28.0, true, false, false, 960));
        let horizontal = &roll.draft_notes()[0];
        assert_eq!(horizontal.pitch, 60);
        assert_ne!(horizontal.tick, 0);
        roll.cancel_drag();

        assert!(roll.begin_drag(100.0, y, false, false).is_some());
        assert!(roll.update_drag_with(340.0, y + 28.0, false, true, false, 960));
        let vertical = &roll.draft_notes()[0];
        assert_eq!(vertical.tick, 0);
        assert_eq!(vertical.pitch, 58);
    }

    #[test]
    fn delete_and_velocity_edit_are_undoable() {
        let mut roll = PianoRoll::new(vec![note("a", 60, 0), note("b", 62, 480)]);
        roll.select_only("a");
        assert!(roll.set_velocity_selected(40));
        assert_eq!(roll.note("a").unwrap().velocity, 40);
        assert!(roll.delete_selected() == 1);
        assert!(roll.note("a").is_none());
        assert!(roll.undo());
        assert_eq!(roll.note("a").unwrap().velocity, 40);
        assert!(roll.undo());
        assert_eq!(roll.note("a").unwrap().velocity, 100);
    }

    #[test]
    fn remote_edits_never_enter_local_undo() {
        let mut roll = PianoRoll::new(vec![note("a", 60, 0)]);
        roll.select_only("a");
        assert!(roll.move_selected(0, 1));
        assert!(roll.apply_remote(Note::new("b", 62, 480, 120, 90)));
        assert_eq!(roll.notes().len(), 2);
        assert_eq!(roll.history_len(), 1);
        assert!(roll.undo());
        assert!(roll.note("a").unwrap().pitch == 60);
        assert!(roll.note("b").is_some());
    }

    #[test]
    fn create_draft_is_previewed_then_committed_as_one_change() {
        let mut roll = PianoRoll::new(Vec::new());
        roll.set_viewport(Viewport::with_origin(1.0, 0.0, 100.0));
        roll.set_pitch_top(64);
        let y = f64::from(roll.pitch_y(60)) + 2.0;
        assert_eq!(
            roll.begin_drag(100.0, y, false, false),
            Some(DragKind::Create)
        );
        assert!(roll.update_drag(340.0, y, false, 960));
        assert_eq!(roll.notes().len(), 0);
        assert_eq!(roll.draft_notes().len(), 1);
        assert_eq!(roll.commit_drag(), 1);
        assert_eq!(roll.notes().len(), 1);
        assert_eq!(roll.notes()[0].tick, 0);
        assert_eq!(roll.notes()[0].dur, 240);
        assert!(roll.undo());
        assert!(roll.notes().is_empty());
    }

    #[test]
    fn tiny_pointer_jitter_does_not_move_a_note() {
        let mut roll = PianoRoll::new(vec![note("a", 60, 0)]);
        roll.set_viewport(Viewport::with_origin(1.0, 0.0, 100.0));
        roll.set_pitch_top(64);
        let y = f64::from(roll.pitch_y(60)) + 2.0;
        assert_eq!(
            roll.begin_drag(101.0, y, false, false),
            Some(DragKind::Move)
        );
        assert!(!roll.update_drag(102.0, y + 1.0, false, 960));
        assert_eq!(roll.commit_drag(), 0);
        assert_eq!(roll.note("a").unwrap().tick, 0);
        assert_eq!(roll.note("a").unwrap().pitch, 60);

        assert_eq!(
            roll.begin_drag(101.0, y, false, false),
            Some(DragKind::Move)
        );
        assert!(roll.update_drag(111.0, y, false, 960));
        assert_eq!(roll.commit_drag(), 1);
        assert!(roll.note("a").unwrap().tick > 0);
    }

    #[test]
    fn alt_copy_gets_new_ids() {
        let mut roll = PianoRoll::new(vec![note("a", 60, 0)]);
        roll.set_viewport(Viewport::with_origin(1.0, 0.0, 100.0));
        roll.set_pitch_top(64);
        let y = f64::from(roll.pitch_y(60)) + 2.0;
        assert_eq!(roll.begin_drag(101.0, y, false, true), Some(DragKind::Move));
        assert!(roll.update_drag(581.0, y, false, 960));
        assert_eq!(roll.commit_drag(), 1);
        assert_eq!(roll.notes().len(), 2);
        assert!(roll
            .notes()
            .iter()
            .any(|n| n.id == "note-2" && n.tick == 480));
        assert!(roll.notes().iter().any(|n| n.id == "a" && n.tick == 0));
    }

    #[test]
    fn copy_paste_is_one_undo_transaction_and_queues_changes() {
        let mut roll = PianoRoll::new(vec![note("a", 60, 0), note("b", 62, 480)]);
        roll.select_only("a");
        assert_eq!(roll.copy_selected(), 1);
        assert_eq!(roll.paste(Some(1_920)), 1);
        assert_eq!(roll.notes().len(), 3);
        let pasted = roll
            .notes()
            .iter()
            .find(|note| note.id != "a" && note.id != "b")
            .unwrap();
        assert_eq!(pasted.tick, 1_920);
        assert_eq!(pasted.pitch, 60);
        assert_eq!(roll.history_len(), 1);
        assert_eq!(roll.drain_changes().len(), 1);
        assert!(roll.undo());
        assert_eq!(roll.notes().len(), 2);
        let undo_changes = roll.drain_changes();
        assert_eq!(undo_changes.len(), 1);
        assert!(undo_changes[0].after.is_none());
    }

    #[test]
    fn snap_cycle_wraps_and_labels_match() {
        let mut roll = PianoRoll::new(Vec::new());
        assert_eq!(roll.snap.grid, SnapGrid::Sixteenth);
        assert_eq!(roll.cycle_snap(), SnapGrid::ThirtySecond);
        assert_eq!(roll.snap_label(), "1/32");
        assert_eq!(roll.cycle_snap(), SnapGrid::TripletEighth);
        assert_eq!(roll.cycle_snap(), SnapGrid::Quarter);
        assert_eq!(roll.snap_label(), "1/4");
    }

    #[test]
    fn remote_edits_do_not_enter_broadcast_queue() {
        let mut roll = PianoRoll::new(vec![note("a", 60, 0)]);
        assert!(roll.apply_remote(note("a", 64, 480)));
        assert!(roll.remove_remote("a"));
        assert!(roll.drain_changes().is_empty());
    }

    #[test]
    fn create_uses_cell_start_not_nearest_grid() {
        let mut roll = PianoRoll::new(Vec::new());
        roll.set_viewport(Viewport::with_origin(1.0, 0.0, 0.0));
        roll.set_pitch_top(64);
        let y = f64::from(roll.pitch_y(60)) + 2.0;
        assert_eq!(
            roll.begin_drag(238.0, y, false, false),
            Some(DragKind::Create)
        );
        assert_eq!(roll.draft_notes()[0].tick, 0);
        assert_eq!(
            roll.begin_drag(478.0, y, false, false),
            Some(DragKind::Create)
        );
        assert_eq!(roll.draft_notes()[0].tick, 240);
    }

    #[test]
    fn select_marquee_selects_intersecting_notes_and_adds() {
        let mut roll = PianoRoll::new(vec![note("a", 60, 0), note("b", 62, 480)]);
        roll.set_viewport(Viewport::with_origin(1.0, 0.0, 0.0));
        roll.set_pitch_top(64);
        roll.set_tool(Tool::Select);
        let start_y = f64::from(roll.pitch_y(62)) + 2.0;
        assert!(roll.begin_select(300.0, start_y, false));
        let end_y = f64::from(roll.pitch_y(60)) + 2.0;
        assert!(roll.update_select(700.0, end_y));
        let rect = roll.marquee_rect([0.0, 0.0, 800.0, 500.0]).unwrap();
        assert!(rect[2] > 0.0 && rect[3] > 0.0);
        assert_eq!(roll.commit_select(), 1);
        assert!(roll.selection.contains("b"));
        assert!(!roll.selection.contains("a"));

        assert!(roll.begin_select(300.0, end_y, true));
        assert!(roll.update_select(100.0, end_y));
        assert_eq!(roll.commit_select(), 2);
        assert!(roll.selection.contains("a"));
        assert!(roll.selection.contains("b"));
    }

    #[test]
    fn scroll_pitch_is_clamped() {
        let mut roll = PianoRoll::new(Vec::new());
        roll.set_pitch_top(60);
        roll.scroll_pitch(10);
        assert_eq!(roll.pitch_top, 70);
        roll.scroll_pitch(-100);
        assert_eq!(roll.pitch_top, 0);
        roll.scroll_pitch(500);
        assert_eq!(roll.pitch_top, 127);
    }

    #[test]
    fn generated_ids_use_client_prefix() {
        let mut roll = PianoRoll::new(Vec::new());
        roll.set_id_prefix("client-a-note");
        let first = roll.insert_note(60, 0, 240, 100);
        let second = roll.insert_note(62, 480, 240, 100);
        assert_eq!(first, "client-a-note-1");
        assert_eq!(second, "client-a-note-2");
        roll.set_id_prefix("client-b-note");
        assert_eq!(roll.insert_note(64, 960, 240, 100), "client-b-note-3");
    }

    #[test]
    fn note_text_edit_is_undoable_and_broadcast() {
        let mut roll = PianoRoll::new(vec![note("a", 60, 0)]);
        assert!(roll.set_note_text("a", "la", "l a", "vibrato"));
        let edited = roll.note("a").unwrap();
        assert_eq!(edited.lyric, "la");
        assert_eq!(edited.phoneme, "l a");
        assert_eq!(edited.technique, "vibrato");
        assert_eq!(roll.history_len(), 1);
        let changes = roll.drain_changes();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].after.as_ref().unwrap().lyric, "la");
        assert!(roll.undo());
        assert_eq!(roll.note("a").unwrap().lyric, "");
    }
}
