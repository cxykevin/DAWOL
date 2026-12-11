// SPDX-License-Identifier: AGPL-3.0-or-later

//! Capability manifest and expression baking.
//!
//! QuickJS runs in a dedicated worker in the browser; this crate only defines
//! the stable data that crosses that boundary.  Expressions are baked into
//! breakpoints at control rate and never evaluated on the audio thread.

#![forbid(unsafe_code)]

pub mod expr;
pub mod runtime;

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

pub use expr::{bake, BakeContext, ExprError, ParsedExpression, DEFAULT_BAKE_STEP};
pub use runtime::{ScriptAction, ScriptRuntime, ScriptState};

/// Capability granted to a user script or MCP tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Permission {
    #[serde(rename = "project:read")]
    ProjectRead,
    #[serde(rename = "project:write")]
    ProjectWrite,
    #[serde(rename = "notes:write")]
    NotesWrite,
    #[serde(rename = "render:submit")]
    RenderSubmit,
    #[serde(rename = "net:http")]
    Network,
    #[serde(rename = "ui:panel")]
    UiPanel,
}

/// Lifecycle event a script may handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScriptEvent {
    OnLoad,
    OnSave,
    OnTick,
    OnNote,
    OnCommand,
    OnRender,
}

/// One script entry in `scripts/manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptEntry {
    pub id: String,
    pub entry: String,
    pub sha256: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub permissions: BTreeSet<Permission>,
    #[serde(default)]
    pub events: BTreeSet<ScriptEvent>,
}

const fn default_true() -> bool {
    true
}

/// Script manifest stored beside the project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptManifest {
    #[serde(rename = "apiVersion")]
    pub api_version: u32,
    #[serde(default)]
    pub scripts: Vec<ScriptEntry>,
}

impl Default for ScriptManifest {
    fn default() -> Self {
        Self {
            api_version: 1,
            scripts: Vec::new(),
        }
    }
}

impl ScriptManifest {
    /// Validates ids, entry names and hashes.
    pub fn validate(&self) -> Result<(), ScriptError> {
        if self.api_version == 0 {
            return Err(ScriptError::InvalidApiVersion);
        }
        let mut ids = BTreeSet::new();
        for script in &self.scripts {
            if script.id.trim().is_empty() || script.entry.trim().is_empty() {
                return Err(ScriptError::EmptyId);
            }
            if script.entry.contains("..") || script.entry.starts_with('/') {
                return Err(ScriptError::InvalidEntry(script.entry.clone()));
            }
            if script.sha256.len() != 64 || !script.sha256.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(ScriptError::InvalidHash(script.sha256.clone()));
            }
            if !ids.insert(script.id.as_str()) {
                return Err(ScriptError::Duplicate(script.id.clone()));
            }
        }
        Ok(())
    }
}

/// A JS expression attached to a property.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Expression {
    pub source: String,
    #[serde(rename = "apiVersion", default = "default_api_version")]
    pub api_version: u32,
}

const fn default_api_version() -> u32 {
    1
}

impl Expression {
    #[must_use]
    pub fn new(source: impl Into<String>) -> Self {
        Self {
            source: source.into(),
            api_version: default_api_version(),
        }
    }
}

/// Deterministic control-rate bake used by the M0 UI.
///
/// The real QuickJS adapter replaces this with evaluated breakpoints; the
/// signature and the "no audio thread" rule stay the same.
#[must_use]
pub fn bake_stub(source: &str, start_tick: u64, end_tick: u64, step: u64) -> Vec<(u64, f32)> {
    if step == 0 || start_tick >= end_tick {
        return Vec::new();
    }
    let seed = source.bytes().fold(0_u32, |acc, byte| {
        acc.wrapping_mul(31).wrapping_add(u32::from(byte))
    });
    (start_tick..end_tick)
        .step_by(step as usize)
        .map(|tick| {
            let phase = (tick as f32 * 0.01) + seed as f32 * 0.0001;
            (tick, phase.sin() * 0.5 + 0.5)
        })
        .collect()
}

/// Script validation error.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ScriptError {
    #[error("apiVersion must be non-zero")]
    InvalidApiVersion,
    #[error("script id or entry is empty")]
    EmptyId,
    #[error("script entry escapes the scripts directory: {0}")]
    InvalidEntry(String),
    #[error("invalid sha256: {0}")]
    InvalidHash(String),
    #[error("duplicate script id: {0}")]
    Duplicate(String),
    #[error("script is disabled: {0}")]
    Disabled(String),
    #[error("script is already loaded in the runtime: {0}")]
    DuplicateRuntime(String),
    #[error("script source hash mismatch: expected {expected}, got {actual}")]
    HashMismatch { expected: String, actual: String },
    #[error("invalid script lifecycle transition: {0}")]
    InvalidTransition(String),
    #[error("unknown script: {0}")]
    UnknownScript(String),
    #[error("script is not running: {0}")]
    NotRunning(String),
    #[error("script is not subscribed to event: {0:?}")]
    EventNotSubscribed(ScriptEvent),
    #[error("script lacks permission: {0:?}")]
    MissingPermission(Permission),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str) -> ScriptEntry {
        ScriptEntry {
            id: id.to_string(),
            entry: format!("{id}.js"),
            sha256: "a".repeat(64),
            enabled: true,
            permissions: BTreeSet::from([Permission::ProjectRead, Permission::NotesWrite]),
            events: BTreeSet::from([ScriptEvent::OnLoad]),
        }
    }

    #[test]
    fn manifest_round_trips_and_validates() {
        let manifest = ScriptManifest {
            api_version: 1,
            scripts: vec![entry("humanize")],
        };
        manifest.validate().unwrap();
        let json = serde_json::to_string(&manifest).unwrap();
        let back: ScriptManifest = serde_json::from_str(&json).unwrap();
        assert_eq!(manifest, back);
        assert!(json.contains("\"project:read\""));
    }

    #[test]
    fn rejects_bad_entries_and_duplicates() {
        let mut manifest = ScriptManifest {
            api_version: 1,
            scripts: vec![entry("a")],
        };
        manifest.scripts[0].entry = "../escape.js".to_string();
        assert!(matches!(
            manifest.validate(),
            Err(ScriptError::InvalidEntry(_))
        ));
        manifest.scripts[0].entry = "a.js".to_string();
        manifest.scripts.push(entry("a"));
        assert!(matches!(
            manifest.validate(),
            Err(ScriptError::Duplicate(_))
        ));
    }

    #[test]
    fn bake_is_deterministic_and_bounded() {
        let a = bake_stub("Math.sin(tick)", 0, 960, 120);
        let b = bake_stub("Math.sin(tick)", 0, 960, 120);
        assert_eq!(a, b);
        assert_eq!(a.len(), 8);
        assert!(a.iter().all(|(_, value)| (0.0..=1.0).contains(value)));
        assert!(bake_stub("x", 0, 1, 0).is_empty());
    }
}
