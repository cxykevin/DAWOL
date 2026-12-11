// SPDX-License-Identifier: AGPL-3.0-or-later

//! Deterministic offline rendering for the M4 audio foundation.
//!
//! The renderer uses the same `daw-dsp` fixed-block engine as the future
//! real-time path.  It supports MIDI tracks, the project tempo map, track
//! mute/solo/gain/pan, clip gain, built-in insert effects with per-track PDC
//! and the built-in sine/SF2 instruments. Nested subprojects are intentionally
//! outside this module (see `docs/M4.md`).

use std::collections::HashMap;
use std::f32::consts::FRAC_PI_4;
use std::sync::Arc;

use daw_dsp::fx::FxChain;
use daw_dsp::sf2::Sf2Bank;
use daw_dsp::{Engine, NoteOff, NoteOn, BLOCK};
use daw_model::{Clip, InstrumentRef, Project, TempoMap, Track, TrackType};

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

/// Parsed assets available to the renderer, keyed by content hash.
///
/// The library deliberately owns parsed banks behind `Arc` so every track
/// that references the same SF2 shares the sample data and preset tables.
#[derive(Debug, Clone, Default)]
pub struct AssetLibrary {
    sf2: HashMap<String, Arc<Sf2Bank>>,
}

impl AssetLibrary {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a parsed soundfont under its content hash.
    pub fn insert_sf2(&mut self, sha256: impl Into<String>, bank: Sf2Bank) -> Option<Arc<Sf2Bank>> {
        self.sf2.insert(sha256.into(), Arc::new(bank))
    }

    /// Registers an already shared soundfont.
    pub fn insert_sf2_shared(
        &mut self,
        sha256: impl Into<String>,
        bank: Arc<Sf2Bank>,
    ) -> Option<Arc<Sf2Bank>> {
        self.sf2.insert(sha256.into(), bank)
    }

    #[must_use]
    pub fn get_sf2(&self, sha256: &str) -> Option<&Sf2Bank> {
        self.sf2.get(sha256).map(AsRef::as_ref)
    }

    #[must_use]
    pub fn contains_sf2(&self, sha256: &str) -> bool {
        self.sf2.contains_key(sha256)
    }

    #[must_use]
    pub fn sf2_count(&self) -> usize {
        self.sf2.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.sf2.is_empty()
    }

    pub fn clear(&mut self) {
        self.sf2.clear();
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
    #[error("track {track} references missing asset {asset}")]
    MissingAsset { track: String, asset: String },
    #[error("track {track} preset {bank}:{program} is missing from asset {asset}")]
    MissingPreset {
        track: String,
        asset: String,
        bank: u16,
        program: u16,
    },
    #[error("track {track} uses unsupported instrument kind {kind}")]
    UnsupportedInstrument { track: String, kind: String },
    #[error("nested project expansion failed: {0}")]
    Nested(String),
}

/// Renders the requested tick range using the deterministic sine fallback.
///
/// This compatibility entry point ignores project instruments and is used by
/// tests, diagnostics and the pre-import browser audition. New code should
/// call [`render_project_with_assets`] so missing SF2 assets are visible.
pub fn render_project(
    project: &Project,
    range: RenderRange,
    options: RenderOptions,
) -> Result<AudioRender, RenderError> {
    render_project_inner(project, range, options, None)
}

/// Renders the requested tick range with parsed instruments.
///
/// Every MIDI track whose `InstrumentRef.kind` is `sf2` must resolve to an
/// asset in `assets` and to a preset in that bank. A missing asset or preset
/// is returned as an error instead of silently falling back to the sine
/// preview; callers can show `E_MISSING_ASSET` and keep the timeline editable.
pub fn render_project_with_assets(
    project: &Project,
    range: RenderRange,
    options: RenderOptions,
    assets: &AssetLibrary,
) -> Result<AudioRender, RenderError> {
    render_project_inner(project, range, options, Some(assets))
}

fn render_project_inner(
    project: &Project,
    range: RenderRange,
    options: RenderOptions,
    assets: Option<&AssetLibrary>,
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
    let frame_count = usize::try_from(frames).unwrap_or(0);
    let mut output = vec![0.0_f32; frame_count * CHANNELS];
    let any_solo = project
        .tracks
        .iter()
        .any(|track| track.solo && track.track_type == TrackType::Midi);
    for track in &project.tracks {
        if track.track_type != TrackType::Midi || track.mute || (any_solo && !track.solo) {
            continue;
        }
        let instrument = resolve_instrument(track, assets)?;
        let mut track_output = vec![0.0_f32; frame_count * CHANNELS];
        render_track(
            &project.tempo,
            track,
            range,
            start_frame,
            options.sample_rate,
            instrument,
            &mut track_output,
        );
        let mut chain = FxChain::from_effects(&track.effects, options.sample_rate);
        if !chain.is_empty() {
            chain.process(&mut track_output);
        }
        let latency = usize::try_from(chain.latency_frames()).unwrap_or(0);
        for frame in 0..frame_count {
            let source = frame.saturating_add(latency);
            if source >= frame_count {
                break;
            }
            output[frame * CHANNELS] += track_output[source * CHANNELS];
            output[frame * CHANNELS + 1] += track_output[source * CHANNELS + 1];
        }
    }

    let mut master_chain = FxChain::from_effects(&project.master.effects, options.sample_rate);
    if !master_chain.is_empty() {
        master_chain.process(&mut output);
        let latency = usize::try_from(master_chain.latency_frames()).unwrap_or(0);
        if latency > 0 {
            let mut shifted = vec![0.0_f32; frame_count * CHANNELS];
            for frame in 0..frame_count.saturating_sub(latency) {
                shifted[frame * CHANNELS] = output[(frame + latency) * CHANNELS];
                shifted[frame * CHANNELS + 1] = output[(frame + latency) * CHANNELS + 1];
            }
            output = shifted;
        }
    }

    let master_gain = db_to_gain(project.master.gain_db);
    let ceiling = db_to_gain(project.master.limiter_ceiling_db).clamp(0.001, 1.0);
    for sample in &mut output {
        *sample = (*sample * master_gain).clamp(-ceiling, ceiling);
    }
    Ok(AudioRender {
        sample_rate: options.sample_rate,
        channels: CHANNELS,
        samples: output,
    })
}

/// Instrument choice for one track, borrowed from an `AssetLibrary`.
#[derive(Debug, Clone, Copy)]
enum InstrumentSpec<'a> {
    Sine,
    Sf2 {
        bank: &'a Sf2Bank,
        bank_number: u16,
        program: u16,
    },
}

