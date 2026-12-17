// SPDX-License-Identifier: AGPL-3.0-or-later

//! M2 editor shell: layout, transport state, keyboard routing and painting.
//!
//! The shell is platform free. `daw-app` maps the browser canvas and project
//! document into these values, then forwards the resulting [`PaintList`] to a
//! backend. Presence markers are painted by `daw-app` because their source is
//! the collaboration view model, not the editor shell.

use crate::input::{InputEvent, KeyModifiers};
use crate::paint::{Color, PaintCmd, PaintList, Point, Rect};

pub const TRANSPORT_HEIGHT: f32 = 48.0;
pub const STATUS_HEIGHT: f32 = 28.0;
pub const TRACK_HEADER_WIDTH: f32 = 220.0;
pub const TRACK_ROW_HEIGHT: f32 = 56.0;

const BUTTON_WIDTH: f32 = 52.0;
const BUTTON_HEIGHT: f32 = 32.0;
const BUTTON_GAP: f32 = 6.0;
const BUTTON_START: f32 = 12.0;

const BG: Color = Color::rgb(0x11, 0x11, 0x11);
const PANEL: Color = Color::rgb(0x17, 0x17, 0x17);
const PANEL_ALT: Color = Color::rgb(0x1b, 0x1b, 0x1b);
const PANEL_RAISED: Color = Color::rgb(0x24, 0x24, 0x24);
const BORDER: Color = Color::rgb(0x2a, 0x2a, 0x2a);
const TEXT: Color = Color::rgb(0xee, 0xee, 0xee);
const DIM: Color = Color::rgb(0x9a, 0x9a, 0x9a);
const ACCENT: Color = Color::rgb(0xe0, 0x7a, 0x5f);
const WARN: Color = Color::rgb(0xf2, 0xcc, 0x8f);

/// A transport button in the top bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TransportButton {
    Play,
    Stop,
    Open,
    Save,
    Help,
}

impl TransportButton {
    pub const ALL: [Self; 5] = [Self::Play, Self::Stop, Self::Open, Self::Save, Self::Help];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Play => "播放",
            Self::Stop => "停止",
            Self::Open => "打开",
            Self::Save => "保存",
            Self::Help => "帮助",
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::Play => 0,
            Self::Stop => 1,
            Self::Open => 2,
            Self::Save => 3,
            Self::Help => 4,
        }
    }

    const fn focus_target(self) -> FocusTarget {
        match self {
            Self::Play => FocusTarget::Play,
            Self::Stop => FocusTarget::Stop,
            Self::Open => FocusTarget::Open,
            Self::Save => FocusTarget::Save,
            Self::Help => FocusTarget::Help,
        }
    }
}

/// The fixed regions of the editor shell.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShellLayout {
    pub viewport: Rect,
    pub transport: Rect,
    pub track_headers: Rect,
    pub timeline: Rect,
    pub status: Rect,
}

impl ShellLayout {
    /// Builds a layout for a logical-pixel viewport.
    #[must_use]
    pub fn new(width: f32, height: f32) -> Self {
        let width = width.max(360.0);
        let height = height.max(200.0);
        let transport = Rect::new(0.0, 0.0, width, TRANSPORT_HEIGHT);
        let status = Rect::new(0.0, height - STATUS_HEIGHT, width, STATUS_HEIGHT);
        let body_y = transport.max_y();
        let body_h = (status.y - body_y).max(80.0);
        let header_w = TRACK_HEADER_WIDTH.min((width * 0.45).max(140.0));
        let track_headers = Rect::new(0.0, body_y, header_w, body_h);
        let timeline = Rect::new(header_w, body_y, (width - header_w).max(1.0), body_h);
        Self {
            viewport: Rect::new(0.0, 0.0, width, height),
            transport,
            track_headers,
            timeline,
            status,
        }
    }

    /// Rectangle of a transport button.
    #[must_use]
    pub fn transport_button(&self, button: TransportButton) -> Rect {
        let x = BUTTON_START + button.index() as f32 * (BUTTON_WIDTH + BUTTON_GAP);
        Rect::new(
            x,
            self.transport.y + (self.transport.h - BUTTON_HEIGHT) * 0.5,
            BUTTON_WIDTH,
            BUTTON_HEIGHT,
        )
    }

    /// Visible rectangle for a track row, clipped to the header column.
    #[must_use]
    pub fn track_row(&self, index: usize) -> Option<Rect> {
        let y = self.track_headers.y + index as f32 * TRACK_ROW_HEIGHT;
        let raw = Rect::new(
            self.track_headers.x,
            y,
            self.track_headers.w,
            TRACK_ROW_HEIGHT,
        );
        let clipped = raw.intersection(self.track_headers);
        (!clipped.is_empty()).then_some(clipped)
    }

