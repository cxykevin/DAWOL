// SPDX-License-Identifier: AGPL-3.0-or-later

//! Serializable project document shared by the editor, storage and renderer.

use serde::{Deserialize, Serialize};

use crate::tempo::TempoMap;
use crate::{FORMAT_VERSION, MIN_READER, PPQ};

/// MIDI pitch range is 0..=127.
pub const MAX_PITCH: u8 = 127;
/// Maximum nested subproject depth.
pub const MAX_SUBPROJECT_DEPTH: usize = 8;
/// Maximum distinct documents in one nested graph.
pub const MAX_SUBPROJECT_NODES: usize = 64;

/// A note in the piano roll.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub id: String,
    pub pitch: u8,
    pub tick: u64,
    pub dur: u64,
    pub velocity: u8,
    /// Optional lyric syllable for vocal tracks.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub lyric: String,
    /// Optional phoneme sequence for singing synthesis.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub phoneme: String,
    /// Optional performance technique/ornament marker.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub technique: String,
}

impl Note {
    /// Creates a note and clamps nothing; validation reports invalid ranges.
    #[must_use]
    pub fn new(id: impl Into<String>, pitch: u8, tick: u64, dur: u64, velocity: u8) -> Self {
        Self {
            id: id.into(),
            pitch,
            tick,
            dur,
            velocity,
            lyric: String::new(),
            phoneme: String::new(),
            technique: String::new(),
        }
    }

    /// Attaches lyric/phoneme/technique text in one step.
    #[must_use]
    pub fn with_text(
        mut self,
        lyric: impl Into<String>,
        phoneme: impl Into<String>,
        technique: impl Into<String>,
    ) -> Self {
        self.lyric = lyric.into();
        self.phoneme = phoneme.into();
        self.technique = technique.into();
        self
    }

    /// True when any vocal/performance text is present.
    #[must_use]
    pub fn has_text(&self) -> bool {
        !self.lyric.is_empty() || !self.phoneme.is_empty() || !self.technique.is_empty()
    }
}

/// Interpolation for an automation lane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AutomationCurve {
    Linear,
    Step,
    Bezier,
}

/// One automation breakpoint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationPoint {
    pub tick: u64,
    pub value: f32,
    pub curve: AutomationCurve,
}

/// Clip on a track.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    pub id: String,
    pub start: u64,
    pub length: u64,
    #[serde(default)]
    pub loop_count: u32,
    #[serde(default)]
    pub gain_db: f32,
    #[serde(default)]
    pub notes: Vec<Note>,
    #[serde(default)]
    pub automation: Vec<AutomationPoint>,
}

/// Track kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrackType {
    Midi,
    Audio,
    Subproject,
}

/// Instrument reference; the asset is always content addressed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstrumentRef {
    pub kind: String,
    pub asset: String,
    #[serde(default)]
    pub bank: u16,
    #[serde(default)]
    pub program: u16,
}

/// Maximum number of insert effects on one track or the master bus.
pub const MAX_EFFECTS_PER_CHAIN: usize = 16;

/// Three-band EQ insert: low shelf, peaking mid and high shelf.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EqEffect {
    #[serde(default = "default_effect_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub low_gain_db: f32,
    #[serde(default)]
    pub mid_gain_db: f32,
    #[serde(default)]
    pub high_gain_db: f32,
    #[serde(default = "default_eq_low_hz")]
    pub low_hz: f32,
    #[serde(default = "default_eq_mid_hz")]
    pub mid_hz: f32,
    #[serde(default = "default_eq_high_hz")]
    pub high_hz: f32,
    #[serde(default = "default_eq_mid_q")]
    pub mid_q: f32,
}

impl Default for EqEffect {
    fn default() -> Self {
        Self {
            enabled: true,
            low_gain_db: 0.0,
            mid_gain_db: 0.0,
            high_gain_db: 0.0,
            low_hz: default_eq_low_hz(),
            mid_hz: default_eq_mid_hz(),
            high_hz: default_eq_high_hz(),
            mid_q: default_eq_mid_q(),
        }
    }
}

/// Feed-forward stereo peak compressor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompressorEffect {
    #[serde(default = "default_effect_enabled")]
    pub enabled: bool,
    #[serde(default = "default_compressor_threshold_db")]
    pub threshold_db: f32,
    #[serde(default = "default_compressor_ratio")]
    pub ratio: f32,
    #[serde(default = "default_compressor_attack_ms")]
    pub attack_ms: f32,
    #[serde(default = "default_compressor_release_ms")]
    pub release_ms: f32,
    #[serde(default)]
    pub makeup_db: f32,
    #[serde(default = "default_compressor_knee_db")]
    pub knee_db: f32,
}

