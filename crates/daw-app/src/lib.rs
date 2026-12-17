// SPDX-License-Identifier: AGPL-3.0-or-later

//! Browser entry point and M2 editor shell.
//!
//! The shell uses the platform-free `daw-ui` model and Canvas2D only for the
//! browser adapter. WebGL2/WebGPU remain behind `daw_render::RenderBackend`;
//! this milestone is deliberately a small, testable canvas shell rather than
//! the full GPU renderer.

#![forbid(unsafe_code)]

mod editor;
mod mixer;
mod pianoroll;
mod storage;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::{spawn_local, JsFuture};
use web_sys::{
    AudioBufferSourceNode, AudioContext, AudioContextState, AudioWorkletNode,
    AudioWorkletNodeOptions, Blob, BroadcastChannel, CanvasRenderingContext2d, Event, File,
    FileSystemDirectoryHandle, FileSystemFileHandle, FileSystemGetDirectoryOptions,
    FileSystemGetFileOptions, FileSystemWritableFileStream, Headers, HtmlAnchorElement,
    HtmlCanvasElement, HtmlElement, HtmlInputElement, KeyboardEvent, MessageEvent, MouseEvent,
    PointerEvent, Request, RequestInit, RequestMode, Response, Storage, Url, WheelEvent,
};

use daw_audio_host::nested::{flatten_project, MapSource};
use daw_audio_host::{
    render_project, render_project_with_assets, AssetLibrary, AudioRender, RenderError,
    RenderOptions, RenderRange, Sf2Bank,
};
use daw_collab::{CollabDoc, NoteOp};
use daw_collab_ui::{CollabView, ConnectionState, PeerColor, PeerPresence, Selection};
use daw_model::{AssetKind, AssetRef, InstrumentRef, Note, Project, PPQ};
use daw_pianoroll::{PianoRoll, Tool, Viewport as RollViewport};
use daw_storage::ProjectRepo;
use daw_ui::{
    ClipRow, Color, KeyModifiers, PaintCmd, PaintList, Point, Rect, ShellEffect, ShellHit,
    ShellState, TrackRow,
};

use storage::BrowserStorage;

/// Returns the crate version for the diagnostics page.
#[must_use]
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Starts the M2 editor shell.
#[wasm_bindgen]
pub fn start(canvas_id: &str) -> Result<(), JsValue> {
    console_error_panic_hook::set_once();

    let window = web_sys::window().ok_or_else(|| JsValue::from_str("window unavailable"))?;
    let document = window
        .document()
        .ok_or_else(|| JsValue::from_str("document unavailable"))?;
    let element = document
        .get_element_by_id(canvas_id)
        .ok_or_else(|| JsValue::from_str(&format!("canvas #{canvas_id} not found")))?;
    let canvas: HtmlCanvasElement = element.dyn_into()?;

    let context = canvas
        .get_context("2d")?
        .ok_or_else(|| JsValue::from_str("Canvas2D unavailable"))?;
    let context: CanvasRenderingContext2d = context.dyn_into()?;
    context.set_text_align("left");
    context.set_text_baseline("middle");

    let storage = window
        .local_storage()?
        .ok_or_else(|| JsValue::from_str("localStorage unavailable"))?;
    let repo = ProjectRepo::new(Box::new(BrowserStorage::new(storage)), "projects/demo")
        .map_err(js_error)?;

    let app = Rc::new(RefCell::new(App::new(
        window, document, canvas, context, repo,
    )?));
    App::install_handlers(&app)?;
    App::start_ticker(&app)?;
    App::init_audio_worklet(&app);
    App::restore_opfs_assets(&app);
    app.borrow_mut().render()?;
    Ok(())
}

fn js_error(error: impl std::fmt::Display) -> JsValue {
    JsValue::from_str(&error.to_string())
}

fn worklet_log_error(stage: &str, error: &JsValue) {
    web_sys::console::warn_2(&JsValue::from_str(stage), error);
}

fn now_ms() -> f64 {
    js_sys::Date::now()
}

const OPFS_ASSET_DIR: &str = "dawol-assets";

async fn opfs_asset_dir() -> Result<FileSystemDirectoryHandle, JsValue> {
    let storage = web_sys::window()
        .ok_or_else(|| JsValue::from_str("window unavailable"))?
        .navigator()
        .storage();
    let root = JsFuture::from(storage.get_directory()).await?;
    let root: FileSystemDirectoryHandle = root.dyn_into()?;
    let options = FileSystemGetDirectoryOptions::new();
    options.set_create(true);
    let dir =
        JsFuture::from(root.get_directory_handle_with_options(OPFS_ASSET_DIR, &options)).await?;
    dir.dyn_into()
}

async fn opfs_write_asset(sha256: &str, bytes: &[u8]) -> Result<(), JsValue> {
    let dir = opfs_asset_dir().await?;
    let options = FileSystemGetFileOptions::new();
    options.set_create(true);
    let file: FileSystemFileHandle =
        JsFuture::from(dir.get_file_handle_with_options(&format!("{sha256}.sf2"), &options))
            .await?
            .dyn_into()?;
    let writable: FileSystemWritableFileStream =
        JsFuture::from(file.create_writable()).await?.dyn_into()?;
    JsFuture::from(writable.write_with_u8_array(bytes)?).await?;
    JsFuture::from(writable.close()).await?;
    Ok(())
}

async fn opfs_read_asset(sha256: &str) -> Result<Option<Vec<u8>>, JsValue> {
    let dir = opfs_asset_dir().await?;
    let file = match JsFuture::from(dir.get_file_handle(&format!("{sha256}.sf2"))).await {
        Ok(handle) => handle.dyn_into::<FileSystemFileHandle>()?,
        Err(_) => return Ok(None),
    };
    let blob = JsFuture::from(file.get_file()).await?;
    let blob: File = blob.dyn_into()?;
    let buffer = JsFuture::from(blob.array_buffer()).await?;
    Ok(Some(js_sys::Uint8Array::new(&buffer).to_vec()))
}

const SF2_RANGE_SEGMENT: usize = 1024 * 1024;
const SF2_BROWSER_MAX: usize = 128 * 1024 * 1024;
const WORKLET_PARAM_CAPACITY: i32 = 1024;
const WORKLET_PARAM_GAIN: u32 = 0;
const WORKLET_PARAM_PAN: u32 = 1;
const WORKLET_PARAM_MASTER_GAIN: u32 = 3;

async fn fetch_sf2_webdav(url: &str) -> Result<Vec<u8>, JsValue> {
    let window = web_sys::window().ok_or_else(|| JsValue::from_str("window unavailable"))?;
    let mut bytes = Vec::new();
    let mut start = 0_usize;
    let mut total = None;
    loop {
        if start >= SF2_BROWSER_MAX {
            return Err(JsValue::from_str("SF2 WebDAV file exceeds 128 MiB"));
        }
        let headers = Headers::new()?;
        let end = start.saturating_add(SF2_RANGE_SEGMENT).saturating_sub(1);
        headers.set("Range", &format!("bytes={start}-{end}"))?;
        let init = RequestInit::new();
        init.set_method("GET");
        init.set_headers(&headers);
        init.set_mode(RequestMode::Cors);
        let request = Request::new_with_str_and_init(url, &init)?;
        let response = JsFuture::from(window.fetch_with_request(&request)).await?;
        let response: Response = response.dyn_into()?;
        let status = response.status();
        if let Some(range) = response.headers().get("Content-Range")? {
            if let Some((_, value)) = range.rsplit_once('/') {
                total = value.parse::<usize>().ok().or(total);
            }
        }
        let body = JsFuture::from(response.array_buffer()?).await?;
        let chunk = js_sys::Uint8Array::new(&body).to_vec();
        match status {
            206 => {
                if chunk.is_empty() {
                    break;
                }
                bytes.extend_from_slice(&chunk);
                start = bytes.len();
                if bytes.len() > SF2_BROWSER_MAX {
                    return Err(JsValue::from_str("SF2 WebDAV file exceeds 128 MiB"));
                }
                if total.is_some_and(|total| bytes.len() >= total) {
                    break;
                }
                if chunk.len() < SF2_RANGE_SEGMENT {
                    break;
                }
            }
            200 => {
                if !bytes.is_empty() {
                    return Err(JsValue::from_str("WebDAV server changed Range mode"));
                }
                bytes = chunk;
                break;
            }
            404 => return Err(JsValue::from_str("SF2 WebDAV 404")),
            416 => {
                if bytes.is_empty() {
                    return Err(JsValue::from_str("SF2 WebDAV invalid range"));
                }
                break;
            }
            _ => return Err(JsValue::from_str(&format!("SF2 WebDAV HTTP {status}"))),
        }
    }
    if bytes.is_empty() {
        return Err(JsValue::from_str("SF2 WebDAV returned no bytes"));
    }
    if total.is_some_and(|total| bytes.len() != total) {
        return Err(JsValue::from_str("SF2 WebDAV incomplete file"));
    }
    Ok(bytes)
}

fn import_sf2_from_webdav(app: Rc<RefCell<App>>) {
    let Some(window) = web_sys::window() else {
        return;
    };
    let Ok(Some(url)) = window.prompt_with_message("SF2 WebDAV URL（支持 Range）") else {
        return;
    };
    let url = url.trim().to_string();
    if url.is_empty() {
        return;
    }
    {
        let mut app = app.borrow_mut();
        app.shell.set_status("WebDAV SF2 下载中…");
        app.render_now();
    }
    spawn_local(async move {
        match fetch_sf2_webdav(&url).await {
            Ok(bytes) => {
                let size = bytes.len();
                app.borrow_mut().import_sf2_bytes(bytes);
                let mut app = app.borrow_mut();
                app.shell
                    .set_status(format!("WebDAV SF2 已下载 · {} KB", size / 1024));
                app.render_now();
            }
            Err(error) => {
                let message = error.as_string().unwrap_or_else(|| format!("{error:?}"));
                let mut app = app.borrow_mut();
                app.shell.set_status(format!("WebDAV SF2 失败：{message}"));
                app.render_now();
            }
        }
    });
}

#[derive(Debug)]
struct RemoteOp {
    client_id: String,
    clip_id: String,
    op: NoteOp,
}

#[derive(Debug)]
enum RemoteMessage {
    Op(RemoteOp),
    SyncRequest {
        client_id: String,
        clip_id: String,
    },
    SyncState {
        client_id: String,
        clip_id: String,
        doc: CollabDoc,
    },
}

type RemoteQueue = Rc<RefCell<Vec<RemoteMessage>>>;

#[derive(Debug, Serialize, Deserialize)]
struct SyncRequestMessage {
    kind: String,
    client_id: String,
    clip_id: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct SyncStateMessage {
    kind: String,
    client_id: String,
    clip_id: String,
    doc: CollabDoc,
}

const SYNC_REQUEST_KIND: &str = "sync-request";
const SYNC_STATE_KIND: &str = "sync-state";

struct App {
    window: web_sys::Window,
    canvas: HtmlCanvasElement,
    context: CanvasRenderingContext2d,
    shell: ShellState,
    project: Project,
    repo: ProjectRepo,
    storage: Storage,
    nested_docs: HashMap<String, Project>,
    nested_error: Option<String>,
    nested_open: bool,
    project_etag: Option<String>,
    collab: Rc<RefCell<CollabView>>,
    channel: Option<BroadcastChannel>,
    client_id: String,
    last_tick_ms: f64,
    play_start_tick: u64,
    last_presence_ms: f64,
    live: HtmlElement,
    announced: String,
    piano_roll: PianoRoll,
    piano_open: bool,
    piano_collapsed: bool,
    piano_clip: Option<(String, String)>,
    editor_layout: editor::EditorLayout,
    inspector: editor::InspectorTab,
    last_note_selection: usize,
    mixer: mixer::MixerState,
    mixer_open: bool,
    mixer_drag: Option<mixer::MixerDrag>,
    collab_doc: CollabDoc,
    collab_clip: Option<String>,
    pending_remote_ops: RemoteQueue,
    text_editor: Option<HtmlElement>,
    text_note_id: Option<String>,
    wheel_accum: f64,
    audio_context: Option<AudioContext>,
    audio_source: Option<AudioBufferSourceNode>,
    audio_worklet: Option<AudioWorkletNode>,
    audio_worklet_active: bool,
    audio_worklet_realtime: bool,
    audio_param_sab: Option<JsValue>,
    worklet_msg_cb: Option<Closure<dyn FnMut(MessageEvent)>>,
    audio_end_tick: Option<u64>,
    audio_chunk_end_tick: Option<u64>,
    audio_chunk_project_end: Option<u64>,
    audio_unavailable: bool,
    asset_library: AssetLibrary,
    sf2_input: Option<HtmlInputElement>,
    sf2_input_cb: Option<Closure<dyn FnMut(Event)>>,
    sf2_presets: Vec<(u16, u16, String)>,
    sf2_preset_asset: Option<String>,
    sf2_preset_index: usize,
    key_cb: Option<Closure<dyn FnMut(KeyboardEvent)>>,
    pointer_down_cb: Option<Closure<dyn FnMut(PointerEvent)>>,
    pointer_move_cb: Option<Closure<dyn FnMut(PointerEvent)>>,
    pointer_up_cb: Option<Closure<dyn FnMut(PointerEvent)>>,
    wheel_cb: Option<Closure<dyn FnMut(WheelEvent)>>,
    dblclick_cb: Option<Closure<dyn FnMut(MouseEvent)>>,
    text_click_cb: Option<Closure<dyn FnMut(Event)>>,
    resize_cb: Option<Closure<dyn FnMut()>>,
    tick_cb: Option<Closure<dyn FnMut()>>,
    #[allow(dead_code)]
    presence_cb: Option<Closure<dyn FnMut(MessageEvent)>>,
}

impl App {
    fn new(
        window: web_sys::Window,
        document: web_sys::Document,
        canvas: HtmlCanvasElement,
        context: CanvasRenderingContext2d,
        repo: ProjectRepo,
    ) -> Result<Self, JsValue> {
        let client_id = format!(
            "client-{:x}",
            (now_ms() as u64) ^ (js_sys::Math::random() * 1_000_000.0) as u64
        );
        let collab = Rc::new(RefCell::new(CollabView::new(client_id.clone())));
        let channel = BroadcastChannel::new("dawol-presence").ok();
        if channel.is_some() {
            collab.borrow_mut().set_connection(ConnectionState::Online);
        }

        let pending_remote_ops: RemoteQueue = Rc::new(RefCell::new(Vec::new()));
        let presence_cb = channel.as_ref().map(|channel| {
            let collab = collab.clone();
            let local = client_id.clone();
            let remote_ops = pending_remote_ops.clone();
            let callback = Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
                let Some(text) = event.data().as_string() else {
                    return;
                };
                if text.starts_with('{') {
                    if let Some(message) = parse_sync_message(&text) {
                        let from_self = match &message {
                            RemoteMessage::SyncRequest { client_id, .. }
                            | RemoteMessage::SyncState { client_id, .. } => client_id == &local,
                            RemoteMessage::Op(..) => false,
                        };
                        if !from_self {
                            remote_ops.borrow_mut().push(message);
                        }
                    }
                } else if text.starts_with('[') {
                    if let Some((client_id, clip_id, op)) = parse_note_op(&text) {
                        if client_id != local {
                            remote_ops.borrow_mut().push(RemoteMessage::Op(RemoteOp {
                                client_id,
                                clip_id,
                                op,
                            }));
                        }
                    }
                } else if let Some(peer) = parse_presence(&text) {
                    if peer.client_id != local {
                        collab.borrow_mut().upsert_peer(peer, now_ms() as u64);
                    }
                }
            });
            channel.set_onmessage(Some(callback.as_ref().unchecked_ref()));
            callback
        });

