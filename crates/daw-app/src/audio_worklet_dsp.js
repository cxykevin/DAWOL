// SPDX-License-Identifier: AGPL-3.0-or-later
// Real-time fixed-block DSP for the DAWOL AudioWorklet path.
//
// This file is concatenated into the Blob module together with
// `audio_worklet.js`.  It has no DOM dependencies and is also evaluated by
// `tools/test-worklet-dsp.mjs` under Node for deterministic unit checks.

const DAWOL_BLOCK = 128;
const DAWOL_TAU = Math.PI * 2.0;

function dawolDbToGain(db) {
  const value = Number.isFinite(db) ? Math.max(-96, Math.min(24, db)) : 0;
  return Math.pow(10, value / 20);
}

function dawolTimeCoefficient(milliseconds, sampleRate) {
  const seconds = Math.max(Math.max(milliseconds, 0.01) / 1000, 1e-6);
  return Math.min(0.999999, Math.max(0, Math.exp(-1 / (seconds * sampleRate))));
}

function dawolNormalizeBiquad(b0, b1, b2, a0, a1, a2) {
  const inv = Math.abs(a0) > 1e-12 ? 1 / a0 : 1;
  return { b0: b0 * inv, b1: b1 * inv, b2: b2 * inv, a1: a1 * inv, a2: a2 * inv };
}

function dawolLowShelf(gainDb, frequency, sampleRate) {
  const gain = dawolDbToGain(gainDb);
  const omega = Math.min(Math.PI, Math.max(0, (DAWOL_TAU * Math.max(20, Math.min(frequency, sampleRate * 0.45))) / sampleRate));
  const sin = Math.sin(omega);
  const cos = Math.cos(omega);
  const alpha = (sin / 2) * Math.SQRT2;
  const beta = 2 * Math.sqrt(Math.max(gain, 1e-6)) * alpha;
  return dawolNormalizeBiquad(
    gain * (gain + 1 - (gain - 1) * cos + beta),
    2 * gain * (gain - 1 - (gain + 1) * cos),
    gain * (gain + 1 - (gain - 1) * cos - beta),
    gain + 1 + (gain - 1) * cos + beta,
    -2 * (gain - 1 + (gain + 1) * cos),
    gain + 1 + (gain - 1) * cos - beta,
  );
}

function dawolHighShelf(gainDb, frequency, sampleRate) {
  const gain = dawolDbToGain(gainDb);
  const omega = Math.min(Math.PI, Math.max(0, (DAWOL_TAU * Math.max(20, Math.min(frequency, sampleRate * 0.45))) / sampleRate));
  const sin = Math.sin(omega);
  const cos = Math.cos(omega);
  const alpha = (sin / 2) * Math.SQRT2;
  const beta = 2 * Math.sqrt(Math.max(gain, 1e-6)) * alpha;
  return dawolNormalizeBiquad(
    gain * (gain + 1 + (gain - 1) * cos + beta),
    -2 * gain * (gain - 1 + (gain + 1) * cos),
    gain * (gain + 1 + (gain - 1) * cos - beta),
    gain + 1 - (gain - 1) * cos + beta,
    2 * (gain - 1 - (gain + 1) * cos),
    gain + 1 - (gain - 1) * cos - beta,
  );
}

function dawolPeaking(gainDb, frequency, q, sampleRate) {
  const gain = dawolDbToGain(gainDb);
  const omega = Math.min(Math.PI, Math.max(0, (DAWOL_TAU * Math.max(20, Math.min(frequency, sampleRate * 0.45))) / sampleRate));
  const alpha = Math.sin(omega) / (2 * Math.max(q, 0.1));
  const cos = Math.cos(omega);
  return dawolNormalizeBiquad(
    1 + alpha * gain,
    -2 * cos,
    1 - alpha * gain,
    1 + alpha / Math.max(gain, 1e-6),
    -2 * cos,
    1 - alpha / Math.max(gain, 1e-6),
  );
}

class DawolBiquad {
  constructor(coeff) {
    this.coeff = coeff;
    this.x1 = 0;
    this.x2 = 0;
    this.y1 = 0;
    this.y2 = 0;
  }

