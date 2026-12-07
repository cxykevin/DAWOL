// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 DAWOL contributors

package shared

import (
	"encoding/json"
	"reflect"
	"strings"
	"testing"
)

func TestVersionInfoJSON(t *testing.T) {
	info := NewVersionInfo("dawd")
	info.Commit = "abc123"
	info.EngineVersion = "engine-1"
	info.ContractsVersion = "v1"

	data, err := json.Marshal(info)
	if err != nil {
		t.Fatalf("marshal version info: %v", err)
	}

	var decoded map[string]any
	if err := json.Unmarshal(data, &decoded); err != nil {
		t.Fatalf("unmarshal version info: %v", err)
	}
	for _, key := range []string{
		"service", "version", "commit", "engineVersion",
		"contractsVersion", "license", "sourceUrl", "goVersion",
	} {
		if _, ok := decoded[key]; !ok {
			t.Errorf("missing JSON key %q in %s", key, data)
		}
	}
	if decoded["service"] != "dawd" {
		t.Errorf("service = %v, want dawd", decoded["service"])
	}
	if decoded["license"] != License {
		t.Errorf("license = %v, want %s", decoded["license"], License)
	}
}

func TestVersionInfoOmitsEmptyOptionalFields(t *testing.T) {
	data, err := json.Marshal(VersionInfo{Service: "relay", Version: "dev", License: License})
	if err != nil {
		t.Fatalf("marshal version info: %v", err)
	}
	for _, key := range []string{"commit", "engineVersion", "buildTime", "goVersion"} {
		if strings.Contains(string(data), `"`+key+`"`) {
			t.Errorf("empty optional field %q was not omitted: %s", key, data)
		}
	}
}

func TestProblemJSONRoundTrip(t *testing.T) {
	original := NewProblem(412, "E_CONFLICT", "Precondition failed", "ETag does not match").
		WithRequestID("req-1")
	original.Instance = "/dav/project.json"
	original.Retryable = true
	original.Errors = []FieldError{{Field: "range", Code: "E_VALIDATION", Detail: "bad range"}}

	data, err := json.Marshal(original)
	if err != nil {
		t.Fatalf("marshal problem: %v", err)
	}

	var decoded Problem
	if err := json.Unmarshal(data, &decoded); err != nil {
		t.Fatalf("unmarshal problem: %v", err)
	}
	if !reflect.DeepEqual(decoded, original) {
		t.Fatalf("round trip mismatch:\n got %#v\nwant %#v", decoded, original)
	}
	if decoded.Error() == "" {
		t.Fatal("Problem.Error returned an empty string")
	}
}

func TestProblemOmitsOptionalFields(t *testing.T) {
	data, err := json.Marshal(NewProblem(404, "E_NOT_FOUND", "Not found", ""))
	if err != nil {
		t.Fatalf("marshal problem: %v", err)
	}
	for _, key := range []string{"detail", "instance", "requestId", "retryable", "errors"} {
		if strings.Contains(string(data), `"`+key+`"`) {
			t.Errorf("empty optional field %q was not omitted: %s", key, data)
		}
	}
	if !strings.Contains(string(data), `"type":"about:blank"`) {
		t.Errorf("missing about:blank type: %s", data)
	}
}

func TestBlobRefJSONAndPath(t *testing.T) {
	const digest = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
	ref := NewBlobRef(digest, 1024, "artifact")
	ref.ContentType = "audio/wav"

	data, err := json.Marshal(ref)
	if err != nil {
		t.Fatalf("marshal blob ref: %v", err)
	}
	var decoded BlobRef
	if err := json.Unmarshal(data, &decoded); err != nil {
		t.Fatalf("unmarshal blob ref: %v", err)
	}
	if decoded != ref {
		t.Fatalf("round trip mismatch: got %#v want %#v", decoded, ref)
	}
	if !decoded.Valid() {
		t.Fatal("expected valid blob ref")
	}
	wantPath := "blobs/01/23/" + digest
	if got := decoded.Path(); got != wantPath {
		t.Fatalf("Path() = %q, want %q", got, wantPath)
	}
}

func TestBlobRefRejectsBadDigests(t *testing.T) {
	for _, digest := range []string{
		"",
		"0123",
		"0123456789ABCDEF0123456789abcdef0123456789abcdef0123456789abcdef",
		"zz3456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
	} {
		ref := NewBlobRef(digest, 1, "file")
		if ref.Valid() {
			t.Errorf("digest %q unexpectedly valid", digest)
		}
		if ref.Path() != "" {
			t.Errorf("digest %q produced path %q", digest, ref.Path())
		}
	}
	if (BlobRef{SHA256: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef", Size: -1}).Valid() {
		t.Error("negative size unexpectedly valid")
	}
}
