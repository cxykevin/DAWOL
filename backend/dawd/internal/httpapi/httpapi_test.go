// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 DAWOL contributors

package httpapi_test

import (
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/cxykevin/dawol/backend/dawd/internal/httpapi"
	"github.com/cxykevin/dawol/backend/shared"
)

func newHandlerRoot(t *testing.T) (http.Handler, string) {
	t.Helper()
	root := t.TempDir()
	handler, err := httpapi.New(httpapi.Config{
		Root:    root,
		Version: shared.NewVersionInfo("dawd"),
	})
	if err != nil {
		t.Fatalf("httpapi.New: %v", err)
	}
	return handler, root
}

func newHandler(t *testing.T) http.Handler {
	t.Helper()
	handler, _ := newHandlerRoot(t)
	return handler
}

func serve(h http.Handler, method, target string, body io.Reader, headers map[string]string) *httptest.ResponseRecorder {
	req := httptest.NewRequest(method, target, body)
	for key, value := range headers {
		req.Header.Set(key, value)
	}
	rec := httptest.NewRecorder()
	h.ServeHTTP(rec, req)
	return rec
}

func mustStatus(t *testing.T, rec *httptest.ResponseRecorder, want int) {
	t.Helper()
	if rec.Code != want {
		t.Fatalf("status = %d, want %d; body: %s", rec.Code, want, rec.Body.String())
	}
}

func TestVersionAndHealth(t *testing.T) {
	h := newHandler(t)

	rec := serve(h, http.MethodGet, "/v1/version", nil, nil)
	mustStatus(t, rec, http.StatusOK)
	if ct := rec.Header().Get("Content-Type"); !strings.HasPrefix(ct, "application/json") {
		t.Errorf("Content-Type = %q, want JSON", ct)
	}
	var info shared.VersionInfo
	if err := json.Unmarshal(rec.Body.Bytes(), &info); err != nil {
		t.Fatalf("decode version: %v", err)
	}
	if info.Service != "dawd" {
		t.Errorf("service = %q, want dawd", info.Service)
	}
	if info.License != shared.License {
		t.Errorf("license = %q, want %q", info.License, shared.License)
	}
	if got := rec.Header().Get("Dawol-Version"); got != info.Version {
		t.Errorf("Dawol-Version = %q, want %q", got, info.Version)
	}

	mustStatus(t, serve(h, http.MethodGet, "/livez", nil, nil), http.StatusOK)
	mustStatus(t, serve(h, http.MethodGet, "/readyz", nil, nil), http.StatusOK)
}

