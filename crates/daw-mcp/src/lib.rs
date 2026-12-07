// SPDX-License-Identifier: AGPL-3.0-or-later

//! MCP tool registry.
//!
//! The manifest in `contracts/mcp/tools.v1.json` is the single source of
//! truth.  This crate parses it and enforces scopes; transports (browser
//! `navigator.modelContext`, server JSON-RPC) live in `daw-app` / `dawd`.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Stable scope names used by tokens and tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Scope {
    #[serde(rename = "project:ro")]
    ProjectRead,
    #[serde(rename = "project:rw")]
    ProjectWrite,
    #[serde(rename = "dav:ro")]
    DavRead,
    #[serde(rename = "collab:ro")]
    CollabRead,
    #[serde(rename = "collab:rw")]
    CollabWrite,
    #[serde(rename = "render:ro")]
    RenderRead,
    #[serde(rename = "render:rw")]
    RenderWrite,
    #[serde(rename = "share:rw")]
    ShareWrite,
    #[serde(rename = "asset:rw")]
    AssetWrite,
}

impl Scope {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ProjectRead => "project:ro",
            Self::ProjectWrite => "project:rw",
            Self::DavRead => "dav:ro",
            Self::CollabRead => "collab:ro",
            Self::CollabWrite => "collab:rw",
            Self::RenderRead => "render:ro",
            Self::RenderWrite => "render:rw",
            Self::ShareWrite => "share:rw",
            Self::AssetWrite => "asset:rw",
        }
    }
}

/// One tool declaration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub scope: Scope,
    #[serde(rename = "inputSchema", default)]
    pub input_schema: Value,
}

/// Tool registry.
#[derive(Debug, Clone, Default)]
pub struct ToolRegistry {
    tools: BTreeMap<String, ToolSpec>,
}

impl ToolRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Parses `{"tools": [...]}` from the checked-in contract.
    pub fn from_json(json: &str) -> Result<Self, McpError> {
        let value: Value = serde_json::from_str(json).map_err(McpError::Json)?;
        let tools = value
            .get("tools")
            .and_then(Value::as_array)
            .ok_or(McpError::MissingTools)?;
        let mut registry = Self::new();
        for tool in tools {
            let spec: ToolSpec = serde_json::from_value(tool.clone()).map_err(McpError::Json)?;
            registry.register(spec)?;
        }
        Ok(registry)
    }

    /// Registers a tool, rejecting duplicate names.
    pub fn register(&mut self, spec: ToolSpec) -> Result<(), McpError> {
        if spec.name.trim().is_empty() {
            return Err(McpError::EmptyName);
        }
        if self.tools.contains_key(&spec.name) {
            return Err(McpError::Duplicate(spec.name));
        }
        self.tools.insert(spec.name.clone(), spec);
        Ok(())
    }

    #[must_use]
    pub fn get(&self, name: &str) -> Option<&ToolSpec> {
        self.tools.get(name)
    }

    #[must_use]
    pub fn list(&self) -> Vec<&ToolSpec> {
        self.tools.values().collect()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.tools.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }

    /// M0 has no side-effecting handlers; the transport returns a stable error
    /// so clients can exercise the contract without mutating anything.
    pub fn call(&self, name: &str, _args: &Value) -> Result<Value, McpError> {
        match self.get(name) {
            Some(_) => Err(McpError::NotImplemented(name.to_string())),
            None => Err(McpError::UnknownTool(name.to_string())),
        }
    }
}

/// MCP registry errors.
#[derive(Debug, thiserror::Error)]
pub enum McpError {
    #[error("invalid manifest JSON: {0}")]
    Json(serde_json::Error),
    #[error("manifest has no tools array")]
    MissingTools,
    #[error("tool name must not be empty")]
    EmptyName,
    #[error("duplicate tool: {0}")]
    Duplicate(String),
    #[error("unknown tool: {0}")]
    UnknownTool(String),
    #[error("tool is not implemented in M0: {0}")]
    NotImplemented(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &str = r#"{
      "version": 1,
      "tools": [
        {"name":"project.list","description":"list","scope":"project:ro","inputSchema":{"type":"object"}},
        {"name":"render.submit","scope":"render:rw","inputSchema":{}}
      ]
    }"#;

    #[test]
    fn parses_contract_manifest() {
        let registry = ToolRegistry::from_json(MANIFEST).unwrap();
        assert_eq!(registry.len(), 2);
        assert_eq!(
            registry.get("render.submit").unwrap().scope,
            Scope::RenderWrite
        );
        assert!(matches!(
            registry.call("project.list", &Value::Null),
            Err(McpError::NotImplemented(_))
        ));
        assert!(matches!(
            registry.call("missing", &Value::Null),
            Err(McpError::UnknownTool(_))
        ));
    }

    #[test]
    fn rejects_duplicates_and_empty_names() {
        let mut registry = ToolRegistry::new();
        let spec = ToolSpec {
            name: "a".to_string(),
            description: String::new(),
            scope: Scope::ProjectRead,
            input_schema: Value::Null,
        };
        registry.register(spec.clone()).unwrap();
        assert!(matches!(
            registry.register(spec),
            Err(McpError::Duplicate(_))
        ));
        assert!(matches!(
            registry.register(ToolSpec {
                name: "  ".to_string(),
                description: String::new(),
                scope: Scope::ProjectRead,
                input_schema: Value::Null,
            }),
            Err(McpError::EmptyName)
        ));
    }

    #[test]
    fn scopes_are_stable_strings() {
        assert_eq!(Scope::ProjectWrite.as_str(), "project:rw");
        assert_eq!(Scope::AssetWrite.as_str(), "asset:rw");
    }
}
