// SPDX-License-Identifier: AGPL-3.0-or-later

//! Canvas2D painting for the M3 piano-roll overlay.

use daw_model::PPQ;
use daw_pianoroll::PianoRoll;
use daw_ui::{Color, PaintCmd, PaintList, Point, Rect};

pub const KEY_WIDTH: f32 = 64.0;
pub const RULER_HEIGHT: f32 = 26.0;
pub const VELOCITY_HEIGHT: f32 = 82.0;

const BG: Color = Color::rgb(0x11, 0x11, 0x11);
const PANEL: Color = Color::rgb(0x17, 0x17, 0x17);
const PANEL_ALT: Color = Color::rgb(0x1b, 0x1b, 0x1b);
const PANEL_RAISED: Color = Color::rgb(0x24, 0x24, 0x24);
const BORDER: Color = Color::rgb(0x2a, 0x2a, 0x2a);
const TEXT: Color = Color::rgb(0xee, 0xee, 0xee);
const DIM: Color = Color::rgb(0x9a, 0x9a, 0x9a);
const ACCENT: Color = Color::rgb(0xe0, 0x7a, 0x5f);

/// Note body of the piano roll: excludes keyboard, ruler and velocity lane.
#[must_use]
pub fn note_clip(panel: Rect) -> [f32; 4] {
    [
        panel.x + KEY_WIDTH,
        panel.y + RULER_HEIGHT,
        panel.max_x(),
        (panel.max_y() - VELOCITY_HEIGHT).max(panel.y + RULER_HEIGHT),
    ]
}

/// Paints one piano-roll overlay.  `remote_selection` carries peer colors and
/// note ids; remote selections are outline-only and never enter hit testing.
pub fn paint_piano_roll(
    roll: &PianoRoll,
    panel: Rect,
    list: &mut PaintList,
    remote_selection: &[(Color, Vec<String>)],
) {
    let clip = note_clip(panel);
    fill(list, panel, BG);
    fill(
        list,
        Rect::new(panel.x, panel.y, panel.w, RULER_HEIGHT),
        PANEL_RAISED,
    );
    fill(
        list,
        Rect::new(
            panel.x,
            panel.max_y() - VELOCITY_HEIGHT,
            panel.w,
            VELOCITY_HEIGHT,
        ),
        PANEL,
    );
    fill(
        list,
        Rect::new(panel.x, panel.y, KEY_WIDTH, panel.h),
        PANEL_ALT,
    );
    line(
        list,
        Point::new(panel.x + KEY_WIDTH, panel.y),
        Point::new(panel.x + KEY_WIDTH, panel.max_y()),
        1.0,
        BORDER,
    );

    paint_keyboard(roll, panel, list);
    paint_grid(roll, panel, clip, list);

    let color = 0xE07A5FDD;
    let instances = roll.instances(clip, color);
    for instance in instances {
        let rect = Rect::new(
            instance.rect[0],
            instance.rect[1],
            instance.rect[2] - instance.rect[0],
            instance.rect[3] - instance.rect[1],
        );
        let base = Color::from_rgba8(instance.color);
        let fill_color = if instance.is_selected() {
            Color::rgba(base.r, base.g, base.b, 255)
        } else {
            Color::rgba(base.r, base.g, base.b, 210)
        };
        fill(list, rect, fill_color);
        if instance.is_selected() {
            outline(list, rect, 1.5, Color::WHITE);
        }
    }

    for note in roll.draft_notes() {
        if let Some(rect) = roll.note_rect(note, clip) {
            outline(
                list,
                Rect::new(rect[0], rect[1], rect[2] - rect[0], rect[3] - rect[1]),
                1.5,
                Color::rgb(0xf2, 0xcc, 0x8f),
            );
        }
    }

    for (peer_color, ids) in remote_selection {
        for id in ids {
            if let Some(note) = roll.note(id) {
                if let Some(rect) = roll.note_rect(note, clip) {
                    outline(
                        list,
                        Rect::new(rect[0], rect[1], rect[2] - rect[0], rect[3] - rect[1]),
                        2.0,
                        *peer_color,
                    );
                }
            }
        }
    }

    if let Some(rect) = roll.marquee_rect(clip) {
        let rect = Rect::new(rect[0], rect[1], rect[2], rect[3]);
        fill(list, rect, Color::rgba(0xe0, 0x7a, 0x5f, 36));
        outline(list, rect, 1.0, ACCENT);
    }

    paint_velocity(roll, panel, clip, list);
    paint_status_hint(roll, panel, list);
}

