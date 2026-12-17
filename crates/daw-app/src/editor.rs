// SPDX-License-Identifier: AGPL-3.0-or-later

//! New editor shell layout: a left property inspector and a right workspace
//! split into track lanes (top) and a collapsible piano roll (bottom).
//!
//! This module deliberately keeps the old `daw-ui::shell` state objects for
//! transport/track selection, but owns the new geometry and drawing. Keeping it
//! independent from the DOM makes the layout and property hit testing testable
//! on the host.

use daw_model::{Note, Project, TrackType};
use daw_pianoroll::Tool;
use daw_ui::{Color, PaintCmd, PaintList, Point, Rect, ShellLayout, ShellState, SHORTCUTS};

pub const SIDEBAR_WIDTH: f32 = 292.0;
pub const TRANSPORT_HEIGHT: f32 = 56.0;
pub const STATUS_HEIGHT: f32 = 26.0;
pub const TOP_HEADER_HEIGHT: f32 = 30.0;
pub const PIANO_HEADER_HEIGHT: f32 = 30.0;

const BG: Color = Color::rgb(0x0e, 0x0f, 0x11);
const PANEL: Color = Color::rgb(0x16, 0x18, 0x1c);
const PANEL_ALT: Color = Color::rgb(0x1b, 0x1e, 0x23);
const PANEL_RAISED: Color = Color::rgb(0x24, 0x28, 0x2f);
const BORDER: Color = Color::rgb(0x2c, 0x30, 0x38);
const TEXT: Color = Color::rgb(0xe8, 0xeb, 0xef);
const DIM: Color = Color::rgb(0x93, 0x9a, 0xa6);
const FAINT: Color = Color::rgb(0x67, 0x6e, 0x7a);
const ACCENT: Color = Color::rgb(0xe0, 0x7a, 0x5f);
const OK: Color = Color::rgb(0x81, 0xb2, 0x9a);
const WARN: Color = Color::rgb(0xf2, 0xcc, 0x8f);

const SECTION_H: f32 = 22.0;
const ROW_H: f32 = 25.0;
const BUTTON_W: f32 = 22.0;
const BUTTON_H: f32 = 18.0;

/// Regions owned by the editor. `shell_layout` is the bridge used by the
/// existing transport/time mapping and by `ShellState::pointer_down`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EditorLayout {
    pub viewport: Rect,
    pub transport: Rect,
    pub sidebar: Rect,
    pub top: Rect,
    pub top_header: Rect,
    pub track_headers: Rect,
    pub timeline: Rect,
    pub piano_header: Rect,
    pub piano_body: Rect,
    pub status: Rect,
}

impl EditorLayout {
    #[must_use]
    pub fn new(width: f32, height: f32, piano_collapsed: bool) -> Self {
        let width = width.max(360.0);
        let height = height.max(260.0);
        let transport = Rect::new(0.0, 0.0, width, TRANSPORT_HEIGHT);
        let status = Rect::new(0.0, height - STATUS_HEIGHT, width, STATUS_HEIGHT);
        let body_y = transport.max_y();
        let body_h = (status.y - body_y).max(120.0);

        let sidebar_w = if width < 720.0 {
            (width * 0.38).clamp(168.0, 250.0)
        } else {
            (width * 0.24).clamp(240.0, SIDEBAR_WIDTH)
        };
        let right_x = sidebar_w;
        let right_w = (width - right_x).max(1.0);
        let sidebar = Rect::new(0.0, body_y, sidebar_w, body_h);

        let top_h = if piano_collapsed {
            (body_h - PIANO_HEADER_HEIGHT).max(1.0)
        } else {
            let available = (body_h - PIANO_HEADER_HEIGHT - 150.0).max(1.0);
            (body_h * 0.43).clamp(120.0, available.max(120.0))
        };
        let top = Rect::new(right_x, body_y, right_w, top_h);
        let piano_header = Rect::new(right_x, top.max_y(), right_w, PIANO_HEADER_HEIGHT);
        let top_header = Rect::new(right_x, top.y, right_w, TOP_HEADER_HEIGHT);
        let lane_y = top_header.max_y();
        let lane_h = (top.max_y() - lane_y).max(1.0);
        let header_w = (right_w * 0.30).clamp(96.0, 196.0);
        let track_headers = Rect::new(right_x, lane_y, header_w, lane_h);
        let timeline = Rect::new(
            right_x + header_w,
            lane_y,
            (right_w - header_w).max(1.0),
            lane_h,
        );
        let piano_body = Rect::new(
            right_x,
            piano_header.max_y(),
            right_w,
            (status.y - piano_header.max_y()).max(0.0),
        );

        Self {
            viewport: Rect::new(0.0, 0.0, width, height),
            transport,
            sidebar,
            top,
            top_header,
            track_headers,
            timeline,
            piano_header,
            piano_body,
            status,
        }
    }

