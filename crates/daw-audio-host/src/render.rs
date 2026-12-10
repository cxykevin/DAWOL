// SPDX-License-Identifier: AGPL-3.0-or-later

//! Deterministic offline rendering for the M4 audio foundation.
//!
//! The renderer uses the same `daw-dsp` fixed-block engine as the future
//! real-time path.  It supports MIDI tracks, the project tempo map, track
//! mute/solo/gain/pan, clip gain and the built-in sine fallback instrument.
//! SoundFont loading, effects, PDC and nested subprojects are intentionally
//! outside this module (see `docs/M4.md`).

use std::f32::consts::FRAC_PI_4;

use daw_dsp::{Engine, Instrument, NoteOff, NoteOn, BLOCK};
use daw_model::{Clip, Project, TempoMap, Track, TrackType};

/// Default engine sample rate.
pub const DEFAULT_SAMPLE_RATE: u32 = 48_000;
/// Default maximum render duration; avoids a runaway browser allocation.
pub const DEFAULT_MAX_SECONDS: f64 = 60.0;
/// Output channel count for this foundation renderer.
pub const CHANNELS: usize = 2;

/// Half-open tick range to render.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderRange {
    pub start_tick: u64,
    pub end_tick: u64,
}

impl RenderRange {
    /// Creates a range; returns `None` when `end_tick <= start_tick`.
    #[must_use]
    pub fn new(start_tick: u64, end_tick: u64) -> Option<Self> {
        (end_tick > start_tick).then_some(Self {
            start_tick,
            end_tick,
        })
    }

    /// The project's last clip end, or one bar when it has no clips.
    #[must_use]
    pub fn whole_project(project: &Project) -> Option<Self> {
        let end = project
            .tracks
            .iter()
            .flat_map(|track| &track.clips)
            .map(|clip| clip.start.saturating_add(clip.length))
            .max()
            .unwrap_or(3_840);
        Self::new(0, end)
    }
}

/// Render-time options.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RenderOptions {
    pub sample_rate: u32,
    pub max_seconds: f64,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            sample_rate: DEFAULT_SAMPLE_RATE,
            max_seconds: DEFAULT_MAX_SECONDS,
        }
    }
}

impl RenderOptions {
    #[must_use]
    pub fn new(sample_rate: u32, max_seconds: f64) -> Self {
        Self {
            sample_rate,
            max_seconds,
        }
    }

    fn sanitized_max_seconds(self) -> f64 {
        if self.max_seconds.is_finite() && self.max_seconds > 0.0 {
            self.max_seconds.min(3_600.0)
        } else {
            DEFAULT_MAX_SECONDS
        }
    }
}

/// Interleaved stereo PCM.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioRender {
    pub sample_rate: u32,
    pub channels: usize,
    pub samples: Vec<f32>,
}

impl AudioRender {
    #[must_use]
    pub fn frames(&self) -> usize {
        self.samples.len() / self.channels.max(1)
    }

    #[must_use]
    pub fn duration_seconds(&self) -> f64 {
        self.frames() as f64 / f64::from(self.sample_rate.max(1))
    }

    /// Peak absolute sample in the render.
    #[must_use]
    pub fn peak(&self) -> f32 {
        self.samples
            .iter()
            .map(|sample| sample.abs())
            .fold(0.0, f32::max)
    }

    #[must_use]
    pub fn is_silent(&self) -> bool {
        self.peak() == 0.0
    }