        let width = window.inner_width()?.as_f64().unwrap_or(1280.0).max(360.0);
        let height = window.inner_height()?.as_f64().unwrap_or(720.0).max(200.0);
        let editor_layout = editor::EditorLayout::new(width as f32, height as f32, false);
        let shell = ShellState::new(editor_layout.shell_layout());

        let live = document.create_element("div")?;
        let live: HtmlElement = live.dyn_into()?;
        live.set_attribute("id", "dawol-status")?;
        live.set_attribute("aria-live", "polite")?;
        live.set_attribute(
            "style",
            "position:absolute;width:1px;height:1px;overflow:hidden;clip-path:inset(50%);",
        )?;
        if let Some(body) = document.body() {
            body.append_child(&live)?;
        }

        let initial_project = Project::demo();
        let initial_mixer = mixer::MixerState::from_project(&initial_project);
        let storage = window
            .local_storage()?
            .ok_or_else(|| JsValue::from_str("localStorage unavailable"))?;
        let mut app = Self {
            window,
            canvas,
            context,
            shell,
            project: initial_project,
            repo,
            storage,
            nested_docs: HashMap::new(),
            nested_error: None,
            nested_open: false,
            project_etag: None,
            collab,
            channel,
            client_id,
            last_tick_ms: now_ms(),
            play_start_tick: 0,
            last_presence_ms: 0.0,
            live,
            announced: String::new(),
            piano_roll: PianoRoll::default(),
            piano_open: false,
            piano_collapsed: false,
            piano_clip: None,
            editor_layout,
            inspector: editor::InspectorTab::Project,
            last_note_selection: 0,
            mixer: initial_mixer,
            mixer_open: false,
            mixer_drag: None,
            collab_doc: CollabDoc::new(),
            collab_clip: None,
            pending_remote_ops,
            text_editor: None,
            text_note_id: None,
            wheel_accum: 0.0,
            audio_context: None,
            audio_source: None,
            audio_worklet: None,
            audio_worklet_active: false,
            audio_worklet_realtime: false,
            audio_param_sab: None,
            worklet_msg_cb: None,
            audio_end_tick: None,
            audio_chunk_end_tick: None,
            audio_chunk_project_end: None,
            audio_unavailable: false,
            asset_library: AssetLibrary::new(),
            sf2_input: None,
            sf2_input_cb: None,
            sf2_presets: Vec::new(),
            sf2_preset_asset: None,
            sf2_preset_index: 0,
            key_cb: None,
            pointer_down_cb: None,
            pointer_move_cb: None,
            pointer_up_cb: None,
            wheel_cb: None,
            dblclick_cb: None,
            text_click_cb: None,
            resize_cb: None,
            tick_cb: None,
            presence_cb,
        };
        app.piano_roll
            .set_id_prefix(format!("{}-note", app.client_id));

