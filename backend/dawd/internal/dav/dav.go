// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 DAWOL contributors

// Package dav implements the local WebDAV backend used by dawd. It exposes a
// deliberately small subset of WebDAV: PROPFIND (Depth 0/1), GET/HEAD, PUT
// with If-Match/If-None-Match, MKCOL, DELETE and MOVE. Locking is intentionally
// not implemented; collaboration uses CRDT updates instead.
package dav

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"encoding/xml"
	"errors"
	"io"
	"io/fs"
	"mime"
	"net/http"
	"net/url"
	"os"
	"path"
	"path/filepath"
	"strings"

	"github.com/cxykevin/dawol/backend/shared"
)

// DefaultPrefix is the URL prefix under which the handler is mounted.
const DefaultPrefix = "/dav/"

const allowedMethods = "OPTIONS, GET, HEAD, PUT, DELETE, MKCOL, MOVE, PROPFIND"

// Handler serves a local directory as WebDAV.
type Handler struct {
	root   string
	prefix string
}

// NewHandler returns a handler rooted at root. The root directory must exist
// by the time a request is served.
func NewHandler(root, prefix string) *Handler {
	if prefix == "" {
		prefix = DefaultPrefix
	}
	abs, err := filepath.Abs(root)
	if err != nil {
		abs = root
	}
	return &Handler{root: abs, prefix: prefix}
}

// Root returns the absolute filesystem root served by the handler.
func (h *Handler) Root() string { return h.root }

// ServeHTTP implements http.Handler.
func (h *Handler) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	w.Header().Set("DAV", "1")

	rel, ok := h.relPath(r.URL.Path)
	if !ok {
		writeProblem(w, http.StatusBadRequest, "E_ESCAPE", "Path escapes the WebDAV root")
		return
	}
	full, ok := h.resolve(rel)
	if !ok {
		writeProblem(w, http.StatusBadRequest, "E_ESCAPE", "Path escapes the WebDAV root")
		return
	}

	switch r.Method {
	case http.MethodOptions:
		w.Header().Set("Allow", allowedMethods)
		w.WriteHeader(http.StatusNoContent)
	case "PROPFIND":
		h.propfind(w, r, rel, full)
	case http.MethodGet, http.MethodHead:
		h.get(w, r, full)
	case http.MethodPut:
		h.put(w, r, rel, full)
	case "MKCOL":
		h.mkcol(w, rel, full)
	case http.MethodDelete:
		h.delete(w, rel, full)
	case "MOVE":
		h.move(w, r, rel, full)
	default:
		w.Header().Set("Allow", allowedMethods)
		writeProblem(w, http.StatusMethodNotAllowed, "E_METHOD", "Method not allowed")
	}
}

func (h *Handler) relPath(p string) (string, bool) {
	if strings.HasPrefix(p, h.prefix) {
		return p[len(h.prefix):], true
	}
	if p == strings.TrimSuffix(h.prefix, "/") {
		return "", true
	}
	return "", false
}

// resolve maps a slash-separated relative path to a path inside the root. It
// rejects traversal segments, backslashes and NUL bytes instead of silently
// cleaning them away.
func (h *Handler) resolve(rel string) (string, bool) {
	if strings.ContainsRune(rel, '\x00') || strings.ContainsRune(rel, '\\') {
		return "", false
	}
	for _, segment := range strings.Split(rel, "/") {
		if segment == ".." {
			return "", false
		}
	}
	clean := path.Clean("/" + rel)
	full := filepath.Join(h.root, filepath.FromSlash(strings.TrimPrefix(clean, "/")))
	inside, err := filepath.Rel(h.root, full)
	if err != nil || inside == ".." || strings.HasPrefix(inside, ".."+string(filepath.Separator)) {
		return "", false
	}
	return full, true
}

func (h *Handler) href(rel string, isDir bool) string {
	p := h.prefix + rel
	if rel == "" {
		p = h.prefix
	}
	escaped := (&url.URL{Path: p}).EscapedPath()
	if isDir && !strings.HasSuffix(escaped, "/") {
		escaped += "/"
	}
	return escaped
}