    /// Timeline x for a tick.
    #[must_use]
    pub fn timeline_x(&self, tick: u64, px_per_tick: f32) -> f32 {
        self.timeline.x + tick as f32 * px_per_tick
    }

    /// Timeline tick under a logical x coordinate.
    #[must_use]
    pub fn tick_at_x(&self, x: f32, px_per_tick: f32) -> u64 {
        let px_per_tick = px_per_tick.max(0.000_1);
        let relative = (x - self.timeline.x).max(0.0);
        (relative / px_per_tick).round() as u64
    }

    /// Shortcuts dialog panel.
    #[must_use]
    pub fn dialog(&self) -> Rect {
        let w = (self.viewport.w - 32.0).clamp(280.0, 560.0);
        let h = (self.timeline.h - 32.0).clamp(180.0, 380.0);
        Rect::new(
            (self.viewport.w - w) * 0.5,
            self.transport.max_y() + (self.timeline.h - h) * 0.5,
            w,
            h,
        )
    }

    /// Close button inside the shortcuts dialog.
    #[must_use]
    pub fn dialog_close(&self) -> Rect {
        let dialog = self.dialog();
        Rect::new(dialog.max_x() - 92.0, dialog.max_y() - 42.0, 76.0, 28.0)
    }

    /// Focus ring for a target.
    #[must_use]
    pub fn focus_rect(&self, focus: FocusTarget) -> Option<Rect> {
        match focus {
            FocusTarget::Play => Some(self.transport_button(TransportButton::Play)),
            FocusTarget::Stop => Some(self.transport_button(TransportButton::Stop)),
            FocusTarget::Open => Some(self.transport_button(TransportButton::Open)),
            FocusTarget::Save => Some(self.transport_button(TransportButton::Save)),
            FocusTarget::Help => Some(self.transport_button(TransportButton::Help)),
            FocusTarget::Track(index) => self.track_row(index),
            FocusTarget::Timeline => Some(self.timeline),
        }
    }
}

/// Timeline zoom and scroll.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimelineScale {
    pub origin_tick: u64,
    pub px_per_tick: f32,
}

impl Default for TimelineScale {
    fn default() -> Self {
        Self {
            origin_tick: 0,
            px_per_tick: 0.12,
        }
    }
}

impl TimelineScale {
    #[must_use]
    pub const fn new(origin_tick: u64, px_per_tick: f32) -> Self {
        Self {
            origin_tick,
            px_per_tick,
        }
    }

    #[must_use]
    pub fn x(&self, layout: &ShellLayout, tick: u64) -> f32 {
        layout.timeline_x(tick.saturating_sub(self.origin_tick), self.px_per_tick)
    }

    #[must_use]
    pub fn tick(&self, layout: &ShellLayout, x: f32) -> u64 {
        self.origin_tick
            .saturating_add(layout.tick_at_x(x, self.px_per_tick))
    }
}

/// Playhead state and timeline zoom.
#[derive(Debug, Clone, PartialEq)]
pub struct TransportState {
    pub playing: bool,
    pub position_ticks: u64,
    pub bpm: f32,
    pub scale: TimelineScale,
}

impl Default for TransportState {
    fn default() -> Self {
        Self {
            playing: false,
            position_ticks: 0,
            bpm: 120.0,
            scale: TimelineScale::default(),
        }
    }
}

impl TransportState {
    pub fn toggle_play(&mut self) {
        self.playing = !self.playing;
    }

    pub fn stop(&mut self) {
        self.playing = false;
        self.position_ticks = 0;
    }

    /// Advances the playhead when playing. `ppq` is the project's ticks per
    /// quarter note; callers pass `daw_model::PPQ` in the app.
    pub fn advance(&mut self, seconds: f32, ppq: u32) {
        if !self.playing || !seconds.is_finite() || seconds <= 0.0 {
            return;
        }
        let ticks_per_second = self.bpm.max(1.0) * ppq as f32 / 60.0;
        let delta = (seconds * ticks_per_second).round().max(0.0) as u64;
        self.position_ticks = self.position_ticks.saturating_add(delta);
    }

    pub fn seek(&mut self, tick: u64) {
        self.position_ticks = tick;
    }

    pub fn seek_by(&mut self, delta: i64) {
        self.position_ticks = if delta >= 0 {
            self.position_ticks.saturating_add(delta as u64)
        } else {
            self.position_ticks.saturating_sub(delta.unsigned_abs())
        };
    }

