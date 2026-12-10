// SPDX-License-Identifier: AGPL-3.0-or-later

//! Piano roll indexing and viewport math.
//!
//! The piano roll must show a small slice of a project that can contain 100k
//! notes.  [`NoteIndex`] buckets notes by pitch, sorts each bucket by start
//! tick and keeps a prefix maximum of note ends; a rectangle query then visits
//! only the notes that can overlap the visible tick window.
//!
//! ```
//! use daw_model::Note;
//! use daw_pianoroll::NoteIndex;
//!
//! let notes = [Note {
//!     id: "n1".into(),
//!     pitch: 60,
//!     tick: 0,
//!     dur: 480,
//!     velocity: 100,
//!     lyric: String::new(),
//!     phoneme: String::new(),
//!     technique: String::new(),
//! }];
//! let index = NoteIndex::build(&notes);
//! assert_eq!(index.query(60, 60, 0, 120), vec![0]);
//! assert!(index.query(61, 72, 0, 120).is_empty());
//! ```

#![forbid(unsafe_code)]

pub mod editor;
pub mod index;
pub mod lod;
pub mod midi;
pub mod viewport;

pub use editor::{
    Change, DragKind, NoteHit, PianoRoll, SnapConfig, SnapGrid, Tool, DEFAULT_PITCH_TOP,
    DEFAULT_ROW_HEIGHT, DEFAULT_VELOCITY, MAX_TICK,
};
pub use index::NoteIndex;
pub use lod::{
    build_instances, note_rect, Lod, NoteInstance, FLAG_HOVERED, FLAG_OVERLAY, FLAG_SELECTED,
};
pub use midi::{parse_smf, write_smf, MidiError};
pub use viewport::Viewport;
