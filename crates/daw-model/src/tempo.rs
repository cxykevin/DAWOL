// SPDX-License-Identifier: AGPL-3.0-or-later

//! Tempo map and tick/frame conversion.
//!
//! Ticks are the editing coordinate; frames are the audio coordinate.  The map
//! is step-wise (v1 does not integrate tempo ramps), and conversion is done in
//! `f64` with explicit rounding at the public boundary.

use serde::{Deserialize, Serialize};

use crate::PPQ;

/// A tempo change at a musical tick.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TempoSegment {
    pub tick: u64,
    pub bpm: f64,
}

/// Step-wise tempo map.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TempoMap {
    #[serde(default = "default_ppq")]
    pub ppq: u32,
    #[serde(default)]
    pub segments: Vec<TempoSegment>,
}

const fn default_ppq() -> u32 {
    PPQ
}

impl Default for TempoMap {
    fn default() -> Self {
        Self::new(120.0)
    }
}

impl TempoMap {
    /// Creates a map with a single tempo segment at tick 0.
    #[must_use]
    pub fn new(bpm: f64) -> Self {
        Self {
            ppq: PPQ,
            segments: vec![TempoSegment {
                tick: 0,
                bpm: sanitize_bpm(bpm),
            }],
        }
    }

    /// Creates a map from explicit segments.  The first segment is forced to
    /// tick 0; later segments are sorted and deduplicated by tick.
    #[must_use]
    pub fn from_segments(mut segments: Vec<TempoSegment>) -> Self {
        segments.retain(|segment| segment.bpm.is_finite() && segment.bpm > 0.0);
        if segments.is_empty() {
            return Self::new(120.0);
        }
        segments.sort_by_key(|segment| segment.tick);
        let first_bpm = segments[0].bpm;
        segments[0].tick = 0;
        let mut deduped: Vec<TempoSegment> = Vec::with_capacity(segments.len());
        for segment in segments {
            if let Some(last) = deduped.last_mut() {
                if last.tick == segment.tick {
                    *last = segment;
                    continue;
                }
            }
            deduped.push(segment);
        }
        Self {
            ppq: PPQ,
            segments: deduped
                .into_iter()
                .map(|mut s| {
                    if s.bpm <= 0.0 {
                        s.bpm = first_bpm;
                    }
                    s
                })
                .collect(),
        }
    }

    /// Tempo active at `tick`.
    #[must_use]
    pub fn bpm_at(&self, tick: u64) -> f64 {
        let mut bpm = self.segments.first().map_or(120.0, |segment| segment.bpm);
        for segment in &self.segments {
            if segment.tick <= tick {
                bpm = segment.bpm;
            } else {
                break;
            }
        }
        bpm
    }

    /// Converts a musical tick to an engine frame at `sample_rate`.
    #[must_use]
    pub fn tick_to_frame(&self, tick: u64, sample_rate: u32) -> u64 {
        if sample_rate == 0 {
            return 0;
        }
        let mut frames = 0.0_f64;
        let mut previous_tick = 0_u64;
        let mut previous_bpm = self.segments.first().map_or(120.0, |segment| segment.bpm);
        for segment in &self.segments {
            if segment.tick >= tick {
                break;
            }
            frames += frames_between(
                segment.tick - previous_tick,
                previous_bpm,
                self.ppq,
                sample_rate,
            );
            previous_tick = segment.tick;
            previous_bpm = segment.bpm;
        }
        frames += frames_between(tick - previous_tick, previous_bpm, self.ppq, sample_rate);
        frames.round().max(0.0) as u64
    }

    /// Converts an engine frame back to a musical tick.
    #[must_use]
    pub fn frame_to_tick(&self, frame: u64, sample_rate: u32) -> u64 {
        if sample_rate == 0 {
            return 0;
        }
        let mut remaining = frame as f64;
        let mut previous_tick = 0_u64;
        let mut previous_bpm = self.segments.first().map_or(120.0, |segment| segment.bpm);
        for segment in &self.segments {
            if segment.tick == 0 {
                previous_bpm = segment.bpm;
                continue;
            }
            let segment_frames = frames_between(
                segment.tick - previous_tick,
                previous_bpm,
                self.ppq,
                sample_rate,
            );
            if remaining < segment_frames {
                break;
            }
            remaining -= segment_frames;
            previous_tick = segment.tick;
            previous_bpm = segment.bpm;
        }
        let ticks =
            remaining * previous_bpm * f64::from(self.ppq) / (60.0 * f64::from(sample_rate));
        previous_tick.saturating_add(ticks.round().max(0.0) as u64)
    }
}

fn frames_between(ticks: u64, bpm: f64, ppq: u32, sample_rate: u32) -> f64 {
    ticks as f64 / f64::from(ppq) * (60.0 / bpm) * f64::from(sample_rate)
}

fn sanitize_bpm(bpm: f64) -> f64 {
    if bpm.is_finite() && bpm > 0.0 {
        bpm.clamp(20.0, 999.0)
    } else {
        120.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_beat_is_24000_frames_at_120_bpm() {
        let map = TempoMap::new(120.0);
        assert_eq!(map.tick_to_frame(960, 48_000), 24_000);
        assert_eq!(map.tick_to_frame(1920, 48_000), 48_000);
        assert_eq!(map.frame_to_tick(24_000, 48_000), 960);
        assert_eq!(map.frame_to_tick(48_000, 48_000), 1920);
    }

    #[test]
    fn tempo_change_is_stepwise() {
        let map = TempoMap::from_segments(vec![
            TempoSegment {
                tick: 0,
                bpm: 120.0,
            },
            TempoSegment {
                tick: 960,
                bpm: 60.0,
            },
        ]);
        assert_eq!(map.bpm_at(0), 120.0);
        assert_eq!(map.bpm_at(959), 120.0);
        assert_eq!(map.bpm_at(960), 60.0);
        assert_eq!(map.tick_to_frame(960, 48_000), 24_000);
        assert_eq!(map.tick_to_frame(1920, 48_000), 72_000);
        assert_eq!(map.frame_to_tick(72_000, 48_000), 1920);
    }

    #[test]
    fn conversion_is_monotonic() {
        let map = TempoMap::from_segments(vec![
            TempoSegment {
                tick: 0,
                bpm: 128.0,
            },
            TempoSegment {
                tick: 3_840,
                bpm: 90.0,
            },
        ]);
        let mut last = 0;
        for tick in (0..20_000).step_by(97) {
            let frame = map.tick_to_frame(tick, 48_000);
            assert!(frame >= last);
            last = frame;
        }
    }
}