    /// `bar:beat:tick` under 4/4.
    #[must_use]
    pub fn position_label(&self, ppq: u32) -> String {
        let bar_ticks = u64::from(ppq.max(1)) * 4;
        let bar = self.position_ticks / bar_ticks + 1;
        let in_bar = self.position_ticks % bar_ticks;
        let beat = in_bar / u64::from(ppq.max(1)) + 1;
        let tick = in_bar % u64::from(ppq.max(1));
        format!("{bar:03}:{beat}:{tick:03}")
    }
}

/// A clip projection painted in the arrangement.
#[derive(Debug, Clone, PartialEq)]
pub struct ClipRow {
    pub start: u64,
    pub length: u64,
    pub color: Color,
}

impl ClipRow {
    #[must_use]
    pub const fn new(start: u64, length: u64, color: Color) -> Self {
        Self {
            start,
            length,
            color,
        }
    }
}

/// A track projection painted in the header and arrangement.
#[derive(Debug, Clone, PartialEq)]
pub struct TrackRow {
    pub name: String,
    pub color: Color,
    pub mute: bool,
    pub solo: bool,
    pub clips: Vec<ClipRow>,
}

impl TrackRow {
    #[must_use]
    pub fn new(name: impl Into<String>, color: Color) -> Self {
        Self {
            name: name.into(),
            color,
            mute: false,
            solo: false,
            clips: Vec::new(),
        }
    }
}

/// Keyboard / screen-reader focus target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FocusTarget {
    Play,
    Stop,
    Open,
    Save,
    Help,
    Track(usize),
    Timeline,
}

/// Modal dialog kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DialogKind {
    Shortcuts,
}

/// Command emitted by a shell interaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellAction {
    TogglePlay,
    Stop,
    Open,
    Save,
    ShowShortcuts,
    CloseDialog,
    FocusNext,
    FocusPrev,
    Activate,
    SeekBy(i64),
    SeekTo(u64),
    SelectTrack(usize),
}

/// Side effect the app must perform (storage I/O).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellEffect {
    None,
    Open,
    Save,
}

/// Hit target under a pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellHit {
    Transport(TransportButton),
    Track(usize),
    Timeline,
    Status,
    Dialog,
    DialogClose,
    DialogBackdrop,
}

/// Shortcut table shown by the help dialog and reused by the app's a11y text.
pub const SHORTCUTS: &[(&str, &str)] = &[
    ("Space", "播放 / 暂停"),
    ("Ctrl+Space", "停止并回到起点"),
    ("← / →", "前后一小节"),
    ("Ctrl+End", "跳到结尾"),
    ("Alt+1 / Alt+2", "编辑 / 创建模式"),
    ("Tab / Shift+Tab", "下一个 / 上一个音符"),
    ("Ctrl+click", "加选 / 减选音符"),
    ("Shift+click", "范围选择"),
    ("Ctrl+↑ / Ctrl+↓", "升高 / 降低八度"),
    ("Ctrl+G", "对齐网格"),
    ("Alt+T", "移调 ±1 半音"),
    ("Ctrl+C / Ctrl+V", "复制 / 粘贴"),
    ("Delete", "删除所选音符"),
    ("Ctrl+Z / Ctrl+Shift+Z", "撤销 / 重做"),
    ("Shift+滚轮", "水平滚动"),
    ("Ctrl+滚轮", "缩放"),
];

/// The editor shell state shared by painting and input.
#[derive(Debug, Clone, PartialEq)]
pub struct ShellState {
    pub layout: ShellLayout,
    pub transport: TransportState,
    pub tracks: Vec<TrackRow>,
    pub selected_track: Option<usize>,
    pub focus: FocusTarget,
    pub dialog: Option<DialogKind>,
    pub status: String,
}

impl ShellState {
    #[must_use]
    pub fn new(layout: ShellLayout) -> Self {
        Self {
            layout,
            transport: TransportState::default(),
            tracks: Vec::new(),
            selected_track: None,
            focus: FocusTarget::Play,
            dialog: None,
            status: "就绪 · 本地工程".to_string(),
        }
    }

    pub fn set_tracks(&mut self, tracks: Vec<TrackRow>) {
        self.tracks = tracks;
        if self
            .selected_track
            .is_some_and(|index| index >= self.tracks.len())
        {
            self.selected_track = None;
        }
    }

    pub fn set_status(&mut self, status: impl Into<String>) {
        self.status = status.into();
    }

    #[must_use]
    pub fn focus_targets(&self) -> Vec<FocusTarget> {
        let mut targets = vec![
            FocusTarget::Play,
            FocusTarget::Stop,
            FocusTarget::Open,
            FocusTarget::Save,
            FocusTarget::Help,
        ];
        targets.extend((0..self.tracks.len()).map(FocusTarget::Track));
        targets.push(FocusTarget::Timeline);
        targets
    }