        let mut status = "未保存 · Demo".to_string();
        match app.repo.load() {
            Ok(Some(loaded)) => {
                status = format!("已打开 rev {}", loaded.project.rev);
                app.set_project(loaded.project, Some(loaded.etag), status);
            }
            Ok(None) => app.set_project(Project::demo(), None, status),
            Err(error) => {
                status = format!("加载失败：{error}");
                app.set_project(Project::demo(), None, status);
            }
        }
        app.piano_collapsed = false;
        app.piano_roll.set_tool(Tool::Select);
        if app.shell.selected_track.is_none() && !app.project.tracks.is_empty() {
            app.shell.selected_track = Some(0);
        }
        if app.shell.selected_track.is_some() {
            app.inspector = editor::InspectorTab::Track;
        }
        app.select_piano_clip();
        app.resize_canvas()?;
        app.update_a11y()?;
        let _ = app.canvas.clone().dyn_into::<HtmlElement>()?.focus();
        Ok(app)
    }

    fn set_project(&mut self, project: Project, etag: Option<String>, status: impl Into<String>) {
        self.shell.transport.bpm = project
            .tempo
            .segments
            .first()
            .map_or(120.0, |segment| segment.bpm as f32);
        self.shell.set_tracks(project_to_tracks(&project));
        self.project = project;
        self.project_etag = etag;
        self.reload_nested_docs();
        self.mixer = mixer::MixerState::from_project(&self.project);
        self.shell.set_status(status);
        if self.piano_open {
            self.reload_piano();
        }
    }

    /// Loads live child documents through the same `ProjectRepo` used for the
    /// root project. BrowserStorage is synchronous, so this is a deterministic
    /// bounded walk rather than an async CRDT wait.
    fn reload_nested_docs(&mut self) {
        self.nested_docs.clear();
        self.nested_error = None;
        let mut pending: Vec<(String, String)> = self
            .project
            .subprojects
            .iter()
            .map(|placement| (placement.doc_id.clone(), placement.path.clone()))
            .collect();
        let mut visited = HashSet::new();
        while let Some((doc_id, path)) = pending.pop() {
            if !visited.insert(doc_id.clone()) || visited.len() > 64 {
                continue;
            }
            let root = if path.trim().is_empty() {
                format!("projects/{doc_id}")
            } else {
                path.trim().trim_matches('/').to_string()
            };
            let repo =
                match ProjectRepo::new(Box::new(BrowserStorage::new(self.storage.clone())), root) {
                    Ok(repo) => repo,
                    Err(error) => {
                        self.nested_error = Some(format!("{doc_id}: {error}"));
                        continue;
                    }
                };
            match repo.load() {
                Ok(Some(loaded)) => {
                    let child = loaded.project;
                    for nested in &child.subprojects {
                        pending.push((nested.doc_id.clone(), nested.path.clone()));
                    }
                    self.nested_docs.insert(doc_id, child);
                }
                Ok(None) => {
                    if self.nested_error.is_none() {
                        self.nested_error = Some(format!("{doc_id}: 未找到 project.json"));
                    }
                }
                Err(error) => {
                    self.nested_error = Some(format!("{doc_id}: {error}"));
                }
            }
        }
    }

    fn flattened_project(&self) -> Result<Project, String> {
        if self.project.subprojects.is_empty() {
            return Ok(self.project.clone());
        }
        let mut source = MapSource::new();
        for child in self.nested_docs.values() {
            source.insert(child.clone());
        }
        flatten_project(&self.project, &source).map_err(|error| error.to_string())
    }

    fn project_range(&self) -> Result<RenderRange, RenderError> {
        let project = self.flattened_project().map_err(RenderError::Nested)?;
        RenderRange::whole_project(&project).ok_or(RenderError::EmptyRange)
    }

    fn selected_clip(&self) -> Option<(String, String)> {
        let index = self.shell.selected_track.unwrap_or(0);
        let track = self.project.tracks.get(index)?;
        let clip = track.clips.first()?;
        Some((track.id.clone(), clip.id.clone()))
    }

    fn clip_notes(&self, track_id: &str, clip_id: &str) -> Option<Vec<Note>> {
        self.project
            .tracks
            .iter()
            .find(|track| track.id == track_id)?
            .clips
            .iter()
            .find(|clip| clip.id == clip_id)
            .map(|clip| clip.notes.clone())
    }

    fn piano_panel(&self) -> Rect {
        self.editor_layout.piano_body
    }

    fn relayout_editor(&mut self) {
        let width = self
            .window
            .inner_width()
            .ok()
            .and_then(|value| value.as_f64())
            .unwrap_or(1280.0) as f32;
        let height = self
            .window
            .inner_height()
            .ok()
            .and_then(|value| value.as_f64())
            .unwrap_or(720.0) as f32;
        self.editor_layout = editor::EditorLayout::new(width, height, self.piano_collapsed);
        self.shell.layout = self.editor_layout.shell_layout();
    }

    fn sync_piano_layout(&mut self) {
        let panel = self.piano_panel();
        let clip = pianoroll::note_clip(panel);
        self.piano_roll
            .set_viewport(RollViewport::with_origin(0.25, 0.0, f64::from(clip[0])));
    }

    /// Loads the first clip of the selected track into the piano roll. This is
    /// intentionally separate from the collapse toggle: selecting another
    /// track must replace the editor contents even while the panel is folded.
    fn select_piano_clip(&mut self) -> bool {
        let Some((track_id, clip_id)) = self.selected_clip() else {
            self.shell.set_status("没有可编辑的 MIDI 片段");
            return false;
        };
        let Some(notes) = self.clip_notes(&track_id, &clip_id) else {
            self.shell.set_status("片段不存在");
            return false;
        };
        let key = format!("{track_id}/{clip_id}");
        if self.collab_clip.as_deref() != Some(key.as_str()) {
            self.collab_doc = CollabDoc::from_notes(&notes);
            self.collab_clip = Some(key.clone());
        }
        self.piano_roll.set_notes(notes);
        self.piano_roll.set_pitch_top(60);
        self.piano_roll.row_height = 14.0;
        self.piano_clip = Some((track_id, clip_id));
        self.piano_open = true;
        self.sync_piano_layout();
        self.request_full_sync(&key);
        true
    }

    fn toggle_piano(&mut self) {
        if self.piano_open {
            self.piano_collapsed = !self.piano_collapsed;
            self.relayout_editor();
            if !self.piano_collapsed {
                self.sync_piano_layout();
            }
            self.shell.set_status(if self.piano_collapsed {
                "钢琴卷帘已收起 · P 展开"
            } else {
                "钢琴卷帘已展开 · Alt+1/2 切换工具 · P 收起"
            });
            return;
        }
        if self.select_piano_clip() {
            self.piano_collapsed = false;
            self.relayout_editor();
            self.sync_piano_layout();
            self.shell
                .set_status("钢琴卷帘已展开 · Alt+1/2 切换工具 · P 收起");
        }
    }

    fn reload_piano(&mut self) {
        let Some((track_id, clip_id)) = self.piano_clip.clone() else {
            self.piano_open = false;
            return;
        };
        match self.clip_notes(&track_id, &clip_id) {
            Some(notes) => {
                let key = format!("{track_id}/{clip_id}");
                let is_same_clip = self.collab_clip.as_deref() == Some(key.as_str());
                let snapshot = CollabDoc::from_notes(&notes);
                if is_same_clip {
                    self.collab_doc.merge(&snapshot);
                } else {
                    self.collab_doc = snapshot;
                    self.collab_clip = Some(key.clone());
                    self.request_full_sync(&key);
                }
                let merged: Vec<Note> = self.collab_doc.notes().into_iter().cloned().collect();
                self.piano_roll.set_notes(merged);
                self.sync_piano_layout();
            }
            None => {
                self.piano_open = false;
                self.piano_clip = None;
                self.collab_clip = None;
            }
        }
    }

    fn sync_piano_to_project(&mut self) {
        let Some((track_id, clip_id)) = self.piano_clip.clone() else {
            return;
        };
        if let Some(track) = self
            .project
            .tracks
            .iter_mut()
            .find(|track| track.id == track_id)
        {
            if let Some(clip) = track.clips.iter_mut().find(|clip| clip.id == clip_id) {
                clip.notes = self.piano_roll.notes().to_vec();
            }
        }
    }

    fn remote_selections(&self) -> Vec<(Color, Vec<String>)> {
        let now = now_ms() as u64;
        let view = self.collab.borrow();
        view.remote_peers(now)
            .into_iter()
            .filter(|peer| !peer.selection.note_ids.is_empty())
            .map(|peer| {
                (
                    Color::rgb(peer.color.r, peer.color.g, peer.color.b),
                    peer.selection.note_ids.clone(),
                )
            })
            .collect()
    }

    fn resize_canvas(&mut self) -> Result<(), JsValue> {
        let width = self
            .window
            .inner_width()?
            .as_f64()
            .unwrap_or(1280.0)
            .max(360.0);
        let height = self
            .window
            .inner_height()?
            .as_f64()
            .unwrap_or(720.0)
            .max(200.0);
        let dpr = self.window.device_pixel_ratio().clamp(1.0, 2.0);
        self.canvas.set_width((width * dpr).round() as u32);
        self.canvas.set_height((height * dpr).round() as u32);
        self.canvas.set_attribute(
            "style",
            &format!("width:{width}px;height:{height}px;display:block;"),
        )?;
        self.canvas.set_attribute("role", "application")?;
        self.canvas.set_attribute("tabindex", "0")?;
        self.context.set_transform(dpr, 0.0, 0.0, dpr, 0.0, 0.0)?;
        self.relayout_editor();
        if self.piano_open && !self.piano_collapsed {
            self.sync_piano_layout();
        }
        Ok(())
    }

    fn frame(&mut self) {
        let now = now_ms();
        let elapsed = ((now - self.last_tick_ms) / 1000.0) as f32;
        self.last_tick_ms = now;
        self.advance_transport(elapsed);
        self.maybe_append_audio_chunk();
        self.sync_audio();
        self.apply_remote_ops();
        let now_u64 = now as u64;
        self.collab.borrow_mut().prune_expired(now_u64);
        if let Err(error) = self.render() {
            web_sys::console::error_1(&error);
        }
    }

    fn render(&mut self) -> Result<(), JsValue> {
        let selected = self.piano_roll.selected_notes();
        let note = selected.first();
        let note_count = if self.piano_open {
            self.piano_roll.notes().len()
        } else {
            0
        };
        let piano_label = self
            .piano_clip
            .as_ref()
            .and_then(|(track_id, clip_id)| {
                self.project
                    .tracks
                    .iter()
                    .find(|track| &track.id == track_id)
                    .map(|track| format!("{} / {}", track.name, clip_id))
            })
            .unwrap_or_else(|| "未选择片段".to_string());
        if selected.len() != self.last_note_selection {
            self.last_note_selection = selected.len();
            if !selected.is_empty() {
                self.inspector = editor::InspectorTab::Note;
            } else if self.shell.selected_track.is_some() {
                self.inspector = editor::InspectorTab::Track;
            }
        }
        let (presence_label, presence_color) = {
            let collab = self.collab.borrow();
            let connection = collab.connection();
            let color = match connection {
                ConnectionState::Online => Color::rgb(0x81, 0xb2, 0x9a),
                ConnectionState::Reconnecting => Color::rgb(0xf2, 0xcc, 0x8f),
                ConnectionState::ReadOnly => Color::rgb(0x5b, 0x8d, 0xef),
                ConnectionState::Offline => Color::rgb(0xe0, 0x7a, 0x5f),
            };
            (
                format!(
                    "{} · {} 人",
                    collab.status_text(),
                    collab.remote_peer_count(now_ms() as u64)
                ),
                color,
            )
        };
        let view = editor::EditorView {
            shell: &self.shell,
            project: &self.project,
            note,
            note_count,
            selected_count: selected.len(),
            piano_label: &piano_label,
            has_piano: self.piano_open && self.piano_clip.is_some(),
            piano_collapsed: self.piano_collapsed,
            tool: self.piano_roll.tool,
            inspector: self.inspector,
            presence_label: &presence_label,
            presence_color,
        };
        let mut list = PaintList::new();
        editor::paint(&self.editor_layout, &view, &mut list);
        if self.piano_open
            && !self.piano_collapsed
            && !self.piano_panel().is_empty()
            && self.shell.dialog.is_none()
        {
            let remote = self.remote_selections();
            pianoroll::paint_piano_roll(&self.piano_roll, self.piano_panel(), &mut list, &remote);
        }
        if self.mixer_open && self.shell.dialog.is_none() {
            mixer::paint_mixer(&self.mixer, self.mixer_rect(), &mut list);
        }
        if self.nested_open && self.shell.dialog.is_none() {
            self.paint_nested(&mut list);
        }
        self.paint_presence(&mut list);
        self.draw(&list)?;
        self.update_a11y()
    }

    fn paint_nested(&self, list: &mut PaintList) {
        let layout = self.shell.layout;
        let loaded = self
            .project
            .subprojects
            .iter()
            .filter(|placement| self.nested_docs.contains_key(&placement.doc_id))
            .count();
        let total = self.project.subprojects.len();
        let height = 54.0 + (total.min(6) as f32) * 18.0;
        let panel = Rect::new(
            24.0,
            layout.transport.max_y() + 16.0,
            520.0,
            height.max(86.0),
        );
        list.push(PaintCmd::rect(panel, Color::rgba(0x16, 0x1a, 0x1e, 235)));
        list.push(PaintCmd::text(
            Point::new(panel.x + 12.0, panel.y + 18.0),
            format!("嵌套 live · {loaded}/{total} 已加载（N 关闭）"),
            12.0,
            Color::rgb(0xd8, 0xde, 0xe9),
        ));
        let mut y = panel.y + 40.0;
        for placement in self.project.subprojects.iter().take(6) {
            let status = if self.nested_docs.contains_key(&placement.doc_id) {
                "已加载"
            } else {
                "缺失"
            };
            list.push(PaintCmd::text(
                Point::new(panel.x + 12.0, y),
                format!(
                    "{status} · {} · {} · loop {}",
                    placement.doc_id,
                    if placement.path.is_empty() {
                        "(默认)"
                    } else {
                        placement.path.as_str()
                    },
                    placement.loop_count
                ),
                10.5,
                if status == "已加载" {
                    Color::rgb(0x9a, 0xc8, 0xb0)
                } else {
                    Color::rgb(0xe0, 0x9a, 0x7a)
                },
            ));
            y += 18.0;
        }
        if let Some(error) = self.nested_error.as_deref() {
            list.push(PaintCmd::text(
                Point::new(panel.x + 12.0, panel.max_y() - 8.0),
                format!("E_MISSING_SUBPROJECT · {error}"),
                10.0,
                Color::rgb(0xe0, 0x7a, 0x5f),
            ));
        }
    }

    fn paint_presence(&self, list: &mut PaintList) {
        if self.shell.dialog.is_some() || self.piano_open || self.mixer_open {
            return;
        }
        let now = now_ms() as u64;
        let view = self.collab.borrow();
        for peer in view.remote_peers(now) {
            let x = self
                .shell
                .transport
                .scale
                .x(&self.shell.layout, peer.cursor_tick);
            if x < self.shell.layout.timeline.x || x >= self.shell.layout.timeline.max_x() {
                continue;
            }
            let [r, g, b, _] = peer.color.to_rgba8();
            let color = Color::rgba(r, g, b, 220);
            list.push(PaintCmd::line(
                Point::new(x, self.shell.layout.timeline.y),
                Point::new(x, self.shell.layout.timeline.max_y()),
                1.5,
                color,
            ));
            list.push(PaintCmd::text(
                Point::new(x + 4.0, self.shell.layout.timeline.y + 18.0),
                peer.name.clone(),
                10.0,
                color,
            ));
        }
    }

    fn draw(&self, list: &PaintList) -> Result<(), JsValue> {
        for command in list.iter() {
            match command {
                PaintCmd::Rect {
                    rect,
                    color,
                    radius,
                } => {
                    self.context.set_fill_style_str(&css_color(*color));
                    if *radius > 0.0 {
                        rounded_rect(&self.context, *rect, *radius);
                    } else {
                        self.context.fill_rect(
                            rect.x as f64,
                            rect.y as f64,
                            rect.w as f64,
                            rect.h as f64,
                        );
                    }
                }
                PaintCmd::Line {
                    from,
                    to,
                    width,
                    color,
                } => {
                    self.context.set_stroke_style_str(&css_color(*color));
                    self.context.set_line_width(*width as f64);
                    self.context.begin_path();
                    self.context.move_to(from.x as f64, from.y as f64);
                    self.context.line_to(to.x as f64, to.y as f64);
                    self.context.stroke();
                }
                PaintCmd::Text {
                    pos,
                    text,
                    size,
                    color,
                } => {
                    self.context.set_fill_style_str(&css_color(*color));
                    self.context
                        .set_font(&format!("{}px ui-sans-serif, system-ui, sans-serif", *size));
                    self.context.fill_text(text, pos.x as f64, pos.y as f64)?;
                }
            }
        }
        Ok(())
    }

    fn update_a11y(&mut self) -> Result<(), JsValue> {
        let now = now_ms() as u64;
        let view = self.collab.borrow();
        let status = format!(
            "{}；{}；{} 个协作者",
            self.shell.status,
            self.shell.transport.position_label(PPQ),
            view.remote_peer_count(now)
        );
        drop(view);
        if status != self.announced {
            self.live.set_text_content(Some(&status));
            self.announced = status;
        }
        self.canvas.set_attribute(
            "aria-label",
            &format!("DAWOL 编辑器，焦点：{}", self.shell.focus_label()),
        )?;
        Ok(())
    }

    fn on_key(&mut self, key: &str, modifiers: KeyModifiers) {
        if self.text_editor.is_some() {
            match key {
                "Escape" => {
                    self.close_text_editor();
                    self.render_now();
                }
                "Enter" => self.save_text_editor(),
                _ => {}
            }
            return;
        }
        if !modifiers.command() && modifiers.alt && matches!(key, "1" | "2") {
            let tool = if key == "1" { Tool::Select } else { Tool::Draw };
            self.piano_roll.set_tool(tool);
            if !self.piano_open {
                self.piano_open = self.select_piano_clip();
            }
            self.shell
                .set_status(format!("音符{}模式（Alt+{}）", tool.label(), key));
            self.render_now();
            return;
        }
        if !modifiers.command() && !modifiers.alt && key.eq_ignore_ascii_case("p") {
            self.toggle_piano();
            self.render_now();
            return;
        }
        if key == " " && !modifiers.command() && !self.shell.transport.playing {
            self.play_start_tick = self.shell.transport.position_ticks;
        }
        if key == " " && modifiers.command() {
            self.shell.transport.playing = false;
            self.shell.transport.seek(self.play_start_tick);
            self.stop_audio();
            self.shell.set_status("已停止 · 回到开始播放位置");
            self.render_now();
            return;
        }
        if key == "End" && modifiers.command() {
            if let Ok(range) = self.project_range() {
                self.shell.transport.seek(range.end_tick);
                self.shell.set_status("跳到工程末尾");
                if self.audio_active() {
                    self.stop_audio();
                }
            }
            self.render_now();
            return;
        }
        if !modifiers.command()
            && !modifiers.shift
            && (key == "ArrowLeft" || key == "ArrowRight")
            && self.piano_roll.selected_notes().is_empty()
        {
            let delta = if key == "ArrowRight" {
                3_840_i64
            } else {
                -3_840
            };
            self.shell.transport.seek_by(delta);
            if self.audio_active() {
                self.restart_audio_if_playing();
            }
            self.render_now();
            return;
        }
        if modifiers.command() && modifiers.shift && key.eq_ignore_ascii_case("p") {
            self.cycle_sf2_preset();
            return;
        }
        if modifiers.command() && key.eq_ignore_ascii_case("i") {
            if modifiers.shift {
                // WebDAV import needs an Rc<RefCell<App>>; the keydown closure
                // handles it before `on_key` is called.
                return;
            }
            self.choose_sf2();
            return;
        }
        if modifiers.command() && key.eq_ignore_ascii_case("e") {
            if let Err(error) = self.export_wav() {
                self.shell.set_status(format!("导出失败：{error:?}"));
                self.render_now();
            }
            return;
        }
        if !modifiers.command() && key.eq_ignore_ascii_case("n") && self.shell.dialog.is_none() {
            self.nested_open = !self.nested_open;
            self.reload_nested_docs();
            let loaded = self
                .project
                .subprojects
                .iter()
                .filter(|placement| self.nested_docs.contains_key(&placement.doc_id))
                .count();
            let total = self.project.subprojects.len();
            let error = self
                .nested_error
                .as_ref()
                .map_or(String::new(), |error| format!(" · {error}"));
            self.shell.set_status(if self.nested_open {
                format!("嵌套 live · {loaded}/{total} 已加载{error}")
            } else {
                "已关闭嵌套面板".to_string()
            });
            self.render_now();
            return;
        }
        if !modifiers.command() && key.eq_ignore_ascii_case("m") && self.shell.dialog.is_none() {
            self.mixer_open = !self.mixer_open;
            if self.mixer_open {
                self.mixer = mixer::MixerState::from_project(&self.project);
            }
            self.mixer_drag = None;
            self.shell.set_status(if self.mixer_open {
                "混音台 · 拖动推子/点击 M/S/效果"
            } else {
                "已关闭混音台"
            });
            self.render_now();
            return;
        }
        if self.handle_piano_key(key, modifiers) {
            return;
        }
        let before = self.shell.transport.position_ticks;
        let effect = self.shell.handle_key(key, modifiers);
        self.handle_effect(effect);
        if self.shell.transport.position_ticks != before && self.audio_active() {
            self.restart_audio_if_playing();
        } else {
            self.sync_audio();
        }
        if let Err(error) = self.render() {
            web_sys::console::error_1(&error);
        }
    }

    /// Returns true when the key was consumed by the piano roll.
    fn handle_piano_key(&mut self, key: &str, modifiers: KeyModifiers) -> bool {
        if !self.piano_open || self.piano_collapsed || self.shell.dialog.is_some() {
            return false;
        }
        if key == "Escape" {
            let cancelled = self.piano_roll.cancel_select();
            self.piano_roll.cancel_drag();
            let had_selection = !self.piano_roll.selected_notes().is_empty();
            self.piano_roll.clear_selection();
            self.shell.set_status(if cancelled {
                "已取消框选"
            } else if had_selection {
                "已取消选择"
            } else {
                "没有选中音符"
            });
            self.render_now();
            return true;
        }
        if key == "Tab" {
            let direction = if modifiers.shift { -1 } else { 1 };
            if self.piano_roll.select_relative(direction) {
                self.set_piano_selection_status();
                self.render_now();
            }
            return true;
        }
        if modifiers.command() && matches!(key, "ArrowUp" | "ArrowDown") {
            let octave = if key == "ArrowUp" { 12 } else { -12 };
            if self.piano_roll.move_selected(0, octave) {
                self.after_piano_edit(if octave > 0 {
                    "升高八度"
                } else {
                    "降低八度"
                });
            }
            self.render_now();
            return true;
        }
        if modifiers.command() && key.eq_ignore_ascii_case("g") {
            let count = self.piano_roll.quantize_selected();
            if count > 0 {
                self.after_piano_edit("对齐网格");
            } else {
                self.shell.set_status("没有可对齐的音符");
                self.render_now();
            }
            return true;
        }
        if modifiers.alt && !modifiers.command() && key.eq_ignore_ascii_case("t") {
            let semitone = if modifiers.shift { -1 } else { 1 };
            if self.piano_roll.move_selected(0, semitone) {
                self.after_piano_edit("移调");
            }
            self.render_now();
            return true;
        }
        if modifiers.command() && key.eq_ignore_ascii_case("c") {
            let count = self.piano_roll.copy_selected();
            self.shell.set_status(format!("已复制 {count} 音符"));
            self.render_now();
            return true;
        }
        if modifiers.command() && key.eq_ignore_ascii_case("x") {
            let count = self.piano_roll.copy_selected();
            let deleted = self.piano_roll.delete_selected();
            if deleted > 0 {
                self.after_piano_edit("剪切");
            } else {
                self.shell.set_status(format!("已复制 {count} 音符"));
                self.render_now();
            }
            return true;
        }
        if modifiers.command() && key.eq_ignore_ascii_case("v") {
            let at = self.shell.transport.position_ticks;
            let count = self.piano_roll.paste(Some(at));
            if count > 0 {
                self.after_piano_edit("粘贴");
            } else {
                self.shell.set_status("没有可粘贴的音符");
                self.render_now();
            }
            return true;
        }
        if modifiers.command() && key.eq_ignore_ascii_case("a") {
            self.piano_roll.select_all();
            self.set_piano_selection_status();
            let tick = self.shell.transport.position_ticks;
            self.last_presence_ms = 0.0;
            self.broadcast_cursor(tick);
            self.render_now();
            return true;
        }
        if !modifiers.command() && key.eq_ignore_ascii_case("g") {
            let grid = self.piano_roll.cycle_snap();
            self.shell.set_status(format!("吸附 {}", grid.label()));
            self.render_now();
            return true;
        }
        if key == "PageUp" || key == "PageDown" {
            let rows = if key == "PageUp" { 8 } else { -8 };
            self.piano_roll.scroll_pitch(rows);
            self.shell
                .set_status(format!("音高滚动至 {}", self.piano_roll.pitch_top));
            self.render_now();
            return true;
        }
        if modifiers.command() && key.eq_ignore_ascii_case("z") {
            let changed = if modifiers.shift {
                self.piano_roll.redo()
            } else {
                self.piano_roll.undo()
            };
            if changed {
                self.after_piano_edit(if modifiers.shift { "重做" } else { "撤销" });
            }
            self.render_now();
            return true;
        }
        if key == "Delete" || key == "Backspace" {
            let count = self.piano_roll.delete_selected();
            if count > 0 {
                self.after_piano_edit("删除");
            }
            self.render_now();
            return true;
        }
        if key == "[" || key == "]" {
            let current = self
                .piano_roll
                .selected_notes()
                .first()
                .map_or(100, |note| note.velocity);
            let next = if key == "]" {
                current.saturating_add(5).min(127)
            } else {
                current.saturating_sub(5).max(1)
            };
            if self.piano_roll.set_velocity_selected(next) {
                self.after_piano_edit("改力度");
            }
            self.render_now();
            return true;
        }
        if !modifiers.command()
            && matches!(key, "ArrowLeft" | "ArrowRight" | "ArrowUp" | "ArrowDown")
        {
            let (dt, dp) = match key {
                "ArrowLeft" => (-120, 0),
                "ArrowRight" => (120, 0),
                "ArrowUp" => (0, 1),
                _ => (0, -1),
            };
            if self.piano_roll.move_selected(dt, dp) {
                self.after_piano_edit("移动");
            }
            self.render_now();
            return true;
        }
        if modifiers.command() && key.eq_ignore_ascii_case("s") {
            self.sync_piano_to_project();
        }
        false
    }

    fn after_piano_edit(&mut self, action: &str) {
        self.sync_piano_to_project();
        self.broadcast_local_changes();
        self.shell.set_status(format!(
            "已{action} · {} 音符",
            self.piano_roll.notes().len()
        ));
        let tick = self.shell.transport.position_ticks;
        self.last_presence_ms = 0.0;
        self.broadcast_cursor(tick);
    }

    fn broadcast_local_changes(&mut self) {
        let Some((track_id, clip_id)) = self.piano_clip.clone() else {
            return;
        };
        let clip_key = format!("{track_id}/{clip_id}");
        let changes = self.piano_roll.drain_changes();
        for change in changes {
            let op = match (change.before, change.after) {
                (_, Some(note)) => NoteOp::Upsert {
                    note,
                    logical_clock: 0,
                },
                (Some(note), None) => NoteOp::Delete {
                    note_id: note.id,
                    logical_clock: 0,
                },
                (None, None) => continue,
            };
            let op = self.collab_doc.apply_local(&self.client_id, op);
            if let Some(channel) = &self.channel {
                let message =
                    serde_json::to_string(&(self.client_id.clone(), clip_key.clone(), op))
                        .unwrap_or_default();
                if !message.is_empty() {
                    let _ = channel.post_message(&JsValue::from_str(&message));
                }
            }
        }
    }

    fn request_full_sync(&mut self, clip_key: &str) {
        let Some(channel) = &self.channel else {
            return;
        };
        let message = SyncRequestMessage {
            kind: SYNC_REQUEST_KIND.to_string(),
            client_id: self.client_id.clone(),
            clip_id: clip_key.to_string(),
        };
        if let Ok(text) = serde_json::to_string(&message) {
            let _ = channel.post_message(&JsValue::from_str(&text));
        }
    }

    fn send_full_state(&mut self) {
        let Some(clip_key) = self.collab_clip.clone() else {
            return;
        };
        let Some(channel) = &self.channel else {
            return;
        };
        let message = SyncStateMessage {
            kind: SYNC_STATE_KIND.to_string(),
            client_id: self.client_id.clone(),
            clip_id: clip_key,
            doc: self.collab_doc.clone(),
        };
        if let Ok(text) = serde_json::to_string(&message) {
            let _ = channel.post_message(&JsValue::from_str(&text));
        }
    }

    /// Applies the merged collaboration document to the editor without
    /// touching local undo history.
    fn apply_collab_state(&mut self) -> usize {
        let mut applied = 0;
        let existing: Vec<String> = self
            .piano_roll
            .notes()
            .iter()
            .map(|note| note.id.clone())
            .collect();
        for note_id in existing {
            if self.collab_doc.note(&note_id).is_none() && self.piano_roll.remove_remote(&note_id) {
                applied += 1;
            }
        }
        let snapshot: Vec<Note> = self.collab_doc.notes().into_iter().cloned().collect();
        for note in snapshot {
            if self.piano_roll.apply_remote(note) {
                applied += 1;
            }
        }
        applied
    }

    fn apply_remote_ops(&mut self) {
        let mut queue = self.pending_remote_ops.borrow_mut();
        let messages: Vec<RemoteMessage> = queue.drain(..).collect();
        drop(queue);
        let Some((track_id, clip_id)) = self.piano_clip.clone() else {
            return;
        };
        let clip_key = format!("{track_id}/{clip_id}");
        let mut applied = 0;
        let mut got_full_state = false;
        for message in messages {
            match message {
                RemoteMessage::Op(remote) => {
                    if !self.piano_open || remote.clip_id != clip_key {
                        continue;
                    }
                    self.collab_doc.apply_remote(&remote.client_id, &remote.op);
                    let note_id = remote.op.note_id().to_string();
                    match self.collab_doc.note(&note_id).cloned() {
                        Some(note) => {
                            if self.piano_roll.apply_remote(note) {
                                applied += 1;
                            }
                        }
                        None => {
                            if self.piano_roll.remove_remote(&note_id) {
                                applied += 1;
                            }
                        }
                    }
                }
                RemoteMessage::SyncRequest { clip_id, .. } => {
                    if self.piano_open && clip_id == clip_key {
                        self.send_full_state();
                    }
                }
                RemoteMessage::SyncState { clip_id, doc, .. } => {
                    if !self.piano_open || clip_id != clip_key {
                        continue;
                    }
                    self.collab_doc.merge(&doc);
                    applied += self.apply_collab_state();
                    got_full_state = true;
                }
            }
        }
        if applied > 0 {
            self.sync_piano_to_project();
            self.shell.set_status(if got_full_state {
                format!("已同步完整状态 · {} 音符", self.piano_roll.notes().len())
            } else {
                format!("已同步远端编辑 · {} 音符", self.piano_roll.notes().len())
            });
        } else if got_full_state {
            self.shell.set_status(format!(
                "完整状态已同步 · {} 音符",
                self.piano_roll.notes().len()
            ));
        }
    }

    fn set_piano_selection_status(&mut self) {
        let count = self.piano_roll.selected_notes().len();
        let status = if count == 0 {
            "未选中音符".to_string()
        } else {
            format!("已选中 {count} 音符")
        };
        self.shell.set_status(status);
    }

    fn render_now(&mut self) {
        if let Err(error) = self.render() {
            web_sys::console::error_1(&error);
        }
    }

    fn mixer_rect(&self) -> Rect {
        let status_y = self.shell.layout.status.y;
        let top = (status_y - mixer::MIXER_HEIGHT).max(self.shell.layout.transport.max_y());
        Rect::new(
            0.0,
            top,
            self.shell.layout.viewport.w,
            (status_y - top).max(0.0),
        )
    }

    fn handle_property_hit(&mut self, hit: editor::PropertyHit) {
        let track_index = self.shell.selected_track;
        let mut audio_dirty = false;
        match hit {
            editor::PropertyHit::BpmDown | editor::PropertyHit::BpmUp => {
                let delta = if hit == editor::PropertyHit::BpmUp {
                    1.0
                } else {
                    -1.0
                };
                if let Some(segment) = self.project.tempo.segments.first_mut() {
                    segment.bpm = (segment.bpm + delta).clamp(20.0, 300.0);
                    self.shell.transport.bpm = segment.bpm as f32;
                    self.shell.set_status(format!("BPM {:.1}", segment.bpm));
                }
                audio_dirty = true;
            }
            editor::PropertyHit::GainDown | editor::PropertyHit::GainUp => {
                let Some(track_index) = track_index else {
                    return;
                };
                let delta = if hit == editor::PropertyHit::GainUp {
                    1.0
                } else {
                    -1.0
                };
                let gain = if let Some(track) = self.project.tracks.get_mut(track_index) {
                    track.gain_db = (track.gain_db + delta).clamp(-60.0, 6.0);
                    track.gain_db
                } else {
                    return;
                };
                self.mixer = mixer::MixerState::from_project(&self.project);
                if let Some(index) = self.worklet_track_index(track_index) {
                    let _ = self.send_worklet_param(WORKLET_PARAM_GAIN, index as u32, gain);
                }
                self.shell.set_status(format!("轨道音量 {gain:+.1} dB"));
                audio_dirty = true;
            }
            editor::PropertyHit::PanLeft | editor::PropertyHit::PanRight => {
                let Some(track_index) = track_index else {
                    return;
                };
                let delta = if hit == editor::PropertyHit::PanRight {
                    0.05
                } else {
                    -0.05
                };
                let pan = if let Some(track) = self.project.tracks.get_mut(track_index) {
                    track.pan = (track.pan + delta).clamp(-1.0, 1.0);
                    track.pan
                } else {
                    return;
                };
                self.mixer = mixer::MixerState::from_project(&self.project);
                if let Some(index) = self.worklet_track_index(track_index) {
                    let _ = self.send_worklet_param(WORKLET_PARAM_PAN, index as u32, pan);
                }
                self.shell.set_status(format!("声像 {pan:+.2}"));
                audio_dirty = true;
            }
            editor::PropertyHit::ToggleMute => {
                let Some(track_index) = track_index else {
                    return;
                };
                if let Some(track) = self.project.tracks.get_mut(track_index) {
                    track.mute = !track.mute;
                }
                self.shell.set_tracks(project_to_tracks(&self.project));
                self.mixer = mixer::MixerState::from_project(&self.project);
                audio_dirty = true;
            }
            editor::PropertyHit::ToggleSolo => {
                let Some(track_index) = track_index else {
                    return;
                };
                if let Some(track) = self.project.tracks.get_mut(track_index) {
                    track.solo = !track.solo;
                }
                self.shell.set_tracks(project_to_tracks(&self.project));
                self.mixer = mixer::MixerState::from_project(&self.project);
                audio_dirty = true;
            }
            editor::PropertyHit::PitchDown | editor::PropertyHit::PitchUp => {
                let delta = if hit == editor::PropertyHit::PitchUp {
                    1
                } else {
                    -1
                };
                if self.piano_roll.move_selected(0, delta) {
                    self.after_piano_edit("改音高");
                    audio_dirty = true;
                }
            }
            editor::PropertyHit::VelocityDown | editor::PropertyHit::VelocityUp => {
                let current = self
                    .piano_roll
                    .selected_notes()
                    .first()
                    .map_or(100, |note| note.velocity);
                let next = if hit == editor::PropertyHit::VelocityUp {
                    current.saturating_add(5).min(127)
                } else {
                    current.saturating_sub(5).max(1)
                };
                if self.piano_roll.set_velocity_selected(next) {
                    self.after_piano_edit("改力度");
                    audio_dirty = true;
                }
            }
        }
        if audio_dirty {
            self.restart_mixer_audio();
        } else {
            self.sync_audio();
        }
        self.render_now();
    }

    fn set_channel_gain(&mut self, channel: usize, gain_db: f32) {
        let track_index = {
            let Some(view) = self.mixer.channels.get_mut(channel) else {
                return;
            };
            view.gain_db = gain_db;
            let track_index = view.track_index;
            if let Some(track) = self.project.tracks.get_mut(track_index) {
                track.gain_db = gain_db;
            }
            track_index
        };
        if let Some(worklet_index) = self.worklet_track_index(track_index) {
            let _ = self.send_worklet_param(WORKLET_PARAM_GAIN, worklet_index as u32, gain_db);
        }
    }

    /// Maps a project track index to the worklet engine's active MIDI track
    /// order. Muted tracks and non-solo tracks are omitted by the realtime
    /// engine, so using the project index directly would address the wrong
    /// strip after a solo/mute change.
    fn worklet_track_index(&self, track_index: usize) -> Option<usize> {
        let any_solo = self
            .project
            .tracks
            .iter()
            .any(|track| track.track_type == daw_model::TrackType::Midi && track.solo);
        let mut active = 0_usize;
        for (index, track) in self.project.tracks.iter().enumerate() {
            if track.track_type != daw_model::TrackType::Midi
                || track.mute
                || (any_solo && !track.solo)
            {
                continue;
            }
            if index == track_index {
                return Some(active);
            }
            active += 1;
        }
        None
    }

    /// Pushes a mixer parameter into the AudioWorklet's lock-free SAB ring.
    /// Without cross-origin isolation the worklet exposes no shared buffer;
    /// the structured-cloned `param` message is the fallback.
    fn send_worklet_param(&mut self, kind: u32, index: u32, value: f32) -> Result<bool, JsValue> {
        if let Some(buffer) = self.audio_param_sab.as_ref() {
            let header = js_sys::Int32Array::new_with_byte_offset_and_length(buffer, 0, 4);
            let write = js_sys::Atomics::load(&header, 0)?;
            let read = js_sys::Atomics::load(&header, 1)?;
            if write.wrapping_sub(read) >= WORKLET_PARAM_CAPACITY {
                return Ok(false);
            }
            let slot = (write as u32 % WORKLET_PARAM_CAPACITY as u32) * 4;
            let words = js_sys::Int32Array::new_with_byte_offset(buffer, 16);
            js_sys::Atomics::store(&words, slot, kind as i32)?;
            js_sys::Atomics::store(&words, slot + 1, index as i32)?;
            let floats = js_sys::Float32Array::new_with_byte_offset(buffer, 16);
            floats.set_index(slot + 2, value);
            js_sys::Atomics::store(&header, 0, write.wrapping_add(1))?;
            return Ok(true);
        }
        let Some(node) = self.audio_worklet.as_ref() else {
            return Ok(false);
        };
        let message = js_sys::Object::new();
        js_sys::Reflect::set(
            &message,
            &JsValue::from_str("type"),
            &JsValue::from_str("param"),
        )?;
        js_sys::Reflect::set(
            &message,
            &JsValue::from_str("kind"),
            &JsValue::from_f64(f64::from(kind)),
        )?;
        js_sys::Reflect::set(
            &message,
            &JsValue::from_str("index"),
            &JsValue::from_f64(f64::from(index)),
        )?;
        js_sys::Reflect::set(
            &message,
            &JsValue::from_str("value"),
            &JsValue::from_f64(f64::from(value)),
        )?;
        node.port()?.post_message(&message)?;
        Ok(true)
    }

    fn set_channel_pan(&mut self, channel: usize, pan: f32) {
        let track_index = {
            let Some(view) = self.mixer.channels.get_mut(channel) else {
                return;
            };
            view.pan = pan;
            let track_index = view.track_index;
            if let Some(track) = self.project.tracks.get_mut(track_index) {
                track.pan = pan;
            }
            track_index
        };
        if let Some(worklet_index) = self.worklet_track_index(track_index) {
            let _ = self.send_worklet_param(WORKLET_PARAM_PAN, worklet_index as u32, pan);
        }
    }

    fn toggle_channel_mute(&mut self, channel: usize) {
        let Some(view) = self.mixer.channels.get_mut(channel) else {
            return;
        };
        view.mute = !view.mute;
        let mute = view.mute;
        let track_index = view.track_index;
        if let Some(track) = self.project.tracks.get_mut(track_index) {
            track.mute = mute;
        }
    }

    fn toggle_channel_solo(&mut self, channel: usize) {
        let Some(view) = self.mixer.channels.get_mut(channel) else {
            return;
        };
        view.solo = !view.solo;
        let solo = view.solo;
        let track_index = view.track_index;
        if let Some(track) = self.project.tracks.get_mut(track_index) {
            track.solo = solo;
        }
    }

    fn toggle_effect(&mut self, channel: Option<usize>, index: usize) {
        if let Some(channel) = channel {
            let Some(view) = self.mixer.channels.get_mut(channel) else {
                return;
            };
            let Some(effect) = view.effects.get_mut(index) else {
                return;
            };
            effect.enabled = !effect.enabled;
            let enabled = effect.enabled;
            let track_index = view.track_index;
            if let Some(effect) = self
                .project
                .tracks
                .get_mut(track_index)
                .and_then(|track| track.effects.get_mut(index))
            {
                effect.set_enabled(enabled);
            }
        } else if let Some(effect) = self.mixer.master_effects.get_mut(index) {
            effect.enabled = !effect.enabled;
            let enabled = effect.enabled;
            if let Some(effect) = self.project.master.effects.get_mut(index) {
                effect.set_enabled(enabled);
            }
        }
    }

    fn handle_mixer_down(&mut self, pos: Point, panel: Rect) {
        let counts: Vec<usize> = self
            .mixer
            .channels
            .iter()
            .map(|channel| channel.effects.len())
            .collect();
        let layout = mixer::MixerLayout::new(panel, &counts, self.mixer.master_effects.len());
        let Some(hit) = layout.hit_test(pos) else {
            return;
        };
        match hit {
            mixer::MixerHit::Fader(channel) => {
                self.mixer_drag = Some(mixer::MixerDrag::Fader(channel));
                if let Some(strip) = layout.strips.get(channel) {
                    let gain = mixer::y_to_gain(pos.y, strip.fader);
                    self.set_channel_gain(channel, gain);
                }
            }
            mixer::MixerHit::MasterFader => {
                self.mixer_drag = Some(mixer::MixerDrag::MasterFader);
                self.mixer.master_gain_db = mixer::y_to_gain(pos.y, layout.master.fader);
                self.project.master.gain_db = self.mixer.master_gain_db;
                let _ = self.send_worklet_param(
                    WORKLET_PARAM_MASTER_GAIN,
                    0,
                    self.mixer.master_gain_db,
                );
            }
            mixer::MixerHit::Pan(channel) => {
                self.mixer_drag = Some(mixer::MixerDrag::Pan(channel));
                if let Some(strip) = layout.strips.get(channel) {
                    let pan = mixer::x_to_pan(pos.x, strip.pan);
                    self.set_channel_pan(channel, pan);
                }
            }
            mixer::MixerHit::Mute(channel) => {
                self.toggle_channel_mute(channel);
                self.restart_mixer_audio();
            }
            mixer::MixerHit::Solo(channel) => {
                self.toggle_channel_solo(channel);
                self.restart_mixer_audio();
            }
            mixer::MixerHit::Effect { channel, index } => {
                self.toggle_effect(channel, index);
                self.restart_mixer_audio();
            }
        }
        self.shell.set_status("混音台已更新");
        self.render_now();
    }

    fn handle_mixer_move(&mut self, pos: Point) {
        let Some(drag) = self.mixer_drag else {
            return;
        };
        let panel = self.mixer_rect();
        let counts: Vec<usize> = self
            .mixer
            .channels
            .iter()
            .map(|channel| channel.effects.len())
            .collect();
        let layout = mixer::MixerLayout::new(panel, &counts, self.mixer.master_effects.len());
        match drag {
            mixer::MixerDrag::Fader(channel) => {
                if let Some(strip) = layout.strips.get(channel) {
                    let gain = mixer::y_to_gain(pos.y, strip.fader);
                    self.set_channel_gain(channel, gain);
                }
            }
            mixer::MixerDrag::MasterFader => {
                self.mixer.master_gain_db = mixer::y_to_gain(pos.y, layout.master.fader);
                self.project.master.gain_db = self.mixer.master_gain_db;
                let _ = self.send_worklet_param(
                    WORKLET_PARAM_MASTER_GAIN,
                    0,
                    self.mixer.master_gain_db,
                );
            }
            mixer::MixerDrag::Pan(channel) => {
                if let Some(strip) = layout.strips.get(channel) {
                    let pan = mixer::x_to_pan(pos.x, strip.pan);
                    self.set_channel_pan(channel, pan);
                }
            }
        }
        self.render_now();
    }

    fn restart_mixer_audio(&mut self) {
        if self.audio_active() {
            self.restart_audio_if_playing();
        }
    }

    fn on_pointer_down(&mut self, pos: Point, alt: bool, ctrl: bool, shift: bool) {
        if self.text_editor.is_some() {
            self.close_text_editor();
            self.render_now();
            return;
        }
        if self.shell.dialog.is_none() {
            if let Some(control) = editor::hit_control(&self.editor_layout, pos) {
                match control {
                    editor::EditorControl::Collapse => self.toggle_piano(),
                    editor::EditorControl::Tool(tool) => {
                        self.piano_roll.set_tool(tool);
                        self.shell.set_status(format!("音符{}模式", tool.label()));
                    }
                }
                self.render_now();
                return;
            }
            if let Some(tab) = editor::hit_tab(&self.editor_layout, pos) {
                self.inspector = tab;
                self.shell.set_status(format!("属性：{}", tab.label()));
                self.render_now();
                return;
            }
            let has_note = !self.piano_roll.selected_notes().is_empty();
            if let Some(hit) = editor::hit_property(
                &self.editor_layout,
                self.inspector,
                self.shell.selected_track,
                has_note,
                pos,
            ) {
                self.handle_property_hit(hit);
                return;
            }
        }
        if self.mixer_open && self.shell.dialog.is_none() {
            let panel = self.mixer_rect();
            if panel.contains(pos) {
                self.handle_mixer_down(pos, panel);
                return;
            }
        }
        if self.piano_open
            && !self.piano_collapsed
            && self.shell.dialog.is_none()
            && self.piano_panel().contains(pos)
        {
            let panel = self.piano_panel();
            let clip = pianoroll::note_clip(panel);
            if pos.x >= clip[0] && pos.x < clip[2] && pos.y >= clip[1] && pos.y < clip[3] {
                let y = f64::from(pos.y - clip[1]);
                if self.piano_roll.tool == Tool::Select {
                    if let Some(hit) = self.piano_roll.hit(pos.x, y) {
                        if ctrl {
                            self.piano_roll.toggle_select(&hit.note_id);
                            self.set_piano_selection_status();
                            self.render_now();
                            return;
                        }
                        if shift {
                            self.piano_roll.select_range_to(&hit.note_id);
                            self.set_piano_selection_status();
                            self.render_now();
                            return;
                        }
                        if self.piano_roll.begin_drag(pos.x, y, alt, alt).is_some() {
                            self.shell.set_status("拖动编辑中");
                            self.render_now();
                            return;
                        }
                    }
                    let marquee = self.piano_roll.begin_select(pos.x, y, shift);
                    self.set_piano_selection_status();
                    if marquee {
                        self.shell.set_status("框选中");
                    }
                    self.render_now();
                    return;
                }
                if self.piano_roll.begin_drag(pos.x, y, alt, alt).is_some() {
                    self.shell.set_status("拖动编辑中");
                    self.render_now();
                    return;
                }
            }
        }
        let timeline = self.shell.hit(pos) == Some(ShellHit::Timeline);
        let before = self.shell.transport.position_ticks;
        let before_track = self.shell.selected_track;
        let effect = self.shell.pointer_down(pos);
        self.handle_effect(effect);
        if self.shell.selected_track != before_track && self.piano_open {
            self.select_piano_clip();
            self.inspector = editor::InspectorTab::Track;
        }
        if timeline && self.audio_active() && self.shell.transport.position_ticks != before {
            self.restart_audio_if_playing();
        } else {
            self.sync_audio();
        }
        self.render_now();
    }

    fn on_pointer_move(&mut self, pos: Point, alt: bool, ctrl: bool, shift: bool) {
        if self.mixer_drag.is_some() {
            self.handle_mixer_move(pos);
            return;
        }
        if self.mixer_open && self.mixer_rect().contains(pos) {
            return;
        }
        if self.piano_open && self.shell.dialog.is_none() {
            let panel = self.piano_panel();
            let clip = pianoroll::note_clip(panel);
            if self.piano_roll.marquee_active() {
                let y = f64::from(pos.y - clip[1]);
                self.piano_roll.update_select(pos.x, y);
                self.render_now();
                return;
            }
            if self.piano_roll.draft_kind().is_some() {
                let y = f64::from(pos.y - clip[1]);
                let horizontal = ctrl && !alt;
                let vertical = shift && !alt;
                self.piano_roll
                    .update_drag_with(pos.x, y, horizontal, vertical, alt, PPQ);
                self.render_now();
                return;
            }
            if pos.x >= clip[0] && pos.x < clip[2] && pos.y >= clip[1] && pos.y < clip[3] {
                let hovered = self
                    .piano_roll
                    .hit(pos.x, f64::from(pos.y - clip[1]))
                    .map(|hit| hit.note_id);
                if hovered != self.piano_roll.hovered {
                    self.piano_roll.hovered = hovered;
                    self.render_now();
                }
                return;
            }
        }
        if self.shell.hit(pos) == Some(ShellHit::Timeline) {
            let tick = self.shell.transport.scale.tick(&self.shell.layout, pos.x);
            self.broadcast_cursor(tick);
        }
    }

    fn on_pointer_up(&mut self) {
        if self.mixer_drag.take().is_some() {
            self.restart_mixer_audio();
            self.render_now();
            return;
        }
        if self.piano_open && self.piano_roll.marquee_active() {
            let count = self.piano_roll.commit_select();
            self.shell.set_status(format!("框选 {count} 音符"));
            let tick = self.shell.transport.position_ticks;
            self.last_presence_ms = 0.0;
            self.broadcast_cursor(tick);
            self.render_now();
            return;
        }
        if self.piano_open && self.piano_roll.draft_kind().is_some() {
            let changed = self.piano_roll.commit_drag();
            if changed > 0 {
                self.after_piano_edit("编辑");
            } else {
                self.set_piano_selection_status();
                let tick = self.shell.transport.position_ticks;
                self.last_presence_ms = 0.0;
                self.broadcast_cursor(tick);
            }
            self.render_now();
        }
    }

    /// Opens the hidden local-file picker used for SF2 import.
    fn choose_sf2(&mut self) {
        if let Some(input) = self.sf2_input.as_ref() {
            input.click();
        } else {
            self.shell.set_status("SF2 文件选择器不可用");
        }
    }

    /// Parses and binds a local SF2 file to the selected MIDI track.
    ///
    /// The parsed bank lives in memory for this session. Persisting the
    /// original bytes to OPFS/WebDAV is the next M4 asset-cache batch; the
    /// project JSON already records the content hash and bank/program pair.
    fn import_sf2_bytes(&mut self, bytes: Vec<u8>) {
        let bank = match Sf2Bank::from_bytes(&bytes) {
            Ok(bank) => bank,
            Err(error) => {
                self.shell.set_status(format!("SF2 导入失败：{error}"));
                self.render_now();
                return;
            }
        };
        let Some(preset) = bank.presets().first().cloned() else {
            self.shell.set_status("SF2 没有预设");
            return;
        };
        let probe = bank.probe(
            preset.bank,
            preset.program,
            daw_audio_host::DEFAULT_SAMPLE_RATE,
        );
        let probe_note = match probe {
            Ok(peak) if peak > 1e-4 => format!("试听峰值 {peak:.2}"),
            Ok(_) => "试听无音频".to_string(),
            Err(error) => format!("试听失败：{error}"),
        };
        let sha256 = hex::encode(Sha256::digest(&bytes));
        let bytes_len = bytes.len() as u64;
        let preset_count = bank.presets().len();
        let presets: Vec<(u16, u16, String)> = bank
            .presets()
            .iter()
            .map(|preset| (preset.bank, preset.program, preset.name.clone()))
            .collect();
        let cache_sha = sha256.clone();
        spawn_local(async move {
            let _ = opfs_write_asset(&cache_sha, &bytes).await;
        });
        self.asset_library.insert_sf2(sha256.clone(), bank);
        self.sf2_presets = presets;
        self.sf2_preset_asset = Some(sha256.clone());
        self.sf2_preset_index = 0;
        if !self
            .project
            .assets
            .iter()
            .any(|asset| asset.sha256 == sha256)
        {
            self.project.assets.push(AssetRef {
                sha256: sha256.clone(),
                kind: AssetKind::Sf2,
                bytes: bytes_len,
                license: None,
            });
        }
        let track_index = self
            .shell
            .selected_track
            .filter(|index| {
                self.project
                    .tracks
                    .get(*index)
                    .is_some_and(|track| track.track_type == daw_model::TrackType::Midi)
            })
            .or_else(|| {
                self.project
                    .tracks
                    .iter()
                    .position(|track| track.track_type == daw_model::TrackType::Midi)
            });
        let Some(track_index) = track_index else {
            self.shell.set_status("没有可绑定 SF2 的 MIDI 轨");
            return;
        };
        let track_name = self.project.tracks[track_index].name.clone();
        self.project.tracks[track_index].instrument = Some(InstrumentRef {
            kind: "sf2".to_string(),
            asset: sha256,
            bank: preset.bank,
            program: preset.program,
        });
        self.audio_unavailable = false;
        if self.audio_active() {
            self.stop_audio();
        }
        self.shell.set_status(format!(
            "已加载 SF2 · {preset_count} 预设 · 绑定 {track_name} · {}:{} {} · {probe_note}",
            preset.bank, preset.program, preset.name
        ));
        if self.shell.transport.playing {
            self.sync_audio();
        }
        self.render_now();
    }

    /// Cycles the selected SF2 preset across every track that references the
    /// same content-addressed asset. `Ctrl+Shift+P` exposes this without a
    /// separate preset browser.
    fn cycle_sf2_preset(&mut self) {
        let Some(asset) = self.sf2_preset_asset.clone() else {
            self.shell.set_status("没有已加载的 SF2 预设");
            self.render_now();
            return;
        };
        if self.sf2_presets.is_empty() {
            self.shell.set_status("SF2 没有预设");
            self.render_now();
            return;
        }
        self.sf2_preset_index = (self.sf2_preset_index + 1) % self.sf2_presets.len();
        let (bank, program, name) = self.sf2_presets[self.sf2_preset_index].clone();
        for track in &mut self.project.tracks {
            if track
                .instrument
                .as_ref()
                .is_some_and(|instrument| instrument.asset == asset)
            {
                if let Some(instrument) = track.instrument.as_mut() {
                    instrument.bank = bank;
                    instrument.program = program;
                }
            }
        }
        if self.audio_active() {
            self.stop_audio();
        }
        self.shell.set_status(format!(
            "SF2 预设 {}/{} · {bank}:{program} {name}",
            self.sf2_preset_index + 1,
            self.sf2_presets.len()
        ));
        if self.shell.transport.playing {
            self.sync_audio();
        }
        self.render_now();
    }

    /// Restores persisted SF2 bytes from OPFS after the project is loaded.
    ///
    /// OPFS is an optional cache: unsupported browsers simply keep the
    /// in-memory session behaviour. The hash in `project.assets` is the key and
    /// rustysynth re-validates the file before it is marked ready.
    fn restore_opfs_assets(app: &Rc<RefCell<App>>) {
        let hashes: Vec<String> = app
            .borrow()
            .project
            .assets
            .iter()
            .filter(|asset| asset.kind == AssetKind::Sf2)
            .map(|asset| asset.sha256.clone())
            .collect();
        if hashes.is_empty() {
            return;
        }
        let app = app.clone();
        spawn_local(async move {
            let mut restored = 0_usize;
            for sha in hashes {
                let Ok(Some(bytes)) = opfs_read_asset(&sha).await else {
                    continue;
                };
                let Ok(bank) = Sf2Bank::from_bytes(&bytes) else {
                    continue;
                };
                let presets: Vec<(u16, u16, String)> = bank
                    .presets()
                    .iter()
                    .map(|preset| (preset.bank, preset.program, preset.name.clone()))
                    .collect();
                let mut app = app.borrow_mut();
                app.asset_library.insert_sf2(sha.clone(), bank);
                if app.sf2_preset_asset.is_none() {
                    app.sf2_presets = presets;
                    app.sf2_preset_asset = Some(sha);
                    app.sf2_preset_index = 0;
                }
                restored += 1;
            }
            if restored > 0 {
                let mut app = app.borrow_mut();
                app.shell
                    .set_status(format!("已从 OPFS 恢复 {restored} 个 SF2"));
                app.render_now();
            }
        });
    }

    /// Loads the AudioWorklet PCM player once at startup.
    ///
    /// The worklet is a thin transport for the same Rust-rendered PCM. It is
    /// optional: browsers without AudioWorklet keep using the AudioBuffer
    /// fallback, and the module load failure is intentionally silent.
    fn init_audio_worklet(app: &Rc<RefCell<App>>) {
        let app = app.clone();
        spawn_local(async move {
            let context = match AudioContext::new() {
                Ok(context) => context,
                Err(error) => {
                    worklet_log_error("context", &error);
                    return;
                }
            };
            // A suspended context can delay worklet module loading until the
            // first user gesture resumes it; the returned promise is allowed
            // to stay pending in browsers that require that gesture.
            let _ = context.resume();
            let worklet = match context.audio_worklet() {
                Ok(worklet) => worklet,
                Err(error) => {
                    worklet_log_error("audio_worklet", &error);
                    return;
                }
            };
            let parts = js_sys::Array::new();
            parts.push(&JsValue::from_str(include_str!("audio_worklet_dsp.js")));
            parts.push(&JsValue::from_str(include_str!("audio_worklet.js")));
            let blob = match Blob::new_with_str_sequence(parts.as_ref()) {
                Ok(blob) => blob,
                Err(error) => {
                    worklet_log_error("blob", &error);
                    return;
                }
            };
            let url = match Url::create_object_url_with_blob(&blob) {
                Ok(url) => url,
                Err(error) => {
                    worklet_log_error("object_url", &error);
                    return;
                }
            };
            let module = match worklet.add_module(&url) {
                Ok(module) => module,
                Err(error) => {
                    let _ = Url::revoke_object_url(&url);
                    worklet_log_error("add_module", &error);
                    return;
                }
            };
            let loaded = JsFuture::from(module).await;
            let _ = Url::revoke_object_url(&url);
            if let Err(error) = &loaded {
                worklet_log_error("module_promise", error);
                return;
            }
            let options = AudioWorkletNodeOptions::new();
            let channels = js_sys::Array::new();
            channels.push(&JsValue::from(2));
            let channels_value: &JsValue = channels.as_ref();
            options.set_output_channel_count(channels_value);
            let node = match AudioWorkletNode::new_with_options(&context, "dawol-player", &options)
            {
                Ok(node) => node,
                Err(error) => {
                    worklet_log_error("node", &error);
                    return;
                }
            };
            if let Err(error) = node.connect_with_audio_node(&context.destination()) {
                worklet_log_error("connect", &error);
                return;
            }
            let message_app = app.clone();
            let message_cb = Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
                let data = event.data();
                let Ok(object) = data.dyn_into::<js_sys::Object>() else {
                    return;
                };
                let kind = js_sys::Reflect::get(&object, &JsValue::from_str("type"))
                    .ok()
                    .and_then(|value| value.as_string())
                    .unwrap_or_default();
                match kind.as_str() {
                    "ended" => {
                        let mut app = message_app.borrow_mut();
                        app.audio_worklet_active = false;
                        app.audio_worklet_realtime = false;
                        app.audio_end_tick = None;
                        app.audio_chunk_end_tick = None;
                        app.audio_chunk_project_end = None;
                        app.shell.transport.playing = false;
                        app.shell.set_status("播放结束");
                        app.render_now();
                    }
                    "param-sab" => {
                        if let Ok(buffer) =
                            js_sys::Reflect::get(&object, &JsValue::from_str("buffer"))
                        {
                            message_app.borrow_mut().audio_param_sab = Some(buffer);
                        }
                    }
                    "error" => {
                        let detail = js_sys::Reflect::get(&object, &JsValue::from_str("message"))
                            .ok()
                            .and_then(|value| value.as_string())
                            .unwrap_or_else(|| "unknown".to_string());
                        let mut app = message_app.borrow_mut();
                        app.audio_worklet_active = false;
                        app.audio_worklet_realtime = false;
                        app.audio_end_tick = None;
                        app.audio_chunk_end_tick = None;
                        app.audio_chunk_project_end = None;
                        app.shell.transport.playing = false;
                        app.shell
                            .set_status(format!("AudioWorklet 实时 DSP 失败：{detail}"));
                        app.render_now();
                    }
                    _ => {}
                }
            });
            if let Ok(port) = node.port() {
                port.set_onmessage(Some(message_cb.as_ref().unchecked_ref()));
            }
            let mut app = app.borrow_mut();
            if app.audio_context.is_none() {
                app.audio_context = Some(context);
                app.audio_worklet = Some(node);
                app.worklet_msg_cb = Some(message_cb);
            }
        });
    }

    fn project_uses_sf2(&self) -> bool {
        Self::project_has_sf2(&self.project)
    }

    fn project_has_sf2(project: &Project) -> bool {
        project.tracks.iter().any(|track| {
            track
                .instrument
                .as_ref()
                .is_some_and(|instrument| instrument.kind.eq_ignore_ascii_case("sf2"))
        })
    }

    /// Starts the 128-frame real-time worklet path for sine/empty-instrument
    /// projects. SF2 projects still use the pre-rendered PCM path until the
    /// browser-side SF2 streaming parser lands.
    fn try_start_audio_worklet_realtime(&mut self, start: u64) -> Result<bool, JsValue> {
        let Some(node) = self.audio_worklet.as_ref() else {
            return Ok(false);
        };
        if self.project_uses_sf2() || !self.project.subprojects.is_empty() {
            return Ok(false);
        }
        if let Some(context) = self.audio_context.as_ref() {
            if context.state() == AudioContextState::Suspended {
                let _ = context.resume();
            }
        }
        let project = serde_json::to_string(&self.project).map_err(js_error)?;
        let sample_rate = self
            .audio_context
            .as_ref()
            .map_or(f64::from(daw_audio_host::DEFAULT_SAMPLE_RATE), |context| {
                f64::from(context.sample_rate())
            });
        let message = js_sys::Object::new();
        js_sys::Reflect::set(
            &message,
            &JsValue::from_str("type"),
            &JsValue::from_str("realtime"),
        )?;
        js_sys::Reflect::set(
            &message,
            &JsValue::from_str("project"),
            &JsValue::from_str(&project),
        )?;
        js_sys::Reflect::set(
            &message,
            &JsValue::from_str("startTick"),
            &JsValue::from_f64(start as f64),
        )?;
        js_sys::Reflect::set(
            &message,
            &JsValue::from_str("sampleRate"),
            &JsValue::from_f64(sample_rate),
        )?;
        node.port()?.post_message(&message)?;
        let end = RenderRange::whole_project(&self.project)
            .map_or(start.saturating_add(1), |range| range.end_tick);
        self.audio_worklet_active = true;
        self.audio_worklet_realtime = true;
        self.audio_end_tick = Some(end);
        self.audio_unavailable = false;
        Ok(true)
    }

    fn update_worklet_project(&mut self) -> Result<bool, JsValue> {
        let Some(node) = self.audio_worklet.as_ref() else {
            return Ok(false);
        };
        if !self.audio_worklet_realtime {
            return Ok(false);
        }
        if self.project_uses_sf2() || !self.project.subprojects.is_empty() {
            return Ok(false);
        }
        let project = serde_json::to_string(&self.project).map_err(js_error)?;
        let message = js_sys::Object::new();
        js_sys::Reflect::set(
            &message,
            &JsValue::from_str("type"),
            &JsValue::from_str("project"),
        )?;
        js_sys::Reflect::set(
            &message,
            &JsValue::from_str("project"),
            &JsValue::from_str(&project),
        )?;
        node.port()?.post_message(&message)?;
        self.audio_end_tick = RenderRange::whole_project(&self.project)
            .map(|range| range.end_tick)
            .or(self.audio_end_tick);
        Ok(true)
    }

    fn post_worklet_pcm(
        &mut self,
        kind: &str,
        rendered: &AudioRender,
        end: bool,
    ) -> Result<bool, JsValue> {
        let Some(node) = self.audio_worklet.as_ref() else {
            return Ok(false);
        };
        let samples = js_sys::Float32Array::from(rendered.samples.as_slice());
        let message = js_sys::Object::new();
        js_sys::Reflect::set(
            &message,
            &JsValue::from_str("type"),
            &JsValue::from_str(kind),
        )?;
        js_sys::Reflect::set(&message, &JsValue::from_str("samples"), &samples)?;
        js_sys::Reflect::set(
            &message,
            &JsValue::from_str("end"),
            &JsValue::from_bool(end),
        )?;
        if kind == "play" {
            js_sys::Reflect::set(
                &message,
                &JsValue::from_str("frame"),
                &JsValue::from_f64(0.0),
            )?;
        }
        let transfer = js_sys::Array::new();
        transfer.push(&samples.buffer());
        node.port()?
            .post_message_with_transferable(&message, &transfer)?;
        Ok(true)
    }

    fn try_start_audio_worklet(
        &mut self,
        rendered: &AudioRender,
        end: u64,
        stream_end: bool,
    ) -> Result<bool, JsValue> {
        if let Some(context) = self.audio_context.as_ref() {
            if context.state() == AudioContextState::Suspended {
                let _ = context.resume();
            }
        }
        if !self.post_worklet_pcm("play", rendered, stream_end)? {
            return Ok(false);
        }
        self.audio_worklet_active = true;
        self.audio_worklet_realtime = false;
        self.audio_end_tick = Some(end);
        self.audio_unavailable = false;
        Ok(true)
    }

    /// Renders and appends the next 30-second PCM chunk when playback is
    /// within five seconds of the buffered end. SF2 projects use this path
    /// because their sample banks are not available inside the worklet.
    fn maybe_append_audio_chunk(&mut self) {
        if !self.audio_worklet_active || self.audio_worklet_realtime {
            return;
        }
        let (Some(chunk_end), Some(project_end)) =
            (self.audio_chunk_end_tick, self.audio_chunk_project_end)
        else {
            return;
        };
        if chunk_end >= project_end {
            return;
        }
        let sample_rate = daw_audio_host::DEFAULT_SAMPLE_RATE;
        let position = self.shell.transport.position_ticks;
        let remaining_frames = self
            .project
            .tempo
            .tick_to_frame(chunk_end, sample_rate)
            .saturating_sub(self.project.tempo.tick_to_frame(position, sample_rate));
        if remaining_frames > u64::from(sample_rate * 5) {
            return;
        }
        let start = chunk_end;
        let max_tick = self.project.tempo.frame_to_tick(
            self.project
                .tempo
                .tick_to_frame(start, sample_rate)
                .saturating_add(u64::from(sample_rate * 30)),
            sample_rate,
        );
        let next_end = project_end.min(max_tick.max(start.saturating_add(1)));
        let Some(range) = RenderRange::new(start, next_end) else {
            return;
        };
        let mut rendered = match self.render_audio(range, RenderOptions::new(sample_rate, 30.0)) {
            Ok(rendered) => rendered,
            Err(error) => {
                self.report_audio_error(&error);
                return;
            }
        };
        fade_pcm(&mut rendered);
        let final_chunk = next_end >= project_end;
        if self
            .post_worklet_pcm("append", &rendered, final_chunk)
            .is_ok()
        {
            self.audio_chunk_end_tick = Some(next_end);
        }
    }

    fn render_audio(
        &self,
        range: RenderRange,
        options: RenderOptions,
    ) -> Result<AudioRender, RenderError> {
        let project = self.flattened_project().map_err(RenderError::Nested)?;
        if self.asset_library.is_empty() && !Self::project_has_sf2(&project) {
            render_project(&project, range, options)
        } else {
            render_project_with_assets(&project, range, options, &self.asset_library)
        }
    }

    fn report_audio_error(&mut self, error: &RenderError) {
        self.shell.transport.playing = false;
        self.shell.set_status(match error {
            RenderError::MissingAsset { track, asset } => {
                let short = asset.get(..8).unwrap_or(asset);
                format!("E_MISSING_ASSET · {track} · {short}…")
            }
            RenderError::MissingPreset {
                track,
                asset,
                bank,
                program,
            } => {
                let short = asset.get(..8).unwrap_or(asset);
                format!("E_MISSING_PRESET · {track} · {short}… · {bank}:{program}")
            }
            RenderError::Nested(message) => format!("E_MISSING_SUBPROJECT · {message}"),
            other => format!("音频渲染失败：{other}"),
        });
    }

    /// Renders the whole project and downloads a WAV through a temporary blob
    /// URL. The 60-second limit keeps the current main-thread render bounded.
    fn export_wav(&mut self) -> Result<(), JsValue> {
        let range = match self.project_range() {
            Ok(range) => range,
            Err(error) => {
                self.report_audio_error(&error);
                self.render_now();
                return Ok(());
            }
        };
        let options = RenderOptions::new(daw_audio_host::DEFAULT_SAMPLE_RATE, 60.0);
        let rendered = match self.render_audio(range, options) {
            Ok(rendered) => rendered,
            Err(error) => {
                self.report_audio_error(&error);
                self.render_now();
                return Ok(());
            }
        };
        if rendered.is_silent() {
            self.shell.set_status("工程无可导出的音频");
            self.render_now();
            return Ok(());
        }
        let wav = rendered.to_wav_bytes();
        let array = js_sys::Uint8Array::from(wav.as_slice());
        let parts = js_sys::Array::new();
        parts.push(&array);
        let blob = Blob::new_with_u8_array_sequence(parts.as_ref())?;
        let url = Url::create_object_url_with_blob(&blob)?;
        let document = self
            .window
            .document()
            .ok_or_else(|| JsValue::from_str("document unavailable"))?;
        let anchor: HtmlAnchorElement = document.create_element("a")?.dyn_into()?;
        anchor.set_href(&url);
        anchor.set_download("dawol-export.wav");
        if let Some(body) = document.body() {
            body.append_child(&anchor)?;
        }
        anchor.click();
        anchor.remove();
        let _ = Url::revoke_object_url(&url);
        self.shell.set_status(format!(
            "已导出 WAV · {:.1} 秒 · {} KB",
            rendered.duration_seconds(),
            wav.len() / 1024
        ));
        self.render_now();
        Ok(())
    }

    fn handle_effect(&mut self, effect: ShellEffect) {
        match effect {
            ShellEffect::Open => self.open_project(),
            ShellEffect::Save => self.save_project(),
            ShellEffect::None => {}
        }
    }

    fn open_project(&mut self) {
        match self.repo.load() {
            Ok(Some(loaded)) => {
                let rev = loaded.project.rev;
                self.set_project(
                    loaded.project,
                    Some(loaded.etag),
                    format!("已打开 rev {rev}"),
                );
            }
            Ok(None) => self.shell.set_status("没有已保存的工程"),
            Err(error) => self.shell.set_status(format!("打开失败：{error}")),
        }
    }

    fn save_project(&mut self) {
        match self.repo.save(&self.project, self.project_etag.as_deref()) {
            Ok(_) => match self.repo.load() {
                Ok(Some(loaded)) => {
                    let rev = loaded.project.rev;
                    self.set_project(
                        loaded.project,
                        Some(loaded.etag),
                        format!("已保存 rev {rev}"),
                    );
                }
                Ok(None) => self.shell.set_status("已保存"),
                Err(error) => self.shell.set_status(format!("保存后读取失败：{error}")),
            },
            Err(error) => self.shell.set_status(format!("保存失败：{error}")),
        }
    }

    fn broadcast_cursor(&mut self, tick: u64) {
        let now = now_ms();
        if now - self.last_presence_ms < 33.0 {
            return;
        }
        self.last_presence_ms = now;
        if let Some(channel) = &self.channel {
            let selection = self
                .piano_roll
                .selection
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join(",");
            let pitch = self
                .piano_roll
                .selection
                .first()
                .and_then(|id| self.piano_roll.note(id).map(|note| note.pitch));
            let message = format!(
                "{}|我|#e07a5f|{}|{}|{}",
                self.client_id,
                tick,
                pitch.unwrap_or(60),
                selection
            );
            let _ = channel.post_message(&JsValue::from_str(&message));
        }
    }

    fn begin_text_edit(&mut self, note_id: &str, x: f32, y: f32) -> Result<(), JsValue> {
        let Some(note) = self.piano_roll.note(note_id).cloned() else {
            return Ok(());
        };
        self.close_text_editor();
        let document = self
            .window
            .document()
            .ok_or_else(|| JsValue::from_str("document unavailable"))?;
        let width = self
            .window
            .inner_width()
            .ok()
            .and_then(|value| value.as_f64())
            .unwrap_or(800.0) as f32;
        let left = x.clamp(8.0, (width - 300.0).max(8.0));
        let top = y.clamp(8.0, 500.0);
        let overlay: HtmlElement = document.create_element("div")?.dyn_into()?;
        overlay.set_id("dawol-note-text");
        overlay.set_attribute(
            "style",
            &format!(
                "position:fixed;left:{left}px;top:{top}px;z-index:20;width:260px;\
                 display:flex;flex-direction:column;gap:5px;padding:10px;\
                 background:#242424;color:#eee;border:1px solid #555;border-radius:6px;\
                 font:12px ui-sans-serif,system-ui,sans-serif;box-shadow:0 8px 24px #000a;"
            ),
        )?;
        for (id, label, value) in [
            ("dawol-lyric", "歌词", note.lyric.as_str()),
            ("dawol-phoneme", "音素", note.phoneme.as_str()),
            ("dawol-technique", "技法", note.technique.as_str()),
        ] {
            let label_el: HtmlElement = document.create_element("label")?.dyn_into()?;
            label_el.set_text_content(Some(label));
            label_el.set_attribute("for", id)?;
            overlay.append_child(&label_el)?;
            let input: HtmlInputElement = document.create_element("input")?.dyn_into()?;
            input.set_id(id);
            input.set_type("text");
            input.set_value(value);
            input.set_attribute(
                "style",
                "background:#171717;color:#eee;border:1px solid #444;border-radius:3px;\
                 padding:4px;font:12px ui-sans-serif,system-ui,sans-serif;",
            )?;
            overlay.append_child(&input)?;
        }
        let row: HtmlElement = document.create_element("div")?.dyn_into()?;
        row.set_attribute("style", "display:flex;gap:8px;justify-content:flex-end;")?;
        let save: HtmlElement = document.create_element("button")?.dyn_into()?;
        save.set_id("dawol-text-save");
        save.set_text_content(Some("保存"));
        save.set_attribute("type", "button")?;
        let cancel: HtmlElement = document.create_element("button")?.dyn_into()?;
        cancel.set_id("dawol-text-cancel");
        cancel.set_text_content(Some("取消"));
        cancel.set_attribute("type", "button")?;
        row.append_child(&save)?;
        row.append_child(&cancel)?;
        overlay.append_child(&row)?;
        if let Some(body) = document.body() {
            body.append_child(&overlay)?;
        }
        self.text_editor = Some(overlay);
        self.text_note_id = Some(note_id.to_string());
        if let Some(input) = document
            .get_element_by_id("dawol-lyric")
            .and_then(|element| element.dyn_into::<HtmlInputElement>().ok())
        {
            let _ = input.focus();
        }
        Ok(())
    }

    fn close_text_editor(&mut self) {
        if let Some(editor) = self.text_editor.take() {
            if let Some(parent) = editor.parent_node() {
                let _ = parent.remove_child(&editor);
            }
        }
        self.text_note_id = None;
        if let Ok(canvas) = self.canvas.clone().dyn_into::<HtmlElement>() {
            let _ = canvas.focus();
        }
    }

    fn text_input_value(&self, id: &str) -> String {
        self.window
            .document()
            .and_then(|document| document.get_element_by_id(id))
            .and_then(|element| element.dyn_into::<HtmlInputElement>().ok())
            .map_or_else(String::new, |input| input.value())
    }

    fn save_text_editor(&mut self) {
        let Some(note_id) = self.text_note_id.clone() else {
            return;
        };
        let lyric = self.text_input_value("dawol-lyric");
        let phoneme = self.text_input_value("dawol-phoneme");
        let technique = self.text_input_value("dawol-technique");
        let changed = self
            .piano_roll
            .set_note_text(&note_id, lyric, phoneme, technique);
        self.close_text_editor();
        if changed {
            self.after_piano_edit("改文本");
        } else {
            self.shell.set_status("文本未修改");
        }
        self.render_now();
    }

    fn on_document_click(&mut self, event: &Event) {
        let Some(target) = event.target() else {
            return;
        };
        let Ok(element) = target.dyn_into::<HtmlElement>() else {
            return;
        };
        match element.id().as_str() {
            "dawol-text-save" => {
                event.prevent_default();
                self.save_text_editor();
            }
            "dawol-text-cancel" => {
                event.prevent_default();
                self.close_text_editor();
                self.render_now();
            }
            _ => {}
        }
    }

    fn on_double_click(&mut self, pos: Point) {
        if !self.piano_open || self.shell.dialog.is_some() {
            return;
        }
        let panel = self.piano_panel();
        let clip = pianoroll::note_clip(panel);
        if pos.x < clip[0] || pos.x >= clip[2] || pos.y < clip[1] || pos.y >= clip[3] {
            return;
        }
        let y = f64::from(pos.y - clip[1]);
        if let Some(hit) = self.piano_roll.hit(pos.x, y) {
            if let Err(error) = self.begin_text_edit(&hit.note_id, pos.x, pos.y) {
                web_sys::console::error_1(&error);
            }
            return;
        }
        // In note-edit mode, double-clicking empty space creates a note with
        // the current grid duration; dragging afterwards can resize it.
        if self.piano_roll.tool == Tool::Select
            && self.piano_roll.begin_drag(pos.x, y, false, false).is_some()
            && self.piano_roll.commit_drag() > 0
        {
            self.after_piano_edit("创建");
        }
    }

    fn on_wheel(&mut self, pos: Point, delta_x: f64, delta_y: f64, ctrl: bool, shift: bool) {
        if !self.piano_open || self.piano_collapsed || self.shell.dialog.is_some() {
            return;
        }
        if !self.piano_panel().contains(pos) {
            return;
        }
        if ctrl {
            let current = self.piano_roll.viewport.px_per_tick;
            let factor = if delta_y < 0.0 { 1.15 } else { 1.0 / 1.15 };
            self.piano_roll
                .viewport
                .zoom_around(f64::from(pos.x), current * factor);
            self.shell.set_status(format!(
                "钢琴卷帘缩放 {:.2} px/tick",
                self.piano_roll.viewport.px_per_tick
            ));
            self.render_now();
            return;
        }
        if shift || delta_x.abs() > 0.5 {
            let scroll = if delta_x.abs() > 0.5 {
                delta_x
            } else {
                delta_y
            };
            let ticks = scroll / self.piano_roll.viewport.px_per_tick.max(0.000_1);
            self.piano_roll.viewport.tick_origin =
                (self.piano_roll.viewport.tick_origin - ticks).max(0.0);
            self.render_now();
            return;
        }
        self.wheel_accum -= delta_y;
        let row = self.piano_roll.row_height.max(1.0);
        let rows = (self.wheel_accum / row).trunc() as i32;
        if rows != 0 {
            self.wheel_accum -= f64::from(rows) * row;
            self.piano_roll.scroll_pitch(rows);
            self.shell
                .set_status(format!("音高滚动至 {}", self.piano_roll.pitch_top));
            self.render_now();
        }
    }

    fn audio_note_count(&self) -> usize {
        self.project
            .tracks
            .iter()
            .flat_map(|track| &track.clips)
            .map(|clip| clip.notes.len())
            .sum()
    }

    /// Advances the UI playhead with the project's tempo map so it follows the
    /// pre-rendered audio instead of the shell's single constant BPM.
    fn advance_transport(&mut self, seconds: f32) {
        if !self.shell.transport.playing || !seconds.is_finite() || seconds <= 0.0 {
            return;
        }
        let sample_rate = f64::from(daw_audio_host::DEFAULT_SAMPLE_RATE);
        let start = self.shell.transport.position_ticks;
        let frames = self
            .project
            .tempo
            .tick_to_frame(start, daw_audio_host::DEFAULT_SAMPLE_RATE)
            .saturating_add((f64::from(seconds) * sample_rate).round() as u64);
        self.shell.transport.position_ticks = self
            .project
            .tempo
            .frame_to_tick(frames, daw_audio_host::DEFAULT_SAMPLE_RATE);
    }

    fn sync_audio(&mut self) {
        if !self.shell.transport.playing {
            self.stop_audio();
            return;
        }
        if self.audio_unavailable {
            return;
        }
        if !self.audio_active() {
            if let Err(error) = self.start_audio() {
                self.audio_unavailable = true;
                self.shell
                    .set_status(format!("音频不可用：{error:?}；仅视觉走带"));
            }
        }
        if let Some(end) = self.audio_end_tick {
            if self.shell.transport.position_ticks >= end {
                self.stop_audio();
                self.shell.transport.playing = false;
                self.shell.set_status("播放结束");
            }
        }
    }

    fn start_audio(&mut self) -> Result<(), JsValue> {
        if self.audio_active() {
            return Ok(());
        }
        let project_range = match self.project_range() {
            Ok(range) => range,
            Err(error) => {
                self.shell.transport.playing = false;
                self.report_audio_error(&error);
                return Ok(());
            }
        };
        let start = self.shell.transport.position_ticks;
        if start >= project_range.end_tick {
            self.shell.transport.playing = false;
            self.shell.set_status("播放头已在工程末尾");
            return Ok(());
        }
        let sample_rate = daw_audio_host::DEFAULT_SAMPLE_RATE;
        let max_tick = self.project.tempo.frame_to_tick(
            self.project
                .tempo
                .tick_to_frame(start, sample_rate)
                .saturating_add((30.0 * f64::from(sample_rate)).round().max(0.0) as u64),
            sample_rate,
        );
        let end = project_range.end_tick.min(max_tick).max(start + 1);
        let Some(range) = RenderRange::new(start, end) else {
            self.shell.transport.playing = false;
            return Ok(());
        };
        let mut rendered = match self.render_audio(range, RenderOptions::new(sample_rate, 30.0)) {
            Ok(rendered) => rendered,
            Err(error) => {
                self.report_audio_error(&error);
                return Ok(());
            }
        };
        fade_pcm(&mut rendered);
        if rendered.is_silent() {
            self.shell.transport.playing = false;
            self.shell.set_status("没有可播放的音符");
            return Ok(());
        }
        if self
            .audio_context
            .as_ref()
            .is_some_and(|context| context.state() == AudioContextState::Closed)
        {
            self.audio_context = None;
        }
        if self.audio_context.is_none() {
            self.audio_context = Some(AudioContext::new()?);
        }
        if let Some(context) = self.audio_context.as_ref() {
            if context.state() == AudioContextState::Suspended {
                let _ = context.resume();
            }
        }
        let frames = u32::try_from(rendered.frames()).unwrap_or(0);
        if frames == 0 {
            self.shell.transport.playing = false;
            return Ok(());
        }
        if self.audio_worklet.is_some() {
            if let Ok(true) = self.try_start_audio_worklet_realtime(start) {
                self.shell.set_status(format!(
                    "AudioWorklet 实时 DSP · {} 音符",
                    self.audio_note_count()
                ));
                return Ok(());
            }
            let streaming = end < project_range.end_tick;
            match self.try_start_audio_worklet(&rendered, end, !streaming) {
                Ok(true) => {
                    let notes = self.audio_note_count();
                    self.audio_end_tick = Some(project_range.end_tick);
                    if streaming {
                        self.audio_chunk_end_tick = Some(end);
                        self.audio_chunk_project_end = Some(project_range.end_tick);
                    }
                    let suffix = if streaming {
                        " · 30 秒分块流式"
                    } else {
                        ""
                    };
                    self.shell
                        .set_status(format!("AudioWorklet PCM 播放 · {notes} 音符{suffix}"));
                    return Ok(());
                }
                Ok(false) => {}
                Err(error) => {
                    web_sys::console::warn_1(&error);
                }
            }
        }
        let Some(context) = self.audio_context.as_ref() else {
            return Ok(());
        };
        let buffer = context.create_buffer(2, frames, sample_rate as f32)?;
        let mut left = Vec::with_capacity(rendered.frames());
        let mut right = Vec::with_capacity(rendered.frames());
        for frame in rendered.samples.chunks_exact(2) {
            left.push(frame[0]);
            right.push(frame[1]);
        }
        buffer.copy_to_channel(&left, 0)?;
        buffer.copy_to_channel(&right, 1)?;
        let source = context.create_buffer_source()?;
        source.set_buffer(Some(&buffer));
        source.connect_with_audio_node(&context.destination())?;
        source.start()?;
        self.audio_source = Some(source);
        self.audio_end_tick = Some(end);
        self.audio_unavailable = false;
        let suffix = if end < project_range.end_tick {
            "（30 秒试听上限）"
        } else {
            ""
        };
        self.shell.set_status(format!(
            "音频播放 · {} 音符{suffix}",
            self.audio_note_count()
        ));
        Ok(())
    }

    fn audio_active(&self) -> bool {
        self.audio_source.is_some() || self.audio_worklet_active
    }

    #[allow(deprecated)]
    fn stop_audio(&mut self) {
        if let Some(source) = self.audio_source.take() {
            let _ = source.stop_with_when(0.0);
        }
        if self.audio_worklet_active {
            if let Some(node) = self.audio_worklet.as_ref() {
                if let Ok(port) = node.port() {
                    let _ = port.post_message(&JsValue::from_str("stop"));
                }
            }
            self.audio_worklet_active = false;
        }
        self.audio_worklet_realtime = false;
        self.audio_param_sab = None;
        self.audio_end_tick = None;
        self.audio_chunk_end_tick = None;
        self.audio_chunk_project_end = None;
    }

    fn restart_audio_if_playing(&mut self) {
        if self.audio_worklet_realtime {
            match self.update_worklet_project() {
                Ok(true) => {
                    self.shell.set_status("实时参数已更新");
                    return;
                }
                Ok(false) => {
                    self.stop_audio();
                }
                Err(error) => {
                    web_sys::console::warn_1(&error);
                    self.stop_audio();
                }
            }
        }
        if self.audio_active() {
            self.stop_audio();
            self.sync_audio();
        }
    }

    fn install_handlers(app: &Rc<RefCell<App>>) -> Result<(), JsValue> {
        let key_app = app.clone();
        let key_cb = Closure::<dyn FnMut(KeyboardEvent)>::new(move |event: KeyboardEvent| {
            if event.is_composing() {
                return;
            }
            let key = event.key();
            let modifiers = KeyModifiers {
                shift: event.shift_key(),
                ctrl: event.ctrl_key(),
                alt: event.alt_key(),
                meta: event.meta_key(),
            };
            let editing = key_app.borrow().text_editor.is_some();
            if !editing && modifiers.command() && modifiers.shift && key.eq_ignore_ascii_case("i") {
                event.prevent_default();
                import_sf2_from_webdav(key_app.clone());
                return;
            }
            if !editing && is_shortcut(&key, modifiers) {
                event.prevent_default();
            }
            key_app.borrow_mut().on_key(&key, modifiers);
        });
        app.borrow()
            .window
            .add_event_listener_with_callback("keydown", key_cb.as_ref().unchecked_ref())?;
        app.borrow_mut().key_cb = Some(key_cb);

        let down_app = app.clone();
        let down_cb = Closure::<dyn FnMut(PointerEvent)>::new(move |event: PointerEvent| {
            event.prevent_default();
            let pos = pointer_pos(&event, &down_app.borrow().canvas);
            let alt = event.alt_key();
            let ctrl = event.ctrl_key() || event.meta_key();
            let shift = event.shift_key();
            down_app.borrow_mut().on_pointer_down(pos, alt, ctrl, shift);
        });
        app.borrow()
            .canvas
            .add_event_listener_with_callback("pointerdown", down_cb.as_ref().unchecked_ref())?;
        app.borrow_mut().pointer_down_cb = Some(down_cb);

        let move_app = app.clone();
        let move_cb = Closure::<dyn FnMut(PointerEvent)>::new(move |event: PointerEvent| {
            let pos = pointer_pos(&event, &move_app.borrow().canvas);
            let alt = event.alt_key();
            let ctrl = event.ctrl_key() || event.meta_key();
            let shift = event.shift_key();
            move_app.borrow_mut().on_pointer_move(pos, alt, ctrl, shift);
        });
        app.borrow()
            .canvas
            .add_event_listener_with_callback("pointermove", move_cb.as_ref().unchecked_ref())?;
        app.borrow_mut().pointer_move_cb = Some(move_cb);

        let up_app = app.clone();
        let up_cb = Closure::<dyn FnMut(PointerEvent)>::new(move |_event: PointerEvent| {
            up_app.borrow_mut().on_pointer_up();
        });
        app.borrow()
            .canvas
            .add_event_listener_with_callback("pointerup", up_cb.as_ref().unchecked_ref())?;
        app.borrow_mut().pointer_up_cb = Some(up_cb);

        let wheel_app = app.clone();
        let wheel_cb = Closure::<dyn FnMut(WheelEvent)>::new(move |event: WheelEvent| {
            let pos = wheel_pos(&event, &wheel_app.borrow().canvas);
            if wheel_app.borrow().piano_open {
                event.prevent_default();
            }
            let ctrl = event.ctrl_key() || event.meta_key();
            let shift = event.shift_key();
            wheel_app
                .borrow_mut()
                .on_wheel(pos, event.delta_x(), event.delta_y(), ctrl, shift);
        });
        app.borrow()
            .canvas
            .add_event_listener_with_callback("wheel", wheel_cb.as_ref().unchecked_ref())?;
        app.borrow_mut().wheel_cb = Some(wheel_cb);

        let dbl_app = app.clone();
        let dbl_cb = Closure::<dyn FnMut(MouseEvent)>::new(move |event: MouseEvent| {
            if dbl_app.borrow().piano_open {
                event.prevent_default();
            }
            let pos = mouse_pos(&event, &dbl_app.borrow().canvas);
            dbl_app.borrow_mut().on_double_click(pos);
        });
        app.borrow()
            .canvas
            .add_event_listener_with_callback("dblclick", dbl_cb.as_ref().unchecked_ref())?;
        app.borrow_mut().dblclick_cb = Some(dbl_cb);

        let click_app = app.clone();
        let click_cb = Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            // A synthetic click from `input.click()` / `anchor.click()` is
            // dispatched while the caller still holds the app borrow. Skip
            // re-entrant handling instead of panicking in RefCell::borrow_mut.
            if let Ok(mut app) = click_app.try_borrow_mut() {
                app.on_document_click(&event);
            }
        });
        if let Some(document) = app.borrow().window.document() {
            document
                .add_event_listener_with_callback("click", click_cb.as_ref().unchecked_ref())?;
        }
        app.borrow_mut().text_click_cb = Some(click_cb);

        let resize_app = app.clone();
        let resize_cb = Closure::<dyn FnMut()>::new(move || {
            let mut app = resize_app.borrow_mut();
            if let Err(error) = app.resize_canvas().and_then(|()| app.render()) {
                web_sys::console::error_1(&error);
            }
        });
        app.borrow()
            .window
            .set_onresize(Some(resize_cb.as_ref().unchecked_ref()));
        app.borrow_mut().resize_cb = Some(resize_cb);

        let sf2_app = app.clone();
        let document = app
            .borrow()
            .window
            .document()
            .ok_or_else(|| JsValue::from_str("document unavailable"))?;
        let input: HtmlInputElement = document.create_element("input")?.dyn_into()?;
        input.set_id("dawol-sf2-input");
        input.set_type("file");
        input.set_accept(".sf2,.sf3,audio/x-soundfont");
        input.set_attribute("style", "display:none")?;
        if let Some(body) = document.body() {
            body.append_child(&input)?;
        }
        let input_cb = Closure::<dyn FnMut(Event)>::new(move |_event: Event| {
            let app = sf2_app.clone();
            let input = app.borrow().sf2_input.clone();
            let Some(input) = input else {
                return;
            };
            let Some(file) = input.files().and_then(|files| files.get(0)) else {
                return;
            };
            input.set_value("");
            let promise = file.array_buffer();
            spawn_local(async move {
                match JsFuture::from(promise).await {
                    Ok(value) => {
                        let bytes = js_sys::Uint8Array::new(&value).to_vec();
                        app.borrow_mut().import_sf2_bytes(bytes);
                    }
                    Err(error) => {
                        app.borrow_mut()
                            .shell
                            .set_status(format!("读取 SF2 失败：{error:?}"));
                    }
                }
            });
        });
        input.add_event_listener_with_callback("change", input_cb.as_ref().unchecked_ref())?;
        app.borrow_mut().sf2_input = Some(input);
        app.borrow_mut().sf2_input_cb = Some(input_cb);

        Ok(())
    }

    fn start_ticker(app: &Rc<RefCell<App>>) -> Result<(), JsValue> {
        let tick_app = app.clone();
        let tick_cb = Closure::<dyn FnMut()>::new(move || {
            tick_app.borrow_mut().frame();
        });
        app.borrow()
            .window
            .set_interval_with_callback_and_timeout_and_arguments_0(
                tick_cb.as_ref().unchecked_ref(),
                33,
            )?;
        app.borrow_mut().tick_cb = Some(tick_cb);
        Ok(())
    }
}