    #[must_use]
    pub fn shell_layout(self) -> ShellLayout {
        ShellLayout {
            viewport: self.viewport,
            transport: self.transport,
            track_headers: self.track_headers,
            timeline: self.timeline,
            status: self.status,
        }
    }

    #[must_use]
    pub fn collapse_rect(self) -> Rect {
        Rect::new(
            self.piano_header.x + 10.0,
            self.piano_header.y + 4.0,
            58.0,
            self.piano_header.h - 8.0,
        )
    }

    #[must_use]
    pub fn tool_rects(self) -> (Rect, Rect) {
        let y = self.piano_header.y + 4.0;
        let height = self.piano_header.h - 8.0;
        let edit = Rect::new(self.piano_header.max_x() - 142.0, y, 58.0, height);
        let draw = Rect::new(self.piano_header.max_x() - 204.0, y, 58.0, height);
        (draw, edit)
    }

    /// Lays out the inspector tabs and the rows of the active tab. Inactive
    /// rows are zero-sized so hit testing cannot leak across tabs.
    #[must_use]
    pub fn property_layout(
        self,
        active: InspectorTab,
        has_track: bool,
        has_note: bool,
    ) -> PropertyLayout {
        let x = self.sidebar.x + 12.0;
        let w = (self.sidebar.w - 24.0).max(60.0);
        let tab_y = self.sidebar.y + 30.0;
        let tab_w = ((w - 8.0) / 3.0).max(30.0);
        let tabs = [
            Rect::new(x, tab_y, tab_w, 22.0),
            Rect::new(x + tab_w + 4.0, tab_y, tab_w, 22.0),
            Rect::new(x + (tab_w + 4.0) * 2.0, tab_y, tab_w, 22.0),
        ];
        let mut y = tab_y + 30.0;
        let header = Rect::new(x, y, w, SECTION_H);
        y += SECTION_H + 3.0;
        let rows = [
            row(x, y, w),
            row(x, y + ROW_H, w),
            row(x, y + ROW_H * 2.0, w),
            row(x, y + ROW_H * 3.0, w),
        ];
        let empty = Rect::new(0.0, 0.0, 0.0, 0.0);
        let (mut bpm_minus, mut bpm_plus) = (empty, empty);
        let (mut gain_minus, mut gain_plus) = (empty, empty);
        let (mut pan_minus, mut pan_plus) = (empty, empty);
        let (mut pitch_minus, mut pitch_plus) = (empty, empty);
        let (mut velocity_minus, mut velocity_plus) = (empty, empty);
        let (mut mute, mut solo) = (empty, empty);
        match active {
            InspectorTab::Project => {
                (bpm_minus, bpm_plus) = stepper(rows[1]);
            }
            InspectorTab::Track if has_track => {
                (gain_minus, gain_plus) = stepper(rows[1]);
                (pan_minus, pan_plus) = stepper(rows[2]);
                mute = Rect::new(rows[3].max_x() - 78.0, rows[3].y + 3.0, 34.0, BUTTON_H);
                solo = Rect::new(rows[3].max_x() - 40.0, rows[3].y + 3.0, 34.0, BUTTON_H);
            }
            InspectorTab::Note if has_note => {
                (pitch_minus, pitch_plus) = stepper(rows[0]);
                (velocity_minus, velocity_plus) = stepper(rows[1]);
            }
            _ => {}
        }

        PropertyLayout {
            tabs,
            active,
            header,
            rows,
            bpm_minus,
            bpm_plus,
            gain_minus,
            gain_plus,
            pan_minus,
            pan_plus,
            pitch_minus,
            pitch_plus,
            velocity_minus,
            velocity_plus,
            mute,
            solo,
            has_track,
            has_note,
        }
    }
}

fn row(x: f32, y: f32, w: f32) -> Rect {
    Rect::new(x, y, w, ROW_H - 3.0)
}

fn stepper(rect: Rect) -> (Rect, Rect) {
    let plus = Rect::new(rect.max_x() - BUTTON_W, rect.y + 1.0, BUTTON_W, BUTTON_H);
    let minus = Rect::new(plus.x - BUTTON_W - 4.0, rect.y + 1.0, BUTTON_W, BUTTON_H);
    (minus, plus)
}