  process(input) {
    const c = this.coeff;
    const output = c.b0 * input + c.b1 * this.x1 + c.b2 * this.x2 - c.a1 * this.y1 - c.a2 * this.y2;
    this.x2 = this.x1;
    this.x1 = input;
    this.y2 = this.y1;
    this.y1 = output;
    return output;
  }

  reset() {
    this.x1 = 0;
    this.x2 = 0;
    this.y1 = 0;
    this.y2 = 0;
  }
}

class DawolEq {
  constructor(params, sampleRate) {
    const p = params || {};
    this.latency = 0;
    const low = dawolLowShelf(p.low_gain_db || 0, p.low_hz || 120, sampleRate);
    const mid = dawolPeaking(p.mid_gain_db || 0, p.mid_hz || 1000, p.mid_q || 0.7, sampleRate);
    const high = dawolHighShelf(p.high_gain_db || 0, p.high_hz || 6000, sampleRate);
    this.bands = [
      [new DawolBiquad(low), new DawolBiquad(low)],
      [new DawolBiquad(mid), new DawolBiquad(mid)],
      [new DawolBiquad(high), new DawolBiquad(high)],
    ];
  }

  process(left, right) {
    let l = left;
    let r = right;
    for (const band of this.bands) {
      l = band[0].process(l);
      r = band[1].process(r);
    }
    return [l, r];
  }

  reset() {
    for (const band of this.bands) {
      band[0].reset();
      band[1].reset();
    }
  }
}

class DawolCompressor {
  constructor(params, sampleRate) {
    const p = params || {};
    this.latency = 0;
    this.threshold = Number.isFinite(p.threshold_db) ? p.threshold_db : -18;
    this.ratio = Math.max(1, Number.isFinite(p.ratio) ? p.ratio : 4);
    this.attack = dawolTimeCoefficient(p.attack_ms === undefined ? 10 : p.attack_ms, sampleRate);
    this.release = dawolTimeCoefficient(p.release_ms === undefined ? 100 : p.release_ms, sampleRate);
    this.makeup = dawolDbToGain(p.makeup_db || 0);
    this.knee = Math.max(0, p.knee_db === undefined ? 6 : p.knee_db);
    this.envelope = 0;
  }

  process(left, right) {
    const peak = Math.max(Math.abs(left), Math.abs(right));
    const coeff = peak > this.envelope ? this.attack : this.release;
    this.envelope = coeff * this.envelope + (1 - coeff) * peak;
    const db = 20 * Math.log10(Math.max(this.envelope, 1e-12));
    const over = db - this.threshold;
    let reduction = 0;
    if (over > 0) {
      const knee = Math.max(this.knee, 1e-6);
      const slope = 1 - 1 / this.ratio;
      reduction = over < knee ? (slope * over * over) / (2 * knee) : slope * (over - knee / 2);
    }
    const gain = dawolDbToGain(-reduction) * this.makeup;
    return [left * gain, right * gain];
  }

  reset() {
    this.envelope = 0;
  }
}

class DawolLimiter {
  constructor(params, sampleRate) {
    const p = params || {};
    this.ceiling = dawolDbToGain(p.ceiling_db === undefined ? -0.3 : p.ceiling_db);
    this.release = dawolTimeCoefficient(p.release_ms === undefined ? 50 : p.release_ms, sampleRate);
    this.latency = Math.max(1, Math.min(4800, Math.ceil(((Math.max(0, p.lookahead_ms === undefined ? 5 : p.lookahead_ms) / 1000) * sampleRate) - 1e-3)));
    this.delay = new Float32Array(this.latency * 2);
    this.delayIndex = 0;
    this.peakWindow = new Float32Array(this.latency + 1);
    this.windowIndex = 0;
    this.windowFilled = 0;
    this.gain = 1;
  }

