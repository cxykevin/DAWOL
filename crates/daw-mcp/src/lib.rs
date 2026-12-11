// SPDX-License-Identifier: AGPL-3.0-or-later

//! MCP tool registry.
//!
//! The manifest in `contracts/mcp/tools.v1.json` is the single source of
//! truth.  This crate parses it and enforces scopes; transports (browser
//! `navigator.modelContext`, server JSON-RPC) live in `daw-app` / `dawd`.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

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

/// Runtime capability/confirmation context for one tool call.
#[derive(Debug, Clone, Default)]
pub struct CallContext {
    pub scopes: BTreeSet<Scope>,
    pub confirmed: bool,
    pub base_vv: Option<String>,
    pub idempotency_key: Option<String>,
}

impl CallContext {
    #[must_use]
    pub fn with_scopes(scopes: impl IntoIterator<Item = Scope>) -> Self {
        Self {
            scopes: scopes.into_iter().collect(),
            ..Self::default()
        }
    }

    #[must_use]
    pub fn confirmed(mut self, confirmed: bool) -> Self {
        self.confirmed = confirmed;
        self
    }

    #[must_use]
    pub fn with_base_vv(mut self, vv: impl Into<String>) -> Self {
        self.base_vv = Some(vv.into());
        self
    }

    #[must_use]
    pub fn with_idempotency_key(mut self, key: impl Into<String>) -> Self {
        self.idempotency_key = Some(key.into());
        self
    }
}

/// Sanitized audit outcome. Arguments are never stored; only their top-level
/// keys and the idempotency key are retained for diagnostics.
#[derive(Debug, Clone, PartialEq)]
pub enum AuditOutcome {
    Ok(Value),
    Cached(Value),
    Denied(String),
    Failed(String),
}

/// One append-only audit entry produced by `McpServer`.
#[derive(Debug, Clone, PartialEq)]
pub struct AuditEntry {
    pub seq: u64,
    pub tool: String,
    pub scope: Scope,
    pub allowed: bool,
    pub confirmed: bool,
    pub idempotency_key: Option<String>,
    pub arg_keys: Vec<String>,
    pub outcome: AuditOutcome,
}

type Handler = Box<dyn Fn(&Value) -> Result<Value, McpError> + Send + Sync>;

/// Registry plus scope/confirmation/idempotency enforcement and an in-memory
/// audit trail. Transports (browser WebMCP, JSON-RPC) only forward here.
pub struct McpServer {
    registry: ToolRegistry,
    handlers: BTreeMap<String, Handler>,
    audit: Vec<AuditEntry>,
    idempotency: BTreeMap<String, (String, Value)>,
    next_seq: u64,
    audit_limit: usize,
}

impl McpServer {
    #[must_use]
    pub fn new(registry: ToolRegistry) -> Self {
        Self {
            registry,
            handlers: BTreeMap::new(),
            audit: Vec::new(),
            idempotency: BTreeMap::new(),
            next_seq: 1,
            audit_limit: 256,
        }
    }

    pub fn set_audit_limit(&mut self, limit: usize) {
        self.audit_limit = limit.max(1);
        while self.audit.len() > self.audit_limit {
            self.audit.remove(0);
        }
    }

    #[must_use]
    pub fn registry(&self) -> &ToolRegistry {
        &self.registry
    }

    #[must_use]
    pub fn audit(&self) -> &[AuditEntry] {
        &self.audit
    }

    pub fn register_handler(
        &mut self,
        name: impl Into<String>,
        handler: impl Fn(&Value) -> Result<Value, McpError> + Send + Sync + 'static,
    ) {
        self.handlers.insert(name.into(), Box::new(handler));
    }