    /// Encodes the render as a 16-bit PCM WAV file.
    #[must_use]
    pub fn to_wav_bytes(&self) -> Vec<u8> {
        let channels = u16::try_from(self.channels).unwrap_or(2).max(1);
        let data_len = u32::try_from(self.samples.len().saturating_mul(2)).unwrap_or(u32::MAX);
        let mut bytes = Vec::with_capacity(44 + data_len as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36_u32.saturating_add(data_len)).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16_u32.to_le_bytes());
        bytes.extend_from_slice(&1_u16.to_le_bytes());
        bytes.extend_from_slice(&channels.to_le_bytes());
        bytes.extend_from_slice(&self.sample_rate.to_le_bytes());
        let block_align = channels.saturating_mul(2);
        bytes.extend_from_slice(
            &self
                .sample_rate
                .saturating_mul(u32::from(block_align))
                .to_le_bytes(),
        );
        bytes.extend_from_slice(&block_align.to_le_bytes());
        bytes.extend_from_slice(&16_u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        for sample in &self.samples {
            let value = (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16;
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes
    }
}

/// Render failure.
#[derive(Debug, thiserror::Error, PartialEq)]
pub enum RenderError {
    #[error("empty render range")]
    EmptyRange,
    #[error("sample rate must be greater than zero")]
    InvalidSampleRate,
    #[error("render is too long: {frames} frames exceed {limit}")]
    TooLong { frames: u64, limit: u64 },
}

/// Renders the requested tick range using the deterministic sine fallback.
pub fn render_project(
    project: &Project,
    range: RenderRange,
    options: RenderOptions,
) -> Result<AudioRender, RenderError> {
    if range.end_tick <= range.start_tick {
        return Err(RenderError::EmptyRange);
    }
    if options.sample_rate == 0 {
        return Err(RenderError::InvalidSampleRate);
    }
    let start_frame = project
        .tempo
        .tick_to_frame(range.start_tick, options.sample_rate);
    let end_frame = project
        .tempo
        .tick_to_frame(range.end_tick, options.sample_rate);
    let frames = end_frame.saturating_sub(start_frame);
    if frames == 0 {
        return Err(RenderError::EmptyRange);
    }
    let limit = (options.sanitized_max_seconds() * f64::from(options.sample_rate)).floor();
    let limit = if limit.is_finite() && limit >= 0.0 {
        limit as u64
    } else {
        0
    };
    if frames > limit {
        return Err(RenderError::TooLong { frames, limit });
    }
    let mut output = vec![0.0_f32; usize::try_from(frames).unwrap_or(0) * CHANNELS];
    let any_solo = project
        .tracks
        .iter()
        .any(|track| track.solo && track.track_type == TrackType::Midi);
    for track in &project.tracks {
        if track.track_type != TrackType::Midi || track.mute || (any_solo && !track.solo) {
            continue;
        }
        render_track(
            &project.tempo,
            track,
            range,
            start_frame,
            options.sample_rate,
            &mut output,
        );
    }
    for sample in &mut output {
        *sample = sample.clamp(-1.0, 1.0);
    }
    Ok(AudioRender {
        sample_rate: options.sample_rate,
        channels: CHANNELS,
        samples: output,
    })
}

#[derive(Debug, Clone, Copy)]
struct ScheduledEvent {
    frame: usize,
    on: bool,
    pitch: u8,
    velocity: u8,
}

fn render_track(
    tempo: &TempoMap,
    track: &Track,
    range: RenderRange,
    start_frame: u64,
    sample_rate: u32,
    output: &mut [f32],
) {
    let gain = db_to_gain(track.gain_db);
    let pan = track.pan.clamp(-1.0, 1.0);
    let angle = (pan + 1.0) * FRAC_PI_4;
    let left = angle.cos();
    let right = angle.sin();
    for clip in &track.clips {
        render_clip(
            tempo,
            clip,
            range,
            start_frame,
            sample_rate,
            gain,
            left,
            right,
            output,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn render_clip(
    tempo: &TempoMap,
    clip: &Clip,
    range: RenderRange,
    start_frame: u64,
    sample_rate: u32,
    gain: f32,
    left: f32,
    right: f32,
    output: &mut [f32],
) {
    let clip_end = clip.start.saturating_add(clip.length);
    if clip.length == 0 || clip_end <= range.start_tick {
        return;
    }
    let mut events = Vec::new();
    for note in &clip.notes {
        let note_start = clip.start.saturating_add(note.tick);
        let note_end = note_start.saturating_add(note.dur).min(clip_end);
        if note_start >= range.end_tick || note_end <= range.start_tick {
            continue;
        }
        let start = if note_start <= range.start_tick {
            start_frame
        } else {
            tempo.tick_to_frame(note_start, sample_rate)
        };
        let end = tempo.tick_to_frame(note_end.min(range.end_tick), sample_rate);
        let start = usize::try_from(start.saturating_sub(start_frame)).unwrap_or(0);
        let end = usize::try_from(end.saturating_sub(start_frame)).unwrap_or(0);
        if start >= end {
            continue;
        }
        events.push(ScheduledEvent {
            frame: start,
            on: true,
            pitch: note.pitch,
            velocity: note.velocity,
        });
        if note_end < range.end_tick {
            events.push(ScheduledEvent {
                frame: end,
                on: false,
                pitch: note.pitch,
                velocity: 0,
            });
        }
    }
    if events.is_empty() {
        return;
    }
    events.sort_by_key(|event| (event.frame, if event.on { 1 } else { 0 }, event.pitch));
    let mut engine = Engine::new(sample_rate);
    engine.tempo = tempo.clone();
    engine.play();
    let clip_gain = gain * db_to_gain(clip.gain_db);
    let frames = output.len() / CHANNELS;
    let mut cursor = 0_usize;
    let mut block_start = 0_usize;
    while block_start < frames {
        while cursor < events.len() && events[cursor].frame < block_start + BLOCK {
            let event = events[cursor];
            if event.on {
                engine.instrument.note_on(NoteOn {
                    frame_offset: event.frame.saturating_sub(block_start),
                    pitch: event.pitch,
                    velocity: event.velocity,
                });
            } else {
                engine.instrument.note_off(NoteOff {
                    frame_offset: event.frame.saturating_sub(block_start),
                    pitch: event.pitch,
                });
            }
            cursor += 1;
        }
        let mut block = [[0.0_f32; 2]; BLOCK];
        engine.render_block(&mut block);
        let count = (frames - block_start).min(BLOCK);
        for (index, frame) in block.iter().take(count).enumerate() {
            let out = block_start + index;
            output[out * CHANNELS] += frame[0] * clip_gain * left;
            output[out * CHANNELS + 1] += frame[1] * clip_gain * right;
        }
        block_start = block_start.saturating_add(BLOCK);
    }
}

fn db_to_gain(db: f32) -> f32 {
    if db.is_finite() {
        10.0_f32.powf(db.clamp(-96.0, 24.0) / 20.0)
    } else {
        1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use daw_model::{Project, TempoMap};

    fn range(start: u64, end: u64) -> RenderRange {
        RenderRange::new(start, end).unwrap()
    }

    #[test]
    fn demo_render_has_signal_and_expected_duration() {
        let project = Project::demo();
        let rendered = render_project(&project, range(0, 3_840), RenderOptions::default()).unwrap();
        assert_eq!(rendered.sample_rate, 48_000);
        assert_eq!(rendered.frames(), 96_000);
        assert!((rendered.duration_seconds() - 2.0).abs() < 1e-9);
        assert!(rendered.peak() > 0.01);
    }

    #[test]
    fn render_is_deterministic() {
        let project = Project::demo();
        let options = RenderOptions::default();
        let first = render_project(&project, range(0, 1_920), options).unwrap();
        let second = render_project(&project, range(0, 1_920), options).unwrap();
        assert_eq!(first, second);
    }

    #[test]
    fn tempo_map_controls_duration() {
        let mut project = Project::demo();
        project.tempo = TempoMap::new(60.0);
        let rendered = render_project(&project, range(0, 960), RenderOptions::default()).unwrap();
        assert_eq!(rendered.frames(), 48_000);
        assert!((rendered.duration_seconds() - 1.0).abs() < 1e-9);
    }

    #[test]
    fn muted_track_is_silent() {
        let mut project = Project::demo();
        project.tracks[0].mute = true;
        let rendered = render_project(&project, range(0, 3_840), RenderOptions::default()).unwrap();
        assert!(rendered.is_silent());
    }

    #[test]
    fn range_starting_inside_a_note_keeps_the_tail() {
        let project = Project::demo();
        let rendered = render_project(&project, range(120, 360), RenderOptions::default()).unwrap();
        assert!(rendered.peak() > 0.01);
        assert_eq!(rendered.frames(), 6_000);
    }

    #[test]
    fn render_limit_is_enforced() {
        let project = Project::demo();
        let error =
            render_project(&project, range(0, 3_840), RenderOptions::new(48_000, 0.1)).unwrap_err();
        assert!(matches!(error, RenderError::TooLong { .. }));
    }

    #[test]
    fn wav_header_is_valid_and_length_matches() {
        let project = Project::demo();
        let rendered = render_project(&project, range(0, 480), RenderOptions::default()).unwrap();
        let wav = rendered.to_wav_bytes();
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(wav.len(), 44 + rendered.samples.len() * 2);
    }

    #[test]
    fn empty_or_reversed_ranges_are_rejected() {
        assert!(RenderRange::new(10, 10).is_none());
        assert!(RenderRange::new(10, 5).is_none());
        let project = Project::demo();
        let error =
            render_project(&project, range(10, 20), RenderOptions::new(0, 1.0)).unwrap_err();
        assert_eq!(error, RenderError::InvalidSampleRate);
    }
}
