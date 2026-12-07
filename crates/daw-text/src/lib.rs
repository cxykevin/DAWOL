// SPDX-License-Identifier: AGPL-3.0-or-later

//! Text measurement and layout independent of any shaping backend.
//!
//! The browser build injects a real font stack (see `docs/design/01-ui.md`),
//! but the UI still needs a deterministic width estimate before glyphs are
//! rasterized: hit testing, caret placement, truncation and layout all run
//! against [`TextRun`] values.  [`TextSystem::measure`] is that estimate.
//!
//! ```
//! use daw_text::TextSystem;
//!
//! let text = TextSystem::new();
//! assert!(text.measure("Hello", 16.0) > 0.0);
//! assert_eq!(text.measure("", 16.0), 0.0);
//! ```

#![forbid(unsafe_code)]

/// Default line height as a multiple of the font size.
pub const LINE_HEIGHT_RATIO: f32 = 1.2;

/// A laid out single line of text.
#[derive(Debug, Clone, PartialEq)]
pub struct TextRun {
    /// Source text, including any trailing spaces.
    pub text: String,
    /// Font size in logical pixels.
    pub size: f32,
    /// Total advance width in logical pixels.
    pub width: f32,
    /// Baseline-to-baseline distance in logical pixels.
    pub line_height: f32,
}

impl TextRun {
    /// Builds a run from an already measured width.
    #[must_use]
    pub fn new(text: impl Into<String>, size: f32, width: f32, line_height: f32) -> Self {
        Self {
            text: text.into(),
            size,
            width,
            line_height,
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Number of Unicode scalar values in the run.
    #[must_use]
    pub fn char_count(&self) -> usize {
        self.text.chars().count()
    }
}

/// Deterministic text measurer.
///
/// The struct intentionally holds no font data: [`TextSystem::measure`] uses a
/// small advance table that is stable across platforms, which keeps golden
/// layout tests reproducible.  A shaping backend can replace the numbers
/// without changing this API.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TextSystem {
    /// Extra space inserted between characters, in logical pixels.
    pub letter_spacing: f32,
}

impl TextSystem {
    /// Creates a measurer without extra letter spacing.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a measurer with the given letter spacing.
    #[must_use]
    pub fn with_letter_spacing(letter_spacing: f32) -> Self {
        Self {
            letter_spacing: if letter_spacing.is_finite() {
                letter_spacing
            } else {
                0.0
            },
        }
    }

    /// Estimated advance width of `text` at `size` logical pixels.
    ///
    /// Empty text and non-positive/non-finite sizes measure as `0.0`; any
    /// other input returns a finite, non-negative width.  Newlines contribute
    /// nothing because a run is a single line.
    #[must_use]
    pub fn measure(&self, text: &str, size: f32) -> f32 {
        let size = sanitize_size(size);
        if text.is_empty() || size == 0.0 {
            return 0.0;
        }
        let mut width = 0.0f32;
        for ch in text.chars() {
            width += advance_ratio(ch) * size;
        }
        let spacing = self.letter_spacing.max(0.0) * text.chars().count().saturating_sub(1) as f32;
        (width + spacing).max(0.0)
    }

    /// Line height for a font size.
    #[must_use]
    pub fn line_height(&self, size: f32) -> f32 {
        sanitize_size(size) * LINE_HEIGHT_RATIO
    }

    /// Measures `text` and packages the result as a [`TextRun`].
    #[must_use]
    pub fn layout(&self, text: &str, size: f32) -> TextRun {
        let size = sanitize_size(size);
        TextRun::new(text, size, self.measure(text, size), self.line_height(size))
    }

    /// Width of the widest run in `lines`.
    #[must_use]
    pub fn max_width<'a>(&self, lines: impl IntoIterator<Item = &'a str>, size: f32) -> f32 {
        lines
            .into_iter()
            .map(|line| self.measure(line, size))
            .fold(0.0, f32::max)
    }
}

fn sanitize_size(size: f32) -> f32 {
    if size.is_finite() && size > 0.0 {
        size
    } else {
        0.0
    }
}

fn advance_ratio(ch: char) -> f32 {
    match ch {
        '\n' | '\r' => 0.0,
        '\t' => 1.2,
        ' ' => 0.3,
        'i' | 'l' | 'I' | 'j' | '|' | '.' | ',' | ':' | ';' | '\'' | '!' => 0.28,
        'f' | 't' | 'r' | '[' | ']' | '(' | ')' | '-' | '/' | '"' => 0.36,
        'm' | 'M' | 'w' | 'W' | '@' | '%' => 0.88,
        '0'..='9' => 0.6,
        'A'..='Z' => 0.66,
        'a'..='z' => 0.54,
        other if is_wide(other) => 1.0,
        _ => 0.58,
    }
}

fn is_wide(ch: char) -> bool {
    let cp = ch as u32;
    matches!(
        cp,
        0x1100..=0x115F
            | 0x2E80..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE19
            | 0xFE30..=0xFE6F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1F300..=0x1FAFF
            | 0x20000..=0x3FFFD
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measure_returns_non_zero_width_for_text() {
        let text = TextSystem::new();
        assert!(text.measure("Hello", 16.0) > 0.0);
        assert!(text.measure("a", 1.0) > 0.0);
        assert_eq!(text.measure("", 16.0), 0.0);
    }

    #[test]
    fn empty_and_invalid_sizes_measure_zero() {
        let text = TextSystem::new();
        assert_eq!(text.measure("abc", 0.0), 0.0);
        assert_eq!(text.measure("abc", -4.0), 0.0);
        assert_eq!(text.measure("abc", f32::NAN), 0.0);
    }

    #[test]
    fn wide_glyphs_are_wider_than_narrow_ones() {
        let text = TextSystem::new();
        let latin = text.measure("iiii", 16.0);
        let cjk = text.measure("中文", 16.0);
        assert!(cjk > latin);
        assert!(text.measure("W", 16.0) > text.measure("i", 16.0));
    }

    #[test]
    fn layout_matches_measure_and_reports_line_height() {
        let text = TextSystem::new();
        let run = text.layout("DAWOL", 12.0);
        assert_eq!(run.text, "DAWOL");
        assert_eq!(run.size, 12.0);
        assert_eq!(run.width, text.measure("DAWOL", 12.0));
        assert!((run.line_height - 12.0 * LINE_HEIGHT_RATIO).abs() < f32::EPSILON);
        assert_eq!(run.char_count(), 5);
        assert!(!run.is_empty());
    }

    #[test]
    fn letter_spacing_adds_between_characters() {
        let plain = TextSystem::new();
        let spaced = TextSystem::with_letter_spacing(2.0);
        assert_eq!(
            spaced.measure("abc", 10.0),
            plain.measure("abc", 10.0) + 4.0
        );
        assert_eq!(spaced.measure("a", 10.0), plain.measure("a", 10.0));
    }

    #[test]
    fn max_width_uses_widest_line() {
        let text = TextSystem::new();
        let width = text.max_width(["a", "longer", "mid"], 10.0);
        assert_eq!(width, text.measure("longer", 10.0));
    }
}
