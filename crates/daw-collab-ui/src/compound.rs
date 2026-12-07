// SPDX-License-Identifier: AGPL-3.0-or-later

//! Badges drawn on a live-link compound clip.
//!
//! Badges never rely on color alone: the paint layer draws the glyph next to
//! the label, so read-only/offline/error states remain distinguishable in a
//! high-contrast theme.

/// One badge a compound clip can display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BadgeKind {
    /// The clip is backed by a live child document.
    Live,
    /// The child document is read-only for this client.
    ReadOnly,
    /// The child document is currently unreachable.
    Offline,
    /// The placement is frozen to a pinned version vector.
    Pinned,
    /// The child document failed to load or validate.
    Error,
    /// The child document was embedded as a fork.
    Embed,
}

impl BadgeKind {
    /// Short text for the clip header.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::ReadOnly => "只读",
            Self::Offline => "离线",
            Self::Pinned => "pinned",
            Self::Error => "error",
            Self::Embed => "embed",
        }
    }

    /// Shape/glyph used in addition to the label.
    #[must_use]
    pub const fn glyph(self) -> &'static str {
        match self {
            Self::Live => "●",
            Self::ReadOnly => "🔒",
            Self::Offline => "◌",
            Self::Pinned => "📌",
            Self::Error => "⚠",
            Self::Embed => "⧉",
        }
    }
}

/// View model for a compound clip header.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompoundClipBadge {
    pub name: String,
    /// Nesting depth, `0` for a top-level placement.
    pub depth: u8,
    pub live: bool,
    pub read_only: bool,
    pub offline: bool,
    pub pinned: bool,
    /// Present when the child document failed to load.
    pub error: Option<String>,
    pub embed: bool,
}

impl CompoundClipBadge {
    /// Creates a badge for a top-level, writable clip.
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            depth: 0,
            live: true,
            read_only: false,
            offline: false,
            pinned: false,
            error: None,
            embed: false,
        }
    }

    /// Sets the nesting depth.
    #[must_use]
    pub fn with_depth(mut self, depth: u8) -> Self {
        self.depth = depth;
        self
    }

    /// Marks the child document as read-only.
    #[must_use]
    pub fn read_only(mut self) -> Self {
        self.read_only = true;
        self
    }

    /// Marks the child document as offline.
    #[must_use]
    pub fn offline(mut self) -> Self {
        self.offline = true;
        self
    }

    /// Marks the placement as pinned.
    #[must_use]
    pub fn pinned(mut self) -> Self {
        self.pinned = true;
        self
    }

    /// Marks the child document as an embed/fork.
    #[must_use]
    pub fn embed(mut self) -> Self {
        self.embed = true;
        self
    }

    /// Attaches a load error.
    #[must_use]
    pub fn with_error(mut self, error: impl Into<String>) -> Self {
        self.error = Some(error.into());
        self
    }

    /// Whether an error badge must be shown.
    #[must_use]
    pub fn is_error(&self) -> bool {
        self.error.is_some()
    }

    /// Badges in paint order.
    #[must_use]
    pub fn badges(&self) -> Vec<BadgeKind> {
        let mut out = Vec::new();
        if self.live {
            out.push(BadgeKind::Live);
        }
        if self.read_only {
            out.push(BadgeKind::ReadOnly);
        }
        if self.offline {
            out.push(BadgeKind::Offline);
        }
        if self.pinned {
            out.push(BadgeKind::Pinned);
        }
        if self.is_error() {
            out.push(BadgeKind::Error);
        }
        if self.embed {
            out.push(BadgeKind::Embed);
        }
        out
    }

    /// Whether a specific badge is active.
    #[must_use]
    pub fn has(&self, kind: BadgeKind) -> bool {
        self.badges().contains(&kind)
    }

    /// Header text: name plus depth when nested.
    #[must_use]
    pub fn title(&self) -> String {
        if self.depth == 0 {
            self.name.clone()
        } else {
            format!("{} (depth {})", self.name, self.depth)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn badges_follow_design_order() {
        let badge = CompoundClipBadge::new("Drums")
            .read_only()
            .offline()
            .pinned()
            .embed()
            .with_error("E_SUB_MISSING");
        assert_eq!(
            badge.badges(),
            vec![
                BadgeKind::Live,
                BadgeKind::ReadOnly,
                BadgeKind::Offline,
                BadgeKind::Pinned,
                BadgeKind::Error,
                BadgeKind::Embed,
            ]
        );
        assert!(badge.has(BadgeKind::Error));
        assert!(badge.is_error());
    }

    #[test]
    fn plain_clip_only_has_live_badge() {
        let badge = CompoundClipBadge::new("Bass");
        assert_eq!(badge.badges(), vec![BadgeKind::Live]);
        assert!(!badge.is_error());
        assert_eq!(badge.title(), "Bass");
        assert_eq!(badge.depth, 0);
    }

    #[test]
    fn depth_is_shown_in_title() {
        let badge = CompoundClipBadge::new("Sub").with_depth(2);
        assert_eq!(badge.title(), "Sub (depth 2)");
        assert!(BadgeKind::ReadOnly.label().contains("只读"));
        assert!(!BadgeKind::Live.glyph().is_empty());
    }
}
