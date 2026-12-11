// SPDX-License-Identifier: AGPL-3.0-or-later

//! Built-in insert effects and latency reporting.
//!
//! The implementation is deliberately deterministic and allocation-free while
//! processing: it is shared by the offline renderer today and by the future
//! AudioWorklet path.  A `FxChain` reports the sum of its enabled effect
//! latencies so the renderer can compensate each track before mixing.

use std::f32::consts::PI;

use daw_model::{CompressorEffect, Effect, EqEffect, LimiterEffect};

/// A stereo insert processor.
pub enum EffectProcessor {
    Eq(EqProcessor),
    Compressor(CompressorProcessor),
    Limiter(LimiterProcessor),
}

impl EffectProcessor {
    #[must_use]
    pub fn from_effect(effect: &Effect, sample_rate: u32) -> Option<Self> {
        match effect {
            Effect::Eq(params) if params.enabled => {
                Some(Self::Eq(EqProcessor::new(params, sample_rate)))
            }
            Effect::Compressor(params) if params.enabled => Some(Self::Compressor(
                CompressorProcessor::new(params, sample_rate),
            )),
            Effect::Limiter(params) if params.enabled => {
                Some(Self::Limiter(LimiterProcessor::new(params, sample_rate)))
            }
            _ => None,
        }
    }

    #[must_use]
    pub fn latency_frames(&self) -> u32 {
        match self {
            Self::Eq(_) | Self::Compressor(_) => 0,
            Self::Limiter(limiter) => limiter.latency_frames(),
        }
    }

    pub fn process(&mut self, buffer: &mut [f32]) {
        match self {
            Self::Eq(effect) => effect.process(buffer),
            Self::Compressor(effect) => effect.process(buffer),
            Self::Limiter(effect) => effect.process(buffer),
        }
    }

    pub fn reset(&mut self) {
        match self {
            Self::Eq(effect) => effect.reset(),
            Self::Compressor(effect) => effect.reset(),
            Self::Limiter(effect) => effect.reset(),
        }
    }
}

/// Ordered insert chain for one track or the master bus.
#[derive(Default)]
pub struct FxChain {
    processors: Vec<EffectProcessor>,
}

impl FxChain {
    #[must_use]
    pub fn from_effects(effects: &[Effect], sample_rate: u32) -> Self {
        let processors = effects
            .iter()
            .filter_map(|effect| EffectProcessor::from_effect(effect, sample_rate))
            .collect();
        Self { processors }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.processors.is_empty()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.processors.len()
    }

    /// Total lookahead latency of the chain in frames.
    #[must_use]
    pub fn latency_frames(&self) -> u32 {
        self.processors
            .iter()
            .map(EffectProcessor::latency_frames)
            .sum()
    }

    /// Processes interleaved stereo samples in place.
    pub fn process(&mut self, buffer: &mut [f32]) {
        for processor in &mut self.processors {
            processor.process(buffer);
        }
    }

    pub fn reset(&mut self) {
        for processor in &mut self.processors {
            processor.reset();
        }
    }
}

// ---------------------------------------------------------------------------
// Biquad EQ

#[derive(Debug, Clone, Copy, Default)]
struct BiquadCoefficients {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

#[derive(Debug, Clone, Copy, Default)]
struct BiquadState {
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
}

impl BiquadState {
    fn process(&mut self, coeff: BiquadCoefficients, input: f32) -> f32 {
        let output = coeff.b0 * input + coeff.b1 * self.x1 + coeff.b2 * self.x2
            - coeff.a1 * self.y1
            - coeff.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = input;
        self.y2 = self.y1;
        self.y1 = output;
        output
    }

    fn reset(&mut self) {
        *self = Self::default();
    }
}

#[derive(Debug, Clone, Copy)]
struct StereoBiquad {
    coeff: BiquadCoefficients,
    left: BiquadState,
    right: BiquadState,
}

impl StereoBiquad {
    fn process(&mut self, left: f32, right: f32) -> (f32, f32) {
        (
            self.left.process(self.coeff, left),
            self.right.process(self.coeff, right),
        )
    }

    fn reset(&mut self) {
        self.left.reset();
        self.right.reset();
    }
}

/// Three-band stereo biquad EQ.
pub struct EqProcessor {
    low: StereoBiquad,
    mid: StereoBiquad,
    high: StereoBiquad,
}

impl EqProcessor {
    #[must_use]
    pub fn new(params: &EqEffect, sample_rate: u32) -> Self {
        let sample_rate = sample_rate.max(1) as f32;
        Self {
            low: StereoBiquad {
                coeff: low_shelf(params.low_gain_db, params.low_hz, sample_rate),
                left: BiquadState::default(),
                right: BiquadState::default(),
            },
            mid: StereoBiquad {
                coeff: peaking(params.mid_gain_db, params.mid_hz, params.mid_q, sample_rate),
                left: BiquadState::default(),
                right: BiquadState::default(),
            },
            high: StereoBiquad {
                coeff: high_shelf(params.high_gain_db, params.high_hz, sample_rate),
                left: BiquadState::default(),
                right: BiquadState::default(),
            },
        }
    }