  process(left, right) {
    const delayedLeft = this.delay[this.delayIndex * 2];
    const delayedRight = this.delay[this.delayIndex * 2 + 1];
    this.delay[this.delayIndex * 2] = left;
    this.delay[this.delayIndex * 2 + 1] = right;
    this.delayIndex = (this.delayIndex + 1) % this.latency;

    const peak = Math.max(Math.abs(left), Math.abs(right));
    this.peakWindow[this.windowIndex] = peak;
    this.windowIndex = (this.windowIndex + 1) % this.peakWindow.length;
    this.windowFilled = Math.min(this.windowFilled + 1, this.peakWindow.length);
    let maxPeak = 0;
    for (let index = 0; index < this.windowFilled; index += 1) {
      maxPeak = Math.max(maxPeak, this.peakWindow[index]);
    }
    const target = maxPeak > this.ceiling && maxPeak > 1e-12 ? this.ceiling / maxPeak : 1;
    if (target < this.gain) {
      this.gain = target;
    } else {
      this.gain = this.release * this.gain + (1 - this.release) * target;
    }
    const cap = this.ceiling;
    return [Math.max(-cap, Math.min(cap, delayedLeft * this.gain)), Math.max(-cap, Math.min(cap, delayedRight * this.gain))];
  }

  reset() {
    this.delay.fill(0);
    this.peakWindow.fill(0);
    this.delayIndex = 0;
    this.windowIndex = 0;
    this.windowFilled = 0;
    this.gain = 1;
  }
}

function dawolMakeEffect(effect, sampleRate) {
  if (!effect || effect.enabled === false) {
    return null;
  }
  switch (effect.type) {
    case "eq":
      return new DawolEq(effect, sampleRate);
    case "compressor":
      return new DawolCompressor(effect, sampleRate);
    case "limiter":
      return new DawolLimiter(effect, sampleRate);
    default:
      return null;
  }
}

class DawolFxChain {
  constructor(effects, sampleRate) {
    this.processors = [];
    this.latency = 0;
    for (const effect of effects || []) {
      const processor = dawolMakeEffect(effect, sampleRate);
      if (processor) {
        this.processors.push(processor);
        this.latency += processor.latency;
      }
    }
  }

  processBlock(left, right, frames) {
    for (const processor of this.processors) {
      for (let index = 0; index < frames; index += 1) {
        const result = processor.process(left[index], right[index]);
        left[index] = result[0];
        right[index] = result[1];
      }
    }
  }

  reset() {
    for (const processor of this.processors) {
      processor.reset();
    }
  }
}

class DawolDelayLine {
  constructor(delay, frames) {
    this.delay = Math.max(0, delay);
    this.capacity = Math.max(1, this.delay);
    this.left = new Float32Array(this.capacity);
    this.right = new Float32Array(this.capacity);
    this.write = 0;
  }

  process(left, right, frames) {
    if (this.delay === 0) {
      return;
    }
    const capacity = this.capacity;
    for (let index = 0; index < frames; index += 1) {
      const read = (this.write + capacity - this.delay) % capacity;
      const outLeft = this.left[read];
      const outRight = this.right[read];
      this.left[this.write] = left[index];
      this.right[this.write] = right[index];
      left[index] = outLeft;
      right[index] = outRight;
      this.write = (this.write + 1) % capacity;
    }
  }
}

/// Optional lock-free parameter queue.
///
/// Layout: two Int32 header words (`write`, `read`) followed by `capacity`
/// four-word entries (`kind`, `index`, `valueBits`, `reserved`).  A producer
/// never blocks; a full queue increments the drop counter stored in the
/// reserved field of entry zero so the UI can report lost automation.
class DawolParamRing {
  constructor(buffer, capacity) {
    this.capacity = capacity || 1024;
    this.header = new Int32Array(buffer, 0, 4);
    this.words = new Int32Array(buffer, 16, this.capacity * 4);
    this.floats = new Float32Array(buffer, 16, this.capacity * 4);
    Atomics.store(this.header, 3, 0);
  }

  push(kind, index, value) {
    const write = Atomics.load(this.header, 0);
    const read = Atomics.load(this.header, 1);
    if (write - read >= this.capacity) {
      Atomics.add(this.header, 3, 1);
      return false;
    }
    const slot = (write % this.capacity) * 4;
    Atomics.store(this.words, slot, kind);
    Atomics.store(this.words, slot + 1, index);
    this.floats[slot + 2] = value;
    Atomics.store(this.header, 0, write + 1);
    return true;
  }

  drain(callback) {
    const write = Atomics.load(this.header, 0);
    let read = Atomics.load(this.header, 1);
    while (read < write) {
      const slot = (read % this.capacity) * 4;
      const kind = Atomics.load(this.words, slot);
      const index = Atomics.load(this.words, slot + 1);
      const value = this.floats[slot + 2];
      callback(kind, index, value);
      read += 1;
    }
    Atomics.store(this.header, 1, read);
  }

