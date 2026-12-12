// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 DAWOL contributors

package httpapi

import (
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"os"
	"path"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"time"
)

const (
	mcpMaxBody  = 1 << 20
	mcpMaxFile  = 16 << 20
	mcpMaxWrite = 1 << 20
	mcpReadOnly = "project:ro"
)

type mcpTool struct {
	Name        string          `json:"name"`
	Description string          `json:"description"`
	Scope       string          `json:"scope"`
	InputSchema json.RawMessage `json:"inputSchema"`
}

var mcpTools = []mcpTool{
	{
		Name:        "project.list",
		Description: "List projects visible to the caller.",
		Scope:       mcpReadOnly,
		InputSchema: json.RawMessage(`{"type":"object","properties":{},"additionalProperties":false}`),
	},
	{
		Name:        "project.read",
		Description: "Read a project export view at a given version vector.",
		Scope:       mcpReadOnly,
		InputSchema: json.RawMessage(`{"type":"object","required":["docId"],"properties":{"docId":{"type":"string"},"vv":{"type":"string"}},"additionalProperties":false}`),
	},
	{
		Name:        "dav.list",
		Description: "List a WebDAV collection.",
		Scope:       "dav:ro",
		InputSchema: json.RawMessage(`{"type":"object","required":["path"],"properties":{"path":{"type":"string"}},"additionalProperties":false}`),
	},
	{
		Name:        "dav.stat",
		Description: "Stat a WebDAV resource.",
		Scope:       "dav:ro",
		InputSchema: json.RawMessage(`{"type":"object","required":["path"],"properties":{"path":{"type":"string"}},"additionalProperties":false}`),
	},
	{
		Name:        "dav.put",
		Description: "Write a UTF-8 text resource. Requires confirm=true and the dav:rw scope.",
		Scope:       "dav:rw",
		InputSchema: json.RawMessage(`{"type":"object","required":["path","content","confirm"],"properties":{"path":{"type":"string"},"content":{"type":"string"},"confirm":{"type":"boolean"}},"additionalProperties":false}`),
	},
	{
		Name:        "project.patch",
		Description: "Replace a project document using baseVV, idempotencyKey and confirm=true.",
		Scope:       "project:rw",
		InputSchema: json.RawMessage(`{"type":"object","required":["docId","project","baseVV","idempotencyKey","confirm"],"properties":{"docId":{"type":"string"},"project":{"type":"object"},"baseVV":{"type":"string"},"idempotencyKey":{"type":"string"},"confirm":{"type":"boolean"}},"additionalProperties":false}`),
	},
}

type mcpRequest struct {
	JSONRPC string          `json:"jsonrpc"`
	ID      json.RawMessage `json:"id"`
	Method  string          `json:"method"`
	Params  json.RawMessage `json:"params"`
}

type mcpCallParams struct {
	Name      string          `json:"name"`
	Arguments json.RawMessage `json:"arguments"`
}

func (s *server) handleMCP(w http.ResponseWriter, r *http.Request) {
	body, err := io.ReadAll(io.LimitReader(r.Body, mcpMaxBody+1))
	if err != nil || len(body) > mcpMaxBody {
		writeJSON(w, http.StatusOK, mcpError(nil, -32600, "invalid request body"))
		return
	}
	var request mcpRequest
	if err := json.Unmarshal(body, &request); err != nil {
		writeJSON(w, http.StatusOK, mcpError(nil, -32600, "invalid JSON-RPC request"))
		return
	}
	id := decodeID(request.ID)
	switch request.Method {
	case "tools/list":
		writeJSON(w, http.StatusOK, map[string]any{
			"jsonrpc": "2.0",
			"id":      id,
			"result":  map[string]any{"tools": mcpTools},
		})
	case "tools/call":
		result := s.callMCP(r, request.Params, id)
		writeJSON(w, http.StatusOK, result)
	default:
		writeJSON(w, http.StatusOK, mcpError(id, -32601, "method not found"))
	}
}

func (s *server) callMCP(r *http.Request, raw json.RawMessage, id any) map[string]any {
	var params mcpCallParams
	if len(raw) == 0 || json.Unmarshal(raw, &params) != nil || strings.TrimSpace(params.Name) == "" {
		return mcpError(id, -32602, "missing tool name")
	}
	spec, ok := mcpSpec(params.Name)
	if !ok {
		return mcpError(id, -32601, "unknown tool: "+params.Name)
	}
	if !mcpScopeAllowed(r.Header.Get("X-DAWOL-Scopes"), spec.Scope) {
		s.cfg.Logger.Warn("mcp scope denied", "tool", spec.Name, "scope", spec.Scope)
		return mcpError(id, -32001, "missing scope "+spec.Scope)
	}
	args := map[string]any{}
	if len(params.Arguments) > 0 {
		if err := json.Unmarshal(params.Arguments, &args); err != nil {
			return mcpError(id, -32602, "arguments must be an object")
		}
	}
	text, err := s.runMCPTool(spec.Name, args)
	if err != nil {
		s.cfg.Logger.Warn("mcp tool failed", "tool", spec.Name, "error", err)
		return mcpError(id, -32603, err.Error())
	}
	return map[string]any{
		"jsonrpc": "2.0",
		"id":      id,
		"result": map[string]any{
			"content": []map[string]string{{"type": "text", "text": text}},
			"isError": false,
		},
	}
}

