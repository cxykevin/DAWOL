// SPDX-License-Identifier: AGPL-3.0-or-later

//! Remote presence records.
//!
//! Presence is ephemeral: it is broadcast at 20–30 Hz, never persisted, and
//! expires after a short TTL.  The UI only needs the last known cursor,
//! selection and color.

use daw_model::Note;

/// Default presence TTL, matching the collaboration design.
pub const DEFAULT_TTL_MS: u32 = 15_000;
/// Default pitch used when a peer has no cursor yet (middle C).
pub const DEFAULT_PITCH: u8 = 60;

/// A peer color without an alpha channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PeerColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Default for PeerColor {
    fn default() -> Self {
        Self::rgb(0xE0, 0x7A, 0x5F)
    }
}

impl PeerColor {
    /// Palette used to assign stable colors to incoming peers.
    pub const PALETTE: [Self; 6] = [
        Self::rgb(0xE0, 0x7A, 0x5F),
        Self::rgb(0x3D, 0x40, 0x5B),
        Self::rgb(0x81, 0xB2, 0x9A),
        Self::rgb(0xF2, 0xCC, 0x8F),
        Self::rgb(0x5B, 0x8D, 0xEF),
        Self::rgb(0xC7, 0x7D, 0xFF),
    ];

    #[must_use]
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Parses `#RRGGBB` or `RRGGBB`.
    #[must_use]
    pub fn from_hex(hex: &str) -> Option<Self> {
        let hex = hex.strip_prefix('#').unwrap_or(hex);
        if hex.len() != 6 || !hex.is_ascii() {
            return None;
        }
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        Some(Self { r, g, b })
    }

    /// Formats the color as `#rrggbb`.
    #[must_use]
    pub fn to_hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }

    /// Opaque RGBA8 form expected by the paint list.
    #[must_use]
    pub const fn to_rgba8(self) -> [u8; 4] {
        [self.r, self.g, self.b, 255]
    }

    /// Picks a palette entry, wrapping around.
    #[must_use]
    pub fn for_peer(index: usize) -> Self {
        Self::PALETTE[index % Self::PALETTE.len()]
    }
}

/// Remote selection by model id.
///
/// Note and clip ids are owned by `daw-model`; this crate only mirrors them so
/// the paint layer can outline the selection without borrowing the document.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Selection {
    pub note_ids: Vec<String>,
    pub clip_ids: Vec<String>,
}

impl Selection {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Builds a note selection from model notes.
    #[must_use]
    pub fn from_notes(notes: &[Note]) -> Self {
        Self {
            note_ids: notes.iter().map(|note| note.id.clone()).collect(),
            clip_ids: Vec::new(),
        }
    }

    /// Adds a clip id.
    pub fn push_clip(&mut self, clip_id: impl Into<String>) {
        self.clip_ids.push(clip_id.into());
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.note_ids.is_empty() && self.clip_ids.is_empty()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.note_ids.len() + self.clip_ids.len()
    }

    #[must_use]
    pub fn contains_note(&self, note_id: &str) -> bool {
        self.note_ids.iter().any(|id| id == note_id)
    }
}

/// One remote peer's ephemeral state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerPresence {
    pub client_id: String,
    pub name: String,
    pub color: PeerColor,
    /// Cursor position on the timeline, in ticks.
    pub cursor_tick: u64,
    /// Cursor pitch, clamped to `0..=127`.
    pub pitch: u8,
    pub selection: Selection,
    /// Time to live in milliseconds.
    pub ttl_ms: u32,
}

impl PeerPresence {
    /// Creates a presence with the default TTL and no cursor.
    #[must_use]
    pub fn new(client_id: impl Into<String>, name: impl Into<String>, color: PeerColor) -> Self {
        Self {
            client_id: client_id.into(),
            name: name.into(),
            color,
            cursor_tick: 0,
            pitch: DEFAULT_PITCH,
            selection: Selection::new(),
            ttl_ms: DEFAULT_TTL_MS,
        }
    }