  dropped() {
    return Atomics.load(this.header, 3);
  }
}

class DawolRealtimeEngine {
  constructor(project, sampleRate, startTick, startFrame) {
    this.sampleRate = Math.max(1, sampleRate || 48000);
    const tempo = project.tempo || {};
    this.ppq = Math.max(1, tempo.ppq || 960);
    this.segments = (tempo.segments || []).slice().sort((a, b) => a.tick - b.tick);
    this.startFrame = Number.isFinite(startFrame) ? Math.max(0, startFrame) : this.tickToFrame(Math.max(0, startTick || 0));
    this.position = this.startFrame;
    this.endTick = 3840;
    for (const track of project.tracks || []) {
      for (const clip of track.clips || []) {
        this.endTick = Math.max(this.endTick, clip.start + clip.length);
      }
    }
    this.endFrame = this.tickToFrame(this.endTick);
    this.masterGain = dawolDbToGain(project.master ? project.master.gain_db : 0);
    this.ceiling = Math.max(0.001, Math.min(1, dawolDbToGain(project.master ? project.master.limiter_ceiling_db : -0.3)));
    this.masterChain = new DawolFxChain(project.master && project.master.effects, this.sampleRate);
    const anySolo = (project.tracks || []).some((track) => track.type === "midi" && track.solo);
    this.tracks = [];
    for (const track of project.tracks || []) {
      if (track.type !== "midi" || track.mute || (anySolo && !track.solo)) {
        continue;
      }
      this.tracks.push(this.buildTrack(track, this.startFrame));
    }
    const maxLatency = this.tracks.reduce((max, track) => Math.max(max, track.chain.latency), 0);
    for (const track of this.tracks) {
      track.delay = new DawolDelayLine(maxLatency - track.chain.latency, DAWOL_BLOCK);
    }
    this.left = new Float32Array(DAWOL_BLOCK);
    this.right = new Float32Array(DAWOL_BLOCK);
    this.finished = this.position >= this.endFrame;
  }

  tickToFrame(tick) {
    if (!this.segments.length) {
      return Math.round((tick / this.ppq) * (60 / 120) * this.sampleRate);
    }
    let frames = 0;
    let previousTick = 0;
    let previousBpm = this.segments[0].bpm || 120;
    for (const segment of this.segments) {
      if (segment.tick >= tick) {
        break;
      }
      frames += ((segment.tick - previousTick) / this.ppq) * (60 / previousBpm) * this.sampleRate;
      previousTick = segment.tick;
      previousBpm = segment.bpm || previousBpm;
    }
    frames += ((tick - previousTick) / this.ppq) * (60 / previousBpm) * this.sampleRate;
    return Math.max(0, Math.round(frames));
  }

  buildTrack(track, startFrame) {
    const events = [];
    for (const clip of track.clips || []) {
      const clipEndTick = clip.start + clip.length;
      if (clip.length === 0) {
        continue;
      }
      for (const note of clip.notes || []) {
        const noteStartTick = clip.start + note.tick;
        const noteEndTick = Math.min(noteStartTick + note.dur, clipEndTick);
        if (noteEndTick <= note.tick + clip.start) {
          continue;
        }
        const noteStart = this.tickToFrame(noteStartTick);
        const noteEnd = this.tickToFrame(noteEndTick);
        if (noteEnd <= startFrame) {
          continue;
        }
        const onFrame = Math.max(noteStart, startFrame);
        const amp = (Math.max(0, Math.min(127, note.velocity || 0)) / 127) * 0.25 * dawolDbToGain(clip.gain_db || 0);
        events.push({ frame: onFrame, on: true, pitch: note.pitch, amp });
        if (noteEndTick < this.endTick) {
          events.push({ frame: noteEnd, on: false, pitch: note.pitch, amp });
        }
      }
    }
    events.sort((a, b) => a.frame - b.frame || (a.on ? 1 : 0) - (b.on ? 1 : 0));
    const angle = ((Math.max(-1, Math.min(1, track.pan || 0)) + 1) * Math.PI) / 4;
return {
      gainDb: track.gain_db || 0,
      pan: Math.max(-1, Math.min(1, track.pan || 0)),
      muted: false,
      gainLeft: dawolDbToGain(track.gain_db || 0) * Math.cos(angle),
      gainRight: dawolDbToGain(track.gain_db || 0) * Math.sin(angle),
      chain: new DawolFxChain(track.effects, this.sampleRate),
      events,
      cursor: 0,
      voices: [],
      left: new Float32Array(DAWOL_BLOCK),
      right: new Float32Array(DAWOL_BLOCK),
      delay: null,
    };
  }

