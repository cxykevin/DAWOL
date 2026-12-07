// SPDX-License-Identifier: AGPL-3.0-or-later

//! Affine tick to pixel mapping for the piano roll.

/// Zoom used when no explicit scale is configured.
pub const DEFAULT_PX_PER_TICK: f64 = 0.25;
/// Smallest supported zoom.
pub const MIN_PX_PER_TICK: f64 = 0.01;
/// Largest supported zoom.
pub const MAX_PX_PER_TICK: f64 = 64.0;

/// Maps ticks to logical pixels and back.
///
/// `x_origin` is the pixel coordinate of `tick_origin`; one tick advances
/// `px_per_tick` pixels.  Both directions are exact inverses for finite,
/// non-degenerate scales.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    /// Tick at `x_origin`.
    pub tick_origin: f64,
    /// Pixel coordinate of `tick_origin`.
    pub x_origin: f64,
    /// Horizontal zoom, clamped to `[MIN_PX_PER_TICK, MAX_PX_PER_TICK]`.
    pub px_per_tick: f64,
}

impl Default for Viewport {
    fn default() -> Self {
        Self::new(DEFAULT_PX_PER_TICK)
    }
}

impl Viewport {
    /// Creates a viewport anchored at tick 0 / x 0.
    #[must_use]
    pub fn new(px_per_tick: f64) -> Self {
        Self {
            tick_origin: 0.0,
            x_origin: 0.0,
            px_per_tick: clamp_scale(px_per_tick),
        }
    }

    /// Creates a viewport with an explicit tick and pixel origin.
    #[must_use]
    pub fn with_origin(px_per_tick: f64, tick_origin: f64, x_origin: f64) -> Self {
        Self {
            tick_origin: sanitize_coordinate(tick_origin),
            x_origin: sanitize_coordinate(x_origin),
            px_per_tick: clamp_scale(px_per_tick),
        }
    }

    /// Updates the zoom, clamping it into the supported range.
    pub fn set_px_per_tick(&mut self, px_per_tick: f64) {
        self.px_per_tick = clamp_scale(px_per_tick);
    }

    /// Pixel position of an integer tick.
    #[must_use]
    pub fn tick_to_x(&self, tick: u64) -> f64 {
        self.tick_to_x_f64(tick as f64)
    }

    /// Pixel position of a fractional tick.
    #[must_use]
    pub fn tick_to_x_f64(&self, tick: f64) -> f64 {
        self.x_origin + (sanitize_coordinate(tick) - self.tick_origin) * self.px_per_tick
    }

    /// Fractional tick at a pixel coordinate.
    #[must_use]
    pub fn x_to_tick(&self, x: f64) -> f64 {
        self.tick_origin + (sanitize_coordinate(x) - self.x_origin) / self.px_per_tick
    }

    /// Nearest non-negative tick at a pixel coordinate.
    #[must_use]
    pub fn x_to_tick_u64(&self, x: f64) -> u64 {
        self.x_to_tick(x).round().max(0.0) as u64
    }

    /// Tick range covered by the pixel interval `[x0, x1)`.
    #[must_use]
    pub fn visible_tick_range(&self, x0: f64, x1: f64) -> (f64, f64) {
        (self.x_to_tick(x0), self.x_to_tick(x1))
    }

    /// Changes the zoom while keeping the tick under `anchor_x` in place.
    pub fn zoom_around(&mut self, anchor_x: f64, px_per_tick: f64) {
        let anchor_tick = self.x_to_tick(anchor_x);
        self.px_per_tick = clamp_scale(px_per_tick);
        self.tick_origin = anchor_tick - (anchor_x - self.x_origin) / self.px_per_tick;
    }
}

fn clamp_scale(px_per_tick: f64) -> f64 {
    if px_per_tick.is_finite() {
        px_per_tick.clamp(MIN_PX_PER_TICK, MAX_PX_PER_TICK)
    } else {
        DEFAULT_PX_PER_TICK
    }
}

fn sanitize_coordinate(value: f64) -> f64 {
    if value.is_finite() {
        value
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tick_and_x_are_inverse() {
        let viewport = Viewport::with_origin(2.5, 480.0, 40.0);
        assert_eq!(viewport.tick_to_x(480), 40.0);
        assert_eq!(viewport.tick_to_x(680), 540.0);
        assert_eq!(viewport.x_to_tick(540.0), 680.0);
        assert_eq!(viewport.x_to_tick_u64(540.0), 680);
        for tick in [0u64, 1, 960, 123_456, 9_600_000] {
            let x = viewport.tick_to_x(tick);
            assert!((viewport.x_to_tick(x) - tick as f64).abs() < 1e-6);
        }
    }

    #[test]
    fn zoom_is_clamped() {
        assert_eq!(Viewport::new(0.0).px_per_tick, MIN_PX_PER_TICK);
        assert_eq!(Viewport::new(-1.0).px_per_tick, MIN_PX_PER_TICK);
        assert_eq!(Viewport::new(1_000.0).px_per_tick, MAX_PX_PER_TICK);
        assert_eq!(Viewport::new(f64::NAN).px_per_tick, DEFAULT_PX_PER_TICK);
    }

    #[test]
    fn zoom_around_keeps_anchor_tick_stable() {
        let mut viewport = Viewport::with_origin(1.0, 0.0, 0.0);
        let anchor_x = 120.0;
        let anchor_tick = viewport.x_to_tick(anchor_x);
        viewport.zoom_around(anchor_x, 4.0);
        assert!((viewport.x_to_tick(anchor_x) - anchor_tick).abs() < 1e-9);
        assert_eq!(viewport.px_per_tick, 4.0);
        assert_eq!(viewport.tick_to_x(120), 120.0);
    }

    #[test]
    fn visible_tick_range_follows_origin() {
        let viewport = Viewport::with_origin(0.5, 960.0, 100.0);
        let (lo, hi) = viewport.visible_tick_range(100.0, 500.0);
        assert_eq!(lo, 960.0);
        assert_eq!(hi, 1760.0);
    }
}