    /// Dispatches a tool call with scope, confirmation, `baseVV` and
    /// idempotency checks. The returned value is the handler result.
    pub fn call(&mut self, name: &str, args: &Value, ctx: &CallContext) -> Result<Value, McpError> {
        let Some(spec) = self.registry.get(name).cloned() else {
            return Err(McpError::UnknownTool(name.to_string()));
        };
        let arg_keys = args
            .as_object()
            .map(|object| object.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        let allowed = ctx.scopes.contains(&spec.scope);
        if !allowed {
            self.push_audit(
                name,
                spec.scope,
                false,
                ctx,
                arg_keys,
                AuditOutcome::Denied("missing scope".into()),
            );
            return Err(McpError::ScopeDenied {
                tool: name.to_string(),
                scope: spec.scope,
            });
        }
        if spec.scope.is_write() && !ctx.confirmed {
            self.push_audit(
                name,
                spec.scope,
                true,
                ctx,
                arg_keys,
                AuditOutcome::Denied("confirmation required".into()),
            );
            return Err(McpError::ConfirmationRequired(name.to_string()));
        }
        if name == "project.patch" {
            if ctx.base_vv.as_deref().unwrap_or_default().trim().is_empty() {
                self.push_audit(
                    name,
                    spec.scope,
                    true,
                    ctx,
                    arg_keys,
                    AuditOutcome::Denied("missing baseVV".into()),
                );
                return Err(McpError::MissingBaseVv);
            }
            if ctx
                .idempotency_key
                .as_deref()
                .unwrap_or_default()
                .trim()
                .is_empty()
            {
                self.push_audit(
                    name,
                    spec.scope,
                    true,
                    ctx,
                    arg_keys,
                    AuditOutcome::Denied("missing idempotency key".into()),
                );
                return Err(McpError::MissingIdempotencyKey);
            }
        }

        let canonical_args = serde_json::to_string(args).unwrap_or_default();
        if let Some(key) = ctx.idempotency_key.as_deref().filter(|key| !key.is_empty()) {
            let cache_key = format!("{name}\u{1f}{key}");
            let cached = self
                .idempotency
                .get(&cache_key)
                .map(|(cached_args, value)| (cached_args.clone(), value.clone()));
            if let Some((cached_args, value)) = cached {
                if cached_args == canonical_args {
                    self.push_audit(
                        name,
                        spec.scope,
                        true,
                        ctx,
                        arg_keys,
                        AuditOutcome::Cached(value.clone()),
                    );
                    return Ok(value);
                }
                self.push_audit(
                    name,
                    spec.scope,
                    true,
                    ctx,
                    arg_keys,
                    AuditOutcome::Denied("idempotency key reused with different args".into()),
                );
                return Err(McpError::IdempotencyConflict(key.to_string()));
            }
        }

        let Some(handler) = self.handlers.get(name) else {
            self.push_audit(
                name,
                spec.scope,
                true,
                ctx,
                arg_keys,
                AuditOutcome::Failed("handler missing".into()),
            );
            return Err(McpError::HandlerMissing(name.to_string()));
        };
        let result = handler(args);
        match &result {
            Ok(value) => {
                self.push_audit(
                    name,
                    spec.scope,
                    true,
                    ctx,
                    arg_keys,
                    AuditOutcome::Ok(value.clone()),
                );
                if let Some(key) = ctx.idempotency_key.as_deref().filter(|key| !key.is_empty()) {
                    self.idempotency.insert(
                        format!("{name}\u{1f}{key}"),
                        (canonical_args, value.clone()),
                    );
                }
            }
            Err(error) => {
                self.push_audit(
                    name,
                    spec.scope,
                    true,
                    ctx,
                    arg_keys,
                    AuditOutcome::Failed(error.to_string()),
                );
            }
        }
        result
    }

    /// Minimal JSON-RPC 2.0 adapter for local tests and the future server.
    ///
    /// Supported methods: `tools/list` and `tools/call`. Tool results are
    /// wrapped in the MCP `content` shape; errors use JSON-RPC codes.
    pub fn handle_json_rpc(&mut self, request: &Value, ctx: &CallContext) -> Value {
        let id = request.get("id").cloned().unwrap_or(Value::Null);
        let Some(method) = request.get("method").and_then(Value::as_str) else {
            return json_rpc_error(id, -32600, "invalid request: missing method");
        };
        match method {
            "tools/list" => {
                let tools = self
                    .registry
                    .list()
                    .into_iter()
                    .map(|spec| serde_json::to_value(spec).unwrap_or(Value::Null))
                    .collect::<Vec<_>>();
                serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": { "tools": tools }
                })
            }
            "tools/call" => {
                let Some(params) = request.get("params") else {
                    return json_rpc_error(id, -32602, "missing params");
                };
                let Some(name) = params.get("name").and_then(Value::as_str) else {
                    return json_rpc_error(id, -32602, "missing tool name");
                };
                let args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
                match self.call(name, &args, ctx) {
                    Ok(value) => serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "content": [{"type": "text", "text": value.to_string()}],
                            "isError": false
                        }
                    }),
                    Err(error) => {
                        let code = match error {
                            McpError::UnknownTool(_) => -32601,
                            McpError::ScopeDenied { .. }
                            | McpError::ConfirmationRequired(_)
                            | McpError::MissingBaseVv
                            | McpError::MissingIdempotencyKey
                            | McpError::IdempotencyConflict(_) => -32001,
                            _ => -32603,
                        };
                        json_rpc_error(id, code, &error.to_string())
                    }
                }
            }
            _ => json_rpc_error(id, -32601, "method not found"),
        }
    }

    fn push_audit(
        &mut self,
        tool: &str,
        scope: Scope,
        allowed: bool,
        ctx: &CallContext,
        arg_keys: Vec<String>,
        outcome: AuditOutcome,
    ) {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        self.audit.push(AuditEntry {
            seq,
            tool: tool.to_string(),
            scope,
            allowed,
            confirmed: ctx.confirmed,
            idempotency_key: ctx.idempotency_key.clone(),
            arg_keys,
            outcome,
        });
        while self.audit.len() > self.audit_limit {
            self.audit.remove(0);
        }
    }
}

fn json_rpc_error(id: Value, code: i64, message: &str) -> Value {
    serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message }
    })
}