/// Left inspector tabs. The active tab follows the selection unless the user
/// explicitly clicks another tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InspectorTab {
    Project,
    Track,
    Note,
}

impl InspectorTab {
    pub const ALL: [Self; 3] = [Self::Project, Self::Track, Self::Note];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Project => "工程",
            Self::Track => "轨道",
            Self::Note => "音符",
        }
    }
}

/// Sidebar rows used by both painting and hit testing. Only the active tab's
/// rows are laid out; inactive rows are empty rectangles.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PropertyLayout {
    pub tabs: [Rect; 3],
    pub active: InspectorTab,
    pub header: Rect,
    pub rows: [Rect; 4],
    pub bpm_minus: Rect,
    pub bpm_plus: Rect,
    pub gain_minus: Rect,
    pub gain_plus: Rect,
    pub pan_minus: Rect,
    pub pan_plus: Rect,
    pub pitch_minus: Rect,
    pub pitch_plus: Rect,
    pub velocity_minus: Rect,
    pub velocity_plus: Rect,
    pub mute: Rect,
    pub solo: Rect,
    pub has_track: bool,
    pub has_note: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorControl {
    Collapse,
    Tool(Tool),
}

#[must_use]
pub fn hit_control(layout: &EditorLayout, pos: Point) -> Option<EditorControl> {
    if layout.collapse_rect().contains(pos) {
        return Some(EditorControl::Collapse);
    }
    let (draw, edit) = layout.tool_rects();
    if draw.contains(pos) {
        return Some(EditorControl::Tool(Tool::Draw));
    }
    if edit.contains(pos) {
        return Some(EditorControl::Tool(Tool::Select));
    }
    None
}

#[must_use]
pub fn hit_tab(layout: &EditorLayout, pos: Point) -> Option<InspectorTab> {
    let properties = layout.property_layout(InspectorTab::Project, false, false);
    InspectorTab::ALL
        .into_iter()
        .zip(properties.tabs)
        .find_map(|(tab, rect)| rect.contains(pos).then_some(tab))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PropertyHit {
    BpmDown,
    BpmUp,
    GainDown,
    GainUp,
    PanLeft,
    PanRight,
    ToggleMute,
    ToggleSolo,
    PitchDown,
    PitchUp,
    VelocityDown,
    VelocityUp,
}

#[must_use]
pub fn hit_property(
    layout: &EditorLayout,
    active: InspectorTab,
    selected_track: Option<usize>,
    has_note: bool,
    pos: Point,
) -> Option<PropertyHit> {
    if !layout.sidebar.contains(pos) {
        return None;
    }
    let properties = layout.property_layout(active, selected_track.is_some(), has_note);
    match active {
        InspectorTab::Project => {
            if properties.bpm_minus.contains(pos) {
                return Some(PropertyHit::BpmDown);
            }
            if properties.bpm_plus.contains(pos) {
                return Some(PropertyHit::BpmUp);
            }
        }
        InspectorTab::Track if properties.has_track => {
            if properties.gain_minus.contains(pos) {
                return Some(PropertyHit::GainDown);
            }
            if properties.gain_plus.contains(pos) {
                return Some(PropertyHit::GainUp);
            }
            if properties.pan_minus.contains(pos) {
                return Some(PropertyHit::PanLeft);
            }
            if properties.pan_plus.contains(pos) {
                return Some(PropertyHit::PanRight);
            }
            if properties.mute.contains(pos) {
                return Some(PropertyHit::ToggleMute);
            }
            if properties.solo.contains(pos) {
                return Some(PropertyHit::ToggleSolo);
            }
        }
        InspectorTab::Note if properties.has_note => {
            if properties.pitch_minus.contains(pos) {
                return Some(PropertyHit::PitchDown);
            }
            if properties.pitch_plus.contains(pos) {
                return Some(PropertyHit::PitchUp);
            }
            if properties.velocity_minus.contains(pos) {
                return Some(PropertyHit::VelocityDown);
            }
            if properties.velocity_plus.contains(pos) {
                return Some(PropertyHit::VelocityUp);
            }
        }
        _ => {}
    }
    None
}

pub struct EditorView<'a> {
    pub shell: &'a ShellState,
    pub project: &'a Project,
    pub note: Option<&'a Note>,
    pub note_count: usize,
    pub selected_count: usize,
    pub piano_label: &'a str,
    pub has_piano: bool,
    pub piano_collapsed: bool,
    pub tool: Tool,
    pub inspector: InspectorTab,
    pub presence_label: &'a str,
    pub presence_color: Color,
}