    pub fn focus_next(&mut self) {
        self.step_focus(1);
    }

    pub fn focus_prev(&mut self) {
        self.step_focus(-1);
    }

    fn step_focus(&mut self, dir: isize) {
        if self.dialog.is_some() {
            return;
        }
        let targets = self.focus_targets();
        if targets.is_empty() {
            return;
        }
        let current = targets.iter().position(|t| *t == self.focus);
        let len = targets.len() as isize;
        let next = match current {
            Some(index) => (index as isize + dir).rem_euclid(len) as usize,
            None if dir > 0 => 0,
            None => targets.len() - 1,
        };
        self.focus = targets[next];
    }

    /// Routes a keyboard event. Returns `Open`/`Save` when the app must do I/O.
    pub fn handle_key(&mut self, key: &str, modifiers: KeyModifiers) -> ShellEffect {
        if self.dialog.is_some() {
            match key {
                "Escape" | "Enter" | " " => self.dialog = None,
                "Tab" => {}
                _ => {}
            }
            return ShellEffect::None;
        }

        let action = if key == "Tab" {
            if modifiers.shift {
                ShellAction::FocusPrev
            } else {
                ShellAction::FocusNext
            }
        } else if key == " " {
            ShellAction::TogglePlay
        } else if key == "Home" {
            ShellAction::Stop
        } else if key == "Escape" {
            ShellAction::CloseDialog
        } else if key == "Enter" {
            ShellAction::Activate
        } else if key == "?" || key == "F1" {
            ShellAction::ShowShortcuts
        } else if key == "ArrowLeft" {
            ShellAction::SeekBy(-960)
        } else if key == "ArrowRight" {
            ShellAction::SeekBy(960)
        } else if modifiers.command() && key.eq_ignore_ascii_case("s") {
            ShellAction::Save
        } else if modifiers.command() && key.eq_ignore_ascii_case("o") {
            ShellAction::Open
        } else {
            return ShellEffect::None;
        };
        self.dispatch(action)
    }

    /// Applies a semantic action.
    pub fn dispatch(&mut self, action: ShellAction) -> ShellEffect {
        match action {
            ShellAction::TogglePlay => {
                self.transport.toggle_play();
                self.set_status(if self.transport.playing {
                    "播放中"
                } else {
                    "已暂停"
                });
            }
            ShellAction::Stop => {
                self.transport.stop();
                self.set_status("已停止");
            }
            ShellAction::Open => return ShellEffect::Open,
            ShellAction::Save => return ShellEffect::Save,
            ShellAction::ShowShortcuts => self.dialog = Some(DialogKind::Shortcuts),
            ShellAction::CloseDialog => self.dialog = None,
            ShellAction::FocusNext => self.focus_next(),
            ShellAction::FocusPrev => self.focus_prev(),
            ShellAction::Activate => return self.activate_focused(),
            ShellAction::SeekBy(delta) => self.transport.seek_by(delta),
            ShellAction::SeekTo(tick) => self.transport.seek(tick),
            ShellAction::SelectTrack(index) => {
                if index < self.tracks.len() {
                    self.selected_track = Some(index);
                    self.focus = FocusTarget::Track(index);
                }
            }
        }
        ShellEffect::None
    }

    fn activate_focused(&mut self) -> ShellEffect {
        match self.focus {
            FocusTarget::Play => self.dispatch(ShellAction::TogglePlay),
            FocusTarget::Stop => self.dispatch(ShellAction::Stop),
            FocusTarget::Open => ShellEffect::Open,
            FocusTarget::Save => ShellEffect::Save,
            FocusTarget::Help => {
                self.dialog = Some(DialogKind::Shortcuts);
                ShellEffect::None
            }
            FocusTarget::Track(index) => self.dispatch(ShellAction::SelectTrack(index)),
            FocusTarget::Timeline => ShellEffect::None,
        }
    }

    /// Pointer hit test in logical coordinates.
    #[must_use]
    pub fn hit(&self, pos: Point) -> Option<ShellHit> {
        if self.dialog.is_some() {
            if self.layout.dialog_close().contains(pos) {
                return Some(ShellHit::DialogClose);
            }
            if self.layout.dialog().contains(pos) {
                return Some(ShellHit::Dialog);
            }
            return Some(ShellHit::DialogBackdrop);
        }
        for button in TransportButton::ALL {
            if self.layout.transport_button(button).contains(pos) {
                return Some(ShellHit::Transport(button));
            }
        }
        for index in 0..self.tracks.len() {
            if self
                .layout
                .track_row(index)
                .is_some_and(|row| row.contains(pos))
            {
                return Some(ShellHit::Track(index));
            }
        }
        if self.layout.timeline.contains(pos) {
            return Some(ShellHit::Timeline);
        }
        if self.layout.status.contains(pos) {
            return Some(ShellHit::Status);
        }
        None
    }

