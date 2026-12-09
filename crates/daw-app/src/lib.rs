// SPDX-License-Identifier: AGPL-3.0-or-later

//! Browser entry point and M2 editor shell.
//!
//! The shell uses the platform-free `daw-ui` model and Canvas2D only for the
//! browser adapter. WebGL2/WebGPU remain behind `daw_render::RenderBackend`;
//! this milestone is deliberately a small, testable canvas shell rather than
//! the full GPU renderer.

#![forbid(unsafe_code)]

mod storage;

use std::cell::RefCell;
use std::rc::Rc;

use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{
    BroadcastChannel, CanvasRenderingContext2d, HtmlCanvasElement, HtmlElement, KeyboardEvent,
    MessageEvent, PointerEvent,
};

use daw_collab_ui::{CollabView, ConnectionState, PeerColor, PeerPresence};
use daw_model::{Project, PPQ};
use daw_storage::ProjectRepo;
use daw_ui::{
    paint_shell, ClipRow, Color, KeyModifiers, PaintCmd, PaintList, Point, Rect, ShellEffect,
    ShellHit, ShellLayout, ShellState, TrackRow,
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
    app.borrow_mut().render()?;
    Ok(())
}

fn js_error(error: impl std::fmt::Display) -> JsValue {
    JsValue::from_str(&error.to_string())
}

fn now_ms() -> f64 {
    js_sys::Date::now()
}

struct App {
    window: web_sys::Window,
    canvas: HtmlCanvasElement,
    context: CanvasRenderingContext2d,
    shell: ShellState,
    project: Project,
    repo: ProjectRepo,
    project_etag: Option<String>,
    collab: Rc<RefCell<CollabView>>,
    channel: Option<BroadcastChannel>,
    client_id: String,
    last_tick_ms: f64,
    last_presence_ms: f64,
    live: HtmlElement,
    announced: String,
    key_cb: Option<Closure<dyn FnMut(KeyboardEvent)>>,
    pointer_down_cb: Option<Closure<dyn FnMut(PointerEvent)>>,
    pointer_move_cb: Option<Closure<dyn FnMut(PointerEvent)>>,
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

