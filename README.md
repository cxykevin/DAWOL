# DAWOL

WebDAV-first, browser-native digital audio workstation.

- **Frontend**: Rust → WebAssembly, fully canvas-drawn UI (no DOM widget framework)
- **Storage**: WebDAV-first project storage with local cache and offline editing
- **Audio**: SoundFont (SF2/SF3) playback in the browser, with a pluggable
  instrument interface for future cloud/neural instruments
- **Backend**: Go services for project/WebDAV gateway (`dawd`) and offline/cloud
  rendering (`daw-render`)
- **Automation**: a unified QuickJS runtime for expressions, user scripts and
  WebMCP tool handlers
- **Projects**: nested sub-projects with relative-path references

## Status

Planning complete; implementation not started. The roadmap and acceptance
criteria are in [docs/PLAN.md](docs/PLAN.md).

Detailed design:

- [UI abstraction layer](docs/design/01-ui.md)
- [WebDAV storage and project format](docs/design/02-storage.md)
- [Audio engine and neural instruments](docs/design/03-audio.md)
- [QuickJS runtime and WebMCP](docs/design/04-scripting-mcp.md)
- [Go backend services](docs/design/05-backend.md)