func (h *Handler) get(w http.ResponseWriter, r *http.Request, full string) {
	f, err := os.Open(full)
	if err != nil {
		writeFSError(w, err)
		return
	}
	defer f.Close()

	info, err := f.Stat()
	if err != nil {
		writeFSError(w, err)
		return
	}
	if info.IsDir() {
		writeProblem(w, http.StatusMethodNotAllowed, "E_METHOD", "GET is not supported on collections")
		return
	}

	etag, err := hashReader(f)
	if err != nil {
		writeProblem(w, http.StatusInternalServerError, "E_INTERNAL", "Failed to hash file")
		return
	}
	if _, err := f.Seek(0, io.SeekStart); err != nil {
		writeProblem(w, http.StatusInternalServerError, "E_INTERNAL", "Failed to rewind file")
		return
	}

	w.Header().Set("ETag", etag)
	w.Header().Set("Accept-Ranges", "bytes")
	http.ServeContent(w, r, info.Name(), info.ModTime(), f)
}

func (h *Handler) put(w http.ResponseWriter, r *http.Request, rel, full string) {
	parent := filepath.Dir(full)
	parentInfo, err := os.Stat(parent)
	if err != nil || !parentInfo.IsDir() {
		writeProblem(w, http.StatusConflict, "E_CONFLICT", "Parent collection does not exist")
		return
	}

	var (
		exists  bool
		curETag string
	)
	info, err := os.Stat(full)
	switch {
	case err == nil:
		if info.IsDir() {
			writeProblem(w, http.StatusMethodNotAllowed, "E_METHOD", "PUT is not supported on collections")
			return
		}
		exists = true
		curETag, err = fileETag(full)
		if err != nil {
			writeProblem(w, http.StatusInternalServerError, "E_INTERNAL", "Failed to hash existing file")
			return
		}
	case errors.Is(err, fs.ErrNotExist):
		exists = false
	default:
		writeFSError(w, err)
		return
	}

	if !putPreconditionsSatisfied(r, exists, curETag) {
		if curETag != "" {
			w.Header().Set("ETag", curETag)
		}
		writeProblem(w, http.StatusPreconditionFailed, "E_CONFLICT", "If-Match/If-None-Match precondition failed")
		return
	}

	tmp, err := os.CreateTemp(parent, ".dawput-*")
	if err != nil {
		writeProblem(w, http.StatusInternalServerError, "E_INTERNAL", "Failed to create temporary file")
		return
	}
	tmpName := tmp.Name()
	defer os.Remove(tmpName)

	digest := sha256.New()
	if _, err := io.Copy(io.MultiWriter(tmp, digest), r.Body); err != nil {
		tmp.Close()
		writeProblem(w, http.StatusBadRequest, "E_BODY", "Failed to read request body")
		return
	}
	if err := tmp.Close(); err != nil {
		writeProblem(w, http.StatusInternalServerError, "E_INTERNAL", "Failed to flush temporary file")
		return
	}
	if err := os.Chmod(tmpName, 0o644); err != nil {
		writeProblem(w, http.StatusInternalServerError, "E_INTERNAL", "Failed to set file mode")
		return
	}
	if err := os.Rename(tmpName, full); err != nil {
		writeFSError(w, err)
		return
	}

	etag := quoteETag(digest.Sum(nil))
	w.Header().Set("ETag", etag)
	if exists {
		w.WriteHeader(http.StatusNoContent)
		return
	}
	w.Header().Set("Location", h.href(rel, false))
	w.WriteHeader(http.StatusCreated)
}

func (h *Handler) mkcol(w http.ResponseWriter, rel, full string) {
	if err := os.Mkdir(full, 0o755); err != nil {
		switch {
		case errors.Is(err, fs.ErrExist):
			writeProblem(w, http.StatusMethodNotAllowed, "E_EXISTS", "Collection already exists")
		case errors.Is(err, fs.ErrNotExist):
			writeProblem(w, http.StatusConflict, "E_CONFLICT", "Parent collection does not exist")
		default:
			writeFSError(w, err)
		}
		return
	}
	w.Header().Set("Location", h.href(rel, true))
	w.WriteHeader(http.StatusCreated)
}

