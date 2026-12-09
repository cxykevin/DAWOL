// SPDX-License-Identifier: AGPL-3.0-or-later

//! Geometry, colors and the per-frame paint command list.
//!
//! The UI keeps a retained node tree, but every frame is described by a flat
//! [`PaintList`]. Render backends (`daw-render`) only ever consume that list;
//! they never read the widget tree directly.

use std::fmt;

/// A point in logical (device independent) pixels.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub const ZERO: Self = Self { x: 0.0, y: 0.0 };

    #[must_use]
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

impl From<(f32, f32)> for Point {
    fn from((x, y): (f32, f32)) -> Self {
        Self::new(x, y)
    }
}

/// An axis aligned rectangle in logical pixels.
///
/// The rectangle is *half open*: the left/top edges are inside the rectangle,
/// the right/bottom edges are not. `Rect::new(0.0, 0.0, 10.0, 10.0)` therefore
/// contains `(9.99, 9.99)` but not `(10.0, 10.0)`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const ZERO: Self = Self {
        x: 0.0,
        y: 0.0,
        w: 0.0,
        h: 0.0,
    };

    #[must_use]
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    /// Builds a rectangle from two opposite corners, in any order.
    #[must_use]
    pub fn from_corners(a: Point, b: Point) -> Self {
        let x = a.x.min(b.x);
        let y = a.y.min(b.y);
        Self {
            x,
            y,
            w: (a.x - b.x).abs(),
            h: (a.y - b.y).abs(),
        }
    }

    #[must_use]
    pub const fn min_x(self) -> f32 {
        self.x
    }

    #[must_use]
    pub const fn min_y(self) -> f32 {
        self.y
    }

    #[must_use]
    pub const fn max_x(self) -> f32 {
        self.x + self.w
    }

    #[must_use]
    pub const fn max_y(self) -> f32 {
        self.y + self.h
    }

    /// Width times height. May be negative if the rectangle was built manually.
    #[must_use]
    pub const fn area(self) -> f32 {
        self.w * self.h
    }

    /// A rectangle with non-positive extent covers nothing.
    #[must_use]
    pub fn is_empty(self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }

    /// Half open containment test.
    #[must_use]
    pub fn contains(self, p: Point) -> bool {
        p.x >= self.x && p.x < self.max_x() && p.y >= self.y && p.y < self.max_y()
    }

    /// True when the two rectangles share a non-empty area.
    #[must_use]
    pub fn intersects(self, other: Self) -> bool {
        !self.is_empty()
            && !other.is_empty()
            && self.x < other.max_x()
            && other.x < self.max_x()
            && self.y < other.max_y()
            && other.y < self.max_y()
    }

    /// Intersection, or the empty rectangle at the origin when disjoint.
    #[must_use]
    pub fn intersection(self, other: Self) -> Self {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let max_x = self.max_x().min(other.max_x());
        let max_y = self.max_y().min(other.max_y());
        if max_x <= x || max_y <= y {
            Self::ZERO
        } else {
            Self::new(x, y, max_x - x, max_y - y)
        }
    }

    /// Smallest rectangle covering both inputs.
    #[must_use]
    pub fn union(self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        Self::new(
            x,
            y,
            self.max_x().max(other.max_x()) - x,
            self.max_y().max(other.max_y()) - y,
        )
    }

    /// Center point of the rectangle.
    #[must_use]
    pub fn center(self) -> Point {
        Point::new(self.x + self.w * 0.5, self.y + self.h * 0.5)
    }

    /// Shrinks (positive delta) or grows (negative delta) every edge by `d`.
    #[must_use]
    pub fn inset(self, d: f32) -> Self {
        Self::new(self.x + d, self.y + d, self.w - 2.0 * d, self.h - 2.0 * d)
    }

    /// Translates the rectangle by `offset`.
    #[must_use]
    pub fn translate(self, offset: Point) -> Self {
        Self::new(self.x + offset.x, self.y + offset.y, self.w, self.h)
    }
}

/// Straight 8 bit sRGB color with straight alpha.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const TRANSPARENT: Self = Self::rgba(0, 0, 0, 0);
    pub const BLACK: Self = Self::rgb(0, 0, 0);
    pub const WHITE: Self = Self::rgb(255, 255, 255);

    #[must_use]
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self::rgba(r, g, b, 255)
    }

    #[must_use]
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// `0xRRGGBBAA`, the packed form used by GPU instance buffers.
    #[must_use]
    pub const fn to_rgba8(self) -> u32 {
        (self.r as u32) << 24 | (self.g as u32) << 16 | (self.b as u32) << 8 | self.a as u32
    }

    #[must_use]
    pub const fn from_rgba8(packed: u32) -> Self {
        Self {
            r: (packed >> 24) as u8,
            g: (packed >> 16) as u8,
            b: (packed >> 8) as u8,
            a: packed as u8,
        }
    }

    #[must_use]
    pub const fn to_array(self) -> [u8; 4] {
        [self.r, self.g, self.b, self.a]
    }
}

impl From<[u8; 4]> for Color {
    fn from([r, g, b, a]: [u8; 4]) -> Self {
        Self::rgba(r, g, b, a)
    }
}

impl From<Color> for [u8; 4] {
    fn from(c: Color) -> Self {
        c.to_array()
    }
}