/// Paints the complete new editor shell, except the piano-roll grid and the
/// mixer overlay, which the app draws into the returned regions.
pub fn paint(layout: &EditorLayout, view: &EditorView<'_>, list: &mut PaintList) {
    fill(list, layout.viewport, BG);
    paint_transport(layout, view, list);
    paint_sidebar(layout, view, list);
    paint_tracks(layout, view.shell, list, view.project);
    paint_piano_header(layout, view, list);
    paint_status(layout, view.shell, list);
    if view.shell.dialog.is_some() {
        paint_dialog(layout, view.shell, list);
    }
}

fn paint_transport(layout: &EditorLayout, view: &EditorView<'_>, list: &mut PaintList) {
    let shell = view.shell;
    fill(list, layout.transport, PANEL);
    line(
        list,
        Point::new(0.0, layout.transport.max_y() - 0.5),
        Point::new(layout.transport.max_x(), layout.transport.max_y() - 0.5),
        1.0,
        BORDER,
    );
    let shell_layout = layout.shell_layout();
    for button in daw_ui::TransportButton::ALL {
        let rect = shell_layout.transport_button(button);
        let active = button == daw_ui::TransportButton::Play && shell.transport.playing;
        fill(list, rect, if active { ACCENT } else { PANEL_RAISED });
        text_center(
            list,
            rect,
            button.label(),
            11.0,
            if active { Color::BLACK } else { TEXT },
        );
    }
    let info_x = 316.0;
    text(list, info_x, 22.0, "DAWOL", 13.0, TEXT);
    let status = if shell.status.chars().count() > 26 {
        format!("{}…", shell.status.chars().take(25).collect::<String>())
    } else {
        shell.status.clone()
    };
    text(list, info_x, 41.0, &format!("PROJECT · {status}"), 9.5, DIM);
    let position = shell.transport.position_label(960);
    text_right(
        list,
        layout.transport.max_x() - 14.0,
        27.0,
        &position,
        16.0,
        TEXT,
    );
    text_right(
        list,
        layout.transport.max_x() - 190.0,
        27.0,
        &format!("{:.1} BPM", shell.transport.bpm),
        11.0,
        DIM,
    );
    let presence_size = 9.5;
    let presence_width = approx_text_width(view.presence_label, presence_size);
    let presence_x = layout.transport.max_x() - 14.0 - presence_width;
    let presence_y = layout.transport.max_y() - 11.0;
    fill(
        list,
        Rect::new(presence_x - 12.0, presence_y - 3.0, 6.0, 6.0),
        view.presence_color,
    );
    text(
        list,
        presence_x,
        presence_y,
        view.presence_label,
        9.5,
        Color::rgb(0x83, 0x8a, 0x96),
    );
}

