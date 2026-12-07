// SPDX-License-Identifier: AGPL-3.0-or-later

//! The backend boundary itself.
//!
//! Every renderer (wgpu, Canvas2D, headless) implements [`RenderBackend`].  The
//! trait deliberately exposes only four operations so that the UI layer cannot
//! depend on GPU specific types.

use daw_ui::{PaintCmd, PaintList, Rect};

/// Graphics stack a backend targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BackendKind {
    /// WebGPU via `wgpu`; optional enhancement.
    WebGpu,
    /// WebGL2 via `wgpu`; the Baseline default.
    WebGl2,
    /// Canvas 2D fallback.
    Canvas2d,
    /// CPU recorder used by tests and golden-image tooling.
    Headless,
}

/// Per-backend frame counters.
///
/// The counters are cumulative across every successful [`RenderBackend::submit`]
/// call; `last_frame_commands` describes only the newest frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FrameStats {
    /// Number of accepted frames.
    pub frames: u64,
    /// Total number of primitives in all accepted frames.
    pub commands: u64,
    /// Total number of [`PaintCmd::Rect`] primitives.
    pub rects: u64,
    /// Total number of [`PaintCmd::Line`] primitives.
    pub lines: u64,
    /// Total number of [`PaintCmd::Text`] primitives.
    pub texts: u64,
    /// Primitive count of the most recent accepted frame.
    pub last_frame_commands: usize,
}

impl FrameStats {
    /// Records one accepted frame.
    pub fn record(&mut self, list: &PaintList) {
        self.frames = self.frames.saturating_add(1);
        self.last_frame_commands = list.len();
        for cmd in list.iter() {
            self.commands = self.commands.saturating_add(1);
            match cmd {
                PaintCmd::Rect { .. } => self.rects = self.rects.saturating_add(1),
                PaintCmd::Line { .. } => self.lines = self.lines.saturating_add(1),
                PaintCmd::Text { .. } => self.texts = self.texts.saturating_add(1),
            }
        }
    }

    /// Mean primitive count per accepted frame, or `0.0` before the first frame.
    #[must_use]
    pub fn average_commands(&self) -> f64 {
        if self.frames == 0 {
            0.0
        } else {
            self.commands as f64 / self.frames as f64
        }
    }
}

/// Errors a backend can report to the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RenderError {
    /// The surface has a zero width or height, so nothing can be rasterized.
    #[error("cannot submit a frame to a zero-sized surface")]
    EmptySurface,
}

/// Consumer of [`PaintList`] frames.
pub trait RenderBackend {
    /// Which graphics stack this backend uses.
    fn kind(&self) -> BackendKind;

    /// Resizes the backing surface.
    ///
    /// `physical` is in device pixels, `dpr` converts logical pixels to device
    /// pixels.  Implementations clamp a non-finite or non-positive `dpr` to
    /// `1.0` rather than panicking.
    fn resize(&mut self, physical: (u32, u32), dpr: f32);

    /// Rasterizes one frame.
    fn submit(&mut self, list: &PaintList) -> Result<(), RenderError>;

    /// Reads back a rectangle of RGBA8 pixels, or `None` when the rectangle is
    /// empty or outside the surface.  Coordinates are device pixels.
    fn read_pixels(&self, rect: Rect) -> Option<Vec<u8>>;

    /// Cumulative frame counters.
    fn stats(&self) -> FrameStats {
        FrameStats::default()
    }
}
