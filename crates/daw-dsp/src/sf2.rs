// SPDX-License-Identifier: AGPL-3.0-or-later

//! SoundFont 2 parsing and sample playback.
//!
//! `rustysynth` owns the RIFF/`sfbk` parsing and the SF2 voice engine; this
//! module gives the rest of DAWOL a small, testable facade:
//!
//! - parse bytes once into an `Arc<SoundFont>`;
//! - enumerate the presets so the UI can expose bank/program choices;
//! - create a fixed-block `Instrument` for one preset, with reverb/chorus
//!   disabled so the DAW mixer stays in control of the signal path.
//!
//! SF3 is intentionally rejected by `rustysynth`'s parser; the error is
//! reported as `Sf2Error::Unsupported` instead of silently falling back.

use std::io::Cursor;
use std::sync::Arc;

use rustysynth::{SoundFont, Synthesizer, SynthesizerSettings};
use thiserror::Error;

use crate::{Instrument, NoteOff, NoteOn, BLOCK};

/// Upper bound for a soundfont loaded into the browser process.
///
/// This is deliberately below the WebDAV asset limit; huge banks should be
/// split or streamed in a later milestone.
pub const MAX_SF2_BYTES: usize = 256 * 1024 * 1024;

/// One selectable preset in a soundfont.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sf2Preset {
    pub name: String,
    pub bank: u16,
    pub program: u16,
}

/// Parsed soundfont shared by every track that references the same asset.
#[derive(Debug, Clone)]
pub struct Sf2Bank {
    font: Arc<SoundFont>,
    presets: Arc<[Sf2Preset]>,
    bytes: usize,
}

impl Sf2Bank {
    /// Parses a complete SF2 file held in memory.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Sf2Error> {
        if bytes.is_empty() {
            return Err(Sf2Error::Empty);
        }
        if bytes.len() > MAX_SF2_BYTES {
            return Err(Sf2Error::TooLarge {
                bytes: bytes.len(),
                limit: MAX_SF2_BYTES,
            });
        }
        let mut cursor = Cursor::new(bytes);
        let font = SoundFont::new(&mut cursor).map_err(|error| classify_parse_error(&error))?;
        let presets: Vec<Sf2Preset> = font
            .get_presets()
            .iter()
            .map(|preset| Sf2Preset {
                name: preset.get_name().trim_end_matches('\0').to_string(),
                bank: clamp_bank_or_program(preset.get_bank_number()),
                program: clamp_bank_or_program(preset.get_patch_number()),
            })
            .collect();
        if presets.is_empty() {
            return Err(Sf2Error::NoPresets);
        }
        Ok(Self {
            font: Arc::new(font),
            presets: Arc::from(presets),
            bytes: bytes.len(),
        })
    }

    /// Presets in file order.
    #[must_use]
    pub fn presets(&self) -> &[Sf2Preset] {
        &self.presets
    }

    /// Number of source bytes retained by the parsed bank.
    #[must_use]
    pub fn source_bytes(&self) -> usize {
        self.bytes
    }

    /// True when the bank contains the requested bank/program pair.
    #[must_use]
    pub fn contains(&self, bank: u16, program: u16) -> bool {
        self.presets
            .iter()
            .any(|preset| preset.bank == bank && preset.program == program)
    }

    /// Builds a per-track instrument for one preset.
    /// Renders one short block through a temporary instrument.
    ///
    /// This is used by the UI as an import sanity check: a bank that parses
    /// but produces silence (bad zones, unsupported envelope, etc.) should be
    /// visible before the user presses play.
    pub fn probe(&self, bank: u16, program: u16, sample_rate: u32) -> Result<f32, Sf2Error> {
        let mut instrument = self.create_instrument(bank, program, 64)?;
        instrument.prepare_checked(sample_rate, BLOCK)?;
        instrument.note_on(NoteOn {
            frame_offset: 0,
            pitch: 69,
            velocity: 100,
        });
        let mut block = [[0.0_f32; 2]; BLOCK];
        for _ in 0..2 {
            instrument.render_add(&mut block);
        }
        Ok(block
            .iter()
            .map(|frame| frame[0].abs().max(frame[1].abs()))
            .fold(0.0_f32, f32::max))
    }

    pub fn create_instrument(
        &self,
        bank: u16,
        program: u16,
        max_polyphony: usize,
    ) -> Result<Sf2Instrument, Sf2Error> {
        if !self.contains(bank, program) {
            return Err(Sf2Error::PresetNotFound { bank, program });
        }
        Ok(Sf2Instrument {
            font: Arc::clone(&self.font),
            bank,
            program,
            max_polyphony: max_polyphony.clamp(8, 256),
            synth: None,
        })
    }
}