func (s *server) runMCPTool(name string, args map[string]any) (string, error) {
	switch name {
	case "project.list":
		entries, err := os.ReadDir(filepath.Join(s.cfg.Root, "projects"))
		if errors.Is(err, os.ErrNotExist) {
			return "[]", nil
		}
		if err != nil {
			return "", err
		}
		ids := make([]string, 0, len(entries))
		for _, entry := range entries {
			if !entry.IsDir() {
				continue
			}
			if _, err := os.Stat(filepath.Join(s.cfg.Root, "projects", entry.Name(), "project.json")); err == nil {
				ids = append(ids, entry.Name())
			}
		}
		sort.Strings(ids)
		encoded, _ := json.Marshal(ids)
		return string(encoded), nil
	case "project.read":
		docID, _ := args["docId"].(string)
		if !safeDocID(docID) {
			return "", errors.New("invalid docId")
		}
		full := filepath.Join(s.cfg.Root, "projects", docID, "project.json")
		bytes, err := readLimited(full, mcpMaxFile)
		if err != nil {
			return "", err
		}
		return string(bytes), nil
	case "dav.list":
		rel, _ := args["path"].(string)
		full, ok := safeJoin(s.cfg.Root, rel)
		if !ok {
			return "", errors.New("invalid path")
		}
		entries, err := os.ReadDir(full)
		if err != nil {
			return "", err
		}
		names := make([]string, 0, len(entries))
		for _, entry := range entries {
			names = append(names, entry.Name())
		}
		sort.Strings(names)
		encoded, _ := json.Marshal(names)
		return string(encoded), nil
	case "dav.stat":
		rel, _ := args["path"].(string)
		full, ok := safeJoin(s.cfg.Root, rel)
		if !ok {
			return "", errors.New("invalid path")
		}
		info, err := os.Stat(full)
		if err != nil {
			return "", err
		}
		encoded, _ := json.Marshal(map[string]any{
			"path":     strings.TrimPrefix(path.Clean("/"+rel), "/"),
			"name":     info.Name(),
			"size":     info.Size(),
			"dir":      info.IsDir(),
			"modified": info.ModTime().UTC().Format(time.RFC3339),
		})
		return string(encoded), nil
	case "dav.put":
		rel, _ := args["path"].(string)
		content, _ := args["content"].(string)
		confirm, _ := args["confirm"].(bool)
		if !confirm {
			return "", errors.New("confirmation required: set confirm=true")
		}
		if strings.TrimSpace(rel) == "" || strings.HasSuffix(rel, "/") {
			return "", errors.New("invalid path")
		}
		if len(content) > mcpMaxWrite {
			return "", errors.New("content exceeds MCP write limit")
		}
		full, ok := safeJoin(s.cfg.Root, rel)
		if !ok {
			return "", errors.New("invalid path")
		}
		if info, err := os.Stat(full); err == nil && info.IsDir() {
			return "", errors.New("resource is a directory")
		}
		parent := filepath.Dir(full)
		if info, err := os.Stat(parent); err != nil || !info.IsDir() {
			return "", errors.New("parent directory does not exist")
		}
		if err := writeMCPFile(full, []byte(content)); err != nil {
			return "", err
		}
		if err := s.auditMCP("dav.put", rel, len(content)); err != nil {
			return "", err
		}
		encoded, _ := json.Marshal(map[string]any{
			"path":  strings.TrimPrefix(path.Clean("/"+rel), "/"),
			"bytes": len(content),
		})
		return string(encoded), nil
	case "project.patch":
		docID, _ := args["docId"].(string)
		project, _ := args["project"].(map[string]any)
		baseVV, _ := args["baseVV"].(string)
		key, _ := args["idempotencyKey"].(string)
		confirm, _ := args["confirm"].(bool)
		if !safeDocID(docID) {
			return "", errors.New("invalid docId")
		}
		if !confirm {
			return "", errors.New("confirmation required: set confirm=true")
		}
		if project == nil || strings.TrimSpace(baseVV) == "" || strings.TrimSpace(key) == "" {
			return "", errors.New("project, baseVV and idempotencyKey are required")
		}
		if id, ok := project["id"].(string); ok && id != docID {
			return "", errors.New("project id does not match docId")
		}
		cacheKey := docID + "\x00" + key
		s.mu.Lock()
		defer s.mu.Unlock()
		if cached, ok := s.idempotency[cacheKey]; ok {
			return cached, nil
		}
		full := filepath.Join(s.cfg.Root, "projects", docID, "project.json")
		currentBytes, err := readLimited(full, mcpMaxFile)
		if err != nil {
			return "", err
		}
		var current map[string]any
		if err := json.Unmarshal(currentBytes, &current); err != nil {
			return "", errors.New("current project is not valid JSON")
		}
		currentRev := jsonRev(current["rev"])
		wanted := strings.TrimPrefix(baseVV, "rev:")
		if wanted != strconv.FormatUint(currentRev, 10) {
			return "", errors.New("baseVV conflict")
		}
		project["rev"] = float64(currentRev + 1)
		encoded, err := json.Marshal(project)
		if err != nil {
			return "", err
		}
		if len(encoded) > mcpMaxFile {
			return "", errors.New("project exceeds MCP size limit")
		}
		if err := writeMCPFile(full, encoded); err != nil {
			return "", err
		}
		rel := path.Join("projects", docID, "project.json")
		if err := s.auditMCP("project.patch", rel, len(encoded)); err != nil {
			return "", err
		}
		result, _ := json.Marshal(map[string]any{
			"docId": docID,
			"rev":   currentRev + 1,
		})
		s.idempotency[cacheKey] = string(result)
		return string(result), nil
	default:
		return "", errors.New("tool is not implemented")
	}
}

