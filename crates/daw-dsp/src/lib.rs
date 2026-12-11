// SPDX-License-Identifier: AGPL-3.0-or-later

//! Fixed-block DSP core.
//!
//! The real engine will use the SoundFont `SampleBank`; M0 ships a deterministic
//! sine instrument so the transport, scheduling and null-test harness can be
//! exercised without any audio assets.

#![forbid(unsafe_code)]

pub mod fx;
pub mod sf2;

use std::f32::consts::TAU;

use daw_model::TempoMap;

/// Internal block size.  Changing this changes automation quantization and
/// filter coefficient updates, so it is part of the engine contract.
pub const BLOCK: usize = 128;

/// Note-on event, positioned inside the current block.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NoteOn {
    pub frame_offset: usize,
    pub pitch: u8,
    pub velocity: u8,
}

/// Note-off event, positioned inside the current block.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NoteOff {
    pub frame_offset: usize,
    pub pitch: u8,
}

/// Real-time instrument contract.
pub trait Instrument: Send {
    fn prepare(&mut self, sample_rate: u32, max_block: usize);
    fn note_on(&mut self, event: NoteOn);
    fn note_off(&mut self, event: NoteOff);
    fn render_add(&mut self, out: &mut [[f32; 2]]);
    fn latency_frames(&self) -> u32 {
        0
    }
    fn reset(&mut self);
}

#[derive(Debug, Clone)]
struct Voice {
    active: bool,
    releasing: bool,
    phase: f32,
    phase_inc: f32,
    amp: f32,
    release_decay: f32,
}

impl Voice {
    fn silent() -> Self {
        Self {
            active: false,
            releasing: false,
            phase: 0.0,
            phase_inc: 0.0,
            amp: 0.0,
            release_decay: 1.0,
        }
    }
}

/// Simple polyphonic sine instrument with a linear release.
#[derive(Debug, Clone)]
pub struct SineInstrument {
    sample_rate: f32,
    voices: Vec<Voice>,
    max_voices: usize,
}

impl Default for SineInstrument {
    fn default() -> Self {
        Self::new(48_000, 16)
    }
}

impl SineInstrument {
    #[must_use]
    pub fn new(sample_rate: u32, max_voices: usize) -> Self {
        Self {
            sample_rate: sample_rate.max(1) as f32,
            voices: vec![Voice::silent(); max_voices.max(1)],
            max_voices: max_voices.max(1),
        }
    }

    fn frequency(pitch: u8) -> f32 {
        440.0 * 2.0_f32.powf((f32::from(pitch) - 69.0) / 12.0)
    }
}

impl Instrument for SineInstrument {
    fn prepare(&mut self, sample_rate: u32, _max_block: usize) {
        self.sample_rate = sample_rate.max(1) as f32;
        self.reset();
    }

    fn note_on(&mut self, event: NoteOn) {
        let index = self
            .voices
            .iter()
            .position(|voice| !voice.active)
            .unwrap_or_else(|| {
                self.voices
                    .iter()
                    .enumerate()
                    .min_by(|(_, a), (_, b)| a.amp.total_cmp(&b.amp))
                    .map_or(0, |(index, _)| index)
            });
        let voice = &mut self.voices[index.min(self.max_voices - 1)];
        voice.active = true;
        voice.releasing = false;
        voice.phase = 0.0;
        voice.phase_inc = TAU * Self::frequency(event.pitch) / self.sample_rate;
        voice.amp = f32::from(event.velocity) / 127.0 * 0.25;
        voice.release_decay = 1.0 / (self.sample_rate * 0.2);
        let _ = event.frame_offset;
    }

    fn note_off(&mut self, event: NoteOff) {
        for voice in &mut self.voices {
            if voice.active {
                voice.releasing = true;
            }
        }
        let _ = event.pitch;
    }

    fn render_add(&mut self, out: &mut [[f32; 2]]) {
        for frame in out {
            let mut sample = 0.0;
            for voice in &mut self.voices {
                if !voice.active {
                    continue;
                }
                sample += voice.phase.sin() * voice.amp;
                voice.phase = (voice.phase + voice.phase_inc) % TAU;
                if voice.releasing {
                    voice.amp -= voice.release_decay;
                    if voice.amp <= 0.0 {
                        voice.amp = 0.0;
                        voice.active = false;
                    }
                }
            }
            frame[0] += sample;
            frame[1] += sample;
        }
    }

    fn reset(&mut self) {
        for voice in &mut self.voices {
            *voice = Voice::silent();
        }
    }
}

/// Transport state in engine frames.
#[derive(Debug, Clone, Copy, Default)]
pub struct Transport {
    pub playing: bool,
    pub position_frames: u64,
}

/// Fixed-block renderer.
pub struct Engine {
    pub sample_rate: u32,
    pub tempo: TempoMap,
    pub instrument: Box<dyn Instrument>,
    pub transport: Transport,
}

impl Engine {
    #[must_use]
    pub fn new(sample_rate: u32) -> Self {
        Self::with_instrument(sample_rate, Box::new(SineInstrument::new(sample_rate, 16)))
    }

    /// Creates an engine with a caller-supplied instrument. The instrument is
    /// prepared once at the fixed engine block size.
    #[must_use]
    pub fn with_instrument(sample_rate: u32, mut instrument: Box<dyn Instrument>) -> Self {
        instrument.prepare(sample_rate, BLOCK);
        Self {
            sample_rate,
            tempo: TempoMap::default(),
            instrument,
            transport: Transport::default(),
        }
    }

    pub fn play(&mut self) {
        self.transport.playing = true;
    }

    pub fn stop(&mut self) {
        self.transport.playing = false;
    }

    pub fn locate(&mut self, frame: u64) {
        self.transport.position_frames = frame;
    }

    /// Renders one block into `out`, overwriting previous contents.
    pub fn render_block(&mut self, out: &mut [[f32; 2]; BLOCK]) {
        out.fill([0.0, 0.0]);
        if self.transport.playing {
            self.instrument.render_add(out);
            self.transport.position_frames =
                self.transport.position_frames.saturating_add(BLOCK as u64);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peak(block: &[[f32; 2]; BLOCK]) -> f32 {
        block
            .iter()
            .map(|frame| frame[0].abs().max(frame[1].abs()))
            .fold(0.0, f32::max)
    }

    #[test]
    fn note_on_produces_sound_then_release_decays() {
        let mut engine = Engine::new(48_000);
        engine.play();
        engine.instrument.note_on(NoteOn {
            frame_offset: 0,
            pitch: 69,
            velocity: 100,
        });
        let mut block = [[0.0; 2]; BLOCK];
        engine.render_block(&mut block);
        assert!(peak(&block) > 1e-3, "note-on should produce audio");

        engine.instrument.note_off(NoteOff {
            frame_offset: 0,
            pitch: 69,
        });
        let mut last_peak = 1.0;
        for _ in 0..100 {
            engine.render_block(&mut block);
            last_peak = peak(&block);
        }
        assert!(
            last_peak < 1e-4,
            "release tail should decay, got {last_peak}"
        );
    }

    #[test]
    fn stopped_transport_is_silent() {
        let mut engine = Engine::new(48_000);
        engine.instrument.note_on(NoteOn {
            frame_offset: 0,
            pitch: 60,
            velocity: 127,
        });
        let mut block = [[0.0; 2]; BLOCK];
        engine.render_block(&mut block);
        assert_eq!(peak(&block), 0.0);
    }

    #[test]
    fn locate_updates_position() {
        let mut engine = Engine::new(48_000);
        engine.locate(9_600);
        assert_eq!(engine.transport.position_frames, 9_600);
    }
}