fn paint_sidebar(layout: &EditorLayout, view: &EditorView<'_>, list: &mut PaintList) {
    fill(list, layout.sidebar, PANEL);
    line(
        list,
        Point::new(layout.sidebar.max_x() - 0.5, layout.sidebar.y),
        Point::new(layout.sidebar.max_x() - 0.5, layout.sidebar.max_y()),
        1.0,
        BORDER,
    );
    text(
        list,
        layout.sidebar.x + 12.0,
        layout.sidebar.y + 20.0,
        "属性",
        13.0,
        TEXT,
    );

    let selected_track = view
        .shell
        .selected_track
        .and_then(|index| view.project.tracks.get(index));
    let properties = layout.property_layout(
        view.inspector,
        selected_track.is_some(),
        view.note.is_some(),
    );
    for (tab, rect) in InspectorTab::ALL.into_iter().zip(properties.tabs) {
        let active = tab == view.inspector;
        fill(list, rect, if active { ACCENT } else { PANEL_ALT });
        text_center(
            list,
            rect,
            tab.label(),
            10.0,
            if active { Color::BLACK } else { DIM },
        );
    }

    match view.inspector {
        InspectorTab::Project => {
            let bpm = view
                .project
                .tempo
                .segments
                .first()
                .map_or(120.0, |segment| segment.bpm);
            section(list, properties.header, "工程属性");
            property_value(list, properties.rows[0], "名称", &view.project.name);
            property_value(list, properties.rows[1], "BPM", &format!("{bpm:.1}"));
            property_button(list, properties.bpm_minus, "-", false);
            property_button(list, properties.bpm_plus, "+", false);
            property_value(
                list,
                properties.rows[2],
                "版本",
                &format!("rev {} · {}", view.project.rev, view.project.vv),
            );
            property_value(
                list,
                properties.rows[3],
                "资源",
                &format!(
                    "{} 个 · {} 轨",
                    view.project.assets.len(),
                    view.project.tracks.len()
                ),
            );
        }
        InspectorTab::Track => {
            section(list, properties.header, "轨道属性");
            if let Some(track) = selected_track {
                property_value(list, properties.rows[0], "名称", &track.name);
                property_value(
                    list,
                    properties.rows[1],
                    "音量",
                    &format!("{:+.1} dB", track.gain_db),
                );
                property_button(list, properties.gain_minus, "-", false);
                property_button(list, properties.gain_plus, "+", false);
                property_value(
                    list,
                    properties.rows[2],
                    "声像",
                    &if track.pan.abs() < 0.01 {
                        "C".to_string()
                    } else if track.pan < 0.0 {
                        format!("L{:.0}", -track.pan * 100.0)
                    } else {
                        format!("R{:.0}", track.pan * 100.0)
                    },
                );
                property_button(list, properties.pan_minus, "L", false);
                property_button(list, properties.pan_plus, "R", false);
                property_value(
                    list,
                    properties.rows[3],
                    "开关",
                    &format!(
                        "{} · {} 片段",
                        track_type_label(track.track_type),
                        track.clips.len()
                    ),
                );
                property_button(list, properties.mute, "M", track.mute);
                property_button(list, properties.solo, "S", track.solo);
            } else {
                hint(list, properties.rows[0], "先在右侧轨道列表中选择一条轨道");
            }
        }
        InspectorTab::Note => {
            section(list, properties.header, "音符属性");
            if let Some(note) = view.note {
                property_value(
                    list,
                    properties.rows[0],
                    "音高",
                    &format!("{} ({})", pitch_name(note.pitch), note.pitch),
                );
                property_button(list, properties.pitch_minus, "-", false);
                property_button(list, properties.pitch_plus, "+", false);
                property_value(
                    list,
                    properties.rows[1],
                    "力度",
                    &format!("{}", note.velocity),
                );
                property_button(list, properties.velocity_minus, "-", false);
                property_button(list, properties.velocity_plus, "+", false);
                property_value(
                    list,
                    properties.rows[2],
                    "位置",
                    &format!("tick {}", note.tick),
                );
                property_value(
                    list,
                    properties.rows[3],
                    "长度",
                    &format!("{} tick", note.dur),
                );
                text(
                    list,
                    properties.rows[3].x,
                    properties.rows[3].max_y() + 22.0,
                    &format!("{} 选中 · {} 音符", view.selected_count, view.note_count),
                    9.5,
                    DIM,
                );
            } else {
                hint(list, properties.rows[0], "在钢琴卷帘中选择音符");
            }
        }
    }

    let footer_y = layout.sidebar.max_y() - 14.0;
    text(
        list,
        layout.sidebar.x + 12.0,
        footer_y,
        "Alt+1 编辑 · Alt+2 创建 · P 折叠卷帘",
        9.0,
        FAINT,
    );
}