impl Default for CompressorEffect {
    fn default() -> Self {
        Self {
            enabled: true,
            threshold_db: default_compressor_threshold_db(),
            ratio: default_compressor_ratio(),
            attack_ms: default_compressor_attack_ms(),
            release_ms: default_compressor_release_ms(),
            makeup_db: 0.0,
            knee_db: default_compressor_knee_db(),
        }
    }
}

/// Lookahead brick-wall limiter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LimiterEffect {
    #[serde(default = "default_effect_enabled")]
    pub enabled: bool,
    #[serde(default = "default_limiter_ceiling_db")]
    pub ceiling_db: f32,
    #[serde(default = "default_limiter_lookahead_ms")]
    pub lookahead_ms: f32,
    #[serde(default = "default_limiter_release_ms")]
    pub release_ms: f32,
}

impl Default for LimiterEffect {
    fn default() -> Self {
        Self {
            enabled: true,
            ceiling_db: default_limiter_ceiling_db(),
            lookahead_ms: default_limiter_lookahead_ms(),
            release_ms: default_limiter_release_ms(),
        }
    }
}

/// Built-in insert effect.
///
/// The tagged representation is intentionally additive: old readers ignore
/// the new optional `effects` arrays, and new readers default unknown
/// parameters through the per-field defaults above.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Effect {
    Eq(EqEffect),
    Compressor(CompressorEffect),
    Limiter(LimiterEffect),
}

impl Effect {
    #[must_use]
    pub fn enabled(&self) -> bool {
        match self {
            Self::Eq(effect) => effect.enabled,
            Self::Compressor(effect) => effect.enabled,
            Self::Limiter(effect) => effect.enabled,
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        match self {
            Self::Eq(effect) => effect.enabled = enabled,
            Self::Compressor(effect) => effect.enabled = enabled,
            Self::Limiter(effect) => effect.enabled = enabled,
        }
    }

    /// Processing latency in frames at `sample_rate`; bypassed effects report zero.
    #[must_use]
    pub fn latency_frames(&self, sample_rate: u32) -> u32 {
        match self {
            Self::Limiter(effect) if effect.enabled => {
                lookahead_frames(effect.lookahead_ms, sample_rate)
            }
            _ => 0,
        }
    }

    /// Validates finite parameters and their documented ranges.
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::Eq(effect) => {
                finite_range("eq.low_gain_db", effect.low_gain_db, -24.0, 24.0)?;
                finite_range("eq.mid_gain_db", effect.mid_gain_db, -24.0, 24.0)?;
                finite_range("eq.high_gain_db", effect.high_gain_db, -24.0, 24.0)?;
                finite_range("eq.low_hz", effect.low_hz, 20.0, 20_000.0)?;
                finite_range("eq.mid_hz", effect.mid_hz, 20.0, 20_000.0)?;
                finite_range("eq.high_hz", effect.high_hz, 20.0, 20_000.0)?;
                finite_range("eq.mid_q", effect.mid_q, 0.1, 18.0)
            }
            Self::Compressor(effect) => {
                finite_range("compressor.threshold_db", effect.threshold_db, -60.0, 0.0)?;
                finite_range("compressor.ratio", effect.ratio, 1.0, 20.0)?;
                finite_range("compressor.attack_ms", effect.attack_ms, 0.1, 1_000.0)?;
                finite_range("compressor.release_ms", effect.release_ms, 1.0, 5_000.0)?;
                finite_range("compressor.makeup_db", effect.makeup_db, -24.0, 24.0)?;
                finite_range("compressor.knee_db", effect.knee_db, 0.0, 24.0)
            }
            Self::Limiter(effect) => {
                finite_range("limiter.ceiling_db", effect.ceiling_db, -24.0, 0.0)?;
                finite_range("limiter.lookahead_ms", effect.lookahead_ms, 0.0, 50.0)?;
                finite_range("limiter.release_ms", effect.release_ms, 1.0, 1_000.0)
            }
        }
    }

    #[must_use]
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Eq(_) => "EQ",
            Self::Compressor(_) => "COMP",
            Self::Limiter(_) => "LIMIT",
        }
    }
}

fn finite_range(name: &str, value: f32, min: f32, max: f32) -> Result<(), String> {
    if value.is_finite() && (min..=max).contains(&value) {
        Ok(())
    } else {
        Err(format!("{name} must be within {min}..={max}, got {value}"))
    }
}