/// One primitive of a frame.
///
/// Text is a string today; a glyph atlas id will replace `text` once
/// `daw-text` lands its shaping pipeline.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum PaintCmd {
    Rect {
        rect: Rect,
        color: Color,
        radius: f32,
    },
    Line {
        from: Point,
        to: Point,
        width: f32,
        color: Color,
    },
    Text {
        pos: Point,
        text: String,
        size: f32,
        color: Color,
    },
}

impl PaintCmd {
    #[must_use]
    pub fn rect(rect: Rect, color: Color) -> Self {
        Self::Rect {
            rect,
            color,
            radius: 0.0,
        }
    }

    #[must_use]
    pub fn rounded_rect(rect: Rect, color: Color, radius: f32) -> Self {
        Self::Rect {
            rect,
            color,
            radius,
        }
    }

    #[must_use]
    pub fn line(from: Point, to: Point, width: f32, color: Color) -> Self {
        Self::Line {
            from,
            to,
            width,
            color,
        }
    }

    #[must_use]
    pub fn text(pos: Point, text: impl Into<String>, size: f32, color: Color) -> Self {
        Self::Text {
            pos,
            text: text.into(),
            size,
            color,
        }
    }
}

/// Ordered list of primitives for a single frame; later commands paint on top.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PaintList {
    cmds: Vec<PaintCmd>,
}

impl PaintList {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            cmds: Vec::with_capacity(capacity),
        }
    }

    /// Appends a primitive.
    pub fn push(&mut self, cmd: PaintCmd) -> &mut Self {
        self.cmds.push(cmd);
        self
    }

    pub fn clear(&mut self) {
        self.cmds.clear();
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.cmds.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.cmds.is_empty()
    }

    #[must_use]
    pub fn capacity(&self) -> usize {
        self.cmds.capacity()
    }

    /// Reserves room for `additional` more primitives, keeping the contents.
    pub fn reserve(&mut self, additional: usize) {
        self.cmds.reserve(additional);
    }

    #[must_use]
    pub fn get(&self, index: usize) -> Option<&PaintCmd> {
        self.cmds.get(index)
    }

    #[must_use]
    pub fn as_slice(&self) -> &[PaintCmd] {
        &self.cmds
    }

    pub fn iter(&self) -> std::slice::Iter<'_, PaintCmd> {
        self.cmds.iter()
    }
}

impl Extend<PaintCmd> for PaintList {
    fn extend<I: IntoIterator<Item = PaintCmd>>(&mut self, iter: I) {
        self.cmds.extend(iter);
    }
}

impl FromIterator<PaintCmd> for PaintList {
    fn from_iter<I: IntoIterator<Item = PaintCmd>>(iter: I) -> Self {
        Self {
            cmds: iter.into_iter().collect(),
        }
    }
}

impl<'a> IntoIterator for &'a PaintList {
    type Item = &'a PaintCmd;
    type IntoIter = std::slice::Iter<'a, PaintCmd>;

    fn into_iter(self) -> Self::IntoIter {
        self.cmds.iter()
    }
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "#{:02x}{:02x}{:02x}{:02x}",
            self.r, self.g, self.b, self.a
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_hit_testing_is_half_open() {
        let r = Rect::new(10.0, 20.0, 30.0, 40.0);
        assert!(r.contains(Point::new(10.0, 20.0)));
        assert!(r.contains(Point::new(39.9, 59.9)));
        assert!(!r.contains(Point::new(40.0, 30.0)));
        assert!(!r.contains(Point::new(30.0, 60.0)));
        assert!(!r.contains(Point::new(9.99, 30.0)));
    }

    #[test]
    fn rect_intersection_and_union() {
        let a = Rect::new(0.0, 0.0, 10.0, 10.0);
        let b = Rect::new(5.0, 5.0, 10.0, 10.0);
        assert!(a.intersects(b));
        assert_eq!(a.intersection(b), Rect::new(5.0, 5.0, 5.0, 5.0));
        assert_eq!(a.union(b), Rect::new(0.0, 0.0, 15.0, 15.0));
        assert!(!a.intersects(Rect::new(20.0, 0.0, 1.0, 1.0)));
        assert!(a.intersection(Rect::new(20.0, 0.0, 1.0, 1.0)).is_empty());
    }

    #[test]
    fn paint_list_preserves_insertion_order() {
        let mut list = PaintList::new();
        assert!(list.is_empty());
        list.push(PaintCmd::rect(Rect::ZERO, Color::BLACK));
        list.push(PaintCmd::line(
            Point::ZERO,
            Point::new(1.0, 1.0),
            1.0,
            Color::WHITE,
        ));
        list.push(PaintCmd::text(Point::ZERO, "hi", 12.0, Color::WHITE));

        assert_eq!(list.len(), 3);
        assert!(matches!(list.as_slice()[0], PaintCmd::Rect { .. }));
        assert!(matches!(list.as_slice()[1], PaintCmd::Line { .. }));
        assert!(matches!(list.as_slice()[2], PaintCmd::Text { .. }));
        let texts: Vec<_> = list
            .iter()
            .filter_map(|c| match c {
                PaintCmd::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, ["hi"]);
    }

    #[test]
    fn color_packing_round_trips() {
        let c = Color::rgba(0x12, 0x34, 0x56, 0x78);
        assert_eq!(c.to_rgba8(), 0x1234_5678);
        assert_eq!(Color::from_rgba8(0x1234_5678), c);
        assert_eq!(c.to_array(), [0x12, 0x34, 0x56, 0x78]);
        assert_eq!(Color::TRANSPARENT.a, 0);
    }
}
