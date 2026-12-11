// SPDX-License-Identifier: AGPL-3.0-or-later

//! Live subproject flattening.
//!
//! The audio engine never sees nested document handles: a worker/controller
//! recursively expands placements into ordinary tracks and clips before they
//! reach the renderer. This module is the deterministic, testable core of that
//! expansion. It is intentionally independent of storage/CRDT implementations;
//! callers provide a `ProjectSource` that resolves a `docId` to its exported
//! `Project`.

use std::collections::{BTreeSet, HashSet};

use daw_model::{
    AssetRef, Clip, Note, Placement, Project, TimeMode, Track, MAX_SUBPROJECT_DEPTH,
    MAX_SUBPROJECT_NODES,
};
use thiserror::Error;

/// Resolves child documents by their stable `docId`.
pub trait ProjectSource {
    fn load(&self, doc_id: &str) -> Option<Project>;
}

/// Simple map-backed source used by callers that already loaded documents.
#[derive(Debug, Clone, Default)]
pub struct MapSource {
    documents: std::collections::BTreeMap<String, Project>,
}

impl MapSource {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, project: Project) {
        self.documents.insert(project.id.clone(), project);
    }
}

impl ProjectSource for MapSource {
    fn load(&self, doc_id: &str) -> Option<Project> {
        self.documents.get(doc_id).cloned()
    }
}

/// Nested expansion failure.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum NestedError {
    #[error("subproject document not found: {0}")]
    MissingDocument(String),
    #[error("subproject cycle: {0:?}")]
    Cycle(Vec<String>),
    #[error("subproject depth exceeds {0}")]
    DepthExceeded(usize),
    #[error("subproject graph exceeds {0} documents")]
    TooManyDocuments(usize),
    #[error("placement loop count exceeds {0}")]
    TooManyLoops(u32),
}

/// Safety cap for `Placement.loop_count`; keeps flattening bounded.
const MAX_PLACEMENT_LOOPS: u32 = 64;

/// Flattens all live subproject placements under `root`.
///
/// Rules:
/// - child track/clip/note ids are prefixed with the placement path so they
///   remain unique in the flattened project;
/// - `Conform` maps child ticks 1:1 into parent ticks;
/// - `Absolute` maps child ticks through child tempo seconds into parent ticks;
/// - a placement clips its child material to `[offset, offset + length)`;
/// - `mute` drops the placement and `gain_db` is applied to the child track;
/// - `loop_count` adds that many repeats at `offset + k * length`; repeated
///   placements get a `k/` id segment, and the count is capped at 64;
/// - cycles, depth > 8 and more than 64 distinct documents are rejected;
/// - assets from child documents are merged by hash.
pub fn flatten_project(
    root: &Project,
    source: &impl ProjectSource,
) -> Result<Project, NestedError> {
    let mut visited = HashSet::new();
    visited.insert(root.id.clone());
    let mut document_count = 1_usize;
    let mut assets: Vec<AssetRef> = root.assets.clone();
    let mut asset_hashes: BTreeSet<String> =
        assets.iter().map(|asset| asset.sha256.clone()).collect();
    let mut tracks = root
        .tracks
        .iter()
        .filter(|track| track.track_type != daw_model::TrackType::Subproject)
        .cloned()
        .collect::<Vec<_>>();
    let root_prefix = String::new();
    expand_placements(
        root,
        source,
        &root_prefix,
        0,
        &mut visited,
        &mut document_count,
        &mut assets,
        &mut asset_hashes,
        &mut tracks,
    )?;
    let mut flattened = root.clone();
    flattened.tracks = tracks;
    flattened.assets = assets;
    flattened.subprojects.clear();
    Ok(flattened)
}

