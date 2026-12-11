// SPDX-License-Identifier: AGPL-3.0-or-later

//! UI-to-audio command bridge.
//!
//! The browser implementation will forward these commands to an
//! `AudioWorklet`; the in-memory queue keeps the contract testable and makes
//! ordering explicit.

#![forbid(unsafe_code)]

pub mod nested;
pub mod render;

pub use daw_dsp::sf2::{Sf2Bank, Sf2Error, Sf2Preset};
pub use nested::{flatten_project, NestedError, ProjectSource};
pub use render::{
    render_project, render_project_with_assets, AssetLibrary, AudioRender, RenderError,
    RenderOptions, RenderRange, CHANNELS, DEFAULT_MAX_SECONDS, DEFAULT_SAMPLE_RATE,
};

use std::collections::VecDeque;

use daw_dsp::{NoteOff, NoteOn};

/// Commands accepted by the audio thread.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AudioCommand {
    Play,
    Stop,
    Locate(u64),
    NoteOn(NoteOn),
    NoteOff(NoteOff),
}

/// Single-producer queue; the audio thread drains it at block boundaries.
#[derive(Debug, Default)]
pub struct AudioBridge {
    queue: VecDeque<AudioCommand>,
}

impl AudioBridge {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, command: AudioCommand) {
        self.queue.push_back(command);
    }

    #[must_use]
    pub fn pop(&mut self) -> Option<AudioCommand> {
        self.queue.pop_front()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.queue.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    pub fn clear(&mut self) {
        self.queue.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_preserve_order() {
        let mut bridge = AudioBridge::new();
        bridge.push(AudioCommand::Play);
        bridge.push(AudioCommand::Locate(960));
        bridge.push(AudioCommand::Stop);
        assert_eq!(bridge.len(), 3);
        assert_eq!(bridge.pop(), Some(AudioCommand::Play));
        assert_eq!(bridge.pop(), Some(AudioCommand::Locate(960)));
        assert_eq!(bridge.pop(), Some(AudioCommand::Stop));
        assert!(bridge.is_empty());
    }

    #[test]
    fn note_commands_round_trip() {
        let mut bridge = AudioBridge::new();
        bridge.push(AudioCommand::NoteOn(NoteOn {
            frame_offset: 0,
            pitch: 60,
            velocity: 100,
        }));
        bridge.push(AudioCommand::NoteOff(NoteOff {
            frame_offset: 64,
            pitch: 60,
        }));
        assert!(matches!(bridge.pop(), Some(AudioCommand::NoteOn(_))));
        assert!(matches!(bridge.pop(), Some(AudioCommand::NoteOff(_))));
    }
}