  noteOn(track, event) {
    track.voices.push({
      phase: 0,
      increment: (DAWOL_TAU * 440 * Math.pow(2, (event.pitch - 69) / 12)) / this.sampleRate,
      amp: event.amp,
      release: 1 / (this.sampleRate * 0.2),
      releasing: false,
      active: true,
    });
  }

  noteOff(track) {
    for (const voice of track.voices) {
      if (voice.active) {
        voice.releasing = true;
      }
    }
  }

  renderTrack(track, frames) {
    track.left.fill(0);
    track.right.fill(0);
    while (track.cursor < track.events.length && track.events[track.cursor].frame < this.position + frames) {
      const event = track.events[track.cursor];
      if (event.on) {
        this.noteOn(track, event);
      } else {
        this.noteOff(track);
      }
      track.cursor += 1;
    }
    for (let index = 0; index < frames; index += 1) {
      let sample = 0;
      for (const voice of track.voices) {
        if (!voice.active) {
          continue;
        }
        sample += Math.sin(voice.phase) * voice.amp;
        voice.phase = (voice.phase + voice.increment) % DAWOL_TAU;
        if (voice.releasing) {
          voice.amp -= voice.release;
          if (voice.amp <= 0) {
            voice.amp = 0;
            voice.active = false;
          }
        }
      }
      track.left[index] = sample * track.gainLeft;
      track.right[index] = sample * track.gainRight;
    }
track.voices = track.voices.filter((voice) => voice.active);
    if (track.muted) {
      track.left.fill(0);
      track.right.fill(0);
    }
    track.chain.processBlock(track.left, track.right, frames);
    track.delay.process(track.left, track.right, frames);
  }

  renderInto(left, right, frames) {
    const count = Math.min(frames, DAWOL_BLOCK);
    left.fill(0);
    right.fill(0);
    if (this.finished) {
      return true;
    }
    for (const track of this.tracks) {
      this.renderTrack(track, count);
      for (let index = 0; index < count; index += 1) {
        left[index] += track.left[index];
        right[index] += track.right[index];
      }
    }
    this.masterChain.processBlock(left, right, count);
    const cap = this.ceiling;
    for (let index = 0; index < count; index += 1) {
      left[index] = Math.max(-cap, Math.min(cap, left[index] * this.masterGain));
      right[index] = Math.max(-cap, Math.min(cap, right[index] * this.masterGain));
    }
    this.position += count;
    if (this.position >= this.endFrame) {
      this.finished = true;
    }
    return this.finished;
  }

setParam(kind, index, value) {
    if (kind === 0 && this.tracks[index]) {
      this.tracks[index].gainDb = value;
      this.updateTrackGains(this.tracks[index]);
    } else if (kind === 1 && this.tracks[index]) {
      this.tracks[index].pan = Math.max(-1, Math.min(1, value));
      this.updateTrackGains(this.tracks[index]);
    } else if (kind === 2 && this.tracks[index]) {
      this.tracks[index].muted = value > 0.5;
      this.updateTrackGains(this.tracks[index]);
    } else if (kind === 3) {
      this.masterGain = dawolDbToGain(value);
    }
  }

  updateTrackGains(track) {
    const gain = track.muted ? 0 : dawolDbToGain(track.gainDb);
    const angle = ((Math.max(-1, Math.min(1, track.pan)) + 1) * Math.PI) / 4;
    track.gainLeft = gain * Math.cos(angle);
    track.gainRight = gain * Math.sin(angle);
  }

  applyParam(ring) {
    ring.drain((kind, index, value) => this.setParam(kind, index, value));
  }
}

function dawolCreateParamBuffer(capacity) {
  const entries = capacity || 1024;
  return new SharedArrayBuffer(16 + entries * 16);
}