fn is_shortcut(key: &str, modifiers: KeyModifiers) -> bool {
    matches!(
        key,
        " " | "Home"
            | "Escape"
            | "Tab"
            | "Enter"
            | "?"
            | "F1"
            | "ArrowLeft"
            | "ArrowRight"
            | "ArrowUp"
            | "ArrowDown"
            | "PageUp"
            | "PageDown"
            | "Delete"
            | "Backspace"
            | "["
            | "]"
            | "p"
            | "P"
            | "v"
            | "V"
            | "m"
            | "M"
            | "n"
            | "N"
    ) || (modifiers.command()
        && (key.eq_ignore_ascii_case("s")
            || key.eq_ignore_ascii_case("o")
            || key.eq_ignore_ascii_case("e")
            || key.eq_ignore_ascii_case("i")
            || key.eq_ignore_ascii_case("p")
            || key.eq_ignore_ascii_case("z")
            || key.eq_ignore_ascii_case("g")
            || key.eq_ignore_ascii_case("x")
            || key.eq_ignore_ascii_case("v")))
        || (modifiers.alt && !modifiers.command() && matches!(key, "1" | "2" | "t" | "T"))
}

fn pointer_pos(event: &PointerEvent, canvas: &HtmlCanvasElement) -> Point {
    let rect = canvas.get_bounding_client_rect();
    Point::new(
        (event.client_x() as f64 - rect.left()) as f32,
        (event.client_y() as f64 - rect.top()) as f32,
    )
}