fn lookahead_frames(lookahead_ms: f32, sample_rate: u32) -> u32 {
    let frames = (lookahead_ms.max(0.0) / 1_000.0 * sample_rate as f32 - 1e-3).ceil();
    if frames.is_finite() {
        frames.clamp(0.0, 4_800.0) as u32
    } else {
        0
    }
}

const fn default_effect_enabled() -> bool {
    true
}
const fn default_eq_low_hz() -> f32 {
    120.0
}
const fn default_eq_mid_hz() -> f32 {
    1_000.0
}
const fn default_eq_high_hz() -> f32 {
    8_000.0
}
const fn default_eq_mid_q() -> f32 {
    0.707
}
const fn default_compressor_threshold_db() -> f32 {
    -18.0
}
const fn default_compressor_ratio() -> f32 {
    4.0
}
const fn default_compressor_attack_ms() -> f32 {
    10.0
}
const fn default_compressor_release_ms() -> f32 {
    100.0
}
const fn default_compressor_knee_db() -> f32 {
    6.0
}
const fn default_limiter_ceiling_db() -> f32 {
    -0.3
}
const fn default_limiter_lookahead_ms() -> f32 {
    5.0
}
const fn default_limiter_release_ms() -> f32 {
    50.0
}

/// A track.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub track_type: TrackType,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub instrument: Option<InstrumentRef>,
    #[serde(default)]
    pub gain_db: f32,
    #[serde(default)]
    pub pan: f32,
    #[serde(default)]
    pub mute: bool,
    #[serde(default)]
    pub solo: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<Effect>,
    #[serde(default)]
    pub clips: Vec<Clip>,
}

/// Asset kind in the content-addressed store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AssetKind {
    Sf2,
    Sf3,
    Audio,
    Sample,
    Impulse,
}

/// License metadata attached to an asset; it does not change the asset's terms.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct License {
    pub spdx: String,
    #[serde(default)]
    pub url: String,
}

/// A content-addressed asset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetRef {
    pub sha256: String,
    pub kind: AssetKind,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub license: Option<License>,
}

/// How a subproject is mapped onto the parent timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TimeMode {
    Conform,
    Absolute,
}

/// A live-link placement of a subproject on the parent timeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Placement {
    pub id: String,
    #[serde(rename = "docId")]
    pub doc_id: String,
    pub path: String,
    #[serde(default)]
    pub offset: u64,
    pub length: u64,
    #[serde(default)]
    pub gain_db: f32,
    #[serde(default)]
    pub mute: bool,
    #[serde(default)]
    pub color: String,
    #[serde(default = "default_time_mode")]
    pub time_mode: TimeMode,
    #[serde(default, rename = "loop")]
    pub loop_count: u32,
    #[serde(default, rename = "pinnedVV")]
    pub pinned_vv: Option<String>,
}

const fn default_time_mode() -> TimeMode {
    TimeMode::Conform
}

/// Master bus settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Master {
    #[serde(default)]
    pub gain_db: f32,
    #[serde(default = "default_ceiling")]
    pub limiter_ceiling_db: f32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<Effect>,
}

const fn default_ceiling() -> f32 {
    -0.3
}

impl Default for Master {
    fn default() -> Self {
        Self {
            gain_db: 0.0,
            limiter_ceiling_db: default_ceiling(),
            effects: Vec::new(),
        }
    }
}

/// Exported project view.  Collaboration state lives outside this file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    #[serde(default = "default_format")]
    pub format: String,
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default = "default_min_reader", rename = "minReader")]
    pub min_reader: u32,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub rev: u64,
    #[serde(default)]
    pub vv: String,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub modified_at: Option<String>,
    pub tempo: TempoMap,
    #[serde(default)]
    pub master: Master,
    #[serde(default)]
    pub assets: Vec<AssetRef>,
    pub tracks: Vec<Track>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subprojects: Vec<Placement>,
}

fn default_format() -> String {
    String::new()
}

const fn default_version() -> u32 {
    FORMAT_VERSION
}

const fn default_min_reader() -> u32 {
    MIN_READER
}

