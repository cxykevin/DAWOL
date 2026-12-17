# SynthV-style editor layout and keymap

This document records the UI target and the external evidence used for the
frontend rewrite. The editor is still DAWOL (Rust/WASM + Canvas2D); only the
layout and interaction vocabulary follow Synthesizer V Studio.

## Layout target

```
+-----------------------------------------------------------------------+
| transport: play / stop / open / save / help   project info   BPM  time |
+----------------------+------------------------------------------------+
| property inspector   | arrangement (track headers + timeline)         |
|  工程 / 轨道 / 音符    |                                                |
|                      +------------------------------------------------+
|                      | piano roll header + body (collapsible with P)  |
+----------------------+------------------------------------------------+
| status bar                                                            |
+-----------------------------------------------------------------------+
```

- The left sidebar is a contextual inspector: it switches to 工程 / 轨道 /
  音符 as the selection changes; the tabs can also be clicked directly.
- The right side is split vertically: track lanes on top and the piano roll
  under them. The piano roll folds down to its header and gives the height back
  to the arrangement.
- The existing transport, WebDAV/local storage, WASM audio and collaboration
  code are reused; this is a re-layout, not a backend rewrite.

## Evidence: official Synthesizer V Studio 2 manual

Version 2 manual (current at the time of writing):

- https://sv2.docs.dreamtonics.com/zh/home
- UI / panels: https://svdocs.dreamtonics.com/zh/interface
- Piano roll: https://svdocs.dreamtonics.com/zh/pianoroll
- Notes panel: https://svdocs.dreamtonics.com/zh/notes-panel
- Transport: https://svdocs.dreamtonics.com/zh/transport
- Settings / shortcuts: https://svdocs.dreamtonics.com/zh/settings

Screenshots that were checked while implementing this layout:

- Main window: https://svdocs.dreamtonics.com/interface/interface_whole1.png
- Arrangement: https://svdocs.dreamtonics.com/interface/interface_arrangement1.png
- Piano roll: https://svdocs.dreamtonics.com/interface/interface_pianoroll1.png
- Side panels / launch bar: https://svdocs.dreamtonics.com/interface/interface_sidepanel1.png
- Notes panel: https://svdocs.dreamtonics.com/notes-panel/notes-panel_whole1.png
- Piano roll tools: https://svdocs.dreamtonics.com/pianoroll/pianoroll_pianoroll1.png

The official manual does **not** publish a default keyboard-shortcut table; the
settings page only explains how to assign shortcuts. The keys below therefore
come from the explicit shortcut tables on the piano-roll, notes-panel and
transport pages, plus the documented mouse gestures.

## Implemented keymap

| Action | Key / gesture | State |
|---|---|---|
| Play / pause | `Space` | implemented |
| Stop and return to start | `Ctrl`/`Cmd` + `Space` | implemented |
| Jump to project end | `Ctrl`/`Cmd` + `End` | implemented |
| Move playhead one bar | `←` / `→` (no note selected) | implemented |
| Note edit mode (default) | `Alt` + `1` or header 编辑 | implemented |
| Note create mode | `Alt` + `2` or header 创建 | implemented |
| Create a note in edit mode | double-click empty grid | fixed one-grid-step note |
| Next / previous note | `Tab` / `Shift` + `Tab` | implemented |
| Add / remove from selection | `Ctrl`/`Cmd` + click | implemented |
| Range selection | `Shift` + click | implemented |
| Select all / clear selection | `Ctrl`/`Cmd` + `A` / `Esc` | implemented |
| Move note horizontally only | `Ctrl`/`Cmd` + drag | implemented |
| Move note vertically only | `Shift` + drag | implemented |
| Move without snapping | `Alt` + drag | implemented |
| Octave up / down | `Ctrl`/`Cmd` + `↑` / `↓` | implemented |
| Quantize to grid | `Ctrl`/`Cmd` + `G` | implemented |
| Transpose ±1 semitone | `Alt` + `T` / `Alt` + `Shift` + `T` | fallback; see conflicts |
| Copy / cut / paste | `Ctrl`/`Cmd` + `C` / `X` / `V` | implemented (paste at playhead) |
| Delete | `Delete` / `Backspace` | implemented |
| Undo / redo | `Ctrl`/`Cmd` + `Z` / `Ctrl`/`Cmd` + `Shift` + `Z` | implemented |
| Edit lyric | double-click a note | implemented |
| Zoom | `Ctrl`/`Cmd` + wheel over the piano roll | implemented |
| Horizontal scroll | `Shift` + wheel, or horizontal wheel | implemented |
| Collapse / expand piano roll | `P` or the piano-roll header button | implemented |
| Cycle snap grid | `G` | implemented (DAWOL extra) |
| Toggle mixer | `M` | implemented (DAWOL extra) |

## Deliberate divergences and browser conflicts

Some SynthV defaults are reserved by the browser and cannot be reliably
intercepted from a web page:

- `Ctrl`/`Cmd` + `T` opens a browser tab, so transpose uses `Alt` + `T`.
- `Ctrl` + `Tab` switches browser tabs, so previous-note navigation uses
  `Shift` + `Tab`.
- `Ctrl`/`Cmd` + `L` focuses the address bar, so batch lyric fill is not bound;
  double-click still edits one note's lyric.
- `Ctrl`/`Cmd` + `B` is left free for the browser; the inspector tabs replace the
  notes-panel toggle.
- `Ctrl`/`Cmd` + `M` note mute is not implemented because the project note model
  has no muted field yet; track mute/solo is available in the inspector and
  mixer.

Other intentional limits:

- Paste is always at the playhead, not a per-paste dialog.
- Double-click creation in edit mode commits one grid-step length immediately
  instead of following the second press into a drag; `Alt` + `2` drag creation
  supports arbitrary lengths.
- AI retakes, voicebanks, phoneme timing and pitch-curve modes are out of scope
  for this editor milestone.
- The pitch-axis title/marker and the status bar text are canvas-drawn; no DOM
  accessibility tree exists beyond the aria-live status element.

## Verification

- `cargo test -p daw-app -p daw-pianoroll -p daw-ui --lib`
- `cargo fmt --all -- --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `bash tools/build-wasm.sh` followed by a Playwright smoke run against
  `http://127.0.0.1:8080/web/`: startup selects track 0 and shows 轨道,
  double-click creation reports `已创建 · 5 音符`, note click switches to 音符,
  `Alt`+`1`/`2`, `Tab`, `Ctrl`+`G`, `Ctrl`+click, `P` collapse/expand and `Esc`
  deselect update the aria-live status without page errors.
