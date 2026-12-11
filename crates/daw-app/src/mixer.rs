// SPDX-License-Identifier: AGPL-3.0-or-later

//! Mixer strip state, hit testing and Canvas paint commands.
//!
//! The module is browser independent so the geometry and gain mapping can be
//! unit tested without a DOM. `App` maps `Project` tracks into these strips and
//! applies edits back to the project on interaction.

use daw_model::{Effect, Project, TrackType};
use daw_ui::{Color, PaintCmd, PaintList, Point, Rect};

pub const MIXER_HEIGHT: f32 = 190.0;
const HEADER_H: f32 = 26.0;
const STRIP_GAP: f32 = 4.0;
const STRIP_MIN_W: f32 = 68.0;
const STRIP_MAX_W: f32 = 96.0;
const MASTER_W: f32 = 104.0;
const MIN_GAIN_DB: f32 = -60.0;
const MAX_GAIN_DB: f32 = 6.0;

#[derive(Debug, Clone, PartialEq)]
pub struct EffectView {
    pub label: String,
    pub enabled: bool,
    pub latency_frames: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MixerChannel {
    /// Index into `Project.tracks`; subproject tracks are not shown.
    pub track_index: usize,
    pub name: String,
    pub gain_db: f32,
    pub pan: f32,
    pub mute: bool,
    pub solo: bool,
    pub effects: Vec<EffectView>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MixerState {
    pub channels: Vec<MixerChannel>,
    pub master_gain_db: f32,
    pub master_effects: Vec<EffectView>,
}

impl MixerState {
    #[must_use]
    pub fn from_project(project: &Project) -> Self {
        let channels = project
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, track)| track.track_type != TrackType::Subproject)
            .map(|(track_index, track)| MixerChannel {
                track_index,
                name: track.name.clone(),
                gain_db: track.gain_db,
                pan: track.pan,
                mute: track.mute,
                solo: track.solo,
                effects: track.effects.iter().map(effect_view).collect(),
            })
            .collect();
        Self {
            channels,
            master_gain_db: project.master.gain_db,
            master_effects: project.master.effects.iter().map(effect_view).collect(),
        }
    }
}