func TestSourceEndpoint(t *testing.T) {
	t.Chdir(t.TempDir())
	t.Setenv("DAWOL_SOURCE_FILE", "")
	h := newHandler(t)

	rec := serve(h, http.MethodGet, "/source", nil, nil)
	mustStatus(t, rec, http.StatusFound)
	if got := rec.Header().Get("Location"); got != shared.SourceURL {
		t.Fatalf("Location = %q, want %q", got, shared.SourceURL)
	}

	file := t.TempDir() + "/SOURCE"
	if err := os.WriteFile(file, []byte("DAWOL source\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	t.Setenv("DAWOL_SOURCE_FILE", file)
	rec = serve(h, http.MethodGet, "/source", nil, nil)
	mustStatus(t, rec, http.StatusOK)
	if !strings.Contains(rec.Body.String(), "DAWOL source") {
		t.Fatalf("source body = %q", rec.Body.String())
	}
}

func TestPutPreconditions(t *testing.T) {
	h := newHandler(t)

	mustStatus(t, serve(h, "MKCOL", "/dav/proj", nil, nil), http.StatusCreated)

	rec := serve(h, http.MethodPut, "/dav/proj/project.json", strings.NewReader(`{"name":"first"}`), nil)
	mustStatus(t, rec, http.StatusCreated)
	firstETag := rec.Header().Get("ETag")
	if !strings.HasPrefix(firstETag, `"sha256:`) || len(firstETag) != len(`"sha256:0123456789abcdef"`) {
		t.Fatalf("unexpected ETag %q", firstETag)
	}

	// A stale If-Match must not overwrite the file.
	rec = serve(h, http.MethodPut, "/dav/proj/project.json",
		strings.NewReader(`{"name":"stale"}`),
		map[string]string{"If-Match": `"sha256:0000000000000000"`})
	mustStatus(t, rec, http.StatusPreconditionFailed)
	if ct := rec.Header().Get("Content-Type"); ct != shared.ProblemContentType {
		t.Errorf("problem Content-Type = %q, want %q", ct, shared.ProblemContentType)
	}

	// Creating an existing resource with If-None-Match: * must fail too.
	rec = serve(h, http.MethodPut, "/dav/proj/project.json",
		strings.NewReader(`{"name":"duplicate"}`),
		map[string]string{"If-None-Match": "*"})
	mustStatus(t, rec, http.StatusPreconditionFailed)

	// If-Match on a missing resource cannot succeed.
	rec = serve(h, http.MethodPut, "/dav/proj/missing.json",
		strings.NewReader(`{}`),
		map[string]string{"If-Match": "*"})
	mustStatus(t, rec, http.StatusPreconditionFailed)

	// The matching ETag allows the update and produces a new ETag.
	rec = serve(h, http.MethodPut, "/dav/proj/project.json",
		strings.NewReader(`{"name":"second"}`),
		map[string]string{"If-Match": firstETag})
	mustStatus(t, rec, http.StatusNoContent)
	secondETag := rec.Header().Get("ETag")
	if secondETag == "" || secondETag == firstETag {
		t.Fatalf("ETag did not change after update: first=%q second=%q", firstETag, secondETag)
	}

	// The rejected writes must not have modified the body.
	rec = serve(h, http.MethodGet, "/dav/proj/project.json", nil, nil)
	mustStatus(t, rec, http.StatusOK)
	if got := rec.Body.String(); got != `{"name":"second"}` {
		t.Fatalf("body = %q, want the accepted write", got)
	}
}

func TestMcpToolsListAndProjectRead(t *testing.T) {
	h, root := newHandlerRoot(t)
	if err := os.MkdirAll(filepath.Join(root, "projects", "demo"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(root, "projects", "demo", "project.json"),
		[]byte(`{"id":"demo","name":"Demo"}`), 0o644); err != nil {
		t.Fatal(err)
	}

	rec := serve(h, http.MethodPost, "/v1/mcp",
		strings.NewReader(`{"jsonrpc":"2.0","id":1,"method":"tools/list"}`), nil)
	mustStatus(t, rec, http.StatusOK)
	var listed struct {
		Result struct {
			Tools []struct {
				Name  string `json:"name"`
				Scope string `json:"scope"`
			} `json:"tools"`
		} `json:"result"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &listed); err != nil {
		t.Fatalf("decode tools/list: %v", err)
	}
	if len(listed.Result.Tools) != 6 {
		t.Fatalf("tools = %d, want 6", len(listed.Result.Tools))
	}

	readPayload := `{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"project.read","arguments":{"docId":"demo"}}}`
	rec = serve(h, http.MethodPost, "/v1/mcp", strings.NewReader(readPayload), nil)
	var denied struct {
		Error struct {
			Code int `json:"code"`
		} `json:"error"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &denied); err != nil {
		t.Fatalf("decode denied: %v", err)
	}
	if denied.Error.Code != -32001 {
		t.Fatalf("denied code = %d, want -32001; body: %s", denied.Error.Code, rec.Body.String())
	}

	rec = serve(h, http.MethodPost, "/v1/mcp", strings.NewReader(readPayload),
		map[string]string{"X-DAWOL-Scopes": "project:ro"})
	var read struct {
		Result struct {
			Content []struct {
				Text string `json:"text"`
			} `json:"content"`
		} `json:"result"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &read); err != nil {
		t.Fatalf("decode project.read: %v", err)
	}
	if len(read.Result.Content) != 1 || !strings.Contains(read.Result.Content[0].Text, `"Demo"`) {
		t.Fatalf("project.read content = %#v; body: %s", read.Result.Content, rec.Body.String())
	}

	rec = serve(h, http.MethodPost, "/v1/mcp",
		strings.NewReader(`{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"project.read","arguments":{"docId":"../demo"}}}`),
		map[string]string{"X-DAWOL-Scopes": "project:ro"})
	var traversal struct {
		Error struct {
			Code int `json:"code"`
		} `json:"error"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &traversal); err != nil {
		t.Fatalf("decode traversal: %v", err)
	}
	if traversal.Error.Code != -32603 {
		t.Fatalf("traversal code = %d, want -32603; body: %s", traversal.Error.Code, rec.Body.String())
	}

	if err := os.MkdirAll(filepath.Join(root, "files"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(root, "files", "a.bin"), []byte("abc"), 0o644); err != nil {
		t.Fatal(err)
	}
	rec = serve(h, http.MethodPost, "/v1/mcp",
		strings.NewReader(`{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"dav.stat","arguments":{"path":"files/a.bin"}}}`),
		map[string]string{"X-DAWOL-Scopes": "dav:ro"})
	var stat struct {
		Result struct {
			Content []struct {
				Text string `json:"text"`
			} `json:"content"`
		} `json:"result"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &stat); err != nil {
		t.Fatalf("decode dav.stat: %v", err)
	}
	if len(stat.Result.Content) != 1 || !strings.Contains(stat.Result.Content[0].Text, `"size":3`) {
		t.Fatalf("dav.stat content = %#v; body: %s", stat.Result.Content, rec.Body.String())
	}
}

func TestMcpDavPutConfirmationAndAudit(t *testing.T) {
	h, root := newHandlerRoot(t)
	if err := os.MkdirAll(filepath.Join(root, "files"), 0o755); err != nil {
		t.Fatal(err)
	}

	payload := `{"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"dav.put","arguments":{"path":"files/new.txt","content":"hello","confirm":true}}}`
	rec := serve(h, http.MethodPost, "/v1/mcp", strings.NewReader(payload), nil)
	if !strings.Contains(rec.Body.String(), `"code":-32001`) {
		t.Fatalf("missing scope response = %s", rec.Body.String())
	}

	noConfirm := `{"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"dav.put","arguments":{"path":"files/new.txt","content":"hello","confirm":false}}}`
	rec = serve(h, http.MethodPost, "/v1/mcp", strings.NewReader(noConfirm), map[string]string{"X-DAWOL-Scopes": "dav:rw"})
	if !strings.Contains(rec.Body.String(), "confirmation required") {
		t.Fatalf("missing confirmation response = %s", rec.Body.String())
	}

	rec = serve(h, http.MethodPost, "/v1/mcp", strings.NewReader(payload), map[string]string{"X-DAWOL-Scopes": "dav:rw"})
	if rec.Code != http.StatusOK || !strings.Contains(rec.Body.String(), "files/new.txt") {
		t.Fatalf("dav.put response = %d %s", rec.Code, rec.Body.String())
	}
	written, err := os.ReadFile(filepath.Join(root, "files", "new.txt"))
	if err != nil || string(written) != "hello" {
		t.Fatalf("written file = %q, err=%v", written, err)
	}
	audit, err := os.ReadFile(filepath.Join(root, ".dawol", "audit", "mcp.jsonl"))
	if err != nil {
		t.Fatalf("read audit: %v", err)
	}
	if !strings.Contains(string(audit), `"tool":"dav.put"`) || !strings.Contains(string(audit), `"path":"files/new.txt"`) {
		t.Fatalf("audit = %s", audit)
	}
}

func TestMcpProjectPatchBaseVVAndIdempotency(t *testing.T) {
	h, root := newHandlerRoot(t)
	dir := filepath.Join(root, "projects", "demo")
	if err := os.MkdirAll(dir, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "project.json"), []byte(`{"id":"demo","rev":1,"name":"one"}`), 0o644); err != nil {
		t.Fatal(err)
	}
	payload := func(base, key, name string) string {
		return `{"jsonrpc":"2.0","id":20,"method":"tools/call","params":{"name":"project.patch","arguments":{"docId":"demo","project":{"id":"demo","name":"` + name + `"},"baseVV":"` + base + `","idempotencyKey":"` + key + `","confirm":true}}}`
	}
	headers := map[string]string{"X-DAWOL-Scopes": "project:rw"}
	rec := serve(h, http.MethodPost, "/v1/mcp", strings.NewReader(payload("1", "k1", "two")), headers)
	if !strings.Contains(rec.Body.String(), `\"rev\":2`) {
		t.Fatalf("project.patch response = %s", rec.Body.String())
	}
	body, err := os.ReadFile(filepath.Join(dir, "project.json"))
	if err != nil || !strings.Contains(string(body), `"name":"two"`) {
		t.Fatalf("patched project = %s err=%v", body, err)
	}

	// Same idempotency key must replay the original rev without writing again.
	rec = serve(h, http.MethodPost, "/v1/mcp", strings.NewReader(payload("1", "k1", "ignored")), headers)
	if !strings.Contains(rec.Body.String(), `\"rev\":2`) {
		t.Fatalf("idempotent replay response = %s", rec.Body.String())
	}
	replayed, _ := os.ReadFile(filepath.Join(dir, "project.json"))
	if strings.Contains(string(replayed), "ignored") {
		t.Fatalf("idempotent replay rewrote project: %s", replayed)
	}

	// A stale baseVV must be rejected.
	rec = serve(h, http.MethodPost, "/v1/mcp", strings.NewReader(payload("1", "k2", "stale")), headers)
	if !strings.Contains(rec.Body.String(), "baseVV conflict") {
		t.Fatalf("stale baseVV response = %s", rec.Body.String())
	}

	noConfirm := `{"jsonrpc":"2.0","id":21,"method":"tools/call","params":{"name":"project.patch","arguments":{"docId":"demo","project":{"id":"demo"},"baseVV":"2","idempotencyKey":"k3","confirm":false}}}`
	rec = serve(h, http.MethodPost, "/v1/mcp", strings.NewReader(noConfirm), headers)
	if !strings.Contains(rec.Body.String(), "confirmation required") {
		t.Fatalf("no-confirm response = %s", rec.Body.String())
	}
}

func TestRangeRequest(t *testing.T) {
	h := newHandler(t)
	mustStatus(t, serve(h, "MKCOL", "/dav/files", nil, nil), http.StatusCreated)
	mustStatus(t, serve(h, http.MethodPut, "/dav/files/data.bin", strings.NewReader("0123456789"), nil), http.StatusCreated)

	rec := serve(h, http.MethodGet, "/dav/files/data.bin", nil, map[string]string{"Range": "bytes=2-5"})
	mustStatus(t, rec, http.StatusPartialContent)
	if got := rec.Body.String(); got != "2345" {
		t.Errorf("body = %q, want 2345", got)
	}
	if got := rec.Header().Get("Content-Range"); got != "bytes 2-5/10" {
		t.Errorf("Content-Range = %q, want bytes 2-5/10", got)
	}
	if got := rec.Header().Get("Content-Length"); got != "4" {
		t.Errorf("Content-Length = %q, want 4", got)
	}
}

func TestPropfindDepth0And1(t *testing.T) {
	h := newHandler(t)
	mustStatus(t, serve(h, "MKCOL", "/dav/proj", nil, nil), http.StatusCreated)
	mustStatus(t, serve(h, http.MethodPut, "/dav/proj/a.txt", strings.NewReader("hello"), nil), http.StatusCreated)

	rec := serve(h, "PROPFIND", "/dav/proj", nil, map[string]string{"Depth": "1"})
	mustStatus(t, rec, http.StatusMultiStatus)
	if ct := rec.Header().Get("Content-Type"); !strings.HasPrefix(ct, "application/xml") {
		t.Errorf("Content-Type = %q, want XML", ct)
	}
	body := rec.Body.String()
	for _, want := range []string{
		"<D:multistatus",
		"<D:href>/dav/proj/</D:href>",
		"<D:href>/dav/proj/a.txt</D:href>",
		"<D:collection>",
		"<D:getetag>",
		"<D:getcontentlength>5</D:getcontentlength>",
	} {
		if !strings.Contains(body, want) {
			t.Errorf("PROPFIND response missing %q:\n%s", want, body)
		}
	}

	rec = serve(h, "PROPFIND", "/dav/proj", nil, map[string]string{"Depth": "0"})
	mustStatus(t, rec, http.StatusMultiStatus)
	if got := strings.Count(rec.Body.String(), "<D:response>"); got != 1 {
		t.Errorf("Depth 0 returned %d responses, want 1", got)
	}

	mustStatus(t, serve(h, "PROPFIND", "/dav/proj", nil, map[string]string{"Depth": "infinity"}), http.StatusBadRequest)
}

func TestMoveAndDelete(t *testing.T) {
	h := newHandler(t)
	mustStatus(t, serve(h, "MKCOL", "/dav/a", nil, nil), http.StatusCreated)
	mustStatus(t, serve(h, "MKCOL", "/dav/b", nil, nil), http.StatusCreated)
	mustStatus(t, serve(h, http.MethodPut, "/dav/a/file.txt", strings.NewReader("data"), nil), http.StatusCreated)

	rec := serve(h, "MOVE", "/dav/a/file.txt", nil, map[string]string{"Destination": "/dav/b/file.txt"})
	mustStatus(t, rec, http.StatusCreated)
	mustStatus(t, serve(h, http.MethodGet, "/dav/a/file.txt", nil, nil), http.StatusNotFound)
	mustStatus(t, serve(h, http.MethodGet, "/dav/b/file.txt", nil, nil), http.StatusOK)

	mustStatus(t, serve(h, http.MethodDelete, "/dav/b/file.txt", nil, nil), http.StatusNoContent)
	mustStatus(t, serve(h, http.MethodGet, "/dav/b/file.txt", nil, nil), http.StatusNotFound)
}