impl Scope {
    #[must_use]
    pub fn is_write(self) -> bool {
        !matches!(
            self,
            Self::ProjectRead | Self::DavRead | Self::CollabRead | Self::RenderRead
        )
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
    #[error("missing scope {scope:?} for tool {tool}")]
    ScopeDenied { tool: String, scope: Scope },
    #[error("tool {0} is a write and requires explicit confirmation")]
    ConfirmationRequired(String),
    #[error("project.patch requires a non-empty baseVV")]
    MissingBaseVv,
    #[error("project.patch requires a non-empty idempotencyKey")]
    MissingIdempotencyKey,
    #[error("idempotency key {0} was reused with different arguments")]
    IdempotencyConflict(String),
    #[error("tool handler missing: {0}")]
    HandlerMissing(String),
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

    fn server_with_handlers() -> (McpServer, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        let registry = ToolRegistry::from_json(
            r#"{
              "tools": [
                {"name":"project.list","scope":"project:ro","inputSchema":{}},
                {"name":"project.patch","scope":"project:rw","inputSchema":{}}
              ]
            }"#,
        )
        .unwrap();
        let mut server = McpServer::new(registry);
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        server.register_handler("project.list", |_| {
            Ok(serde_json::json!({"projects":["p1"]}))
        });
        let counter = calls.clone();
        server.register_handler("project.patch", move |args| {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(serde_json::json!({"rev": 2, "patch": args.get("patch").cloned()}))
        });
        (server, calls)
    }

    #[test]
    fn enforces_scopes_confirmation_and_patch_guards() {
        let (mut server, calls) = server_with_handlers();
        let list_args = serde_json::json!({});
        assert!(matches!(
            server.call("project.list", &list_args, &CallContext::default()),
            Err(McpError::ScopeDenied { .. })
        ));
        let read_ctx = CallContext::with_scopes([Scope::ProjectRead]);
        assert!(server.call("project.list", &list_args, &read_ctx).is_ok());

        let patch_args = serde_json::json!({"docId":"p1","baseVV":"vv1","patch":{}});
        let write_ctx = CallContext::with_scopes([Scope::ProjectWrite]);
        assert!(matches!(
            server.call("project.patch", &patch_args, &write_ctx),
            Err(McpError::ConfirmationRequired(_))
        ));
        assert!(matches!(
            server.call(
                "project.patch",
                &patch_args,
                &write_ctx.clone().confirmed(true)
            ),
            Err(McpError::MissingBaseVv)
        ));
        let with_vv = write_ctx.clone().confirmed(true).with_base_vv("vv1");
        assert!(matches!(
            server.call("project.patch", &patch_args, &with_vv),
            Err(McpError::MissingIdempotencyKey)
        ));
        let ready = with_vv.with_idempotency_key("idem-1");
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        let value = server.call("project.patch", &patch_args, &ready).unwrap();
        assert_eq!(value["rev"], 2);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn idempotency_replays_and_conflicts_are_audited() {
        let (mut server, calls) = server_with_handlers();
        let args = serde_json::json!({"docId":"p1","baseVV":"vv1","patch":{"x":1}});
        let ctx = CallContext::with_scopes([Scope::ProjectWrite])
            .confirmed(true)
            .with_base_vv("vv1")
            .with_idempotency_key("idem-2");
        server.call("project.patch", &args, &ctx).unwrap();
        server.call("project.patch", &args, &ctx).unwrap();
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(matches!(
            server.audit().last().map(|entry| &entry.outcome),
            Some(AuditOutcome::Cached(_))
        ));

        let different = serde_json::json!({"docId":"p1","baseVV":"vv1","patch":{"x":2}});
        assert!(matches!(
            server.call("project.patch", &different, &ctx),
            Err(McpError::IdempotencyConflict(_))
        ));
        server.set_audit_limit(2);
        server
            .call(
                "project.list",
                &serde_json::json!({}),
                &CallContext::with_scopes([Scope::ProjectRead]),
            )
            .unwrap();
        assert_eq!(server.audit().len(), 2);
        assert_eq!(server.audit().last().unwrap().seq, 4);
    }

    #[test]
    fn json_rpc_lists_and_calls_tools() {
        let (mut server, _) = server_with_handlers();
        let list = server.handle_json_rpc(
            &serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
            &CallContext::default(),
        );
        assert_eq!(list["id"], 1);
        assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 2);

        let ctx = CallContext::with_scopes([Scope::ProjectRead]);
        let call = server.handle_json_rpc(
            &serde_json::json!({
                "jsonrpc":"2.0","id":2,"method":"tools/call",
                "params":{"name":"project.list","arguments":{}}
            }),
            &ctx,
        );
        assert_eq!(call["result"]["isError"], false);
        assert!(call["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("p1"));

        let denied = server.handle_json_rpc(
            &serde_json::json!({
                "jsonrpc":"2.0","id":3,"method":"tools/call",
                "params":{"name":"project.list","arguments":{}}
            }),
            &CallContext::default(),
        );
        assert_eq!(denied["error"]["code"], -32001);
        let missing = server.handle_json_rpc(
            &serde_json::json!({"jsonrpc":"2.0","id":4,"method":"nope"}),
            &CallContext::default(),
        );
        assert_eq!(missing["error"]["code"], -32601);
    }
}
