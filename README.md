# DAWOL

WebDAV-first, browser-native digital audio workstation.

- **Frontend**: Rust → WebAssembly, fully canvas-drawn UI (no DOM widget framework),
  with a SynthV-style inspector / arrangement / piano-roll layout; see
  [docs/SYNTHV_UI.md](docs/SYNTHV_UI.md)
- **Storage**: WebDAV-first project storage with CRDT collaboration, local cache
  and offline editing
- **Collaboration**: real-time multi-user editing over CRDT, with an optional
  self-hosted Go relay (`daw-relay`)
- **Audio**: SoundFont (SF2) playback streamed from WebDAV, with a pluggable
  instrument interface for future cloud/neural instruments
- **Projects**: live-linked nested sub-projects, shown as compound clips in the
  parent timeline
- **Backend**: Go services for project/WebDAV gateway (`dawd`), realtime relay
  (`daw-relay`) and offline/cloud rendering (`daw-render`)
- **Automation**: a unified QuickJS runtime for expressions, user scripts and
  WebMCP tool handlers
- **No bundled soundfont**: every instrument asset is user-provided or pulled
  from WebDAV; missing assets are reported explicitly

## Status

M0 baseline is in place: a 13-crate Rust workspace (model, collab, storage, DSP,
audio host, scripting, MCP, UI, render, text, piano roll, collab UI, app) and
the three Go services (`dawd`, `daw-relay`, `daw-render`) build and test
locally. `cargo fmt`, `cargo clippy -D warnings`, `cargo test`, `go vet` and
`go test` pass. The remaining de-risking prototypes (wgpu/Baseline, AudioWorklet,
QuickJS wasm, Loro adapter, browser wasm build) and the exact local blockers are
tracked in [docs/M0.md](docs/M0.md). The roadmap and acceptance criteria are in
[docs/PLAN.md](docs/PLAN.md).

Detailed design:

- [v2 requirements delta](docs/design/00-delta-v2.md)
- [UI abstraction layer](docs/design/01-ui.md)
- [SynthV-style layout and keymap](docs/SYNTHV_UI.md)
- [WebDAV storage and project format](docs/design/02-storage.md)
- [Audio engine and neural instruments](docs/design/03-audio.md)
- [QuickJS runtime and WebMCP](docs/design/04-scripting-mcp.md)
- [Go backend services](docs/design/05-backend.md)
- [Realtime collaboration](docs/design/06-collaboration.md)
- [Live nested sub-projects](docs/design/07-nested-live.md)
- [License and browser baseline](docs/design/08-license-baseline.md)

## License

DAWOL is licensed under **AGPL-3.0-or-later**. See [LICENSE](LICENSE).
If you run a modified version as a network service, you must offer its
corresponding source to users (AGPL section 13); the provided `/source` endpoint
and repository `SOURCE` file are part of that compliance story.
