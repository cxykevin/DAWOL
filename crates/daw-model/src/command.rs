// SPDX-License-Identifier: AGPL-3.0-or-later

//! Undoable editing commands.
//!
//! M0 keeps whole-project snapshots.  This is intentionally simple: it makes
//! collaborative undo semantics explicit (only local commands enter the stack)
//! and is replaced by CRDT transactions in M1 without changing callers.

use crate::project::{Clip, Note, Project, ProjectError};

/// A local editing command.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    AddNote {
        track_id: String,
        clip_id: String,
        note: Note,
    },
    RemoveNote {
        track_id: String,
        clip_id: String,
        note_id: String,
    },
    SetNoteVelocity {
        track_id: String,
        clip_id: String,
        note_id: String,
        velocity: u8,
    },
    MoveClip {
        track_id: String,
        clip_id: String,
        start: u64,
    },
    SetPlacementGain {
        placement_id: String,
        gain_db: f32,
    },
}

impl Command {
    /// Applies the command to a project.
    pub fn apply(&self, project: &mut Project) -> Result<(), ProjectError> {
        match self {
            Self::AddNote {
                track_id,
                clip_id,
                note,
            } => {
                let clip = find_clip_mut(project, track_id, clip_id)?;
                if clip.notes.iter().any(|existing| existing.id == note.id) {
                    return Err(ProjectError::DuplicateNote(note.id.clone()));
                }
                clip.notes.push(note.clone());
                Ok(())
            }
            Self::RemoveNote {
                track_id,
                clip_id,
                note_id,
            } => {
                let clip = find_clip_mut(project, track_id, clip_id)?;
                let before = clip.notes.len();
                clip.notes
                    .retain(|note| note.id.as_str() != note_id.as_str());
                if before == clip.notes.len() {
                    return Err(ProjectError::NoteNotFound(note_id.clone()));
                }
                Ok(())
            }
            Self::SetNoteVelocity {
                track_id,
                clip_id,
                note_id,
                velocity,
            } => {
                if *velocity == 0 || *velocity > 127 {
                    return Err(ProjectError::InvalidVelocity(*velocity));
                }
                let clip = find_clip_mut(project, track_id, clip_id)?;
                let note = clip
                    .notes
                    .iter_mut()
                    .find(|note| note.id == *note_id)
                    .ok_or_else(|| ProjectError::NoteNotFound(note_id.clone()))?;
                note.velocity = *velocity;
                Ok(())
            }
            Self::MoveClip {
                track_id,
                clip_id,
                start,
            } => {
                let clip = find_clip_mut(project, track_id, clip_id)?;
                clip.start = *start;
                Ok(())
            }
            Self::SetPlacementGain {
                placement_id,
                gain_db,
            } => {
                let placement = project
                    .subprojects
                    .iter_mut()
                    .find(|placement| placement.id == *placement_id)
                    .ok_or_else(|| ProjectError::PlacementNotFound(placement_id.clone()))?;
                placement.gain_db = *gain_db;
                Ok(())
            }
        }
    }
}

fn find_clip_mut<'a>(
    project: &'a mut Project,
    track_id: &str,
    clip_id: &str,
) -> Result<&'a mut Clip, ProjectError> {
    let track = project
        .tracks
        .iter_mut()
        .find(|track| track.id == track_id)
        .ok_or_else(|| ProjectError::TrackNotFound(track_id.to_string()))?;
    track
        .clips
        .iter_mut()
        .find(|clip| clip.id == clip_id)
        .ok_or_else(|| ProjectError::ClipNotFound(clip_id.to_string()))
}

/// Local undo/redo stack.  Remote operations never enter this stack.
#[derive(Debug, Default)]
pub struct UndoStack {
    undo: Vec<Project>,
    redo: Vec<Project>,
}

impl UndoStack {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Applies a command and records the previous state.
    pub fn apply(&mut self, project: &mut Project, command: Command) -> Result<(), ProjectError> {
        let before = project.clone();
        command.apply(project)?;
        project.rev = project.rev.saturating_add(1);
        self.undo.push(before);
        self.redo.clear();
        Ok(())
    }

    /// Undoes the last local command, if any.
    pub fn undo(&mut self, project: &mut Project) -> bool {
        let Some(previous) = self.undo.pop() else {
            return false;
        };
        self.redo.push(project.clone());
        *project = previous;
        true
    }

    /// Redoes the last undone command, if any.
    pub fn redo(&mut self, project: &mut Project) -> bool {
        let Some(next) = self.redo.pop() else {
            return false;
        };
        self.undo.push(project.clone());
        *project = next;
        true
    }

    #[must_use]
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    #[must_use]
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::Project;

    #[test]
    fn add_undo_redo_round_trip() {
        let mut project = Project::demo();
        let mut stack = UndoStack::new();
        let before = project.tracks[0].clips[0].notes.len();
        stack
            .apply(
                &mut project,
                Command::AddNote {
                    track_id: "trk_drums".to_string(),
                    clip_id: "clp_a".to_string(),
                    note: Note::new("n5", 60, 1_920, 240, 100),
                },
            )
            .unwrap();
        assert_eq!(project.tracks[0].clips[0].notes.len(), before + 1);
        assert!(stack.undo(&mut project));
        assert_eq!(project.tracks[0].clips[0].notes.len(), before);
        assert!(stack.redo(&mut project));
        assert_eq!(project.tracks[0].clips[0].notes.len(), before + 1);
    }

    #[test]
    fn velocity_command_validates_range() {
        let mut project = Project::demo();
        assert!(matches!(
            Command::SetNoteVelocity {
                track_id: "trk_drums".to_string(),
                clip_id: "clp_a".to_string(),
                note_id: "n1".to_string(),
                velocity: 0,
            }
            .apply(&mut project),
            Err(ProjectError::InvalidVelocity(0))
        ));
    }

    #[test]
    fn placement_gain_is_undoable() {
        let mut project = Project::demo();
        project.subprojects.push(crate::project::Placement {
            id: "p1".to_string(),
            doc_id: "sub".to_string(),
            path: "sub/project.json".to_string(),
            offset: 0,
            length: 960,
            gain_db: 0.0,
            mute: false,
            color: String::new(),
            time_mode: crate::project::TimeMode::Conform,
            loop_count: 0,
            pinned_vv: None,
        });
        let mut stack = UndoStack::new();
        stack
            .apply(
                &mut project,
                Command::SetPlacementGain {
                    placement_id: "p1".to_string(),
                    gain_db: -6.0,
                },
            )
            .unwrap();
        assert_eq!(project.subprojects[0].gain_db, -6.0);
        stack.undo(&mut project);
        assert_eq!(project.subprojects[0].gain_db, 0.0);
    }
}
