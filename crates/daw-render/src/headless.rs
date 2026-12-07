// SPDX-License-Identifier: AGPL-3.0-or-later

//! Deterministic CPU backend used for tests and golden-image checks.
//!
//! The recorder understands filled rectangles and stroked lines.  Text is
//! counted but not rasterized: glyphs require an atlas owned by `daw-text`,
//! which is intentionally outside this crate.

use daw_ui::{Color, PaintCmd, PaintList, Point, Rect};

use crate::backend::{BackendKind, FrameStats, RenderBackend, RenderError};

/// A CPU backend that keeps the last frame and an RGBA8 buffer.
#[derive(Debug, Clone)]
pub struct HeadlessBackend {
    physical: (u32, u32),
    dpr: f32,
    clear: Color,
    pixels: Vec<u8>,
    stats: FrameStats,
    last_frame: PaintList,
}

impl Default for HeadlessBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl HeadlessBackend {
    /// Creates an empty recorder; call [`HeadlessBackend::resize`] before
    /// submitting a frame.
    #[must_use]
    pub fn new() -> Self {
        Self {
            physical: (0, 0),
            dpr: 1.0,
            clear: Color::TRANSPARENT,
            pixels: Vec::new(),
            stats: FrameStats::default(),
            last_frame: PaintList::new(),
        }
    }

    /// Creates a recorder with a `width * height` surface at `dpr = 1.0`.
    #[must_use]
    pub fn with_size(width: u32, height: u32) -> Self {
        let mut backend = Self::new();
        backend.resize((width, height), 1.0);
        backend
    }

    /// Changes the color the surface is cleared to before each frame.
    pub fn set_clear_color(&mut self, color: Color) {
        self.clear = color;
        self.clear_surface();
    }

    #[must_use]
    pub fn physical_size(&self) -> (u32, u32) {
        self.physical
    }

    #[must_use]
    pub fn dpr(&self) -> f32 {
        self.dpr
    }

    /// Raw RGBA8 surface, row major, top-left origin.
    #[must_use]
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// The paint list accepted by the most recent successful submit.
    #[must_use]
    pub fn last_frame(&self) -> &PaintList {
        &self.last_frame
    }

    fn clear_surface(&mut self) {
        let [r, g, b, a] = self.clear.to_array();
        for px in self.pixels.chunks_exact_mut(4) {
            px.copy_from_slice(&[r, g, b, a]);
        }
    }

    fn fill_rect(&mut self, rect: Rect, color: Color) {
        let (width, height) = self.physical;
        if width == 0 || height == 0 {
            return;
        }
        let x0 = ((rect.x * self.dpr).floor().max(0.0) as u32).min(width);
        let y0 = ((rect.y * self.dpr).floor().max(0.0) as u32).min(height);
        let x1 = ((rect.max_x() * self.dpr).ceil().max(0.0) as u32).min(width);
        let y1 = ((rect.max_y() * self.dpr).ceil().max(0.0) as u32).min(height);
        for y in y0..y1 {
            for x in x0..x1 {
                self.blend(x, y, color);
            }
        }
    }

    fn draw_line(&mut self, from: Point, to: Point, width: f32, color: Color) {
        let (surface_w, surface_h) = self.physical;
        if surface_w == 0 || surface_h == 0 {
            return;
        }
        let x0 = (from.x * self.dpr).round() as i32;
        let y0 = (from.y * self.dpr).round() as i32;
        let x1 = (to.x * self.dpr).round() as i32;
        let y1 = (to.y * self.dpr).round() as i32;
        let dx = (x1 - x0).abs();
        let dy = (y1 - y0).abs();
        let step_x = if x0 < x1 { 1 } else { -1 };
        let step_y = if y0 < y1 { 1 } else { -1 };
        let radius = ((width * self.dpr / 2.0).max(0.5)).round() as i32;
        let mut x = x0;
        let mut y = y0;
        let mut error = dx - dy;
        loop {
            for oy in -radius..=radius {
                for ox in -radius..=radius {
                    if ox * ox + oy * oy <= radius * radius {
                        self.blit(x + ox, y + oy, color);
                    }
                }
            }
            if x == x1 && y == y1 {
                break;
            }
            let doubled = error * 2;
            if doubled > -dy {
                error -= dy;
                x += step_x;
            }
            if doubled < dx {
                error += dx;
                y += step_y;
            }
        }
    }

