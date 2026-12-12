#!/usr/bin/env node
// SPDX-License-Identifier: AGPL-3.0-or-later
// Deterministic smoke tests for the AudioWorklet real-time DSP core.

import assert from "node:assert/strict";
import fs from "node:fs";
import vm from "node:vm";

const source = fs.readFileSync(new URL("../crates/daw-app/src/audio_worklet_dsp.js", import.meta.url), "utf8");
const context = vm.createContext({
  SharedArrayBuffer,
  Float32Array,
  Int32Array,
  Atomics,
  Math,
  Number,
  console,
});
vm.runInContext(
  `${source}\nthis.DawolRealtimeEngine = DawolRealtimeEngine; this.DawolParamRing = DawolParamRing; this.dawolCreateParamBuffer = dawolCreateParamBuffer;`,
  context,
);
const { DawolRealtimeEngine, DawolParamRing, dawolCreateParamBuffer } = context;

function project({ effects = [], note = true, gain = 0 } = {}) {
  return {
    tempo: { ppq: 960, segments: [{ tick: 0, bpm: 120 }] },
    master: { gain_db: 0, limiter_ceiling_db: -0.3, effects: [] },
    tracks: [
      {
        type: "midi",
        gain_db: gain,
        pan: 0,
        mute: false,
        solo: false,
        effects,
        clips: [
          {
            start: 0,
            length: 3840,
            gain_db: 0,
            notes: note ? [{ pitch: 69, tick: 0, dur: 960, velocity: 100 }] : [],
          },
        ],
      },
    ],
  };
}

function render(engine, blocks) {
  const left = new Float32Array(128);
  const right = new Float32Array(128);
  let peak = 0;
  for (let block = 0; block < blocks; block += 1) {
    engine.renderInto(left, right, 128);
    for (let index = 0; index < 128; index += 1) {
      peak = Math.max(peak, Math.abs(left[index]), Math.abs(right[index]));
    }
  }
  return peak;
}

// A 120 BPM project starts at tick 0 and should produce audible sine output.
const plain = new DawolRealtimeEngine(project(), 48000, 0);
const peak = render(plain, 4);
assert.ok(peak > 0.01, `expected audible sine, peak=${peak}`);

// Master limiter must not exceed its ceiling.
const limited = new DawolRealtimeEngine(
  {
    ...project({ gain: 24 }),
    master: {
      gain_db: 24,
      limiter_ceiling_db: -6,
      effects: [{ type: "limiter", enabled: true, ceiling_db: -6, lookahead_ms: 5, release_ms: 20 }],
    },
  },
  48000,
  0,
);
const limitedPeak = render(limited, 80);
assert.ok(limitedPeak <= 10 ** (-6 / 20) + 1e-4, `limiter peak ${limitedPeak}`);

// Per-track limiter latency is reported and compensated by the track delay line.
const latencyProject = project({ effects: [{ type: "limiter", enabled: true, ceiling_db: -3, lookahead_ms: 2, release_ms: 20 }] });
const latencyEngine = new DawolRealtimeEngine(latencyProject, 48000, 0);
assert.equal(latencyEngine.tracks[0].chain.latency, 96);
assert.equal(latencyEngine.tracks[0].delay.delay, 0);

// Seek into the middle of a note: the engine must start with an active note.
const seek = new DawolRealtimeEngine(project(), 48000, 240);
const seekPeak = render(seek, 4);
assert.ok(seekPeak > 0.01, `seek into note should be audible, peak=${seekPeak}`);

// Lock-free parameter ring: FIFO, wrap and drop accounting.
const buffer = dawolCreateParamBuffer(4);
const ring = new DawolParamRing(buffer, 4);
for (let index = 0; index < 4; index += 1) {
  assert.equal(ring.push(0, index, index + 0.5), true);
}
assert.equal(ring.push(0, 99, 1), false);
const seen = [];
ring.drain((kind, index, value) => seen.push([kind, index, value]));
assert.deepEqual(seen, [
  [0, 0, 0.5],
  [0, 1, 1.5],
  [0, 2, 2.5],
  [0, 3, 3.5],
]);
assert.equal(ring.dropped(), 1);
assert.equal(ring.push(1, 2, -1), true);
const applied = new DawolRealtimeEngine(project(), 48000, 0);
applied.applyParam(ring);
assert.equal(applied.tracks[2], undefined);

// The bridge itself must render a 128-frame block, not just sequence PCM.
const workletSource = fs.readFileSync(new URL("../crates/daw-app/src/audio_worklet.js", import.meta.url), "utf8");
class FakeProcessor {
  constructor() {
    this.port = {
      onmessage: null,
      postMessage: (message) => this.messages.push(message),
    };
    this.messages = [];
  }
}
let registered = null;
const bridgeContext = vm.createContext({
  AudioWorkletProcessor: FakeProcessor,
  registerProcessor: (_name, processor) => {
    registered = processor;
  },
  sampleRate: 48000,
  SharedArrayBuffer,
  Float32Array,
  Int32Array,
  Atomics,
  Math,
  Number,
  JSON,
  console,
});
vm.runInContext(`${source}\n${workletSource}`, bridgeContext);
assert.ok(registered, "worklet processor should register");
const processor = new registered();
processor.onMessage({ type: "realtime", project: JSON.stringify(project()), sampleRate: 48000, startTick: 0 });
const bridgeLeft = new Float32Array(128);
const bridgeRight = new Float32Array(128);
processor.process([], [[bridgeLeft, bridgeRight]]);
let bridgePeak = 0;
for (let index = 0; index < 128; index += 1) {
  bridgePeak = Math.max(bridgePeak, Math.abs(bridgeLeft[index]), Math.abs(bridgeRight[index]));
}
assert.ok(bridgePeak > 0.01, `worklet bridge peak=${bridgePeak}`);

// PCM streaming: a non-final chunk keeps the processor alive, and an appended
// final chunk is played before the worklet reports `ended`.
const pcm = new registered();
const firstChunk = new Float32Array(256).fill(0.25);
const secondChunk = new Float32Array(256).fill(0.5);
const pcmLeft = new Float32Array(128);
const pcmRight = new Float32Array(128);
pcm.onMessage({ type: "play", samples: firstChunk, end: false });
pcm.process([], [[pcmLeft, pcmRight]]);
assert.ok(Math.abs(pcmLeft[0] - 0.25) < 1e-6, `first chunk ${pcmLeft[0]}`);
assert.equal(pcm.messages.some((message) => message.type === "ended"), false);
pcm.onMessage({ type: "append", samples: secondChunk, end: true });
pcm.process([], [[pcmLeft, pcmRight]]);
assert.ok(Math.abs(pcmLeft[0] - 0.5) < 1e-6, `appended chunk ${pcmLeft[0]}`);
assert.equal(pcm.messages.some((message) => message.type === "ended"), true);

console.log("worklet DSP tests passed");