fn wheel_pos(event: &WheelEvent, canvas: &HtmlCanvasElement) -> Point {
    let rect = canvas.get_bounding_client_rect();
    Point::new(
        (event.client_x() as f64 - rect.left()) as f32,
        (event.client_y() as f64 - rect.top()) as f32,
    )
}

fn mouse_pos(event: &MouseEvent, canvas: &HtmlCanvasElement) -> Point {
    let rect = canvas.get_bounding_client_rect();
    Point::new(
        (event.client_x() as f64 - rect.left()) as f32,
        (event.client_y() as f64 - rect.top()) as f32,
    )
}

fn parse_note_op(text: &str) -> Option<(String, String, NoteOp)> {
    serde_json::from_str(text).ok()
}

fn parse_sync_message(text: &str) -> Option<RemoteMessage> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let kind = value.get("kind")?.as_str()?;
    let client_id = value.get("client_id")?.as_str()?.to_string();
    let clip_id = value.get("clip_id")?.as_str()?.to_string();
    match kind {
        SYNC_REQUEST_KIND => Some(RemoteMessage::SyncRequest { client_id, clip_id }),
        SYNC_STATE_KIND => {
            let doc = serde_json::from_value(value.get("doc")?.clone()).ok()?;
            Some(RemoteMessage::SyncState {
                client_id,
                clip_id,
                doc,
            })
        }
        _ => None,
    }
}

