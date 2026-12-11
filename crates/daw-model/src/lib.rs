// SPDX-License-Identifier: AGPL-3.0-or-later

//! Core project document for DAWOL.
//!
//! This crate is deliberately free of UI, audio and storage dependencies.  The
//! exported `project.json` view is the compatibility surface; collaboration
//! snapshots are a separate concern in `daw-collab`.

#![forbid(unsafe_code)]

pub mod command;
pub mod graph;
pub mod project;
pub mod tempo;

pub use command::{Command, UndoStack};
pub use graph::{detect_subproject_cycle, validate_graph};
pub use project::{
    AssetKind, AssetRef, AutomationCurve, AutomationPoint, Clip, CompressorEffect, Effect,
    EqEffect, InstrumentRef, License, LimiterEffect, Master, Note, Placement, Project,
    ProjectError, TimeMode, Track, TrackType, MAX_SUBPROJECT_DEPTH, MAX_SUBPROJECT_NODES,
};
pub use tempo::{TempoMap, TempoSegment};

/// Ticks per quarter note.  Fixed for the v3 project format.
pub const PPQ: u32 = 960;

/// Version of the exported project view.
pub const FORMAT_VERSION: u32 = 3;
/// Oldest reader that may open this version.
pub const MIN_READER: u32 = 2;