        let presence_cb = channel.as_ref().map(|channel| {
            let collab = collab.clone();
            let local = client_id.clone();
            let callback = Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
                let Some(text) = event.data().as_string() else {
                    return;
                };
                if let Some(peer) = parse_presence(&text) {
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
        let shell = ShellState::new(ShellLayout::new(width as f32, height as f32));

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

        let mut app = Self {
            window,
            canvas,
            context,
            shell,
            project: Project::demo(),
            repo,
            project_etag: None,
            collab,
            channel,
            client_id,
            last_tick_ms: now_ms(),
            last_presence_ms: 0.0,
            live,
            announced: String::new(),
            key_cb: None,
            pointer_down_cb: None,
            pointer_move_cb: None,
            resize_cb: None,
            tick_cb: None,
            presence_cb,
        };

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
        self.shell.set_status(status);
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
        self.shell.layout = ShellLayout::new(width as f32, height as f32);
        Ok(())
    }

    fn frame(&mut self) {
        let now = now_ms();
        let elapsed = ((now - self.last_tick_ms) / 1000.0) as f32;
        self.last_tick_ms = now;
        self.shell.transport.advance(elapsed, PPQ);
        let now_u64 = now as u64;
        self.collab.borrow_mut().prune_expired(now_u64);
        if let Err(error) = self.render() {
            web_sys::console::error_1(&error);
        }
    }

    fn render(&mut self) -> Result<(), JsValue> {
        let mut list = PaintList::new();
        paint_shell(&self.shell, &mut list, PPQ);
        self.paint_presence(&mut list);
        self.draw(&list)?;
        self.update_a11y()
    }

    fn paint_presence(&self, list: &mut PaintList) {
        if self.shell.dialog.is_some() {
            return;
        }
        let now = now_ms() as u64;
        let view = self.collab.borrow();
        let layout = self.shell.layout;
        let x = layout
            .transport_button(daw_ui::TransportButton::Help)
            .max_x()
            + 18.0;
        let y = layout.transport.y + layout.transport.h * 0.5;
        let connection = view.connection();
        let dot = match connection {
            ConnectionState::Online => Color::rgb(0x81, 0xb2, 0x9a),
            ConnectionState::Reconnecting => Color::rgb(0xf2, 0xcc, 0x8f),
            ConnectionState::ReadOnly => Color::rgb(0x5b, 0x8d, 0xef),
            ConnectionState::Offline => Color::rgb(0xe0, 0x7a, 0x5f),
        };
        list.push(PaintCmd::rect(Rect::new(x, y - 4.0, 8.0, 8.0), dot));
        list.push(PaintCmd::text(
            Point::new(x + 14.0, y),
            format!(
                "{} · {} 人",
                view.status_text(),
                view.remote_peer_count(now)
            ),
            11.0,
            Color::rgb(0x9a, 0x9a, 0x9a),
        ));

        let mut avatar_x = x + 150.0;
        for peer in view.remote_peers(now).into_iter().take(6) {
            let [r, g, b, _] = peer.color.to_rgba8();
            let color = Color::rgba(r, g, b, 235);
            list.push(PaintCmd::rect(
                Rect::new(avatar_x, y - 10.0, 20.0, 20.0),
                color,
            ));
            let initial = peer.name.chars().next().unwrap_or('?').to_string();
            list.push(PaintCmd::text(
                Point::new(avatar_x + 6.0, y),
                initial,
                11.0,
                Color::BLACK,
            ));
            avatar_x += 24.0;
        }
        drop(view);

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
        let effect = self.shell.handle_key(key, modifiers);
        self.handle_effect(effect);
        if let Err(error) = self.render() {
            web_sys::console::error_1(&error);
        }
    }

    fn on_pointer_down(&mut self, pos: Point) {
        let effect = self.shell.pointer_down(pos);
        self.handle_effect(effect);
        if let Err(error) = self.render() {
            web_sys::console::error_1(&error);
        }
    }

    fn on_pointer_move(&mut self, pos: Point) {
        if self.shell.hit(pos) == Some(ShellHit::Timeline) {
            let tick = self.shell.transport.scale.tick(&self.shell.layout, pos.x);
            self.broadcast_cursor(tick);
        }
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
            let message = format!("{}|我|#e07a5f|{}|60", self.client_id, tick);
            let _ = channel.post_message(&JsValue::from_str(&message));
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
            if is_shortcut(&key, modifiers) {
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
            down_app.borrow_mut().on_pointer_down(pos);
        });
        app.borrow()
            .canvas
            .add_event_listener_with_callback("pointerdown", down_cb.as_ref().unchecked_ref())?;
        app.borrow_mut().pointer_down_cb = Some(down_cb);

        let move_app = app.clone();
        let move_cb = Closure::<dyn FnMut(PointerEvent)>::new(move |event: PointerEvent| {
            let pos = pointer_pos(&event, &move_app.borrow().canvas);
            move_app.borrow_mut().on_pointer_move(pos);
        });
        app.borrow()
            .canvas
            .add_event_listener_with_callback("pointermove", move_cb.as_ref().unchecked_ref())?;
        app.borrow_mut().pointer_move_cb = Some(move_cb);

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
        " " | "Home" | "Escape" | "Tab" | "Enter" | "?" | "F1" | "ArrowLeft" | "ArrowRight"
    ) || (modifiers.command() && (key.eq_ignore_ascii_case("s") || key.eq_ignore_ascii_case("o")))
}

fn pointer_pos(event: &PointerEvent, canvas: &HtmlCanvasElement) -> Point {
    let rect = canvas.get_bounding_client_rect();
    Point::new(
        (event.client_x() as f64 - rect.left()) as f32,
        (event.client_y() as f64 - rect.top()) as f32,
    )
}

fn parse_presence(text: &str) -> Option<PeerPresence> {
    let mut fields = text.split('|');
    let client_id = fields.next()?;
    let name = fields.next()?;
    let color = PeerColor::from_hex(fields.next()?)?;
    let tick = fields.next()?.parse().ok()?;
    let pitch = fields.next()?.parse().ok()?;
    Some(PeerPresence::new(client_id, name, color).with_cursor(tick, pitch))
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
