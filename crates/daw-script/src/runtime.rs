// SPDX-License-Identifier: AGPL-3.0-or-later

//! Script lifecycle and capability enforcement.
//!
//! QuickJS itself is not embedded here. This module owns the deterministic
//! state machine and the permission/event checks that run before a worker is
//! asked to execute script code. Source bytes are hash-verified before load.

use std::collections::BTreeMap;

use sha2::{Digest, Sha256};

use crate::{Permission, ScriptEntry, ScriptError, ScriptEvent};

/// Lifecycle state of one loaded script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptState {
    Idle,
    Loaded,
    Running,
    Suspended,
    Failed(String),
}

/// A host action that needs a capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptAction {
    ReadProject,
    WriteProject,
    WriteNotes,
    SubmitRender,
    Http,
    ShowPanel,
}

impl ScriptAction {
    #[must_use]
    pub const fn permission(self) -> Permission {
        match self {
            Self::ReadProject => Permission::ProjectRead,
            Self::WriteProject => Permission::ProjectWrite,
            Self::WriteNotes => Permission::NotesWrite,
            Self::SubmitRender => Permission::RenderSubmit,
            Self::Http => Permission::Network,
            Self::ShowPanel => Permission::UiPanel,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RuntimeEntry {
    state: ScriptState,
    permissions: std::collections::BTreeSet<Permission>,
    events: std::collections::BTreeSet<ScriptEvent>,
}

/// Per-document script runtime metadata.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScriptRuntime {
    entries: BTreeMap<String, RuntimeEntry>,
}

impl ScriptRuntime {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Verifies the source hash and inserts a loaded script.
    pub fn load(&mut self, entry: &ScriptEntry, source: &[u8]) -> Result<(), ScriptError> {
        if !entry.enabled {
            return Err(ScriptError::Disabled(entry.id.clone()));
        }
        if self.entries.contains_key(&entry.id) {
            return Err(ScriptError::DuplicateRuntime(entry.id.clone()));
        }
        let actual = hex::encode(Sha256::digest(source));
        if actual != entry.sha256 {
            return Err(ScriptError::HashMismatch {
                expected: entry.sha256.clone(),
                actual,
            });
        }
        self.entries.insert(
            entry.id.clone(),
            RuntimeEntry {
                state: ScriptState::Loaded,
                permissions: entry.permissions.clone(),
                events: entry.events.clone(),
            },
        );
        Ok(())
    }

    #[must_use]
    pub fn state(&self, id: &str) -> Option<&ScriptState> {
        self.entries.get(id).map(|entry| &entry.state)
    }

    pub fn start(&mut self, id: &str) -> Result<(), ScriptError> {
        let entry = self.entry_mut(id)?;
        match entry.state {
            ScriptState::Loaded => {
                entry.state = ScriptState::Running;
                Ok(())
            }
            ScriptState::Running => Ok(()),
            _ => Err(ScriptError::InvalidTransition(id.to_string())),
        }
    }

    pub fn suspend(&mut self, id: &str) -> Result<(), ScriptError> {
        let entry = self.entry_mut(id)?;
        if entry.state != ScriptState::Running {
            return Err(ScriptError::InvalidTransition(id.to_string()));
        }
        entry.state = ScriptState::Suspended;
        Ok(())
    }

    pub fn resume(&mut self, id: &str) -> Result<(), ScriptError> {
        let entry = self.entry_mut(id)?;
        if entry.state != ScriptState::Suspended {
            return Err(ScriptError::InvalidTransition(id.to_string()));
        }
        entry.state = ScriptState::Running;
        Ok(())
    }

    pub fn stop(&mut self, id: &str) -> Result<(), ScriptError> {
        let entry = self.entry_mut(id)?;
        match entry.state {
            ScriptState::Running | ScriptState::Suspended => {
                entry.state = ScriptState::Loaded;
                Ok(())
            }
            _ => Err(ScriptError::InvalidTransition(id.to_string())),
        }
    }

    pub fn unload(&mut self, id: &str) -> Result<(), ScriptError> {
        self.entries
            .remove(id)
            .map(|_| ())
            .ok_or_else(|| ScriptError::UnknownScript(id.to_string()))
    }

    pub fn mark_failed(&mut self, id: &str, reason: impl Into<String>) -> Result<(), ScriptError> {
        let entry = self.entry_mut(id)?;
        entry.state = ScriptState::Failed(reason.into());
        Ok(())
    }

    /// Checks that a running script subscribed to `event` and holds the
    /// capability required by `action`.
    pub fn invoke(
        &self,
        id: &str,
        event: ScriptEvent,
        action: ScriptAction,
    ) -> Result<(), ScriptError> {
        let entry = self
            .entries
            .get(id)
            .ok_or_else(|| ScriptError::UnknownScript(id.to_string()))?;
        if entry.state != ScriptState::Running {
            return Err(ScriptError::NotRunning(id.to_string()));
        }
        if !entry.events.contains(&event) {
            return Err(ScriptError::EventNotSubscribed(event));
        }
        let permission = action.permission();
        if !entry.permissions.contains(&permission) {
            return Err(ScriptError::MissingPermission(permission));
        }
        Ok(())
    }

    fn entry_mut(&mut self, id: &str) -> Result<&mut RuntimeEntry, ScriptError> {
        self.entries
            .get_mut(id)
            .ok_or_else(|| ScriptError::UnknownScript(id.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    fn entry(id: &str, source: &[u8]) -> ScriptEntry {
        ScriptEntry {
            id: id.to_string(),
            entry: format!("{id}.js"),
            sha256: hex::encode(Sha256::digest(source)),
            enabled: true,
            permissions: BTreeSet::from([Permission::ProjectRead, Permission::NotesWrite]),
            events: BTreeSet::from([ScriptEvent::OnLoad, ScriptEvent::OnTick]),
        }
    }

    #[test]
    fn lifecycle_transitions_and_capability_checks() {
        let source = b"register('demo')";
        let script = entry("demo", source);
        let mut runtime = ScriptRuntime::new();
        runtime.load(&script, source).unwrap();
        assert_eq!(runtime.state("demo"), Some(&ScriptState::Loaded));
        assert_eq!(
            runtime.invoke("demo", ScriptEvent::OnLoad, ScriptAction::ReadProject),
            Err(ScriptError::NotRunning("demo".into()))
        );

        runtime.start("demo").unwrap();
        assert!(runtime
            .invoke("demo", ScriptEvent::OnLoad, ScriptAction::ReadProject)
            .is_ok());
        assert_eq!(
            runtime.invoke("demo", ScriptEvent::OnLoad, ScriptAction::WriteProject),
            Err(ScriptError::MissingPermission(Permission::ProjectWrite))
        );
        assert_eq!(
            runtime.invoke("demo", ScriptEvent::OnSave, ScriptAction::ReadProject),
            Err(ScriptError::EventNotSubscribed(ScriptEvent::OnSave))
        );

        runtime.suspend("demo").unwrap();
        assert_eq!(
            runtime.invoke("demo", ScriptEvent::OnTick, ScriptAction::WriteNotes),
            Err(ScriptError::NotRunning("demo".into()))
        );
        runtime.resume("demo").unwrap();
        runtime.stop("demo").unwrap();
        assert_eq!(runtime.state("demo"), Some(&ScriptState::Loaded));
        runtime.unload("demo").unwrap();
        assert_eq!(runtime.state("demo"), None);
    }

    #[test]
    fn load_rejects_bad_hash_duplicate_and_disabled_entries() {
        let source = b"alert(1)";
        let script = entry("demo", source);
        let mut runtime = ScriptRuntime::new();
        assert!(matches!(
            runtime.load(&script, b"different"),
            Err(ScriptError::HashMismatch { .. })
        ));
        runtime.load(&script, source).unwrap();
        assert_eq!(
            runtime.load(&script, source),
            Err(ScriptError::DuplicateRuntime("demo".into()))
        );

        let mut disabled = script.clone();
        disabled.id = "off".into();
        disabled.enabled = false;
        assert_eq!(
            runtime.load(&disabled, source),
            Err(ScriptError::Disabled("off".into()))
        );
    }

    #[test]
    fn every_action_maps_to_its_declared_permission() {
        let pairs = [
            (ScriptAction::ReadProject, Permission::ProjectRead),
            (ScriptAction::WriteProject, Permission::ProjectWrite),
            (ScriptAction::WriteNotes, Permission::NotesWrite),
            (ScriptAction::SubmitRender, Permission::RenderSubmit),
            (ScriptAction::Http, Permission::Network),
            (ScriptAction::ShowPanel, Permission::UiPanel),
        ];
        for (action, permission) in pairs {
            assert_eq!(action.permission(), permission);
        }
    }
}
