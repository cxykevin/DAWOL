// SPDX-License-Identifier: AGPL-3.0-or-later

//! Layout primitives, input events, focus handling and the per-frame paint list
//! shared by every DAWOL renderer.
//!
//! The crate is deliberately platform free: it never touches the DOM or a GPU.
//! `daw-app` translates browser events into [`InputEvent`], the widget layer
//! produces a [`PaintList`], and `daw-render` consumes it.
//!
//! ```
//! use daw_ui::{Color, PaintCmd, PaintList, Point, Rect, Ui};
//!
//! let mut ui = Ui::new();
//! let panel = ui.add_node(Rect::new(0.0, 0.0, 320.0, 200.0));
//! assert_eq!(ui.hit_test(Point::new(10.0, 10.0)), Some(panel));
//!
//! let mut paint = PaintList::new();
//! paint.push(PaintCmd::rect(Rect::new(0.0, 0.0, 320.0, 200.0), Color::BLACK));
//! assert_eq!(paint.len(), 1);
//! ```

#![forbid(unsafe_code)]

pub mod input;
pub mod paint;
pub mod shell;
pub mod ui;

pub use input::{InputEvent, KeyModifiers, PointerButton};
pub use paint::{Color, PaintCmd, PaintList, Point, Rect};
pub use shell::{
    paint_shell, ClipRow, DialogKind, FocusTarget, ShellAction, ShellEffect, ShellHit, ShellLayout,
    ShellState, TimelineScale, TrackRow, TransportButton, TransportState, SHORTCUTS, STATUS_HEIGHT,
    TRACK_HEADER_WIDTH, TRACK_ROW_HEIGHT, TRANSPORT_HEIGHT,
};
pub use ui::{FocusRing, Node, NodeId, Ui};
