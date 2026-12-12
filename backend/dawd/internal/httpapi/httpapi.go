// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 DAWOL contributors

// Package httpapi wires the dawd HTTP surface: version and health endpoints
// plus the local WebDAV backend.
package httpapi

import (
	"encoding/json"
	"fmt"
	"log/slog"
	"net/http"
	"os"
	"sync"

	"github.com/cxykevin/dawol/backend/dawd/internal/dav"
	"github.com/cxykevin/dawol/backend/shared"
)

// Config controls the constructed handler.
type Config struct {
	// Root is the filesystem directory exposed under /dav/.
	Root string
	// Version is reported by GET /v1/version.
	Version shared.VersionInfo
	// Logger receives operational messages. Defaults to slog.Default().
	Logger *slog.Logger
}

type server struct {
	cfg Config

	mu          sync.Mutex
	idempotency map[string]string
}

// New builds the dawd HTTP handler. The WebDAV root is created if missing.
func New(cfg Config) (http.Handler, error) {
	if cfg.Root == "" {
		return nil, fmt.Errorf("httpapi: Root is required")
	}
	if cfg.Version.Service == "" {
		cfg.Version = shared.NewVersionInfo("dawd")
	}
	if cfg.Logger == nil {
		cfg.Logger = slog.Default()
	}
	if err := os.MkdirAll(cfg.Root, 0o755); err != nil {
		return nil, fmt.Errorf("httpapi: create WebDAV root: %w", err)
	}

	s := &server{cfg: cfg, idempotency: make(map[string]string)}
	mux := http.NewServeMux()
	mux.HandleFunc("GET /v1/version", s.handleVersion)
	mux.HandleFunc("GET /livez", s.handleLivez)
	mux.HandleFunc("GET /readyz", s.handleReadyz)
	mux.HandleFunc("GET /source", s.handleSource)
	mux.HandleFunc("POST /v1/mcp", s.handleMCP)
	mux.Handle(dav.DefaultPrefix, dav.NewHandler(cfg.Root, dav.DefaultPrefix))
	mux.HandleFunc("/", s.handleNotFound)

	return s.withVersionHeader(mux), nil
}

func (s *server) withVersionHeader(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Dawol-Version", s.cfg.Version.Version)
		w.Header().Set("X-Content-Type-Options", "nosniff")
		next.ServeHTTP(w, r)
	})
}

func (s *server) handleVersion(w http.ResponseWriter, _ *http.Request) {
	writeJSON(w, http.StatusOK, s.cfg.Version)
}

func (s *server) handleLivez(w http.ResponseWriter, _ *http.Request) {
	writeJSON(w, http.StatusOK, map[string]string{"status": "ok"})
}

func (s *server) handleReadyz(w http.ResponseWriter, _ *http.Request) {
	info, err := os.Stat(s.cfg.Root)
	if err != nil || !info.IsDir() {
		writeProblem(w, http.StatusServiceUnavailable, "E_NOT_READY", "WebDAV root is unavailable")
		return
	}
	probe, err := os.CreateTemp(s.cfg.Root, ".readyz-*")
	if err != nil {
		writeProblem(w, http.StatusServiceUnavailable, "E_NOT_READY", "WebDAV root is not writable")
		return
	}
	probeName := probe.Name()
	_ = probe.Close()
	_ = os.Remove(probeName)
	writeJSON(w, http.StatusOK, map[string]string{"status": "ready"})
}

func (s *server) handleSource(w http.ResponseWriter, r *http.Request) {
	file := os.Getenv("DAWOL_SOURCE_FILE")
	if file == "" {
		file = "SOURCE"
	}
	if info, err := os.Stat(file); err == nil && !info.IsDir() {
		http.ServeFile(w, r, file)
		return
	}
	// M0 may run without a source archive; keep the AGPL pointer available.
	http.Redirect(w, r, shared.SourceURL, http.StatusFound)
}

func (s *server) handleNotFound(w http.ResponseWriter, r *http.Request) {
	writeProblem(w, http.StatusNotFound, "E_NOT_FOUND", "No route for "+r.URL.Path)
}

func writeJSON(w http.ResponseWriter, status int, value any) {
	w.Header().Set("Content-Type", "application/json; charset=utf-8")
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(value)
}

func writeProblem(w http.ResponseWriter, status int, code, detail string) {
	problem := shared.NewProblem(status, code, http.StatusText(status), detail)
	w.Header().Set("Content-Type", shared.ProblemContentType)
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(problem)
}