impl Project {
    /// Creates an empty project with a single tempo segment.
    #[must_use]
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            format: "dawol.project".to_string(),
            version: FORMAT_VERSION,
            min_reader: MIN_READER,
            id: id.into(),
            name: name.into(),
            rev: 0,
            vv: String::new(),
            created_at: None,
            modified_at: None,
            tempo: TempoMap::new(120.0),
            master: Master::default(),
            assets: Vec::new(),
            tracks: Vec::new(),
            subprojects: Vec::new(),
        }
    }

    /// Small deterministic project for tests and the M0 shell.
    #[must_use]
    pub fn demo() -> Self {
        let mut project = Self::new("prj_demo", "DAWOL Demo");
        project.tracks.push(Track {
            id: "trk_drums".to_string(),
            name: "Drums".to_string(),
            track_type: TrackType::Midi,
            color: "#e07a5f".to_string(),
            instrument: Some(InstrumentRef {
                kind: "sf2".to_string(),
                asset: "0".repeat(64),
                bank: 128,
                program: 0,
            }),
            gain_db: 0.0,
            pan: 0.0,
            mute: false,
            solo: false,
            effects: Vec::new(),
            clips: vec![Clip {
                id: "clp_a".to_string(),
                start: 0,
                length: 3_840,
                loop_count: 0,
                gain_db: 0.0,
                notes: vec![
                    Note::new("n1", 36, 0, 240, 100),
                    Note::new("n2", 42, 480, 120, 90),
                    Note::new("n3", 38, 960, 240, 95),
                    Note::new("n4", 42, 1_440, 120, 80),
                ],
                automation: Vec::new(),
            }],
        });
        project
    }

    /// Validates invariants that must hold before saving or rendering.
    pub fn validate(&self) -> Result<(), ProjectError> {
        if self.format != "dawol.project" {
            return Err(ProjectError::UnsupportedFormat(self.format.clone()));
        }
        if self.version < self.min_reader {
            return Err(ProjectError::ReaderTooOld {
                version: self.version,
                min_reader: self.min_reader,
            });
        }
        if self.tempo.ppq != PPQ {
            return Err(ProjectError::InvalidPpq(self.tempo.ppq));
        }
        if self.id.trim().is_empty() {
            return Err(ProjectError::EmptyId);
        }
        let mut track_ids = std::collections::HashSet::new();
        let mut note_ids = std::collections::HashSet::new();
        for track in &self.tracks {
            if track.id.trim().is_empty() {
                return Err(ProjectError::EmptyId);
            }
            if !track_ids.insert(track.id.as_str()) {
                return Err(ProjectError::DuplicateTrack(track.id.clone()));
            }
            if track.effects.len() > MAX_EFFECTS_PER_CHAIN {
                return Err(ProjectError::InvalidEffect(format!(
                    "track {} has {} effects, maximum is {MAX_EFFECTS_PER_CHAIN}",
                    track.id,
                    track.effects.len()
                )));
            }
            for effect in &track.effects {
                effect.validate().map_err(|error| {
                    ProjectError::InvalidEffect(format!("{}/{}", track.id, error))
                })?;
            }
            for clip in &track.clips {
                if clip.id.trim().is_empty() {
                    return Err(ProjectError::EmptyId);
                }
                if clip.start.saturating_add(clip.length) < clip.start {
                    return Err(ProjectError::InvalidClipRange(clip.id.clone()));
                }
                for note in &clip.notes {
                    if note.pitch > MAX_PITCH {
                        return Err(ProjectError::InvalidPitch(note.pitch));
                    }
                    if note.velocity == 0 || note.velocity > 127 {
                        return Err(ProjectError::InvalidVelocity(note.velocity));
                    }
                    if note.id.trim().is_empty() {
                        return Err(ProjectError::EmptyId);
                    }
                    if !note_ids.insert(note.id.as_str()) {
                        return Err(ProjectError::DuplicateNote(note.id.clone()));
                    }
                    if note.dur == 0 {
                        return Err(ProjectError::ZeroDuration(note.id.clone()));
                    }
                }
            }
        }
        if self.master.effects.len() > MAX_EFFECTS_PER_CHAIN {
            return Err(ProjectError::InvalidEffect(format!(
                "master has {} effects, maximum is {MAX_EFFECTS_PER_CHAIN}",
                self.master.effects.len()
            )));
        }
        for effect in &self.master.effects {
            effect
                .validate()
                .map_err(|error| ProjectError::InvalidEffect(format!("master/{error}")))?;
        }
        let mut placement_ids = std::collections::HashSet::new();
        for placement in &self.subprojects {
            if !placement_ids.insert(placement.id.as_str()) {
                return Err(ProjectError::DuplicatePlacement(placement.id.clone()));
            }
            if placement.doc_id.trim().is_empty() || placement.path.trim().is_empty() {
                return Err(ProjectError::EmptyId);
            }
        }
        Ok(())
    }
}