    /// Applies a pointer click. Returns `Open`/`Save` when I/O is needed.
    pub fn pointer_down(&mut self, pos: Point) -> ShellEffect {
        match self.hit(pos) {
            Some(ShellHit::DialogClose | ShellHit::DialogBackdrop) => {
                self.dialog = None;
                ShellEffect::None
            }
            Some(ShellHit::Dialog) | None | Some(ShellHit::Status) => ShellEffect::None,
            Some(ShellHit::Transport(button)) => {
                self.focus = button.focus_target();
                match button {
                    TransportButton::Play => self.dispatch(ShellAction::TogglePlay),
                    TransportButton::Stop => self.dispatch(ShellAction::Stop),
                    TransportButton::Open => ShellEffect::Open,
                    TransportButton::Save => ShellEffect::Save,
                    TransportButton::Help => {
                        self.dialog = Some(DialogKind::Shortcuts);
                        ShellEffect::None
                    }
                }
            }
            Some(ShellHit::Track(index)) => {
                self.dispatch(ShellAction::SelectTrack(index));
                ShellEffect::None
            }
            Some(ShellHit::Timeline) => {
                self.focus = FocusTarget::Timeline;
                let tick = self.transport.scale.tick(&self.layout, pos.x);
                self.dispatch(ShellAction::SeekTo(tick));
                ShellEffect::None
            }
        }
    }

    /// Routes a generic input event, ignoring non-key events here.
    pub fn handle_event(&mut self, event: &InputEvent) -> ShellEffect {
        match event {
            InputEvent::KeyDown { key, modifiers } => self.handle_key(key, *modifiers),
            InputEvent::PointerDown { pos, .. } => self.pointer_down(*pos),
            _ => ShellEffect::None,
        }
    }

    /// Human-readable label for the focused control, used by the hidden DOM
    /// mirror and `aria-live` announcements.
    #[must_use]
    pub fn focus_label(&self) -> String {
        match self.focus {
            FocusTarget::Play => "播放".to_string(),
            FocusTarget::Stop => "停止".to_string(),
            FocusTarget::Open => "打开".to_string(),
            FocusTarget::Save => "保存".to_string(),
            FocusTarget::Help => "帮助".to_string(),
            FocusTarget::Track(index) => self
                .tracks
                .get(index)
                .map_or_else(|| "轨道".to_string(), |track| track.name.clone()),
            FocusTarget::Timeline => "时间线".to_string(),
        }
    }
}

/// Paints the shell into `list`. Presence markers are appended by the app.
pub fn paint_shell(state: &ShellState, list: &mut PaintList, ppq: u32) {
    let layout = state.layout;
    fill(list, layout.viewport, BG);
    paint_transport(state, list, ppq);
    paint_tracks(state, list);
    paint_timeline(state, list);
    paint_status(state, list, ppq);
    paint_focus(state, list);

    if state.dialog.is_some() {
        paint_shortcuts_dialog(state, list);
    }
}

fn paint_transport(state: &ShellState, list: &mut PaintList, ppq: u32) {
    let layout = state.layout;
    fill(list, layout.transport, PANEL);
    line(
        list,
        Point::new(0.0, layout.transport.max_y() - 0.5),
        Point::new(layout.transport.max_x(), layout.transport.max_y() - 0.5),
        1.0,
        BORDER,
    );
    for button in TransportButton::ALL {
        let rect = layout.transport_button(button);
        let active = button == TransportButton::Play && state.transport.playing;
        fill(list, rect, if active { ACCENT } else { PANEL_RAISED });
        text(
            list,
            rect.x + rect.w * 0.5,
            rect.y + rect.h * 0.5,
            button.label(),
            12.0,
            if active { Color::BLACK } else { TEXT },
            true,
        );
    }

    let position = state.transport.position_label(ppq);
    text(
        list,
        layout.transport.max_x() - 82.0,
        layout.transport.y + layout.transport.h * 0.5,
        &position,
        14.0,
        TEXT,
        false,
    );
    text(
        list,
        layout.transport.max_x() - 170.0,
        layout.transport.y + layout.transport.h * 0.5,
        &format!("{:.0} BPM", state.transport.bpm),
        11.0,
        DIM,
        false,
    );
}