fn resolve_instrument<'a>(
    track: &Track,
    assets: Option<&'a AssetLibrary>,
) -> Result<InstrumentSpec<'a>, RenderError> {
    let Some(reference) = track.instrument.as_ref() else {
        return Ok(InstrumentSpec::Sine);
    };
    let kind = reference.kind.to_ascii_lowercase();
    match kind.as_str() {
        "sine" | "" => Ok(InstrumentSpec::Sine),
        "sf2" => resolve_sf2_instrument(track, reference, assets),
        _ => Err(RenderError::UnsupportedInstrument {
            track: track.id.clone(),
            kind: reference.kind.clone(),
        }),
    }
}

fn resolve_sf2_instrument<'a>(
    track: &Track,
    reference: &InstrumentRef,
    assets: Option<&'a AssetLibrary>,
) -> Result<InstrumentSpec<'a>, RenderError> {
    // Compatibility mode used by `render_project`: no asset library means
    // the caller explicitly asked for the sine preview.
    let Some(assets) = assets else {
        return Ok(InstrumentSpec::Sine);
    };
    let Some(bank) = assets.get_sf2(&reference.asset) else {
        return Err(RenderError::MissingAsset {
            track: track.id.clone(),
            asset: reference.asset.clone(),
        });
    };
    if !bank.contains(reference.bank, reference.program) {
        return Err(RenderError::MissingPreset {
            track: track.id.clone(),
            asset: reference.asset.clone(),
            bank: reference.bank,
            program: reference.program,
        });
    }
    Ok(InstrumentSpec::Sf2 {
        bank,
        bank_number: reference.bank,
        program: reference.program,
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
    instrument: InstrumentSpec<'_>,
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
            instrument,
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
    instrument: InstrumentSpec<'_>,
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
    let mut engine = match instrument {
        InstrumentSpec::Sine => Engine::new(sample_rate),
        InstrumentSpec::Sf2 {
            bank,
            bank_number,
            program,
        } => {
            let Ok(sf2) = bank.create_instrument(bank_number, program, 256) else {
                return;
            };
            Engine::with_instrument(sample_rate, Box::new(sf2))
        }
    };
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
    use daw_model::{Effect, EqEffect, LimiterEffect, Project, TempoMap};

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

    #[test]
    fn strict_render_reports_missing_asset() {
        let project = Project::demo();
        let assets = AssetLibrary::new();
        let error =
            render_project_with_assets(&project, range(0, 480), RenderOptions::default(), &assets)
                .unwrap_err();
        assert_eq!(
            error,
            RenderError::MissingAsset {
                track: "trk_drums".into(),
                asset: "0".repeat(64),
            }
        );
    }

    #[test]
    fn sine_instrument_still_plays_without_assets() {
        let mut project = Project::demo();
        project.tracks[0].instrument = Some(InstrumentRef {
            kind: "sine".into(),
            asset: String::new(),
            bank: 0,
            program: 0,
        });
        let rendered = render_project_with_assets(
            &project,
            range(0, 480),
            RenderOptions::default(),
            &AssetLibrary::new(),
        )
        .unwrap();
        assert!(rendered.peak() > 0.01);
    }

    #[test]
    fn unsupported_instrument_kind_is_reported() {
        let mut project = Project::demo();
        project.tracks[0].instrument = Some(InstrumentRef {
            kind: "neural".into(),
            asset: String::new(),
            bank: 0,
            program: 0,
        });
        let error = render_project_with_assets(
            &project,
            range(0, 480),
            RenderOptions::default(),
            &AssetLibrary::new(),
        )
        .unwrap_err();
        assert_eq!(
            error,
            RenderError::UnsupportedInstrument {
                track: "trk_drums".into(),
                kind: "neural".into(),
            }
        );
    }

    #[test]
    fn compatibility_render_keeps_sine_fallback() {
        let project = Project::demo();
        let rendered = render_project(&project, range(0, 480), RenderOptions::default()).unwrap();
        assert!(rendered.peak() > 0.01);
    }

    #[test]
    fn sf2_asset_renders_the_demo_notes() {
        let mut project = Project::demo();
        project.tracks[0].instrument.as_mut().unwrap().bank = 0;
        let bank = Sf2Bank::from_bytes(include_bytes!("../tests/fixtures/test.sf2")).unwrap();
        let mut assets = AssetLibrary::new();
        assets.insert_sf2("0".repeat(64), bank);
        let rendered = render_project_with_assets(
            &project,
            range(0, 3_840),
            RenderOptions::default(),
            &assets,
        )
        .unwrap();
        assert!(
            rendered.peak() > 0.01,
            "SF2 tracks should not fall back to silence"
        );
    }

    #[test]
    fn track_eq_changes_the_render() {
        let mut project = Project::demo();
        let plain = render_project(&project, range(0, 3_840), RenderOptions::default()).unwrap();
        project.tracks[0].effects.push(Effect::Eq(EqEffect {
            low_gain_db: 12.0,
            ..EqEffect::default()
        }));
        let boosted = render_project(&project, range(0, 3_840), RenderOptions::default()).unwrap();
        assert!(boosted.peak() > plain.peak() * 1.1);
    }

    #[test]
    fn pdc_aligns_track_with_lookahead_limiter() {
        let mut project = Project::demo();
        project.tracks[0].pan = -1.0;
        let mut right = project.tracks[0].clone();
        right.id = "trk_right".into();
        right.pan = 1.0;
        right.effects = vec![Effect::Limiter(LimiterEffect {
            ceiling_db: 0.0,
            lookahead_ms: 5.0,
            release_ms: 20.0,
            ..LimiterEffect::default()
        })];
        for clip in &mut right.clips {
            for note in &mut clip.notes {
                note.id.push_str("-right");
            }
        }
        project.tracks.push(right);
        let rendered = render_project(&project, range(0, 960), RenderOptions::default()).unwrap();
        let onset = |channel: usize| {
            (0..rendered.frames())
                .find(|frame| rendered.samples[frame * CHANNELS + channel].abs() > 1e-4)
        };
        let left_onset = onset(0).expect("left track should sound");
        let right_onset = onset(1).expect("right track should sound");
        assert_eq!(
            left_onset, right_onset,
            "lookahead limiter must be compensated before mixing"
        );
    }

    #[test]
    fn sf2_missing_preset_is_reported() {
        let project = Project::demo();
        let bank = Sf2Bank::from_bytes(include_bytes!("../tests/fixtures/test.sf2")).unwrap();
        let mut assets = AssetLibrary::new();
        assets.insert_sf2("0".repeat(64), bank);
        let error =
            render_project_with_assets(&project, range(0, 480), RenderOptions::default(), &assets)
                .unwrap_err();
        assert_eq!(
            error,
            RenderError::MissingPreset {
                track: "trk_drums".into(),
                asset: "0".repeat(64),
                bank: 128,
                program: 0,
            }
        );
    }
}