    pub fn process(&mut self, buffer: &mut [f32]) {
        for frame in buffer.chunks_exact_mut(2) {
            let (left, right) = self.low.process(frame[0], frame[1]);
            let (left, right) = self.mid.process(left, right);
            let (left, right) = self.high.process(left, right);
            frame[0] = left;
            frame[1] = right;
        }
    }

    pub fn reset(&mut self) {
        self.low.reset();
        self.mid.reset();
        self.high.reset();
    }
}

fn db_to_gain(db: f32) -> f32 {
    10.0_f32.powf(db.clamp(-96.0, 24.0) / 20.0)
}

fn low_shelf(gain_db: f32, frequency: f32, sample_rate: f32) -> BiquadCoefficients {
    let gain = db_to_gain(gain_db);
    let omega = (2.0 * PI * frequency.clamp(20.0, sample_rate * 0.45) / sample_rate).clamp(0.0, PI);
    let sin = omega.sin();
    let cos = omega.cos();
    let alpha = sin / 2.0 * (2.0_f32).sqrt();
    let beta = 2.0 * (gain.max(1e-6)).sqrt() * alpha;
    let b0 = gain * ((gain + 1.0) - (gain - 1.0) * cos + beta);
    let b1 = 2.0 * gain * ((gain - 1.0) - (gain + 1.0) * cos);
    let b2 = gain * ((gain + 1.0) - (gain - 1.0) * cos - beta);
    let a0 = (gain + 1.0) + (gain - 1.0) * cos + beta;
    let a1 = -2.0 * ((gain - 1.0) + (gain + 1.0) * cos);
    let a2 = (gain + 1.0) + (gain - 1.0) * cos - beta;
    normalize_biquad([b0, b1, b2, a0, a1, a2])
}

fn high_shelf(gain_db: f32, frequency: f32, sample_rate: f32) -> BiquadCoefficients {
    let gain = db_to_gain(gain_db);
    let omega = (2.0 * PI * frequency.clamp(20.0, sample_rate * 0.45) / sample_rate).clamp(0.0, PI);
    let sin = omega.sin();
    let cos = omega.cos();
    let alpha = sin / 2.0 * (2.0_f32).sqrt();
    let beta = 2.0 * (gain.max(1e-6)).sqrt() * alpha;
    let b0 = gain * ((gain + 1.0) + (gain - 1.0) * cos + beta);
    let b1 = -2.0 * gain * ((gain - 1.0) + (gain + 1.0) * cos);
    let b2 = gain * ((gain + 1.0) + (gain - 1.0) * cos - beta);
    let a0 = (gain + 1.0) - (gain - 1.0) * cos + beta;
    let a1 = 2.0 * ((gain - 1.0) - (gain + 1.0) * cos);
    let a2 = (gain + 1.0) - (gain - 1.0) * cos - beta;
    normalize_biquad([b0, b1, b2, a0, a1, a2])
}

fn peaking(gain_db: f32, frequency: f32, q: f32, sample_rate: f32) -> BiquadCoefficients {
    let gain = db_to_gain(gain_db);
    let omega = (2.0 * PI * frequency.clamp(20.0, sample_rate * 0.45) / sample_rate).clamp(0.0, PI);
    let alpha = omega.sin() / (2.0 * q.max(0.1));
    let cos = omega.cos();
    let b0 = 1.0 + alpha * gain;
    let b1 = -2.0 * cos;
    let b2 = 1.0 - alpha * gain;
    let a0 = 1.0 + alpha / gain.max(1e-6);
    let a1 = -2.0 * cos;
    let a2 = 1.0 - alpha / gain.max(1e-6);
    normalize_biquad([b0, b1, b2, a0, a1, a2])
}

fn normalize_biquad(values: [f32; 6]) -> BiquadCoefficients {
    let [b0, b1, b2, a0, a1, a2] = values;
    let inv = if a0.abs() > 1e-12 { 1.0 / a0 } else { 1.0 };
    BiquadCoefficients {
        b0: b0 * inv,
        b1: b1 * inv,
        b2: b2 * inv,
        a1: a1 * inv,
        a2: a2 * inv,
    }
}

// ---------------------------------------------------------------------------
// Compressor

/// Stereo feed-forward peak compressor with soft knee and attack/release.
pub struct CompressorProcessor {
    threshold_db: f32,
    ratio: f32,
    attack_coeff: f32,
    release_coeff: f32,
    makeup: f32,
    knee_db: f32,
    envelope: f32,
}

impl CompressorProcessor {
    #[must_use]
    pub fn new(params: &CompressorEffect, sample_rate: u32) -> Self {
        let sample_rate = sample_rate.max(1) as f32;
        Self {
            threshold_db: params.threshold_db,
            ratio: params.ratio.max(1.0),
            attack_coeff: time_coefficient(params.attack_ms, sample_rate),
            release_coeff: time_coefficient(params.release_ms, sample_rate),
            makeup: db_to_gain(params.makeup_db),
            knee_db: params.knee_db.max(0.0),
            envelope: 0.0,
        }
    }