fn paint_tracks(state: &ShellState, list: &mut PaintList) {
    let layout = state.layout;
    fill(list, layout.track_headers, PANEL);
    line(
        list,
        Point::new(layout.track_headers.max_x() - 0.5, layout.track_headers.y),
        Point::new(
            layout.track_headers.max_x() - 0.5,
            layout.track_headers.max_y(),
        ),
        1.0,
        BORDER,
    );
    for (index, track) in state.tracks.iter().enumerate() {
        let Some(row) = layout.track_row(index) else {
            break;
        };
        let selected = state.selected_track == Some(index);
        fill(list, row, if selected { PANEL_RAISED } else { PANEL_ALT });
        fill(
            list,
            Rect::new(row.x + 8.0, row.y + 12.0, 4.0, row.h - 24.0),
            track.color,
        );
        text(
            list,
            row.x + 20.0,
            row.y + row.h * 0.42,
            &track.name,
            13.0,
            if track.mute { DIM } else { TEXT },
            false,
        );
        text(
            list,
            row.x + 20.0,
            row.y + row.h * 0.72,
            if track.mute {
                "muted"
            } else if track.solo {
                "solo"
            } else {
                "MIDI"
            },
            10.0,
            if track.mute { WARN } else { DIM },
            false,
        );
        let badge = Rect::new(row.max_x() - 34.0, row.y + 8.0, 18.0, 16.0);
        fill(list, badge, if track.mute { ACCENT } else { PANEL });
        text(
            list,
            badge.x + badge.w * 0.5,
            badge.y + badge.h * 0.5,
            "M",
            10.0,
            if track.mute { Color::BLACK } else { DIM },
            true,
        );
        line(
            list,
            Point::new(row.x, row.max_y() - 0.5),
            Point::new(row.max_x(), row.max_y() - 0.5),
            1.0,
            BORDER,
        );
    }
}

fn paint_timeline(state: &ShellState, list: &mut PaintList) {
    let layout = state.layout;
    fill(list, layout.timeline, BG);
    let px = state.transport.scale.px_per_tick.max(0.000_1);
    let beat = 960.0 * px;
    let bar = beat * 4.0;
    if bar <= 0.0 {
        return;
    }
    let mut tick = state.transport.scale.origin_tick as f32;
    let mut x = layout.timeline.x;
    let mut index = 0usize;
    while x <= layout.timeline.max_x() {
        let is_bar = index % 4 == 0;
        fill(
            list,
            Rect::new(x, layout.timeline.y, 1.0, layout.timeline.h),
            if is_bar {
                BORDER
            } else {
                Color::rgb(0x1d, 0x1d, 0x1d)
            },
        );
        if is_bar {
            text(
                list,
                x + 4.0,
                layout.timeline.y + 10.0,
                &format!("{}", index / 4 + 1),
                10.0,
                DIM,
                false,
            );
        }
        tick += beat;
        x = layout.timeline.x + (tick - state.transport.scale.origin_tick as f32) * px;
        index += 1;
        if index > 512 {
            break;
        }
    }

    for (track_index, track) in state.tracks.iter().enumerate() {
        let Some(row) = layout.track_row(track_index) else {
            break;
        };
        for clip in &track.clips {
            let start = state.transport.scale.x(&layout, clip.start);
            let end = state
                .transport
                .scale
                .x(&layout, clip.start.saturating_add(clip.length));
            let rect = Rect::new(start, row.y + 12.0, (end - start).max(2.0), row.h - 24.0)
                .intersection(layout.timeline);
            if rect.is_empty() {
                continue;
            }
            fill(list, rect, clip.color);
            line(
                list,
                Point::new(rect.x, rect.y),
                Point::new(rect.max_x(), rect.y),
                1.0,
                BORDER,
            );
            text(
                list,
                rect.x + 8.0,
                rect.y + rect.h * 0.5,
                &track.name,
                11.0,
                Color::BLACK,
                false,
            );
        }
    }

    let playhead = state
        .transport
        .scale
        .x(&layout, state.transport.position_ticks);
    if playhead >= layout.timeline.x && playhead < layout.timeline.max_x() {
        line(
            list,
            Point::new(playhead, layout.timeline.y),
            Point::new(playhead, layout.timeline.max_y()),
            2.0,
            ACCENT,
        );
        fill(
            list,
            Rect::new(playhead - 4.0, layout.timeline.y, 8.0, 5.0),
            ACCENT,
        );
    }
}

fn paint_status(state: &ShellState, list: &mut PaintList, ppq: u32) {
    let layout = state.layout;
    fill(list, layout.status, PANEL);
    line(
        list,
        Point::new(0.0, layout.status.y + 0.5),
        Point::new(layout.status.max_x(), layout.status.y + 0.5),
        1.0,
        BORDER,
    );
    text(
        list,
        layout.status.x + 12.0,
        layout.status.y + layout.status.h * 0.5,
        &format!(
            "{}  ·  {}",
            state.transport.position_label(ppq),
            state.status
        ),
        11.0,
        TEXT,
        false,
    );
    text(
        list,
        layout.status.max_x() - 300.0,
        layout.status.y + layout.status.h * 0.5,
        "Space 播放 · Ctrl/Cmd+S 保存 · ? 帮助",
        10.0,
        DIM,
        false,
    );
}