    /// Sets the cursor tick and pitch.
    #[must_use]
    pub fn with_cursor(mut self, tick: u64, pitch: u8) -> Self {
        self.cursor_tick = tick;
        self.pitch = pitch.min(127);
        self
    }

    /// Sets the remote selection.
    #[must_use]
    pub fn with_selection(mut self, selection: Selection) -> Self {
        self.selection = selection;
        self
    }

    /// Sets the TTL in milliseconds.
    #[must_use]
    pub fn with_ttl(mut self, ttl_ms: u32) -> Self {
        self.ttl_ms = ttl_ms;
        self
    }

    /// Whether the presence has expired.
    ///
    /// `updated_at_ms` is when the last update for this peer was received;
    /// expiry is reached once the elapsed time is greater than or equal to
    /// `ttl_ms`.  A zero TTL therefore expires immediately.
    #[must_use]
    pub fn is_expired(&self, updated_at_ms: u64, now_ms: u64) -> bool {
        now_ms.saturating_sub(updated_at_ms) >= u64::from(self.ttl_ms)
    }

    /// Milliseconds left before expiry, or `0` when already expired.
    #[must_use]
    pub fn remaining_ms(&self, updated_at_ms: u64, now_ms: u64) -> u32 {
        let elapsed = now_ms.saturating_sub(updated_at_ms);
        let ttl = u64::from(self.ttl_ms);
        ttl.saturating_sub(elapsed)
            .min(ttl)
            .min(u64::from(u32::MAX)) as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(id: &str, pitch: u8, tick: u64) -> Note {
        Note {
            id: id.to_string(),
            pitch,
            tick,
            dur: 480,
            velocity: 100,
            lyric: String::new(),
            phoneme: String::new(),
            technique: String::new(),
        }
    }

    #[test]
    fn presence_expires_after_ttl() {
        let peer = PeerPresence::new("c1", "CXY", PeerColor::default()).with_ttl(1_000);
        assert!(!peer.is_expired(1_000, 1_999));
        assert!(peer.is_expired(1_000, 2_000));
        assert_eq!(peer.remaining_ms(1_000, 1_250), 750);
        assert_eq!(peer.remaining_ms(1_000, 3_000), 0);
    }

    #[test]
    fn zero_ttl_is_immediately_expired() {
        let peer = PeerPresence::new("c1", "CXY", PeerColor::default()).with_ttl(0);
        assert!(peer.is_expired(500, 500));
    }

    #[test]
    fn cursor_pitch_is_clamped() {
        let peer = PeerPresence::new("c1", "CXY", PeerColor::default()).with_cursor(960, 255);
        assert_eq!(peer.cursor_tick, 960);
        assert_eq!(peer.pitch, 127);
        assert_eq!(
            PeerPresence::new("c", "n", PeerColor::default()).pitch,
            DEFAULT_PITCH
        );
    }

    #[test]
    fn selection_is_built_from_notes() {
        let notes = [note("n1", 60, 0), note("n2", 62, 480)];
        let selection = Selection::from_notes(&notes);
        assert_eq!(selection.note_ids, vec!["n1".to_string(), "n2".to_string()]);
        assert_eq!(selection.len(), 2);
        assert!(selection.contains_note("n2"));
        assert!(!selection.contains_note("n3"));

        let mut selection = selection;
        selection.push_clip("clip-1");
        assert_eq!(selection.len(), 3);
        assert!(!selection.is_empty());
    }

    #[test]
    fn peer_colors_round_trip_hex() {
        let color = PeerColor::from_hex("#e07a5f").unwrap();
        assert_eq!(color, PeerColor::rgb(0xE0, 0x7A, 0x5F));
        assert_eq!(color.to_hex(), "#e07a5f");
        assert_eq!(color.to_rgba8(), [0xE0, 0x7A, 0x5F, 255]);
        assert_eq!(
            PeerColor::from_hex("3d405b").unwrap(),
            PeerColor::rgb(0x3D, 0x40, 0x5B)
        );
        assert!(PeerColor::from_hex("#xyzxyz").is_none());
        assert!(PeerColor::from_hex("#12345").is_none());
        assert_eq!(PeerColor::for_peer(6), PeerColor::for_peer(0));
    }
}