    pub fn process(&mut self, buffer: &mut [f32]) {
        for frame in buffer.chunks_exact_mut(2) {
            let input_peak = frame[0].abs().max(frame[1].abs());
            let coeff = if input_peak > self.envelope {
                self.attack_coeff
            } else {
                self.release_coeff
            };
            self.envelope = coeff * self.envelope + (1.0 - coeff) * input_peak;
            let db = 20.0 * self.envelope.max(1e-12).log10();
            let over = db - self.threshold_db;
            let gain_reduction_db = if over <= 0.0 {
                0.0
            } else {
                let knee = self.knee_db.max(1e-6);
                let slope = 1.0 - 1.0 / self.ratio;
                if over < knee {
                    slope * over * over / (2.0 * knee)
                } else {
                    slope * (over - knee / 2.0)
                }
            };
            let gain = db_to_gain(-gain_reduction_db) * self.makeup;
            frame[0] *= gain;
            frame[1] *= gain;
        }
    }

    pub fn reset(&mut self) {
        self.envelope = 0.0;
    }
}

fn time_coefficient(milliseconds: f32, sample_rate: f32) -> f32 {
    let seconds = (milliseconds.max(0.01) / 1_000.0).max(1e-6);
    (-1.0 / (seconds * sample_rate)).exp().clamp(0.0, 0.999_999)
}

// ---------------------------------------------------------------------------
// Lookahead limiter

/// Lookahead limiter with a sliding peak detector and exponential release.
pub struct LimiterProcessor {
    ceiling: f32,
    release_coeff: f32,
    delay: Vec<f32>,
    delay_index: usize,
    latency: usize,
    peak_window: Vec<f32>,
    window_index: usize,
    window_filled: usize,
    gain: f32,
}

impl LimiterProcessor {
    #[must_use]
    pub fn new(params: &LimiterEffect, sample_rate: u32) -> Self {
        let sample_rate = sample_rate.max(1) as f32;
        let latency = ((params.lookahead_ms.max(0.0) / 1_000.0 * sample_rate - 1e-3).ceil()
            as usize)
            .clamp(1, 4_800);
        Self {
            ceiling: db_to_gain(params.ceiling_db),
            release_coeff: time_coefficient(params.release_ms, sample_rate),
            delay: vec![0.0; latency * 2],
            delay_index: 0,
            latency,
            peak_window: vec![0.0; latency + 1],
            window_index: 0,
            window_filled: 0,
            gain: 1.0,
        }
    }

    #[must_use]
    pub fn latency_frames(&self) -> u32 {
        self.latency as u32
    }

    pub fn process(&mut self, buffer: &mut [f32]) {
        for frame in buffer.chunks_exact_mut(2) {
            let delayed_left = self.delay[self.delay_index * 2];
            let delayed_right = self.delay[self.delay_index * 2 + 1];
            self.delay[self.delay_index * 2] = frame[0];
            self.delay[self.delay_index * 2 + 1] = frame[1];
            self.delay_index = (self.delay_index + 1) % self.latency;

            let peak = frame[0].abs().max(frame[1].abs());
            self.peak_window[self.window_index] = peak;
            self.window_index = (self.window_index + 1) % self.peak_window.len();
            self.window_filled = self
                .window_filled
                .saturating_add(1)
                .min(self.peak_window.len());
            let max_peak = self
                .peak_window
                .iter()
                .take(self.window_filled)
                .fold(0.0_f32, |acc, value| acc.max(*value));
            let target = if max_peak > self.ceiling && max_peak > 1e-12 {
                self.ceiling / max_peak
            } else {
                1.0
            };
            if target < self.gain {
                self.gain = target;
            } else {
                self.gain = self
                    .release_coeff
                    .mul_add(self.gain, (1.0 - self.release_coeff) * target);
            }
            frame[0] = (delayed_left * self.gain).clamp(-self.ceiling, self.ceiling);
            frame[1] = (delayed_right * self.gain).clamp(-self.ceiling, self.ceiling);
        }
    }

