// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 DAWOL contributors

// Package shared contains contract types shared by the DAWOL Go services.
// It must stay free of service-specific behavior and third-party dependencies.
package shared

import "runtime"

const (
	// License is the license identifier used by every DAWOL service.
	License = "AGPL-3.0-or-later"
	// SourceURL points at the corresponding source for network users.
	SourceURL = "https://github.com/cxykevin/dawol"
)

// VersionInfo is returned by every service's /v1/version endpoint. Services
// fill in the fields that apply to them; the build metadata is injected at
// link time in the cmd packages.
type VersionInfo struct {
	Service          string `json:"service"`
	Version          string `json:"version"`
	Commit           string `json:"commit,omitempty"`
	EngineVersion    string `json:"engineVersion,omitempty"`
	ContractsVersion string `json:"contractsVersion,omitempty"`
	License          string `json:"license"`
	SourceURL        string `json:"sourceUrl"`
	GoVersion        string `json:"goVersion,omitempty"`
	BuildTime        string `json:"buildTime,omitempty"`
}

// NewVersionInfo returns a VersionInfo populated with the values that are
// known at runtime. Build-specific values default to development markers.
func NewVersionInfo(service string) VersionInfo {
	return VersionInfo{
		Service:   service,
		Version:   "dev",
		License:   License,
		SourceURL: SourceURL,
		GoVersion: runtime.Version(),
	}
}