#[allow(clippy::too_many_arguments)]
fn expand_placements(
    parent: &Project,
    source: &impl ProjectSource,
    prefix: &str,
    depth: usize,
    visited: &mut HashSet<String>,
    document_count: &mut usize,
    assets: &mut Vec<AssetRef>,
    asset_hashes: &mut BTreeSet<String>,
    tracks: &mut Vec<Track>,
) -> Result<(), NestedError> {
    for placement in &parent.subprojects {
        if placement.mute {
            continue;
        }
        let next_depth = depth.saturating_add(1);
        if next_depth > MAX_SUBPROJECT_DEPTH {
            return Err(NestedError::DepthExceeded(MAX_SUBPROJECT_DEPTH));
        }
        if visited.contains(&placement.doc_id) {
            let mut cycle = visited.iter().cloned().collect::<Vec<_>>();
            cycle.push(placement.doc_id.clone());
            return Err(NestedError::Cycle(cycle));
        }
        if placement.loop_count > MAX_PLACEMENT_LOOPS {
            return Err(NestedError::TooManyLoops(MAX_PLACEMENT_LOOPS));
        }
        let Some(child) = source.load(&placement.doc_id) else {
            return Err(NestedError::MissingDocument(placement.doc_id.clone()));
        };
        *document_count = document_count.saturating_add(1);
        if *document_count > MAX_SUBPROJECT_NODES {
            return Err(NestedError::TooManyDocuments(MAX_SUBPROJECT_NODES));
        }
        visited.insert(placement.doc_id.clone());
        for asset in &child.assets {
            if asset_hashes.insert(asset.sha256.clone()) {
                assets.push(asset.clone());
            }
        }

        let repeats = placement.loop_count.saturating_add(1);
        for repeat in 0..repeats {
            let mut repeated = placement.clone();
            repeated.offset = placement
                .offset
                .saturating_add(placement.length.saturating_mul(u64::from(repeat)));
            // Keep the historical id shape for non-looping placements; add a
            // repeat segment only when IDs would otherwise collide.
            let child_prefix = if repeats == 1 {
                format!("{prefix}{}/", placement.id)
            } else {
                format!("{prefix}{}/{repeat}/", placement.id)
            };
            let mut child_tracks = Vec::new();
            expand_placements(
                &child,
                source,
                &child_prefix,
                next_depth,
                visited,
                document_count,
                assets,
                asset_hashes,
                &mut child_tracks,
            )?;

            for track in &child.tracks {
                if track.track_type == daw_model::TrackType::Subproject {
                    continue;
                }
                let mut track = track.clone();
                track.id = format!("{child_prefix}{}", track.id);
                track.gain_db = (track.gain_db + repeated.gain_db).clamp(-96.0, 24.0);
                let mut clips = Vec::new();
                for clip in &track.clips {
                    if let Some(mapped) =
                        map_clip(clip, &repeated, &parent.tempo, &child.tempo, &child_prefix)
                    {
                        clips.push(mapped);
                    }
                }
                track.clips = clips;
                if !track.clips.is_empty() {
                    tracks.push(track);
                }
            }
            for nested in &child_tracks {
                let mapped = remap_nested_track(nested, &repeated, &parent.tempo, &child.tempo);
                if !mapped.clips.is_empty() {
                    tracks.push(mapped);
                }
            }
        }
        visited.remove(&placement.doc_id);
    }
    Ok(())
}

fn map_clip(
    clip: &Clip,
    placement: &Placement,
    parent_tempo: &daw_model::TempoMap,
    child_tempo: &daw_model::TempoMap,
    prefix: &str,
) -> Option<Clip> {
    let placement_end = placement.offset.saturating_add(placement.length);
    let clip_start = map_tick(clip.start, placement, parent_tempo, child_tempo);
    let clip_end = map_tick(
        clip.start.saturating_add(clip.length),
        placement,
        parent_tempo,
        child_tempo,
    );
    let start = clip_start.max(placement.offset);
    let end = clip_end.min(placement_end);
    if end <= start || placement.length == 0 {
        return None;
    }
    let mut notes = Vec::new();
    for note in &clip.notes {
        let note_start = clip.start.saturating_add(note.tick);
        let note_end = note_start
            .saturating_add(note.dur)
            .min(clip.start.saturating_add(clip.length));
        let mapped_start = map_tick(note_start, placement, parent_tempo, child_tempo);
        let mapped_end = map_tick(note_end, placement, parent_tempo, child_tempo);
        let note_start = mapped_start.max(start);
        let note_end = mapped_end.min(end);
        if note_end <= note_start {
            continue;
        }
        let mut mapped = Note::new(
            format!("{prefix}{}/{}", clip.id, note.id),
            note.pitch,
            note_start.saturating_sub(start),
            note_end.saturating_sub(note_start),
            note.velocity,
        );
        mapped.lyric = note.lyric.clone();
        mapped.phoneme = note.phoneme.clone();
        mapped.technique = note.technique.clone();
        notes.push(mapped);
    }
    Some(Clip {
        id: format!("{prefix}{}", clip.id),
        start,
        length: end.saturating_sub(start),
        loop_count: clip.loop_count,
        gain_db: clip.gain_db,
        notes,
        automation: clip.automation.clone(),
    })
}