fn parse_presence(text: &str) -> Option<PeerPresence> {
    let mut fields = text.split('|');
    let client_id = fields.next()?;
    let name = fields.next()?;
    let color = PeerColor::from_hex(fields.next()?)?;
    let tick = fields.next()?.parse().ok()?;
    let pitch = fields.next()?.parse().ok()?;
    let mut presence = PeerPresence::new(client_id, name, color).with_cursor(tick, pitch);
    if let Some(ids) = fields.next() {
        let note_ids = ids
            .split(',')
            .filter(|id| !id.is_empty())
            .map(ToString::to_string)
            .collect::<Vec<_>>();
        if !note_ids.is_empty() {
            presence = presence.with_selection(Selection {
                note_ids,
                clip_ids: Vec::new(),
            });
        }
    }
    Some(presence)
}

fn project_to_tracks(project: &Project) -> Vec<TrackRow> {
    project
        .tracks
        .iter()
        .map(|track| {
            let color = PeerColor::from_hex(&track.color).unwrap_or_default();
            let [r, g, b, _] = color.to_rgba8();
            TrackRow {
                name: track.name.clone(),
                color: Color::rgb(r, g, b),
                mute: track.mute,
                solo: track.solo,
                clips: track
                    .clips
                    .iter()
                    .map(|clip| ClipRow::new(clip.start, clip.length, Color::rgba(r, g, b, 210)))
                    .collect(),
            }
        })
        .collect()
}