fn paint_tracks(
    layout: &EditorLayout,
    shell: &ShellState,
    list: &mut PaintList,
    project: &Project,
) {
    fill(list, layout.top, BG);
    fill(list, layout.top_header, PANEL_ALT);
    line(
        list,
        Point::new(layout.top_header.x, layout.top_header.max_y() - 0.5),
        Point::new(layout.top_header.max_x(), layout.top_header.max_y() - 0.5),
        1.0,
        BORDER,
    );
    text(
        list,
        layout.top.x + 12.0,
        layout.top_header.y + TOP_HEADER_HEIGHT * 0.55,
        &format!("轨道 · {} 条", shell.tracks.len()),
        12.0,
        TEXT,
    );
    text_right(
        list,
        layout.top.max_x() - 12.0,
        layout.top_header.y + TOP_HEADER_HEIGHT * 0.55,
        "单击选择 · 双击卷帘编辑",
        9.5,
        DIM,
    );

    let scale = shell.transport.scale;
    let px = scale.px_per_tick.max(0.000_1);
    fill(list, layout.timeline, BG);
    let beat = 960.0 * px;
    let bar = beat * 4.0;
    if bar > 0.0 {
        let mut tick = scale.origin_tick as f32;
        let mut x = layout.timeline.x;
        let mut index = 0usize;
        while x <= layout.timeline.max_x() && index <= 512 {
            let is_bar = index % 4 == 0;
            if x >= layout.timeline.x {
                line(
                    list,
                    Point::new(x, layout.timeline.y),
                    Point::new(x, layout.timeline.max_y()),
                    if is_bar { 1.0 } else { 0.5 },
                    if is_bar {
                        BORDER
                    } else {
                        Color::rgb(0x1c, 0x1f, 0x25)
                    },
                );
                if is_bar {
                    text(
                        list,
                        x + 4.0,
                        layout.top_header.y + TOP_HEADER_HEIGHT * 0.55,
                        &format!("{}", index / 4 + 1),
                        9.5,
                        FAINT,
                    );
                }
            }
            tick += beat;
            x = layout.timeline.x + (tick - scale.origin_tick as f32) * px;
            index += 1;
        }
    }

    if shell.tracks.is_empty() {
        text(
            list,
            layout.timeline.x + 18.0,
            layout.timeline.y + 24.0,
            "还没有轨道。Demo 工程应至少包含一条 MIDI 轨。",
            11.0,
            DIM,
        );
        return;
    }

    for (index, track) in shell.tracks.iter().enumerate() {
        let Some(row) = layout.shell_layout().track_row(index) else {
            break;
        };
        let selected = shell.selected_track == Some(index);
        fill(list, row, if selected { PANEL_RAISED } else { PANEL });
        if selected {
            fill(list, Rect::new(row.x, row.y, 3.0, row.h), ACCENT);
        }
        fill(
            list,
            Rect::new(row.x + 10.0, row.y + 11.0, 4.0, row.h - 22.0),
            track.color,
        );
        text(
            list,
            row.x + 22.0,
            row.y + row.h * 0.40,
            &track.name,
            12.5,
            if track.mute { DIM } else { TEXT },
        );
        text(
            list,
            row.x + 22.0,
            row.y + row.h * 0.68,
            &format!(
                "{} · {} 片段",
                track_type_label(
                    project
                        .tracks
                        .get(index)
                        .map_or(TrackType::Midi, |track| track.track_type)
                ),
                track.clips.len()
            ),
            9.5,
            DIM,
        );
        badge(
            list,
            Rect::new(row.max_x() - 64.0, row.y + 8.0, 22.0, 16.0),
            "M",
            track.mute,
            ACCENT,
        );
        badge(
            list,
            Rect::new(row.max_x() - 36.0, row.y + 8.0, 22.0, 16.0),
            "S",
            track.solo,
            OK,
        );
        for clip in &track.clips {
            let start = scale.x(&layout.shell_layout(), clip.start);
            let end = scale.x(
                &layout.shell_layout(),
                clip.start.saturating_add(clip.length),
            );
            let rect = Rect::new(start, row.y + 9.0, (end - start).max(3.0), row.h - 18.0);
            let visible = rect.intersection(layout.timeline);
            if visible.is_empty() {
                continue;
            }
            fill(list, visible, clip.color);
            if selected {
                line(
                    list,
                    Point::new(visible.x, visible.y),
                    Point::new(visible.max_x(), visible.y),
                    1.5,
                    Color::WHITE,
                );
            }
            text(
                list,
                visible.x + 6.0,
                visible.y + visible.h * 0.55,
                &track.name,
                9.5,
                Color::BLACK,
            );
        }
        line(
            list,
            Point::new(row.x, row.max_y() - 0.5),
            Point::new(row.max_x(), row.max_y() - 0.5),
            0.5,
            BORDER,
        );
        line(
            list,
            Point::new(row.max_x() - 0.5, row.y),
            Point::new(row.max_x() - 0.5, row.max_y()),
            0.5,
            BORDER,
        );
    }

    let playhead = scale.x(&layout.shell_layout(), shell.transport.position_ticks);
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

fn paint_piano_header(layout: &EditorLayout, view: &EditorView<'_>, list: &mut PaintList) {
    fill(list, layout.piano_header, PANEL_ALT);
    line(
        list,
        Point::new(layout.piano_header.x, layout.piano_header.y + 0.5),
        Point::new(layout.piano_header.max_x(), layout.piano_header.y + 0.5),
        1.0,
        BORDER,
    );
    let collapse = layout.collapse_rect();
    fill(list, collapse, PANEL_RAISED);
    text_center(
        list,
        collapse,
        if view.piano_collapsed { ">" } else { "v" },
        10.0,
        TEXT,
    );
    text(
        list,
        layout.piano_header.x + 76.0,
        layout.piano_header.y + layout.piano_header.h * 0.55,
        "钢琴卷帘",
        12.0,
        TEXT,
    );
    text(
        list,
        layout.piano_header.x + 146.0,
        layout.piano_header.y + layout.piano_header.h * 0.55,
        view.piano_label,
        9.5,
        DIM,
    );
    let (draw, edit) = layout.tool_rects();
    for (rect, tool, label) in [(draw, Tool::Draw, "创建"), (edit, Tool::Select, "编辑")] {
        let active = view.tool == tool;
        fill(list, rect, if active { ACCENT } else { PANEL_RAISED });
        text_center(
            list,
            rect,
            label,
            9.5,
            if active { Color::BLACK } else { TEXT },
        );
    }

    if view.piano_collapsed || !view.has_piano {
        fill(list, layout.piano_body, BG);
        let hint_text = if !view.has_piano {
            "选择轨道和片段后显示钢琴卷帘"
        } else {
            "钢琴卷帘已收起"
        };
        text(
            list,
            layout.piano_body.x + 18.0,
            layout.piano_body.y + 28.0,
            hint_text,
            11.0,
            DIM,
        );
    }
}

fn paint_status(layout: &EditorLayout, shell: &ShellState, list: &mut PaintList) {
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
        layout.status.y + layout.status.h * 0.55,
        &format!(
            "{}  ·  {}",
            shell.transport.position_label(960),
            shell.status
        ),
        10.0,
        TEXT,
    );
    text_right(
        list,
        layout.status.max_x() - 12.0,
        layout.status.y + layout.status.h * 0.55,
        "Space 播放 · Ctrl/Cmd+S 保存 · ? 帮助",
        9.0,
        DIM,
    );
}