    fn blit(&mut self, x: i32, y: i32, color: Color) {
        let (width, height) = self.physical;
        if x < 0 || y < 0 || x >= width as i32 || y >= height as i32 {
            return;
        }
        self.blend(x as u32, y as u32, color);
    }

    fn blend(&mut self, x: u32, y: u32, color: Color) {
        let width = self.physical.0;
        let index = ((y * width + x) * 4) as usize;
        let dst = &mut self.pixels[index..index + 4];
        let src_alpha = color.a as u32;
        if src_alpha == 0 {
            return;
        }
        if src_alpha == 255 {
            dst.copy_from_slice(&[color.r, color.g, color.b, 255]);
            return;
        }
        let dst_alpha = dst[3] as u32;
        let inverse = 255 - src_alpha;
        let out_alpha = src_alpha + dst_alpha * inverse / 255;
        if out_alpha == 0 {
            dst.copy_from_slice(&[0, 0, 0, 0]);
            return;
        }
        let src = [color.r, color.g, color.b];
        for (channel, value) in src.iter().enumerate() {
            let src = u32::from(*value);
            let dst_value = u32::from(dst[channel]);
            let blended = (src * src_alpha + dst_value * dst_alpha * inverse / 255) / out_alpha;
            dst[channel] = blended.min(255) as u8;
        }
        dst[3] = out_alpha as u8;
    }
}

impl RenderBackend for HeadlessBackend {
    fn kind(&self) -> BackendKind {
        BackendKind::Headless
    }

    fn resize(&mut self, physical: (u32, u32), dpr: f32) {
        self.physical = physical;
        self.dpr = if dpr.is_finite() && dpr > 0.0 {
            dpr
        } else {
            1.0
        };
        let (width, height) = physical;
        self.pixels = vec![0; width as usize * height as usize * 4];
        self.clear_surface();
    }

    fn submit(&mut self, list: &PaintList) -> Result<(), RenderError> {
        if self.physical.0 == 0 || self.physical.1 == 0 {
            return Err(RenderError::EmptySurface);
        }
        self.stats.record(list);
        self.clear_surface();
        for cmd in list.iter() {
            match cmd {
                PaintCmd::Rect { rect, color, .. } => self.fill_rect(*rect, *color),
                PaintCmd::Line {
                    from,
                    to,
                    width,
                    color,
                } => self.draw_line(*from, *to, *width, *color),
                // Text needs a glyph atlas owned by `daw-text`; it is counted
                // by `FrameStats` but intentionally not rasterized here.
                PaintCmd::Text { .. } => {}
            }
        }
        self.last_frame = list.clone();
        Ok(())
    }

    fn read_pixels(&self, rect: Rect) -> Option<Vec<u8>> {
        let (width, height) = self.physical;
        if width == 0 || height == 0 {
            return None;
        }
        let x0 = (rect.x.floor().max(0.0) as u32).min(width);
        let y0 = (rect.y.floor().max(0.0) as u32).min(height);
        let x1 = (rect.max_x().ceil().max(0.0) as u32).min(width);
        let y1 = (rect.max_y().ceil().max(0.0) as u32).min(height);
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        let row_bytes = (x1 - x0) as usize * 4;
        let mut out = Vec::with_capacity(row_bytes * (y1 - y0) as usize);
        for y in y0..y1 {
            let start = ((y * width + x0) * 4) as usize;
            out.extend_from_slice(&self.pixels[start..start + row_bytes]);
        }
        Some(out)
    }

