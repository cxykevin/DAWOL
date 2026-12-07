// SPDX-License-Identifier: AGPL-3.0-or-later

//! Connection state shown in the transport bar.

/// Connection state of the collaboration transport.
///
/// `Offline` still allows local edits (they are queued for the next sync);
/// only `ReadOnly` blocks writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ConnectionState {
    /// No relay and no local peer; editing continues offline.
    #[default]
    Offline,
    /// Connected with write access.
    Online,
    /// Reconnecting after a transport failure.
    Reconnecting,
    /// Connected (or viewing a share) without write access.
    ReadOnly,
}

impl ConnectionState {
    /// Short status text used by the transport indicator.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Offline => "离线",
            Self::Online => "在线",
            Self::Reconnecting => "重连中",
            Self::ReadOnly => "只读",
        }
    }

    /// Whether a transport is currently connected.
    #[must_use]
    pub const fn is_connected(self) -> bool {
        matches!(self, Self::Online | Self::ReadOnly)
    }

    /// Whether the document is read-only for this client.
    #[must_use]
    pub const fn is_read_only(self) -> bool {
        matches!(self, Self::ReadOnly)
    }

    /// Whether local edits are allowed in this state.
    #[must_use]
    pub const fn allows_edits(self) -> bool {
        !self.is_read_only()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_read_only_blocks_edits() {
        assert!(ConnectionState::Online.allows_edits());
        assert!(ConnectionState::Offline.allows_edits());
        assert!(ConnectionState::Reconnecting.allows_edits());
        assert!(!ConnectionState::ReadOnly.allows_edits());
        assert!(ConnectionState::ReadOnly.is_read_only());
    }

    #[test]
    fn labels_and_connectivity_are_consistent() {
        assert_eq!(ConnectionState::default(), ConnectionState::Offline);
        assert_eq!(ConnectionState::Online.label(), "在线");
        assert_eq!(ConnectionState::ReadOnly.label(), "只读");
        assert!(ConnectionState::Online.is_connected());
        assert!(ConnectionState::ReadOnly.is_connected());
        assert!(!ConnectionState::Offline.is_connected());
        assert!(!ConnectionState::Reconnecting.is_connected());
    }
}
