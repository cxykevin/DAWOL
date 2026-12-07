// SPDX-License-Identifier: AGPL-3.0-or-later

//! Strongly typed input events.
//!
//! The platform layer (`daw-app`) translates DOM pointer/keyboard events into
//! these; nothing in `daw-ui` touches the DOM.

use crate::paint::Point;

/// Mouse button that triggered a pointer event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum PointerButton {
    #[default]
    Left,
    Right,
    Middle,
}

/// Keyboard modifier state at the time of an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct KeyModifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub meta: bool,
}

impl KeyModifiers {
    pub const NONE: Self = Self {
        shift: false,
        ctrl: false,
        alt: false,
        meta: false,
    };

    /// True when the platform's "command" modifier is held (Ctrl or Cmd).
    #[must_use]
    pub const fn command(self) -> bool {
        self.ctrl || self.meta
    }

    #[must_use]
    pub const fn is_empty(self) -> bool {
        !(self.shift || self.ctrl || self.alt || self.meta)
    }
}

/// A normalized input event.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum InputEvent {
    PointerDown {
        id: u32,
        pos: Point,
        button: PointerButton,
    },
    PointerMove {
        id: u32,
        pos: Point,
    },
    PointerUp {
        id: u32,
        pos: Point,
        button: PointerButton,
    },
    KeyDown {
        /// Platform key identifier, e.g. `"ArrowLeft"` or `"Delete"`.
        key: String,
        modifiers: KeyModifiers,
    },
    Wheel {
        pos: Point,
        delta_x: f32,
        delta_y: f32,
    },
}

impl InputEvent {
    /// Pointer position for pointer/wheel events, `None` for key events.
    #[must_use]
    pub fn pos(&self) -> Option<Point> {
        match *self {
            Self::PointerDown { pos, .. }
            | Self::PointerMove { pos, .. }
            | Self::PointerUp { pos, .. }
            | Self::Wheel { pos, .. } => Some(pos),
            Self::KeyDown { .. } => None,
        }
    }

    /// Pointer id for pointer events.
    #[must_use]
    pub fn pointer_id(&self) -> Option<u32> {
        match *self {
            Self::PointerDown { id, .. }
            | Self::PointerMove { id, .. }
            | Self::PointerUp { id, .. } => Some(id),
            Self::KeyDown { .. } | Self::Wheel { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_positions_and_modifiers() {
        let down = InputEvent::PointerDown {
            id: 7,
            pos: Point::new(1.0, 2.0),
            button: PointerButton::Left,
        };
        assert_eq!(down.pos(), Some(Point::new(1.0, 2.0)));
        assert_eq!(down.pointer_id(), Some(7));

        let key = InputEvent::KeyDown {
            key: "Delete".to_string(),
            modifiers: KeyModifiers {
                ctrl: true,
                ..KeyModifiers::NONE
            },
        };
        assert_eq!(key.pos(), None);
        if let InputEvent::KeyDown { modifiers, .. } = &key {
            assert!(modifiers.command());
            assert!(!modifiers.is_empty());
        } else {
            panic!("expected key event");
        }
    }
}