func mcpSpec(name string) (mcpTool, bool) {
	for _, tool := range mcpTools {
		if tool.Name == name {
			return tool, true
		}
	}
	return mcpTool{}, false
}

func mcpScopeAllowed(header, scope string) bool {
	for _, value := range strings.Split(header, ",") {
		if strings.TrimSpace(value) == scope {
			return true
		}
	}
	return false
}

func safeDocID(docID string) bool {
	return docID != "" &&
		docID != "." &&
		docID != ".." &&
		!strings.ContainsAny(docID, `/\`) &&
		!strings.Contains(docID, "..")
}

func safeJoin(root, rel string) (string, bool) {
	rel = strings.TrimSpace(rel)
	rel = strings.TrimPrefix(rel, "/")
	cleaned := path.Clean(rel)
	if cleaned == "." {
		cleaned = ""
	}
	if strings.HasPrefix(cleaned, "..") || strings.Contains(cleaned, `\`) {
		return "", false
	}
	absoluteRoot, err := filepath.Abs(root)
	if err != nil {
		return "", false
	}
	full, err := filepath.Abs(filepath.Join(absoluteRoot, filepath.FromSlash(cleaned)))
	if err != nil {
		return "", false
	}
	if full != absoluteRoot && !strings.HasPrefix(full, absoluteRoot+string(os.PathSeparator)) {
		return "", false
	}
	return full, true
}

func writeMCPFile(name string, data []byte) error {
	tmp, err := os.CreateTemp(filepath.Dir(name), ".dawol-put-*")
	if err != nil {
		return err
	}
	tmpName := tmp.Name()
	defer os.Remove(tmpName)
	if _, err := tmp.Write(data); err != nil {
		_ = tmp.Close()
		return err
	}
	if err := tmp.Sync(); err != nil {
		_ = tmp.Close()
		return err
	}
	if err := tmp.Close(); err != nil {
		return err
	}
	if err := os.Chmod(tmpName, 0o644); err != nil {
		return err
	}
	return os.Rename(tmpName, name)
}

type mcpAuditEntry struct {
	At    string `json:"at"`
	Tool  string `json:"tool"`
	Path  string `json:"path"`
	Bytes int    `json:"bytes"`
}

// auditMCP persists a JSONL record outside the DAV project tree so write
// operations can be reviewed after the process exits. Best-effort file perms
// are 0644 because the audit is local operational data, not a secret.
func (s *server) auditMCP(tool, rel string, bytes int) error {
	dir := filepath.Join(s.cfg.Root, ".dawol", "audit")
	if err := os.MkdirAll(dir, 0o755); err != nil {
		return err
	}
	file, err := os.OpenFile(filepath.Join(dir, "mcp.jsonl"), os.O_CREATE|os.O_APPEND|os.O_WRONLY, 0o644)
	if err != nil {
		return err
	}
	defer file.Close()
	return json.NewEncoder(file).Encode(mcpAuditEntry{
		At:    time.Now().UTC().Format(time.RFC3339Nano),
		Tool:  tool,
		Path:  strings.TrimPrefix(path.Clean("/"+rel), "/"),
		Bytes: bytes,
	})
}

func readLimited(name string, max int64) ([]byte, error) {
	info, err := os.Stat(name)
	if err != nil {
		return nil, err
	}
	if info.IsDir() {
		return nil, errors.New("resource is a directory")
	}
	if info.Size() > max {
		return nil, errors.New("resource exceeds MCP size limit")
	}
	return os.ReadFile(name)
}

func jsonRev(value any) uint64 {
	switch number := value.(type) {
	case float64:
		if number >= 0 && number <= float64(^uint64(0)) {
			return uint64(number)
		}
	case json.Number:
		parsed, err := strconv.ParseUint(number.String(), 10, 64)
		if err == nil {
			return parsed
		}
	}
	return 0
}

func decodeID(raw json.RawMessage) any {
	if len(raw) == 0 {
		return nil
	}
	var value any
	if json.Unmarshal(raw, &value) != nil {
		return nil
	}
	return value
}

func mcpError(id any, code int, message string) map[string]any {
	return map[string]any{
		"jsonrpc": "2.0",
		"id":      id,
		"error": map[string]any{
			"code":    code,
			"message": message,
		},
	}
}