fn effect_view(effect: &Effect) -> EffectView {
    let label = match effect {
        Effect::Eq(_) => "EQ",
        Effect::Compressor(_) => "COMP",
        Effect::Limiter(_) => "LIMIT",
    };
    EffectView {
        label: label.to_string(),
        enabled: effect.enabled(),
        latency_frames: effect.latency_frames(48_000),
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StripLayout {
    pub body: Rect,
    pub fader: Rect,
    pub pan: Rect,
    pub mute: Rect,
    pub solo: Rect,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MixerLayout {
    pub panel: Rect,
    pub strips: Vec<StripLayout>,
    pub strip_effects: Vec<Vec<Rect>>,
    pub master: StripLayout,
    pub master_effects: Vec<Rect>,
    pub visible_channels: usize,
}

impl MixerLayout {
    #[must_use]
    pub fn new(panel: Rect, effect_counts: &[usize], master_effects: usize) -> Self {
        let inner = panel.inset(8.0);
        let master_body = Rect::new(
            inner.max_x() - MASTER_W,
            inner.y + HEADER_H,
            MASTER_W,
            (inner.h - HEADER_H).max(40.0),
        );
        let master = strip_layout(master_body);
        let available = (inner.w - MASTER_W - STRIP_GAP).max(1.0);
        let desired = (available / (STRIP_MAX_W + STRIP_GAP)).floor() as usize;
        let visible_channels = desired.max(1).min(effect_counts.len().max(1));
        let raw_width = if visible_channels == 0 {
            STRIP_MAX_W
        } else {
            (available - STRIP_GAP * (visible_channels.saturating_sub(1)) as f32)
                / visible_channels as f32
        };
        let strip_w = raw_width.clamp(STRIP_MIN_W, STRIP_MAX_W);
        let mut strips = Vec::with_capacity(visible_channels);
        let mut strip_effects = Vec::with_capacity(visible_channels);
        for (index, &count) in effect_counts.iter().enumerate().take(visible_channels) {
            let body = Rect::new(
                inner.x + index as f32 * (strip_w + STRIP_GAP),
                inner.y + HEADER_H,
                strip_w,
                (inner.h - HEADER_H).max(40.0),
            );
            let layout = strip_layout(body);
            strip_effects.push(effect_rects(layout.body, count));
            strips.push(layout);
        }
        let visible_channels = strip_effects.len();
        Self {
            panel,
            strips,
            strip_effects,
            master,
            master_effects: effect_rects(master.body, master_effects),
            visible_channels,
        }
    }

    #[must_use]
    pub fn hit_test(&self, point: Point) -> Option<MixerHit> {
        for (channel, strip) in self.strips.iter().enumerate() {
            for (index, rect) in self
                .strip_effects
                .get(channel)
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .enumerate()
            {
                if rect.contains(point) {
                    return Some(MixerHit::Effect {
                        channel: Some(channel),
                        index,
                    });
                }
            }
            if strip.mute.contains(point) {
                return Some(MixerHit::Mute(channel));
            }
            if strip.solo.contains(point) {
                return Some(MixerHit::Solo(channel));
            }
            if strip.fader.contains(point) {
                return Some(MixerHit::Fader(channel));
            }
            if strip.pan.contains(point) {
                return Some(MixerHit::Pan(channel));
            }
        }
        for (index, rect) in self.master_effects.iter().enumerate() {
            if rect.contains(point) {
                return Some(MixerHit::Effect {
                    channel: None,
                    index,
                });
            }
        }
        if self.master.fader.contains(point) {
            return Some(MixerHit::MasterFader);
        }
        None
    }
}

fn strip_layout(body: Rect) -> StripLayout {
    let half = (body.w - 20.0).max(20.0) * 0.5;
    StripLayout {
        body,
        fader: Rect::new(
            body.x + 10.0,
            body.y + 30.0,
            12.0,
            (body.h - 82.0).max(24.0),
        ),
        pan: Rect::new(
            body.x + 28.0,
            body.y + 30.0,
            (body.w - 38.0).max(16.0),
            10.0,
        ),
        mute: Rect::new(body.x + 8.0, body.max_y() - 42.0, half, 16.0),
        solo: Rect::new(body.x + 12.0 + half, body.max_y() - 42.0, half, 16.0),
    }
}

fn effect_rects(body: Rect, count: usize) -> Vec<Rect> {
    let top = body.y + 48.0;
    let bottom = body.max_y() - 50.0;
    let available = (bottom - top).max(0.0);
    let rows = ((available / 19.0).floor() as usize).min(count);
    (0..rows)
        .map(|index| {
            Rect::new(
                body.x + 28.0,
                top + index as f32 * 19.0,
                (body.w - 36.0).max(20.0),
                15.0,
            )
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MixerHit {
    Fader(usize),
    MasterFader,
    Pan(usize),
    Mute(usize),
    Solo(usize),
    Effect {
        channel: Option<usize>,
        index: usize,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MixerDrag {
    Fader(usize),
    MasterFader,
    Pan(usize),
}

#[must_use]
pub fn gain_to_y(gain_db: f32, rect: Rect) -> f32 {
    let gain = gain_db.clamp(MIN_GAIN_DB, MAX_GAIN_DB);
    rect.y + (MAX_GAIN_DB - gain) / (MAX_GAIN_DB - MIN_GAIN_DB) * rect.h
}

#[must_use]
pub fn y_to_gain(y: f32, rect: Rect) -> f32 {
    if rect.h <= 0.0 {
        return 0.0;
    }
    let t = ((y - rect.y) / rect.h).clamp(0.0, 1.0);
    (MAX_GAIN_DB - t * (MAX_GAIN_DB - MIN_GAIN_DB)).clamp(MIN_GAIN_DB, MAX_GAIN_DB)
}

#[must_use]
pub fn x_to_pan(x: f32, rect: Rect) -> f32 {
    if rect.w <= 0.0 {
        return 0.0;
    }
    (((x - rect.x) / rect.w) * 2.0 - 1.0).clamp(-1.0, 1.0)
}

#[must_use]
pub fn pan_to_x(pan: f32, rect: Rect) -> f32 {
    rect.x + (pan.clamp(-1.0, 1.0) + 1.0) * 0.5 * rect.w
}

/// Paints the mixer overlay. The caller decides when the panel is visible.
pub fn paint_mixer(state: &MixerState, panel: Rect, list: &mut PaintList) {
    let counts: Vec<usize> = state.channels.iter().map(|c| c.effects.len()).collect();
    let layout = MixerLayout::new(panel, &counts, state.master_effects.len());
    list.push(PaintCmd::rect(panel, Color::rgb(22, 23, 27)));
    list.push(PaintCmd::line(
        Point::new(panel.x, panel.y + HEADER_H),
        Point::new(panel.max_x(), panel.y + HEADER_H),
        1.0,
        Color::rgb(52, 54, 62),
    ));
    list.push(PaintCmd::text(
        Point::new(panel.x + 10.0, panel.y + HEADER_H * 0.5),
        "MIXER · M 关闭",
        11.0,
        Color::rgb(180, 184, 196),
    ));
    if state.channels.is_empty() {
        list.push(PaintCmd::text(
            Point::new(panel.x + 12.0, panel.y + 54.0),
            "无 MIDI/音频轨道",
            11.0,
            Color::rgb(120, 124, 134),
        ));
    }
    for (channel, strip) in layout.strips.iter().enumerate() {
        let Some(state) = state.channels.get(channel) else {
            break;
        };
        paint_strip(
            strip,
            layout
                .strip_effects
                .get(channel)
                .map(Vec::as_slice)
                .unwrap_or_default(),
            &state.name,
            state.gain_db,
            Some(state.pan),
            state.mute,
            state.solo,
            &state.effects,
            false,
            list,
        );
    }
    paint_strip(
        &layout.master,
        &layout.master_effects,
        "MASTER",
        state.master_gain_db,
        None,
        false,
        false,
        &state.master_effects,
        true,
        list,
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_strip(
    strip: &StripLayout,
    effect_rects: &[Rect],
    name: &str,
    gain_db: f32,
    pan: Option<f32>,
    mute: bool,
    solo: bool,
    effects: &[EffectView],
    master: bool,
    list: &mut PaintList,
) {
    let body = strip.body;
    list.push(PaintCmd::rect(body, Color::rgb(32, 34, 40)));
    list.push(PaintCmd::text(
        Point::new(body.x + 6.0, body.y + 12.0),
        truncate(name, 11),
        10.0,
        Color::rgb(210, 214, 224),
    ));
    list.push(PaintCmd::text(
        Point::new(body.x + 6.0, body.y + 24.0),
        format!("{gain_db:+.1} dB"),
        9.0,
        Color::rgb(140, 145, 158),
    ));
    let fader = strip.fader;
    list.push(PaintCmd::line(
        Point::new(fader.center().x, fader.y),
        Point::new(fader.center().x, fader.max_y()),
        2.0,
        Color::rgb(72, 75, 86),
    ));
    let y = gain_to_y(gain_db, fader);
    list.push(PaintCmd::rect(
        Rect::new(fader.x, y - 4.0, fader.w, 8.0),
        if master {
            Color::rgb(0xe0, 0xa1, 0x5b)
        } else {
            Color::rgb(0x6f, 0xa8, 0xd8)
        },
    ));
    if let Some(pan) = pan {
        let pan_rect = strip.pan;
        let center = pan_rect.center().x;
        list.push(PaintCmd::line(
            Point::new(pan_rect.x, pan_rect.center().y),
            Point::new(pan_rect.max_x(), pan_rect.center().y),
            1.0,
            Color::rgb(70, 72, 82),
        ));
        let knob = pan_to_x(pan, pan_rect);
        list.push(PaintCmd::rect(
            Rect::new(knob - 3.0, pan_rect.y + 1.0, 6.0, pan_rect.h - 2.0),
            Color::rgb(190, 195, 205),
        ));
        list.push(PaintCmd::line(
            Point::new(center, pan_rect.y),
            Point::new(center, pan_rect.max_y()),
            1.0,
            Color::rgb(95, 98, 110),
        ));
    }
    if !master {
        let mute_color = if mute {
            Color::rgb(0xe0, 0x7a, 0x5f)
        } else {
            Color::rgb(52, 55, 64)
        };
        let solo_color = if solo {
            Color::rgb(0xd8, 0xc4, 0x6a)
        } else {
            Color::rgb(52, 55, 64)
        };
        list.push(PaintCmd::rect(strip.mute, mute_color));
        list.push(PaintCmd::text(
            Point::new(strip.mute.x + 7.0, strip.mute.center().y),
            "M",
            9.0,
            Color::rgb(230, 232, 238),
        ));
        list.push(PaintCmd::rect(strip.solo, solo_color));
        list.push(PaintCmd::text(
            Point::new(strip.solo.x + 7.0, strip.solo.center().y),
            "S",
            9.0,
            Color::rgb(230, 232, 238),
        ));
    }
    for (index, rect) in effect_rects.iter().enumerate() {
        let Some(effect) = effects.get(index) else {
            break;
        };
        let color = if effect.enabled {
            Color::rgb(0x5b, 0x8d, 0xef)
        } else {
            Color::rgb(58, 60, 70)
        };
        list.push(PaintCmd::rect(*rect, color));
        let latency = if effect.latency_frames > 0 {
            format!(" {}L", effect.latency_frames)
        } else {
            String::new()
        };
        list.push(PaintCmd::text(
            Point::new(rect.x + 4.0, rect.center().y),
            format!("{}{latency}", effect.label),
            8.0,
            Color::rgb(235, 237, 242),
        ));
    }
}

fn truncate(text: &str, chars: usize) -> String {
    text.chars().take(chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gain_mapping_roundtrips_and_clamps() {
        let rect = Rect::new(0.0, 10.0, 10.0, 100.0);
        for gain in [-60.0, -24.0, 0.0, 6.0] {
            let y = gain_to_y(gain, rect);
            assert!((y_to_gain(y, rect) - gain).abs() < 0.01);
        }
        assert_eq!(y_to_gain(-1000.0, rect), MAX_GAIN_DB);
        assert_eq!(y_to_gain(1000.0, rect), MIN_GAIN_DB);
    }

    #[test]
    fn layout_keeps_master_inside_panel_and_limits_visible_strips() {
        let panel = Rect::new(0.0, 0.0, 360.0, MIXER_HEIGHT);
        let layout = MixerLayout::new(panel, &[1, 1, 1, 1], 1);
        assert_eq!(layout.visible_channels, 2);
        assert!(layout.master.body.max_x() <= panel.max_x());
        assert!(layout.strips[1].body.max_x() < layout.master.body.x);
        assert!(layout.strip_effects[0][0].y < layout.strips[0].mute.y);
    }

    #[test]
    fn hit_test_finds_fader_mute_solo_and_effect() {
        let panel = Rect::new(0.0, 0.0, 800.0, MIXER_HEIGHT);
        let layout = MixerLayout::new(panel, &[2, 0], 1);
        let strip = layout.strips[0];
        assert_eq!(
            layout.hit_test(strip.fader.center()),
            Some(MixerHit::Fader(0))
        );
        assert_eq!(
            layout.hit_test(strip.mute.center()),
            Some(MixerHit::Mute(0))
        );
        assert_eq!(
            layout.hit_test(strip.solo.center()),
            Some(MixerHit::Solo(0))
        );
        assert_eq!(
            layout.hit_test(layout.strip_effects[0][1].center()),
            Some(MixerHit::Effect {
                channel: Some(0),
                index: 1
            })
        );
        assert_eq!(
            layout.hit_test(layout.master.fader.center()),
            Some(MixerHit::MasterFader)
        );
    }

    #[test]
    fn pan_mapping_uses_full_half_open_width() {
        let rect = Rect::new(10.0, 0.0, 100.0, 10.0);
        assert_eq!(x_to_pan(10.0, rect), -1.0);
        assert_eq!(x_to_pan(60.0, rect), 0.0);
        assert_eq!(x_to_pan(110.0, rect), 1.0);
    }
}
