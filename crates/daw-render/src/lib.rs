// SPDX-License-Identifier: AGPL-3.0-or-later

//! Render backend boundary for DAWOL.
//!
//! A backend consumes a [`daw_ui::PaintList`] and never reads the retained UI
//! tree or the project model.  The crate ships the trait, a small error type
//! and [`HeadlessBackend`], a deterministic CPU recorder used by tests and by
//! golden-image tooling.
//!
//! ```
//! use daw_render::{HeadlessBackend, RenderBackend};
//! use daw_ui::{Color, PaintCmd, PaintList, Rect};
//!
//! let mut backend = HeadlessBackend::with_size(16, 16);
//! let mut frame = PaintList::new();
//! frame.push(PaintCmd::rect(Rect::new(0.0, 0.0, 16.0, 16.0), Color::BLACK));
//! backend.submit(&frame).unwrap();
//! assert_eq!(backend.stats().rects, 1);
//! ```

#![forbid(unsafe_code)]

pub mod backend;
pub mod headless;

pub use backend::{BackendKind, FrameStats, RenderBackend, RenderError};
pub use headless::HeadlessBackend;