/// A fixed-block SF2 instrument for one preset.
#[derive(Debug)]
pub struct Sf2Instrument {
    font: Arc<SoundFont>,
    bank: u16,
    program: u16,
    max_polyphony: usize,
    synth: Option<Synthesizer>,
}

impl Sf2Instrument {
    fn configure(synth: &mut Synthesizer, bank: u16, program: u16) {
        // Bank select must precede program change: rustysynth looks up the
        // preset on note-on using the channel's current bank/patch pair.
        synth.process_midi_message(0, 0xB0, 0x00, i32::from(bank));
        synth.process_midi_message(0, 0xC0, i32::from(program), 0);
        synth.process_midi_message(0, 0xB0, 0x07, 127);
        synth.process_midi_message(0, 0xB0, 0x0A, 64);
        synth.process_midi_message(0, 0xB0, 0x5B, 0);
        synth.process_midi_message(0, 0xB0, 0x5D, 0);
    }

    fn rebuild(&mut self, sample_rate: u32) -> Result<(), Sf2Error> {
        if !(16_000..=192_000).contains(&sample_rate) {
            return Err(Sf2Error::InvalidSampleRate(sample_rate));
        }
        let mut settings = SynthesizerSettings::new(sample_rate as i32);
        settings.block_size = BLOCK;
        settings.maximum_polyphony = self.max_polyphony;
        settings.enable_reverb_and_chorus = false;
        let mut synth = Synthesizer::new(&self.font, &settings)
            .map_err(|error| Sf2Error::Synthesizer(error.to_string()))?;
        Self::configure(&mut synth, self.bank, self.program);
        synth.set_master_volume(0.5);
        self.synth = Some(synth);
        Ok(())
    }
}

impl Sf2Instrument {
    /// Prepares the instrument and returns the concrete failure instead of
    /// silently rendering silence.
    pub fn prepare_checked(&mut self, sample_rate: u32, _max_block: usize) -> Result<(), Sf2Error> {
        self.rebuild(sample_rate)
    }
}

impl Instrument for Sf2Instrument {
    fn prepare(&mut self, sample_rate: u32, _max_block: usize) {
        let _ = self.prepare_checked(sample_rate, _max_block);
    }

    fn note_on(&mut self, event: NoteOn) {
        if let Some(synth) = self.synth.as_mut() {
            synth.note_on(0, i32::from(event.pitch), i32::from(event.velocity));
        }
        let _ = event.frame_offset;
    }

    fn note_off(&mut self, event: NoteOff) {
        if let Some(synth) = self.synth.as_mut() {
            synth.note_off(0, i32::from(event.pitch));
        }
        let _ = event.frame_offset;
    }

    fn render_add(&mut self, out: &mut [[f32; 2]]) {
        let Some(synth) = self.synth.as_mut() else {
            return;
        };
        let frames = out.len().min(BLOCK);
        let mut left = [0.0_f32; BLOCK];
        let mut right = [0.0_f32; BLOCK];
        synth.render(&mut left[..frames], &mut right[..frames]);
        for (frame, (l, r)) in out.iter_mut().zip(left.iter().zip(right.iter())) {
            frame[0] += *l;
            frame[1] += *r;
        }
    }

    fn reset(&mut self) {
        if let Some(synth) = self.synth.as_mut() {
            synth.reset();
            Self::configure(synth, self.bank, self.program);
            synth.set_master_volume(0.5);
        }
    }
}