/// Applies a short fade at both PCM chunk edges. Chunked SF2 rendering creates
/// a fresh synth state at each range, so the fade masks the phase reset at the
/// boundary while keeping the hand-off deterministic.
fn fade_pcm(rendered: &mut AudioRender) {
    let frames = rendered.frames();
    let fade = (rendered.sample_rate as usize / 200).max(1).min(frames / 2);
    if fade == 0 {
        return;
    }
    for index in 0..fade {
        let gain = index as f32 / fade as f32;
        let frame = index * rendered.channels;
        rendered.samples[frame] *= gain;
        rendered.samples[frame + 1] *= gain;
    }
    for index in 0..fade {
        let gain = 1.0 - index as f32 / fade as f32;
        let frame = (frames - fade + index) * rendered.channels;
        rendered.samples[frame] *= gain;
        rendered.samples[frame + 1] *= gain;
    }
}

fn css_color(color: Color) -> String {
    if color.a == 255 {
        format!("#{:02x}{:02x}{:02x}", color.r, color.g, color.b)
    } else {
        format!(
            "rgba({},{},{},{:.3})",
            color.r,
            color.g,
            color.b,
            f32::from(color.a) / 255.0
        )
    }
}

fn rounded_rect(context: &CanvasRenderingContext2d, rect: Rect, radius: f32) {
    let r = radius.min(rect.w * 0.5).min(rect.h * 0.5).max(0.0) as f64;
    let x = rect.x as f64;
    let y = rect.y as f64;
    let w = rect.w as f64;
    let h = rect.h as f64;
    context.begin_path();
    context.move_to(x + r, y);
    context.line_to(x + w - r, y);
    context.quadratic_curve_to(x + w, y, x + w, y + r);
    context.line_to(x + w, y + h - r);
    context.quadratic_curve_to(x + w, y + h, x + w - r, y + h);
    context.line_to(x + r, y + h);
    context.quadratic_curve_to(x, y + h, x, y + h - r);
    context.line_to(x, y + r);
    context.quadratic_curve_to(x, y, x + r, y);
    context.close_path();
    context.fill();
}