fn paint_keyboard(roll: &PianoRoll, panel: Rect, list: &mut PaintList) {
    let rows = ((panel.max_y() - VELOCITY_HEIGHT - (panel.y + RULER_HEIGHT))
        / roll.row_height as f32)
        .floor() as i32;
    for row in 0..rows.max(0) {
        let pitch = i32::from(roll.pitch_top) - row;
        if !(0..=127).contains(&pitch) {
            break;
        }
        let y = panel.y + RULER_HEIGHT + row as f32 * roll.row_height as f32;
        let pitch = pitch as u8;
        let black = matches!(pitch % 12, 1 | 3 | 6 | 8 | 10);
        fill(
            list,
            Rect::new(panel.x, y, KEY_WIDTH, roll.row_height as f32 - 1.0),
            if black {
                Color::rgb(0x22, 0x22, 0x22)
            } else {
                Color::rgb(0xd8, 0xd8, 0xd0)
            },
        );
        if pitch % 12 == 0 {
            text(
                list,
                panel.x + 8.0,
                y + roll.row_height as f32 * 0.5,
                &format!("C{}", i32::from(pitch) / 12 - 1),
                9.0,
                Color::BLACK,
            );
        }
    }
}

fn paint_grid(roll: &PianoRoll, panel: Rect, clip: [f32; 4], list: &mut PaintList) {
    let rows = ((clip[3] - clip[1]) / roll.row_height as f32).floor() as i32;
    for row in 0..rows.max(0) {
        let y = clip[1] + row as f32 * roll.row_height as f32;
        if row % 2 == 1 {
            fill(
                list,
                Rect::new(clip[0], y, clip[2] - clip[0], roll.row_height as f32),
                Color::rgba(255, 255, 255, 8),
            );
        }
        line(
            list,
            Point::new(clip[0], y),
            Point::new(clip[2], y),
            1.0,
            Color::rgb(0x22, 0x22, 0x22),
        );
    }

    let grid = roll.snap.grid.ticks(PPQ);
    let tick_lo = roll.tick_at_x(clip[0]);
    let tick_hi = roll.tick_at_x(clip[2]);
    let mut tick = (tick_lo / grid) * grid;
    while tick <= tick_hi {
        let x = roll.viewport.tick_to_x(tick) as f32;
        if x >= clip[0] && x <= clip[2] {
            let bar = tick % (u64::from(PPQ) * 4) == 0;
            line(
                list,
                Point::new(x, clip[1]),
                Point::new(x, clip[3]),
                if bar { 1.0 } else { 0.5 },
                if bar {
                    Color::rgb(0x3a, 0x3a, 0x3a)
                } else {
                    Color::rgb(0x24, 0x24, 0x24)
                },
            );
            if bar {
                text(
                    list,
                    x + 4.0,
                    panel.y + RULER_HEIGHT * 0.55,
                    &format!("{}", tick / (u64::from(PPQ) * 4) + 1),
                    10.0,
                    DIM,
                );
            }
        }
        tick = tick.saturating_add(grid);
    }
}

fn paint_velocity(roll: &PianoRoll, panel: Rect, clip: [f32; 4], list: &mut PaintList) {
    let top = panel.max_y() - VELOCITY_HEIGHT;
    line(
        list,
        Point::new(panel.x, top),
        Point::new(panel.max_x(), top),
        1.0,
        BORDER,
    );
    text(list, panel.x + 8.0, top + 12.0, "力度", 10.0, DIM);
    for index in roll.visible_indices(clip) {
        let note = &roll.notes()[index];
        let x = roll.viewport.tick_to_x(note.tick) as f32;
        if x < clip[0] || x > clip[2] {
            continue;
        }
        let h = (f32::from(note.velocity) / 127.0) * (VELOCITY_HEIGHT - 24.0);
        let selected = roll.selection.contains(&note.id);
        fill(
            list,
            Rect::new(x, top + VELOCITY_HEIGHT - h - 4.0, 3.0, h),
            if selected {
                ACCENT
            } else {
                Color::rgb(0x81, 0xb2, 0x9a)
            },
        );
    }
}

fn paint_status_hint(roll: &PianoRoll, panel: Rect, list: &mut PaintList) {
    let y = panel.y + RULER_HEIGHT * 0.55;
    text(
        list,
        panel.x + KEY_WIDTH + 8.0,
        y,
        &format!(
            "P 返回 · V 工具 {} · 双击编辑文本 · 滚轮上下 · Alt 复制 · G 吸附 {}",
            roll.tool.label(),
            roll.snap_label()
        ),
        10.0,
        DIM,
    );
    let selected = roll.selection.len();
    text(
        list,
        panel.max_x() - 150.0,
        y,
        &format!("{selected} 选中 · {} 音符", roll.notes().len()),
        10.0,
        TEXT,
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

fn text(list: &mut PaintList, x: f32, y: f32, text: &str, size: f32, color: Color) {
    list.push(PaintCmd::text(
        Point::new(x, y),
        text.to_string(),
        size,
        color,
    ));
}
