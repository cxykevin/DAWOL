// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 DAWOL contributors

package shared

import (
	"path"
	"regexp"
)

var sha256Hex = regexp.MustCompile(`^[0-9a-f]{64}$`)

// BlobRef points at a content-addressed blob. SHA256 is the lowercase hex
// digest, so equal content always maps to the same blob.
type BlobRef struct {
	SHA256      string `json:"sha256"`
	Size        int64  `json:"size"`
	Kind        string `json:"kind,omitempty"`
	ContentType string `json:"contentType,omitempty"`
}

// NewBlobRef builds a BlobRef after normalizing nothing: callers must pass a
// lowercase hex SHA-256 digest.
func NewBlobRef(sha256 string, size int64, kind string) BlobRef {
	return BlobRef{SHA256: sha256, Size: size, Kind: kind}
}

// Valid reports whether the reference has a well-formed digest and size.
func (b BlobRef) Valid() bool {
	return b.Size >= 0 && sha256Hex.MatchString(b.SHA256)
}

// Path returns the relative storage path
// blobs/<h[0:2]>/<h[2:4]>/<sha256> for a valid reference, or "" otherwise.
func (b BlobRef) Path() string {
	if !b.Valid() {
		return ""
	}
	return path.Join("blobs", b.SHA256[0:2], b.SHA256[2:4], b.SHA256)
}