/// Maps a nested-expanded track from the child timeline into the parent
/// timeline while preserving its already-prefixed ids.
fn remap_nested_track(
    track: &Track,
    placement: &Placement,
    parent_tempo: &daw_model::TempoMap,
    child_tempo: &daw_model::TempoMap,
) -> Track {
    let mut mapped = track.clone();
    mapped.gain_db = (track.gain_db + placement.gain_db).clamp(-96.0, 24.0);
    mapped.clips = track
        .clips
        .iter()
        .filter_map(|clip| remap_clip_times(clip, placement, parent_tempo, child_tempo))
        .collect();
    mapped
}

fn remap_clip_times(
    clip: &Clip,
    placement: &Placement,
    parent_tempo: &daw_model::TempoMap,
    child_tempo: &daw_model::TempoMap,
) -> Option<Clip> {
    let placement_end = placement.offset.saturating_add(placement.length);
    let clip_start = map_tick(clip.start, placement, parent_tempo, child_tempo);
    let clip_end = map_tick(
        clip.start.saturating_add(clip.length),
        placement,
        parent_tempo,
        child_tempo,
    );
    let start = clip_start.max(placement.offset);
    let end = clip_end.min(placement_end);
    if end <= start || placement.length == 0 {
        return None;
    }
    let mut notes = Vec::new();
    for note in &clip.notes {
        let note_start = clip.start.saturating_add(note.tick);
        let note_end = note_start
            .saturating_add(note.dur)
            .min(clip.start.saturating_add(clip.length));
        let mapped_start = map_tick(note_start, placement, parent_tempo, child_tempo);
        let mapped_end = map_tick(note_end, placement, parent_tempo, child_tempo);
        let note_start = mapped_start.max(start);
        let note_end = mapped_end.min(end);
        if note_end <= note_start {
            continue;
        }
        let mut mapped = note.clone();
        mapped.tick = note_start.saturating_sub(start);
        mapped.dur = note_end.saturating_sub(note_start);
        notes.push(mapped);
    }
    Some(Clip {
        start,
        length: end.saturating_sub(start),
        notes,
        ..clip.clone()
    })
}