    fn stats(&self) -> FrameStats {
        self.stats
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(commands: impl IntoIterator<Item = PaintCmd>) -> PaintList {
        commands.into_iter().collect()
    }

    #[test]
    fn submit_counts_each_command_kind() {
        let mut backend = HeadlessBackend::with_size(32, 32);
        let list = frame([
            PaintCmd::rect(Rect::new(0.0, 0.0, 8.0, 8.0), Color::BLACK),
            PaintCmd::line(Point::ZERO, Point::new(8.0, 8.0), 1.0, Color::WHITE),
            PaintCmd::text(Point::ZERO, "DAWOL", 12.0, Color::WHITE),
            PaintCmd::rect(Rect::new(4.0, 4.0, 8.0, 8.0), Color::WHITE),
        ]);

        backend.submit(&list).expect("frame is accepted");
        let stats = backend.stats();
        assert_eq!(stats.frames, 1);
        assert_eq!(stats.commands, 4);
        assert_eq!(stats.rects, 2);
        assert_eq!(stats.lines, 1);
        assert_eq!(stats.texts, 1);
        assert_eq!(stats.last_frame_commands, 4);
        assert_eq!(stats.average_commands(), 4.0);
        assert_eq!(backend.last_frame(), &list);
    }

    #[test]
    fn stats_accumulate_across_frames() {
        let mut backend = HeadlessBackend::with_size(16, 16);
        backend
            .submit(&frame([PaintCmd::rect(Rect::ZERO, Color::BLACK)]))
            .unwrap();
        backend
            .submit(&frame([
                PaintCmd::rect(Rect::ZERO, Color::BLACK),
                PaintCmd::text(Point::ZERO, "a", 10.0, Color::WHITE),
            ]))
            .unwrap();

        let stats = backend.stats();
        assert_eq!(stats.frames, 2);
        assert_eq!(stats.commands, 3);
        assert_eq!(stats.rects, 2);
        assert_eq!(stats.texts, 1);
        assert_eq!(stats.last_frame_commands, 2);
        assert_eq!(stats.average_commands(), 1.5);
    }

    #[test]
    fn rects_are_rasterized_into_the_readback_buffer() {
        let mut backend = HeadlessBackend::with_size(4, 4);
        backend
            .submit(&frame([PaintCmd::rect(
                Rect::new(0.0, 0.0, 4.0, 4.0),
                Color::rgb(255, 0, 0),
            )]))
            .unwrap();

        let pixels = backend.read_pixels(Rect::new(0.0, 0.0, 4.0, 4.0)).unwrap();
        assert_eq!(pixels.len(), 4 * 4 * 4);
        assert_eq!(&pixels[0..4], &[255, 0, 0, 255]);
        assert_eq!(&pixels[60..64], &[255, 0, 0, 255]);
    }

    #[test]
    fn read_pixels_clips_and_rejects_empty_regions() {
        let mut backend = HeadlessBackend::with_size(8, 8);
        backend
            .submit(&frame([PaintCmd::rect(Rect::ZERO, Color::rgb(0, 255, 0))]))
            .unwrap();

        let clipped = backend
            .read_pixels(Rect::new(-4.0, -4.0, 8.0, 8.0))
            .unwrap();
        assert_eq!(clipped.len(), 4 * 4 * 4);
        assert!(backend
            .read_pixels(Rect::new(20.0, 20.0, 4.0, 4.0))
            .is_none());
        assert!(backend.read_pixels(Rect::new(2.0, 2.0, 0.0, 0.0)).is_none());
    }

    #[test]
    fn zero_sized_surface_rejects_submit() {
        let mut backend = HeadlessBackend::new();
        let err = backend.submit(&PaintList::new()).unwrap_err();
        assert_eq!(err, RenderError::EmptySurface);
        assert_eq!(backend.stats().frames, 0);
        assert!(backend.read_pixels(Rect::ZERO).is_none());
    }

    #[test]
    fn dpr_scales_logical_rectangles() {
        let mut backend = HeadlessBackend::new();
        backend.resize((8, 8), 2.0);
        backend
            .submit(&frame([PaintCmd::rect(
                Rect::new(0.0, 0.0, 2.0, 2.0),
                Color::rgb(0, 0, 255),
            )]))
            .unwrap();

        let pixels = backend.read_pixels(Rect::new(3.0, 3.0, 1.0, 1.0)).unwrap();
        assert_eq!(&pixels[0..4], &[0, 0, 255, 255]);
        let outside = backend.read_pixels(Rect::new(4.0, 4.0, 1.0, 1.0)).unwrap();
        assert_eq!(&outside[0..4], &[0, 0, 0, 0]);
    }

    #[test]
    fn resize_records_physical_size_and_clamps_dpr() {
        let mut backend = HeadlessBackend::new();
        backend.resize((10, 20), f32::NAN);
        assert_eq!(backend.physical_size(), (10, 20));
        assert_eq!(backend.dpr(), 1.0);
        backend.resize((10, 20), 0.0);
        assert_eq!(backend.dpr(), 1.0);
        assert_eq!(backend.kind(), BackendKind::Headless);
    }
}