/// Validation errors.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ProjectError {
    #[error("unsupported project format: {0}")]
    UnsupportedFormat(String),
    #[error("reader too old: version {version}, minimum {min_reader}")]
    ReaderTooOld { version: u32, min_reader: u32 },
    #[error("ppq must be 960, got {0}")]
    InvalidPpq(u32),
    #[error("project, track, clip, note or placement id must not be empty")]
    EmptyId,
    #[error("duplicate track id: {0}")]
    DuplicateTrack(String),
    #[error("duplicate note id: {0}")]
    DuplicateNote(String),
    #[error("duplicate placement id: {0}")]
    DuplicatePlacement(String),
    #[error("invalid pitch: {0}")]
    InvalidPitch(u8),
    #[error("invalid velocity: {0}")]
    InvalidVelocity(u8),
    #[error("zero duration note: {0}")]
    ZeroDuration(String),
    #[error("invalid clip range: {0}")]
    InvalidClipRange(String),
    #[error("invalid effect: {0}")]
    InvalidEffect(String),
    #[error("track not found: {0}")]
    TrackNotFound(String),
    #[error("clip not found: {0}")]
    ClipNotFound(String),
    #[error("note not found: {0}")]
    NoteNotFound(String),
    #[error("placement not found: {0}")]
    PlacementNotFound(String),
    #[error("subproject cycle: {0:?}")]
    SubprojectCycle(Vec<String>),
    #[error("subproject depth exceeds {0}")]
    SubprojectDepth(usize),
    #[error("subproject graph exceeds {0} documents")]
    SubprojectNodes(usize),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_validates() {
        Project::demo().validate().unwrap();
    }

    #[test]
    fn bad_note_is_rejected() {
        let mut project = Project::demo();
        project.tracks[0].clips[0].notes[0].velocity = 0;
        assert!(matches!(
            project.validate(),
            Err(ProjectError::InvalidVelocity(0))
        ));
        project.tracks[0].clips[0].notes[0].velocity = 100;
        project.tracks[0].clips[0].notes[0].pitch = 200;
        assert!(matches!(
            project.validate(),
            Err(ProjectError::InvalidPitch(200))
        ));
    }

    #[test]
    fn duplicate_ids_are_rejected() {
        let mut project = Project::demo();
        let mut note = project.tracks[0].clips[0].notes[0].clone();
        note.tick = 2_000;
        project.tracks[0].clips[0].notes.push(note);
        assert!(matches!(
            project.validate(),
            Err(ProjectError::DuplicateNote(id)) if id == "n1"
        ));
    }

    #[test]
    fn serde_round_trip() {
        let project = Project::demo();
        let json = serde_json::to_string(&project).unwrap();
        let back: Project = serde_json::from_str(&json).unwrap();
        assert_eq!(project, back);
        assert!(json.contains("\"docId\"") || !json.contains("subprojects"));
    }

    #[test]
    fn effects_round_trip_and_old_tracks_default_to_empty() {
        let mut project = Project::demo();
        project.tracks[0]
            .effects
            .push(Effect::Eq(EqEffect::default()));
        project.tracks[0]
            .effects
            .push(Effect::Compressor(CompressorEffect::default()));
        project.tracks[0]
            .effects
            .push(Effect::Limiter(LimiterEffect {
                lookahead_ms: 2.0,
                ..LimiterEffect::default()
            }));
        project
            .master
            .effects
            .push(Effect::Limiter(LimiterEffect::default()));
        project.validate().unwrap();
        let json = serde_json::to_string(&project).unwrap();
        assert!(json.contains("\"type\":\"eq\""));
        let back: Project = serde_json::from_str(&json).unwrap();
        assert_eq!(project, back);
        assert_eq!(project.tracks[0].effects[2].latency_frames(48_000), 96);

        let old = r#"{
            "format":"dawol.project","version":3,"minReader":2,
            "id":"p","name":"old","tempo":{"bpm":120,"ppq":960},
            "tracks":[{"id":"t","type":"midi","name":"T","clips":[]}]
        }"#;
        let old: Project = serde_json::from_str(old).unwrap();
        assert!(old.tracks[0].effects.is_empty());
        assert!(old.master.effects.is_empty());
    }

    #[test]
    fn invalid_effect_parameters_are_rejected() {
        let mut project = Project::demo();
        project.tracks[0].effects.push(Effect::Eq(EqEffect {
            low_gain_db: 40.0,
            ..EqEffect::default()
        }));
        assert!(matches!(
            project.validate(),
            Err(ProjectError::InvalidEffect(_))
        ));
    }
}