fn paint_dialog(layout: &EditorLayout, shell: &ShellState, list: &mut PaintList) {
    let dialog = shell.layout.dialog();
    fill(list, layout.viewport, Color::rgba(0, 0, 0, 180));
    fill(list, dialog, PANEL);
    outline(list, dialog, 1.0, BORDER);
    text(
        list,
        dialog.x + 18.0,
        dialog.y + 24.0,
        "键盘快捷键",
        15.0,
        TEXT,
    );
    let close = shell.layout.dialog_close();
    fill(list, close, PANEL_RAISED);
    text_center(list, close, "关闭", 10.0, TEXT);
    let mut y = dialog.y + 54.0;
    for (key, label) in SHORTCUTS.iter().take(14) {
        text(list, dialog.x + 18.0, y, key, 10.5, WARN);
        text(list, dialog.x + 132.0, y, label, 10.5, DIM);
        y += 24.0;
    }
}

fn section(list: &mut PaintList, rect: Rect, title: &str) {
    fill(list, rect, Color::rgb(0x20, 0x23, 0x29));
    fill(list, Rect::new(rect.x, rect.y, 3.0, rect.h), ACCENT);
    text(
        list,
        rect.x + 10.0,
        rect.y + rect.h * 0.55,
        title,
        10.0,
        TEXT,
    );
}

fn property_value(list: &mut PaintList, rect: Rect, label: &str, value: &str) {
    fill(list, rect, PANEL_ALT);
    text(list, rect.x + 7.0, rect.y + rect.h * 0.55, label, 9.5, DIM);
    text(
        list,
        rect.x + 62.0,
        rect.y + rect.h * 0.55,
        value,
        10.0,
        TEXT,
    );
}

fn property_button(list: &mut PaintList, rect: Rect, label: &str, active: bool) {
    fill(list, rect, if active { ACCENT } else { PANEL_RAISED });
    text_center(
        list,
        rect,
        label,
        9.0,
        if active { Color::BLACK } else { TEXT },
    );
}

fn hint(list: &mut PaintList, rect: Rect, text_value: &str) {
    fill(list, rect, PANEL_ALT);
    text(
        list,
        rect.x + 7.0,
        rect.y + rect.h * 0.55,
        text_value,
        9.5,
        FAINT,
    );
}

fn badge(list: &mut PaintList, rect: Rect, label: &str, active: bool, color: Color) {
    fill(list, rect, if active { color } else { PANEL_ALT });
    text_center(
        list,
        rect,
        label,
        8.5,
        if active { Color::BLACK } else { FAINT },
    );
}

fn track_type_label(track_type: TrackType) -> &'static str {
    match track_type {
        TrackType::Midi => "MIDI",
        TrackType::Audio => "音频",
        TrackType::Subproject => "子工程",
    }
}