    pub fn reset(&mut self) {
        self.delay.fill(0.0);
        self.peak_window.fill(0.0);
        self.delay_index = 0;
        self.window_index = 0;
        self.window_filled = 0;
        self.gain = 1.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use daw_model::{CompressorEffect, EqEffect, LimiterEffect};

    fn rms(buffer: &[f32]) -> f32 {
        let sum = buffer.iter().map(|sample| sample * sample).sum::<f32>();
        (sum / buffer.len().max(1) as f32).sqrt()
    }

    #[test]
    fn eq_zero_gain_is_nearly_transparent() {
        let mut processor = EqProcessor::new(&EqEffect::default(), 48_000);
        let mut buffer = Vec::new();
        for index in 0..4_800 {
            let sample = (index as f32 * 0.05).sin() * 0.5;
            buffer.extend_from_slice(&[sample, sample]);
        }
        let original = buffer.clone();
        processor.process(&mut buffer);
        let error = buffer
            .iter()
            .zip(&original)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0_f32, f32::max);
        assert!(
            error < 1e-4,
            "zero-gain EQ should be transparent, diff {error}"
        );
    }

    #[test]
    fn eq_low_shelf_boost_increases_low_frequency_energy() {
        let params = EqEffect {
            low_gain_db: 12.0,
            ..EqEffect::default()
        };
        let mut processor = EqProcessor::new(&params, 48_000);
        let mut buffer = Vec::new();
        for index in 0..48_000 {
            let sample = (2.0 * PI * 100.0 * index as f32 / 48_000.0).sin() * 0.1;
            buffer.extend_from_slice(&[sample, sample]);
        }
        let before = rms(&buffer);
        processor.process(&mut buffer);
        assert!(rms(&buffer) > before * 1.5);
    }

    #[test]
    fn compressor_reduces_loud_peaks() {
        let params = CompressorEffect {
            threshold_db: -18.0,
            ratio: 8.0,
            attack_ms: 1.0,
            release_ms: 50.0,
            makeup_db: 0.0,
            knee_db: 0.0,
            ..CompressorEffect::default()
        };
        let mut processor = CompressorProcessor::new(&params, 48_000);
        let mut buffer = Vec::new();
        for index in 0..48_000 {
            let sample = (2.0 * PI * 440.0 * index as f32 / 48_000.0).sin() * 0.9;
            buffer.extend_from_slice(&[sample, sample]);
        }
        let before = buffer
            .iter()
            .map(|sample| sample.abs())
            .fold(0.0_f32, f32::max);
        processor.process(&mut buffer);
        let after = buffer[2_400..]
            .iter()
            .map(|sample| sample.abs())
            .fold(0.0_f32, f32::max);
        assert!(after < before * 0.6, "compressor peaks {before} -> {after}");
    }

    #[test]
    fn limiter_reports_lookahead_and_caps_peaks() {
        let params = LimiterEffect {
            ceiling_db: -6.0,
            lookahead_ms: 5.0,
            release_ms: 20.0,
            ..LimiterEffect::default()
        };
        let mut processor = LimiterProcessor::new(&params, 48_000);
        assert_eq!(processor.latency_frames(), 240);
        let mut buffer = Vec::new();
        for index in 0..96_000 {
            let sample = (2.0 * PI * 440.0 * index as f32 / 48_000.0).sin();
            buffer.extend_from_slice(&[sample, sample]);
        }
        processor.process(&mut buffer);
        let tail_peak = buffer[48_000..]
            .iter()
            .map(|sample| sample.abs())
            .fold(0.0_f32, f32::max);
        assert!(
            tail_peak <= db_to_gain(-6.0) + 1e-4,
            "limiter tail peak {tail_peak}"
        );
    }

    #[test]
    fn chain_latency_sums_enabled_limiter_lookahead() {
        let effects = vec![
            Effect::Eq(EqEffect::default()),
            Effect::Limiter(LimiterEffect {
                lookahead_ms: 2.0,
                ..LimiterEffect::default()
            }),
        ];
        let chain = FxChain::from_effects(&effects, 48_000);
        assert_eq!(chain.len(), 2);
        assert_eq!(chain.latency_frames(), 96);
    }

    #[test]
    fn disabled_effects_are_bypassed() {
        let effects = vec![Effect::Limiter(LimiterEffect {
            enabled: false,
            ..LimiterEffect::default()
        })];
        let chain = FxChain::from_effects(&effects, 48_000);
        assert!(chain.is_empty());
        assert_eq!(chain.latency_frames(), 0);
    }
}