fn paint_focus(state: &ShellState, list: &mut PaintList) {
    if state.dialog.is_some() {
        return;
    }
    let Some(rect) = state.layout.focus_rect(state.focus) else {
        return;
    };
    outline(list, rect.inset(1.0), 2.0, ACCENT);
}

fn paint_shortcuts_dialog(state: &ShellState, list: &mut PaintList) {
    let layout = state.layout;
    let dialog = layout.dialog();
    fill(list, layout.viewport, Color::rgba(0, 0, 0, 185));
    fill(list, dialog, PANEL);
    outline(list, dialog, 1.0, BORDER);
    text(
        list,
        dialog.x + 20.0,
        dialog.y + 24.0,
        "键盘快捷键",
        16.0,
        TEXT,
        false,
    );
    let mut y = dialog.y + 58.0;
    for (key, description) in SHORTCUTS {
        text(list, dialog.x + 20.0, y, key, 11.0, ACCENT, false);
        text(list, dialog.x + 140.0, y, description, 11.0, TEXT, false);
        y += 24.0;
    }
    let close = layout.dialog_close();
    fill(list, close, PANEL_RAISED);
    outline(list, close, 1.0, BORDER);
    text(
        list,
        close.x + close.w * 0.5,
        close.y + close.h * 0.5,
        "关闭",
        11.0,
        TEXT,
        true,
    );
    text(
        list,
        dialog.x + 20.0,
        dialog.max_y() - 24.0,
        "Esc 关闭 · Tab 焦点保持在模态框内",
        10.0,
        DIM,
        false,
    );
}

fn fill(list: &mut PaintList, rect: Rect, color: Color) {
    if !rect.is_empty() {
        list.push(PaintCmd::rect(rect, color));
    }
}

fn line(list: &mut PaintList, from: Point, to: Point, width: f32, color: Color) {
    list.push(PaintCmd::line(from, to, width, color));
}

fn outline(list: &mut PaintList, rect: Rect, width: f32, color: Color) {
    if rect.is_empty() {
        return;
    }
    line(
        list,
        Point::new(rect.x, rect.y),
        Point::new(rect.max_x(), rect.y),
        width,
        color,
    );
    line(
        list,
        Point::new(rect.max_x(), rect.y),
        Point::new(rect.max_x(), rect.max_y()),
        width,
        color,
    );
    line(
        list,
        Point::new(rect.max_x(), rect.max_y()),
        Point::new(rect.x, rect.max_y()),
        width,
        color,
    );
    line(
        list,
        Point::new(rect.x, rect.max_y()),
        Point::new(rect.x, rect.y),
        width,
        color,
    );
}