/// SoundFont parse or playback error.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum Sf2Error {
    #[error("soundfont file is empty")]
    Empty,
    #[error("soundfont is too large: {bytes} bytes exceeds {limit}")]
    TooLarge { bytes: usize, limit: usize },
    #[error("soundfont contains no presets")]
    NoPresets,
    #[error("soundfont preset not found: bank {bank}, program {program}")]
    PresetNotFound { bank: u16, program: u16 },
    #[error("unsupported or corrupted soundfont: {0}")]
    Unsupported(String),
    #[error("invalid sample rate: {0}")]
    InvalidSampleRate(u32),
    #[error("soundfont synthesizer error: {0}")]
    Synthesizer(String),
}

fn classify_parse_error(error: &rustysynth::SoundFontError) -> Sf2Error {
    // rustysynth reports SF2 and SF3 parse failures through one error type.
    // Keep the original message so the UI can surface SF3/Ogg as unsupported.
    Sf2Error::Unsupported(error.to_string())
}

fn clamp_bank_or_program(value: i32) -> u16 {
    value.clamp(0, i32::from(u16::MAX)) as u16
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
    fn parses_synthetic_bank_and_preset() {
        let bytes = synthetic_sf2();
        let bank = Sf2Bank::from_bytes(&bytes).unwrap();
        assert_eq!(bank.source_bytes(), bytes.len());
        assert_eq!(bank.presets().len(), 1);
        assert_eq!(bank.presets()[0].bank, 0);
        assert_eq!(bank.presets()[0].program, 0);
        assert!(bank.contains(0, 0));
        assert!(!bank.contains(1, 0));
    }

    #[test]
    fn instrument_produces_signal_and_releases() {
        let bank = Sf2Bank::from_bytes(&synthetic_sf2()).unwrap();
        let mut instrument = bank.create_instrument(0, 0, 16).unwrap();
        instrument.prepare(48_000, BLOCK);
        instrument.note_on(NoteOn {
            frame_offset: 0,
            pitch: 69,
            velocity: 100,
        });
        let mut block = [[0.0_f32; 2]; BLOCK];
        instrument.render_add(&mut block);
        assert!(peak(&block) > 0.001, "SF2 note-on should produce audio");

        instrument.note_off(NoteOff {
            frame_offset: 0,
            pitch: 69,
        });
        let mut last = 1.0_f32;
        for _ in 0..100 {
            let mut block = [[0.0_f32; 2]; BLOCK];
            instrument.render_add(&mut block);
            last = peak(&block);
        }
        assert!(last < 1e-4, "SF2 release tail should decay, got {last}");
    }

    #[test]
    fn missing_preset_is_reported() {
        let bank = Sf2Bank::from_bytes(&synthetic_sf2()).unwrap();
        let error = bank.create_instrument(1, 0, 16).unwrap_err();
        assert_eq!(
            error,
            Sf2Error::PresetNotFound {
                bank: 1,
                program: 0
            }
        );
    }

    #[test]
    fn garbage_and_empty_input_are_rejected() {
        assert_eq!(Sf2Bank::from_bytes(&[]).unwrap_err(), Sf2Error::Empty);
        let error = Sf2Bank::from_bytes(b"not a soundfont").unwrap_err();
        assert!(matches!(error, Sf2Error::Unsupported(_)));
    }

    /// Minimal valid SF2: one bank 0 / program 0 preset, one instrument,
    /// one looped sine sample. It is generated in memory so tests do not
    /// depend on a binary fixture or a default soundfont.
    fn synthetic_sf2() -> Vec<u8> {
        const SAMPLE_RATE: u32 = 48_000;
        const FRAMES: usize = 4_800;
        let mut sample = Vec::with_capacity(FRAMES * 2);
        for index in 0..FRAMES {
            let phase = std::f32::consts::TAU * 440.0 * index as f32 / SAMPLE_RATE as f32;
            let value = (phase.sin() * 0.5 * f32::from(i16::MAX)).round() as i16;
            sample.extend_from_slice(&value.to_le_bytes());
        }
        // SF2 sample headers point one past the last frame; rustysynth's
        // sanity check also requires a readable guard sample at the end.
        sample.extend_from_slice(&0_i16.to_le_bytes());

        let mut info = Vec::new();
        info.extend(chunk(b"ifil", &[2, 0, 1, 0]));
        info.extend(chunk(b"isng", b"EMU8000\0"));
        info.extend(chunk(b"INAM", b"DAWOL Test Bank\0"));

        let sdta = list_chunk(b"sdta", &chunk(b"smpl", &sample));

        let mut phdr = Vec::new();
        phdr.extend(fixed_string("Test Sine", 20));
        phdr.extend(0_u16.to_le_bytes());
        phdr.extend(0_u16.to_le_bytes());
        phdr.extend(0_u16.to_le_bytes());
        phdr.extend(0_i32.to_le_bytes());
        phdr.extend(0_i32.to_le_bytes());
        phdr.extend(0_i32.to_le_bytes());
        phdr.extend(fixed_string("EOP", 20));
        phdr.extend(0_u16.to_le_bytes());
        phdr.extend(0_u16.to_le_bytes());
        phdr.extend(1_u16.to_le_bytes());
        phdr.extend(0_i32.to_le_bytes());
        phdr.extend(0_i32.to_le_bytes());
        phdr.extend(0_i32.to_le_bytes());

        let pbag = [0_u16, 0, 1, 0]
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        let pgen = [41_u16, 0, 0, 0]
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();

        let mut inst = Vec::new();
        inst.extend(fixed_string("Test Instrument", 20));
        inst.extend(0_u16.to_le_bytes());
        inst.extend(fixed_string("EOI", 20));
        inst.extend(1_u16.to_le_bytes());

        let ibag = [0_u16, 0, 4, 0]
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        let igen = [43_u16, 0x7F00, 54, 1, 58, 69, 53, 0, 0, 0]
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();

        let mut shdr = Vec::new();
        shdr.extend(fixed_string("TestSine", 20));
        for value in [0_u32, FRAMES as u32, 0, FRAMES as u32, SAMPLE_RATE] {
            shdr.extend(value.to_le_bytes());
        }
        shdr.push(69);
        shdr.push(0);
        shdr.extend(0_u16.to_le_bytes());
        shdr.extend(1_u16.to_le_bytes());
        shdr.extend(fixed_string("EOS", 20));
        for _ in 0..4 {
            shdr.extend(0_u32.to_le_bytes());
        }
        shdr.extend(0_u32.to_le_bytes());
        shdr.push(0);
        shdr.push(0);
        shdr.extend(0_u16.to_le_bytes());
        shdr.extend(0_u16.to_le_bytes());

        let mut pdta = Vec::new();
        pdta.extend(chunk(b"phdr", &phdr));
        pdta.extend(chunk(b"pbag", &pbag));
        pdta.extend(chunk(b"pmod", &[]));
        pdta.extend(chunk(b"pgen", &pgen));
        pdta.extend(chunk(b"inst", &inst));
        pdta.extend(chunk(b"ibag", &ibag));
        pdta.extend(chunk(b"imod", &[]));
        pdta.extend(chunk(b"igen", &igen));
        pdta.extend(chunk(b"shdr", &shdr));

        let mut body = Vec::new();
        body.extend(list_chunk(b"INFO", &info));
        body.extend(sdta);
        body.extend(list_chunk(b"pdta", &pdta));

        let mut riff = Vec::new();
        riff.extend(b"RIFF");
        riff.extend((body.len() as u32 + 4).to_le_bytes());
        riff.extend(b"sfbk");
        riff.extend(body);
        riff
    }

    fn chunk(id: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + data.len() + 1);
        out.extend(id);
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(data);
        if data.len() % 2 != 0 {
            out.push(0);
        }
        out
    }

    fn list_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut body = Vec::with_capacity(4 + data.len());
        body.extend(kind);
        body.extend(data);
        chunk(b"LIST", &body)
    }

    fn fixed_string(text: &str, width: usize) -> Vec<u8> {
        let mut out = vec![0_u8; width];
        for (target, source) in out.iter_mut().zip(text.as_bytes()) {
            *target = *source;
        }
        out
    }
}