fn pitch_name(pitch: u8) -> String {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    format!(
        "{}{}",
        NAMES[usize::from(pitch % 12)],
        i32::from(pitch) / 12 - 1
    )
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

fn text(list: &mut PaintList, x: f32, y: f32, text: &str, size: f32, color: Color) {
    list.push(PaintCmd::text(
        Point::new(x, y),
        text.to_string(),
        size,
        color,
    ));
}

fn approx_text_width(text_value: &str, size: f32) -> f32 {
    text_value
        .chars()
        .map(|ch| if ch.is_ascii() { size * 0.55 } else { size })
        .sum()
}

fn text_center(list: &mut PaintList, rect: Rect, text_value: &str, size: f32, color: Color) {
    let approx = approx_text_width(text_value, size);
    text(
        list,
        rect.x + (rect.w - approx) * 0.5,
        rect.y + rect.h * 0.55,
        text_value,
        size,
        color,
    );
}

fn text_right(list: &mut PaintList, x: f32, y: f32, text_value: &str, size: f32, color: Color) {
    let approx = approx_text_width(text_value, size);
    text(list, x - approx, y, text_value, size, color);
}

#[cfg(test)]
mod tests {
    use super::*;
    use daw_ui::TrackRow;

    #[test]
    fn layout_has_sidebar_and_split_workspace() {
        let layout = EditorLayout::new(1280.0, 720.0, false);
        assert!(layout.sidebar.x == 0.0);
        assert!(layout.sidebar.w >= 240.0);
        assert!(layout.top.x >= layout.sidebar.max_x());
        assert!(layout.top.y >= layout.transport.max_y());
        assert!(layout.piano_header.y >= layout.top.max_y());
        assert!(layout.piano_body.y >= layout.piano_header.max_y());
        assert!(layout.status.y > layout.piano_body.y);
        assert!(layout.piano_body.h > 100.0);
    }

    #[test]
    fn collapsed_piano_gives_height_back_to_tracks() {
        let open = EditorLayout::new(1280.0, 720.0, false);
        let collapsed = EditorLayout::new(1280.0, 720.0, true);
        assert!(collapsed.top.h > open.top.h);
        assert!(collapsed.piano_body.h < 1.0);
        assert!(collapsed.piano_header.h > 20.0);
    }

    #[test]
    fn sidebar_controls_hit_test() {
        let layout = EditorLayout::new(1280.0, 720.0, false);
        let project = layout.property_layout(InspectorTab::Project, true, true);
        assert_eq!(
            hit_property(
                &layout,
                InspectorTab::Project,
                Some(0),
                true,
                center(project.bpm_plus)
            ),
            Some(PropertyHit::BpmUp)
        );
        let track = layout.property_layout(InspectorTab::Track, true, true);
        assert_eq!(
            hit_property(
                &layout,
                InspectorTab::Track,
                Some(0),
                true,
                center(track.gain_minus)
            ),
            Some(PropertyHit::GainDown)
        );
        let note = layout.property_layout(InspectorTab::Note, true, true);
        assert_eq!(
            hit_property(
                &layout,
                InspectorTab::Note,
                Some(0),
                true,
                center(note.velocity_plus)
            ),
            Some(PropertyHit::VelocityUp)
        );
        assert_eq!(
            hit_property(
                &layout,
                InspectorTab::Track,
                Some(0),
                true,
                center(project.rows[0])
            ),
            None
        );
        assert_eq!(
            hit_tab(&layout, center(track.tabs[2])),
            Some(InspectorTab::Note)
        );
    }

    #[test]
    fn paints_new_shell_and_property_sections() {
        let layout = EditorLayout::new(1280.0, 720.0, false);
        let mut state = ShellState::new(layout.shell_layout());
        state.set_tracks(vec![TrackRow::new("Piano", Color::rgb(0xe0, 0x7a, 0x5f))]);
        state.selected_track = Some(0);
        let project = Project::demo();
        let view = EditorView {
            shell: &state,
            project: &project,
            note: project.tracks[0]
                .clips
                .first()
                .and_then(|clip| clip.notes.first()),
            note_count: project.tracks[0]
                .clips
                .first()
                .map_or(0, |clip| clip.notes.len()),
            selected_count: 1,
            piano_label: "Piano / clip",
            has_piano: true,
            piano_collapsed: false,
            tool: Tool::Draw,
            inspector: InspectorTab::Project,
            presence_label: "在线 · 0 人",
            presence_color: OK,
        };
        let mut list = PaintList::new();
        paint(&layout, &view, &mut list);
        for expected in ["属性", "工程", "轨道", "音符", "钢琴卷帘"] {
            assert!(list.iter().any(|cmd| matches!(
                cmd,
                PaintCmd::Text { text, .. } if text == expected
            )));
        }
    }

    fn center(rect: Rect) -> Point {
        Point::new(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5)
    }
}