func (h *Handler) delete(w http.ResponseWriter, rel, full string) {
	if rel == "" {
		writeProblem(w, http.StatusConflict, "E_CONFLICT", "Cannot delete the WebDAV root")
		return
	}
	if _, err := os.Stat(full); err != nil {
		writeFSError(w, err)
		return
	}
	if err := os.RemoveAll(full); err != nil {
		writeFSError(w, err)
		return
	}
	w.WriteHeader(http.StatusNoContent)
}

func (h *Handler) move(w http.ResponseWriter, r *http.Request, rel, full string) {
	if rel == "" {
		writeProblem(w, http.StatusConflict, "E_CONFLICT", "Cannot move the WebDAV root")
		return
	}
	sourceInfo, err := os.Stat(full)
	if err != nil {
		writeFSError(w, err)
		return
	}

	destination := r.Header.Get("Destination")
	if destination == "" {
		writeProblem(w, http.StatusBadRequest, "E_VALIDATION", "Destination header is required")
		return
	}
	dstPath := destination
	if u, err := url.Parse(destination); err == nil && u.Path != "" {
		dstPath = u.Path
	}
	dstRel, ok := h.relPath(dstPath)
	if !ok || dstRel == "" {
		writeProblem(w, http.StatusBadRequest, "E_ESCAPE", "Destination is outside the WebDAV root")
		return
	}
	dstFull, ok := h.resolve(dstRel)
	if !ok {
		writeProblem(w, http.StatusBadRequest, "E_ESCAPE", "Destination is outside the WebDAV root")
		return
	}

	overwrite := strings.ToUpper(strings.TrimSpace(r.Header.Get("Overwrite")))
	if overwrite == "" {
		overwrite = "T"
	}
	if overwrite != "T" && overwrite != "F" {
		writeProblem(w, http.StatusBadRequest, "E_VALIDATION", "Overwrite must be T or F")
		return
	}

	dstExists := false
	if _, err := os.Stat(dstFull); err == nil {
		dstExists = true
		if overwrite == "F" {
			writeProblem(w, http.StatusPreconditionFailed, "E_CONFLICT", "Destination exists and Overwrite is F")
			return
		}
	} else if !errors.Is(err, fs.ErrNotExist) {
		writeFSError(w, err)
		return
	}

	dstParent, err := os.Stat(filepath.Dir(dstFull))
	if err != nil || !dstParent.IsDir() {
		writeProblem(w, http.StatusConflict, "E_CONFLICT", "Destination parent collection does not exist")
		return
	}

	if err := os.Rename(full, dstFull); err != nil {
		writeFSError(w, err)
		return
	}
	w.Header().Set("Location", h.href(dstRel, sourceInfo.IsDir()))
	if dstExists {
		w.WriteHeader(http.StatusNoContent)
		return
	}
	w.WriteHeader(http.StatusCreated)
}

// putPreconditionsSatisfied evaluates If-Match first, then If-None-Match, as
// required by RFC 9110 section 13.2.2.
func putPreconditionsSatisfied(r *http.Request, exists bool, curETag string) bool {
	if value := r.Header.Get("If-Match"); value != "" {
		if !exists || !etagListMatches(value, curETag) {
			return false
		}
	}
	if value := r.Header.Get("If-None-Match"); value != "" {
		if exists && etagListMatches(value, curETag) {
			return false
		}
	}
	return true
}

func etagListMatches(value, current string) bool {
	for _, candidate := range strings.Split(value, ",") {
		candidate = strings.TrimSpace(candidate)
		if candidate == "*" {
			return true
		}
		candidate = strings.TrimPrefix(candidate, "W/")
		if candidate == current {
			return true
		}
	}
	return false
}

func fileETag(full string) (string, error) {
	f, err := os.Open(full)
	if err != nil {
		return "", err
	}
	defer f.Close()
	return hashReader(f)
}

func hashReader(r io.Reader) (string, error) {
	digest := sha256.New()
	if _, err := io.Copy(digest, r); err != nil {
		return "", err
	}
	return quoteETag(digest.Sum(nil)), nil
}

// quoteETag renders a strong ETag from a SHA-256 digest. The digest is
// truncated to its first 16 hex characters to keep headers small.
func quoteETag(sum []byte) string {
	return `"sha256:` + hex.EncodeToString(sum)[:16] + `"`
}