fn text(list: &mut PaintList, x: f32, y: f32, text: &str, size: f32, color: Color, centered: bool) {
    let x = if centered {
        x - text.chars().count() as f32 * size * 0.5
    } else {
        x
    };
    list.push(PaintCmd::text(
        Point::new(x, y),
        text.to_string(),
        size,
        color,
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    const OK: Color = Color::rgb(0x81, 0xb2, 0x9a);

    fn shell() -> ShellState {
        ShellState::new(ShellLayout::new(1280.0, 800.0))
    }

    #[test]
    fn layout_has_transport_tracks_and_status() {
        let layout = ShellLayout::new(1280.0, 800.0);
        assert_eq!(layout.transport.h, TRANSPORT_HEIGHT);
        assert_eq!(layout.status.h, STATUS_HEIGHT);
        assert_eq!(layout.timeline.x, layout.track_headers.max_x());
        assert_eq!(layout.timeline.max_y(), layout.status.y);
        assert!(layout.track_row(0).is_some());
        assert!(layout.track_row(usize::MAX).is_none());
    }

    #[test]
    fn timeline_scale_round_trips_and_clamps() {
        let layout = ShellLayout::new(1280.0, 800.0);
        let scale = TimelineScale::new(0, 0.25);
        let x = scale.x(&layout, 960);
        assert_eq!(x, layout.timeline.x + 240.0);
        assert_eq!(scale.tick(&layout, x), 960);
        assert_eq!(scale.tick(&layout, layout.timeline.x - 100.0), 0);
    }

    #[test]
    fn transport_toggles_and_advances_only_when_playing() {
        let mut transport = TransportState::default();
        transport.advance(1.0, 960);
        assert_eq!(transport.position_ticks, 0);
        transport.toggle_play();
        transport.advance(0.5, 960);
        assert_eq!(transport.position_ticks, 960);
        transport.seek_by(-960);
        assert_eq!(transport.position_ticks, 0);
        transport.seek_by(-1);
        assert_eq!(transport.position_ticks, 0);
    }

    #[test]
    fn keyboard_shortcuts_are_scoped_by_dialog() {
        let mut shell = shell();
        assert_eq!(shell.handle_key(" ", KeyModifiers::NONE), ShellEffect::None);
        assert!(shell.transport.playing);

        shell.handle_key("?", KeyModifiers::NONE);
        assert_eq!(shell.dialog, Some(DialogKind::Shortcuts));
        assert_eq!(shell.handle_key(" ", KeyModifiers::NONE), ShellEffect::None);
        assert!(shell.transport.playing);
        assert_eq!(
            shell.handle_key("Escape", KeyModifiers::NONE),
            ShellEffect::None
        );
        assert_eq!(shell.dialog, None);
    }

    #[test]
    fn command_shortcuts_emit_io_effects() {
        let mut shell = shell();
        let command = KeyModifiers {
            ctrl: true,
            ..KeyModifiers::NONE
        };
        assert_eq!(shell.handle_key("s", command), ShellEffect::Save);
        assert_eq!(shell.handle_key("o", command), ShellEffect::Open);
    }

    #[test]
    fn focus_ring_wraps_through_controls_tracks_and_timeline() {
        let mut shell = shell();
        shell.set_tracks(vec![TrackRow::new("Drums", ACCENT)]);
        assert_eq!(shell.focus, FocusTarget::Play);
        shell.focus_next();
        assert_eq!(shell.focus, FocusTarget::Stop);
        shell.focus_prev();
        assert_eq!(shell.focus, FocusTarget::Play);
        shell.focus_prev();
        assert_eq!(shell.focus, FocusTarget::Timeline);
        shell.focus_next();
        assert_eq!(shell.focus, FocusTarget::Play);
    }

    #[test]
    fn pointer_hits_transport_track_and_timeline() {
        let mut shell = shell();
        shell.set_tracks(vec![TrackRow::new("Drums", ACCENT)]);
        let play = shell
            .layout
            .transport_button(TransportButton::Play)
            .center();
        assert_eq!(
            shell.hit(play),
            Some(ShellHit::Transport(TransportButton::Play))
        );
        assert_eq!(shell.pointer_down(play), ShellEffect::None);
        assert!(shell.transport.playing);

        let track = shell.layout.track_row(0).unwrap().center();
        assert_eq!(shell.hit(track), Some(ShellHit::Track(0)));
        shell.pointer_down(track);
        assert_eq!(shell.selected_track, Some(0));

        let timeline = shell.layout.timeline.center();
        assert_eq!(shell.hit(timeline), Some(ShellHit::Timeline));
        shell.pointer_down(timeline);
        assert_eq!(shell.focus, FocusTarget::Timeline);
    }

    #[test]
    fn shortcuts_dialog_traps_focus_and_closes() {
        let mut shell = shell();
        shell.dispatch(ShellAction::ShowShortcuts);
        let before = shell.focus;
        shell.handle_key("Tab", KeyModifiers::NONE);
        assert_eq!(shell.focus, before);
        let close = shell.layout.dialog_close().center();
        assert_eq!(shell.hit(close), Some(ShellHit::DialogClose));
        shell.pointer_down(close);
        assert_eq!(shell.dialog, None);
    }

    #[test]
    fn paint_shell_has_structure_and_dialog() {
        let mut shell = shell();
        shell.set_tracks(vec![TrackRow {
            name: "Drums".into(),
            color: ACCENT,
            mute: false,
            solo: false,
            clips: vec![ClipRow::new(0, 3_840, OK)],
        }]);
        let mut list = PaintList::new();
        paint_shell(&shell, &mut list, 960);
        assert!(list.len() > 20);
        assert!(list.iter().any(|cmd| matches!(
            cmd,
            PaintCmd::Text { text, .. } if text == "播放"
        )));
        assert!(list.iter().any(|cmd| matches!(
            cmd,
            PaintCmd::Text { text, .. } if text == "Drums"
        )));

        shell.dispatch(ShellAction::ShowShortcuts);
        let mut dialog = PaintList::new();
        paint_shell(&shell, &mut dialog, 960);
        assert!(dialog.iter().any(|cmd| matches!(
            cmd,
            PaintCmd::Text { text, .. } if text == "键盘快捷键"
        )));
    }
}