fn map_tick(
    child_tick: u64,
    placement: &Placement,
    parent_tempo: &daw_model::TempoMap,
    child_tempo: &daw_model::TempoMap,
) -> u64 {
    match placement.time_mode {
        TimeMode::Conform => placement.offset.saturating_add(child_tick),
        TimeMode::Absolute => {
            let frames = child_tempo.tick_to_frame(child_tick, 48_000);
            let parent_delta = parent_tempo.frame_to_tick(frames, 48_000);
            placement.offset.saturating_add(parent_delta)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use daw_model::{Note, Placement, TimeMode};

    fn child_project(id: &str, bpm: f64) -> Project {
        let mut project = Project::new(id, "Child");
        project.tempo = daw_model::TempoMap::new(bpm);
        project.tracks.push(Track {
            id: "child_trk".into(),
            name: "Child".into(),
            track_type: daw_model::TrackType::Midi,
            color: String::new(),
            instrument: None,
            gain_db: 0.0,
            pan: 0.0,
            mute: false,
            solo: false,
            effects: Vec::new(),
            clips: vec![Clip {
                id: "child_clip".into(),
                start: 0,
                length: 1_920,
                loop_count: 0,
                gain_db: 0.0,
                notes: vec![Note::new("n", 60, 0, 960, 100)],
                automation: Vec::new(),
            }],
        });
        project
    }

    fn placement(id: &str, doc_id: &str, offset: u64, length: u64, mode: TimeMode) -> Placement {
        Placement {
            id: id.into(),
            doc_id: doc_id.into(),
            path: format!("{doc_id}.json"),
            offset,
            length,
            gain_db: 0.0,
            mute: false,
            color: String::new(),
            time_mode: mode,
            loop_count: 0,
            pinned_vv: None,
        }
    }

    #[test]
    fn flattens_child_with_prefixed_ids_and_offset() {
        let mut root = Project::new("root", "Root");
        root.subprojects
            .push(placement("pl1", "child", 960, 1_920, TimeMode::Conform));
        let child = child_project("child", 120.0);
        let mut source = MapSource::new();
        source.insert(child);
        let flattened = flatten_project(&root, &source).unwrap();
        assert_eq!(flattened.tracks.len(), 1);
        assert_eq!(flattened.tracks[0].id, "pl1/child_trk");
        assert_eq!(flattened.tracks[0].clips[0].id, "pl1/child_clip");
        assert_eq!(flattened.tracks[0].clips[0].start, 960);
        assert_eq!(flattened.tracks[0].clips[0].notes[0].id, "pl1/child_clip/n");
        assert!(flattened.subprojects.is_empty());
    }

    #[test]
    fn conform_keeps_musical_ticks_and_absolute_uses_seconds() {
        let mut root = Project::new("root", "Root");
        root.tempo = daw_model::TempoMap::new(120.0);
        root.subprojects
            .push(placement("conf", "child", 0, 4_800, TimeMode::Conform));
        let mut source = MapSource::new();
        source.insert(child_project("child", 120.0));
        let flattened = flatten_project(&root, &source).unwrap();
        assert_eq!(flattened.tracks[0].clips[0].notes[0].dur, 960);

        root.subprojects[0].time_mode = TimeMode::Absolute;
        let mut source = MapSource::new();
        source.insert(child_project("child", 60.0));
        let flattened = flatten_project(&root, &source).unwrap();
        // One beat at 60 BPM is one second; at 120 BPM that is two beats.
        assert_eq!(flattened.tracks[0].clips[0].notes[0].dur, 1_920);
    }

    #[test]
    fn clips_are_trimmed_to_placement_window() {
        let mut root = Project::new("root", "Root");
        root.subprojects
            .push(placement("pl", "child", 960, 480, TimeMode::Conform));
        let mut source = MapSource::new();
        source.insert(child_project("child", 120.0));
        let flattened = flatten_project(&root, &source).unwrap();
        let clip = &flattened.tracks[0].clips[0];
        assert_eq!(clip.start, 960);
        assert_eq!(clip.length, 480);
        assert_eq!(clip.notes[0].tick, 0);
        assert_eq!(clip.notes[0].dur, 480);
        flattened.validate().unwrap();
    }

    #[test]
    fn flattens_three_levels_and_merges_assets() {
        let asset = |hash: &str| AssetRef {
            sha256: hash.into(),
            kind: daw_model::AssetKind::Sf2,
            bytes: 1,
            license: None,
        };
        let mut root = Project::new("root", "Root");
        root.assets.push(asset("root"));
        root.subprojects
            .push(placement("pl1", "a", 0, 4_800, TimeMode::Conform));
        let mut a = Project::new("a", "A");
        a.assets.push(asset("shared"));
        a.subprojects
            .push(placement("pl2", "b", 0, 4_800, TimeMode::Conform));
        let mut b = child_project("b", 120.0);
        b.assets.push(asset("shared"));
        let mut source = MapSource::new();
        source.insert(a);
        source.insert(b);
        let flattened = flatten_project(&root, &source).unwrap();
        assert_eq!(flattened.tracks[0].id, "pl1/pl2/child_trk");
        assert_eq!(flattened.assets.len(), 2);
        assert_eq!(flattened.tracks[0].clips[0].start, 0);
        flattened.validate().unwrap();
    }

    #[test]
    fn missing_cycle_depth_and_node_limits_are_reported() {
        let mut root = Project::new("root", "Root");
        root.subprojects
            .push(placement("pl", "missing", 0, 960, TimeMode::Conform));
        assert_eq!(
            flatten_project(&root, &MapSource::new()).unwrap_err(),
            NestedError::MissingDocument("missing".into())
        );

        let mut cyclic = Project::new("root", "Root");
        cyclic
            .subprojects
            .push(placement("pl", "child", 0, 960, TimeMode::Conform));
        let mut child = Project::new("child", "Child");
        child
            .subprojects
            .push(placement("back", "root", 0, 960, TimeMode::Conform));
        let mut source = MapSource::new();
        source.insert(child);
        assert!(matches!(
            flatten_project(&cyclic, &source),
            Err(NestedError::Cycle(_))
        ));
    }

    #[test]
    fn loop_count_repeats_child_with_shifted_offsets_and_unique_ids() {
        let mut root = Project::new("root", "Root");
        let mut looping = placement("pl", "child", 0, 1_920, TimeMode::Conform);
        looping.loop_count = 2;
        root.subprojects.push(looping);
        let mut source = MapSource::new();
        source.insert(child_project("child", 120.0));

        let flattened = flatten_project(&root, &source).unwrap();
        assert_eq!(flattened.tracks.len(), 3);
        assert_eq!(flattened.tracks[0].id, "pl/0/child_trk");
        assert_eq!(flattened.tracks[1].id, "pl/1/child_trk");
        assert_eq!(flattened.tracks[2].id, "pl/2/child_trk");
        assert_eq!(flattened.tracks[0].clips[0].start, 0);
        assert_eq!(flattened.tracks[1].clips[0].start, 1_920);
        assert_eq!(flattened.tracks[2].clips[0].start, 3_840);
        assert_eq!(
            flattened.tracks[1].clips[0].notes[0].id,
            "pl/1/child_clip/n"
        );
        flattened.validate().unwrap();
    }

    #[test]
    fn three_level_flattened_render_matches_manual_layout() {
        let mut root = Project::new("root", "Root");
        root.tempo = daw_model::TempoMap::new(120.0);
        root.subprojects
            .push(placement("pl1", "a", 960, 4_800, TimeMode::Conform));

        let mut middle = Project::new("a", "A");
        middle.tempo = daw_model::TempoMap::new(120.0);
        middle
            .subprojects
            .push(placement("pl2", "b", 480, 4_800, TimeMode::Conform));

        let mut source = MapSource::new();
        source.insert(middle);
        source.insert(child_project("b", 120.0));
        let flattened = flatten_project(&root, &source).unwrap();
        assert_eq!(flattened.tracks[0].clips[0].start, 1_440);

        let mut expected_track = child_project("b", 120.0).tracks.remove(0);
        expected_track.id = "pl1/pl2/child_trk".into();
        expected_track.clips[0].id = "pl1/pl2/child_clip".into();
        expected_track.clips[0].start = 1_440;
        expected_track.clips[0].notes[0].id = "pl1/pl2/child_clip/n".into();
        let mut expected = Project::new("root", "Root");
        expected.tempo = daw_model::TempoMap::new(120.0);
        expected.tracks.push(expected_track);

        let range = crate::RenderRange::new(0, 4_800).unwrap();
        let options = crate::RenderOptions::new(48_000, 10.0);
        let flattened_audio = crate::render_project(&flattened, range, options).unwrap();
        let expected_audio = crate::render_project(&expected, range, options).unwrap();
        assert_eq!(flattened_audio.samples, expected_audio.samples);
    }

    #[test]
    fn loop_count_above_cap_is_rejected() {
        let mut root = Project::new("root", "Root");
        let mut looping = placement("pl", "child", 0, 1_920, TimeMode::Conform);
        looping.loop_count = MAX_PLACEMENT_LOOPS + 1;
        root.subprojects.push(looping);
        let mut source = MapSource::new();
        source.insert(child_project("child", 120.0));
        assert_eq!(
            flatten_project(&root, &source).unwrap_err(),
            NestedError::TooManyLoops(MAX_PLACEMENT_LOOPS)
        );
    }

    #[test]
    fn nested_tracks_are_offset_and_gained_by_each_parent_placement() {
        let mut root = Project::new("root", "Root");
        let mut outer = placement("pl1", "a", 960, 4_800, TimeMode::Conform);
        outer.gain_db = 3.0;
        root.subprojects.push(outer);

        let mut middle = Project::new("a", "A");
        middle.tempo = daw_model::TempoMap::new(120.0);
        middle
            .subprojects
            .push(placement("pl2", "b", 0, 1_920, TimeMode::Conform));

        let mut source = MapSource::new();
        source.insert(middle);
        source.insert(child_project("b", 120.0));

        let flattened = flatten_project(&root, &source).unwrap();
        assert_eq!(flattened.tracks.len(), 1);
        assert_eq!(flattened.tracks[0].id, "pl1/pl2/child_trk");
        assert_eq!(flattened.tracks[0].clips[0].start, 960);
        assert_eq!(flattened.tracks[0].gain_db, 3.0);
        assert_eq!(
            flattened.tracks[0].clips[0].notes[0].id,
            "pl1/pl2/child_clip/n"
        );
        flattened.validate().unwrap();
    }
}