func writeFSError(w http.ResponseWriter, err error) {
	switch {
	case errors.Is(err, fs.ErrNotExist):
		writeProblem(w, http.StatusNotFound, "E_NOT_FOUND", "Resource not found")
	case errors.Is(err, fs.ErrPermission):
		writeProblem(w, http.StatusForbidden, "E_FORBIDDEN", "Permission denied")
	default:
		writeProblem(w, http.StatusInternalServerError, "E_INTERNAL", "Filesystem operation failed")
	}
}

func writeProblem(w http.ResponseWriter, status int, code, detail string) {
	problem := shared.NewProblem(status, code, http.StatusText(status), detail)
	w.Header().Set("Content-Type", shared.ProblemContentType)
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(problem)
}

// --- PROPFIND -------------------------------------------------------------

type multiStatus struct {
	XMLName   xml.Name   `xml:"D:multistatus"`
	XMLNSD    string     `xml:"xmlns:D,attr"`
	Responses []response `xml:"D:response"`
}

type response struct {
	Href     string   `xml:"D:href"`
	Propstat propstat `xml:"D:propstat"`
}

type propstat struct {
	Prop   prop   `xml:"D:prop"`
	Status string `xml:"D:status"`
}

type prop struct {
	DisplayName   string       `xml:"D:displayname"`
	LastModified  string       `xml:"D:getlastmodified"`
	ContentLength *int64       `xml:"D:getcontentlength,omitempty"`
	ContentType   string       `xml:"D:getcontenttype,omitempty"`
	ETag          string       `xml:"D:getetag,omitempty"`
	ResourceType  resourceType `xml:"D:resourcetype"`
}

type resourceType struct {
	Collection *struct{} `xml:"D:collection,omitempty"`
}

type entry struct {
	rel  string
	full string
	info fs.FileInfo
}

func (h *Handler) propfind(w http.ResponseWriter, r *http.Request, rel, full string) {
	depth := r.Header.Get("Depth")
	if depth == "" {
		depth = "1"
	}
	if depth != "0" && depth != "1" {
		writeProblem(w, http.StatusBadRequest, "E_VALIDATION", "Only Depth 0 and 1 are supported")
		return
	}

	info, err := os.Stat(full)
	if err != nil {
		writeFSError(w, err)
		return
	}

	entries := []entry{{rel: rel, full: full, info: info}}
	if depth == "1" && info.IsDir() {
		children, err := os.ReadDir(full)
		if err != nil {
			writeFSError(w, err)
			return
		}
		for _, child := range children {
			childPath := filepath.Join(full, child.Name())
			childInfo, err := child.Info()
			if err != nil {
				continue
			}
			entries = append(entries, entry{
				rel:  path.Join(rel, child.Name()),
				full: childPath,
				info: childInfo,
			})
		}
	}

	doc := multiStatus{XMLNSD: "DAV:"}
	for _, item := range entries {
		doc.Responses = append(doc.Responses, h.responseFor(item))
	}

	body, err := xml.MarshalIndent(doc, "", "  ")
	if err != nil {
		writeProblem(w, http.StatusInternalServerError, "E_INTERNAL", "Failed to encode PROPFIND response")
		return
	}
	w.Header().Set("Content-Type", "application/xml; charset=utf-8")
	w.WriteHeader(http.StatusMultiStatus)
	_, _ = w.Write([]byte(xml.Header))
	_, _ = w.Write(body)
}

func (h *Handler) responseFor(item entry) response {
	p := prop{
		DisplayName:  path.Base(item.rel),
		LastModified: item.info.ModTime().UTC().Format(http.TimeFormat),
	}
	if item.rel == "" {
		p.DisplayName = "/"
	}

	if item.info.IsDir() {
		p.ResourceType.Collection = &struct{}{}
	} else {
		size := item.info.Size()
		p.ContentLength = &size
		p.ContentType = contentType(item.full)
		if etag, err := fileETag(item.full); err == nil {
			p.ETag = etag
		}
	}

	return response{
		Href: h.href(item.rel, item.info.IsDir()),
		Propstat: propstat{
			Prop:   p,
			Status: "HTTP/1.1 200 OK",
		},
	}
}

func contentType(name string) string {
	if ext := filepath.Ext(name); ext != "" {
		if ct := mime.TypeByExtension(ext); ct != "" {
			return ct
		}
	}
	return "application/octet-stream"
}
