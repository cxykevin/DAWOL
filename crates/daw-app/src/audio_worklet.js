// SPDX-License-Identifier: AGPL-3.0-or-later
// AudioWorklet bridge for DAWOL.
//
// Two modes are supported:
//   * realtime: 128-frame blocks rendered by the Rust-mirroring DSP in
//     `audio_worklet_dsp.js` (sine instruments, insert FX, per-track PDC,
//     master chain, limiter and lock-free SharedArrayBuffer parameters).
//   * pcm: legacy transfer of Rust-rendered PCM (SF2 projects and fallback).
//
// The processor never touches the main thread while rendering.

class DawolPlayer extends AudioWorkletProcessor {
  constructor() {
    super();
    this.mode = "idle";
    this.engine = null;
    this.samples = null;
    this.frame = 0;
    this.chunks = [];
    this.pcmPosition = 0;
    this.streamEnded = false;
    this.positionBlock = 0;
    this.playing = false;
    this.paramBuffer = null;
    this.paramRing = null;
    this.port.onmessage = (event) => this.onMessage(event.data);
  }

  onMessage(message) {
    if (message === "stop") {
      this.playing = false;
      this.mode = "idle";
      this.engine = null;
      this.samples = null;
      this.chunks = [];
      this.streamEnded = false;
      return;
    }
    if (!message || typeof message !== "object") {
      return;
    }
    if (message.type === "play") {
      this.samples = message.samples;
      this.frame = Number(message.frame) || 0;
      this.chunks = [{ samples: message.samples, frame: this.frame }];
      this.pcmPosition = this.frame;
      this.streamEnded = message.end === true;
      this.positionBlock = 0;
      this.mode = "pcm";
      this.playing = true;
      return;
    }
    if (message.type === "append") {
      if (this.mode !== "pcm") {
        return;
      }
      this.chunks.push({ samples: message.samples, frame: 0 });
      if (message.end === true) {
        this.streamEnded = true;
      }
      this.playing = true;
      return;
    }
    if (message.type === "realtime") {
      try {
        const project = typeof message.project === "string" ? JSON.parse(message.project) : message.project;
        this.engine = new DawolRealtimeEngine(project, message.sampleRate || sampleRate, message.startTick || 0, message.startFrame);
        this.mode = "realtime";
        this.playing = true;
        this.positionBlock = 0;
        // A SharedArrayBuffer parameter ring is optional: browsers without
        // cross-origin isolation fall back to structured-cloned `param`
        // messages, which the engine applies at the next 128-frame boundary.
        try {
          if (typeof SharedArrayBuffer !== "undefined") {
            this.paramBuffer = dawolCreateParamBuffer(1024);
            this.paramRing = new DawolParamRing(this.paramBuffer, 1024);
            this.port.postMessage({ type: "param-sab", buffer: this.paramBuffer });
          }
        } catch (error) {
          this.paramBuffer = null;
          this.paramRing = null;
        }
        this.port.postMessage({ type: "started", mode: "realtime" });
      } catch (error) {
        this.mode = "idle";
        this.playing = false;
        this.port.postMessage({ type: "error", message: String(error) });
      }
      return;
    }
    if (message.type === "project" && this.engine) {
      try {
        const project = typeof message.project === "string" ? JSON.parse(message.project) : message.project;
        const position = this.engine.position;
        this.engine = new DawolRealtimeEngine(project, this.engine.sampleRate, 0, position);
        this.positionBlock = 0;
      } catch (error) {
        this.port.postMessage({ type: "error", message: String(error) });
      }
      return;
    }
    if (message.type === "param" && this.engine) {
      if (this.paramRing) {
        this.paramRing.push(message.kind, message.index, message.value);
      } else {
        this.engine.setParam(message.kind, message.index, message.value);
      }
    }
  }

  process(_inputs, outputs) {
    const output = outputs[0];
    if (!output || output.length === 0) {
      return true;
    }
    const left = output[0];
    const right = output.length > 1 ? output[1] : output[0];
    left.fill(0);
    if (right !== left) {
      right.fill(0);
    }
    if (!this.playing) {
      return true;
    }
    if (this.mode === "realtime" && this.engine) {
      if (this.paramRing) {
        this.engine.applyParam(this.paramRing);
      }
      const frames = Math.min(left.length, DAWOL_BLOCK);
      const ended = this.engine.renderInto(this.engine.left, this.engine.right, frames);
      for (let index = 0; index < frames; index += 1) {
        left[index] = this.engine.left[index];
        right[index] = this.engine.right[index];
      }
      this.positionBlock += 1;
      if (this.positionBlock % 375 === 0) {
        this.port.postMessage({ type: "position", frame: this.engine.position });
      }
      if (ended) {
        this.playing = false;
        this.mode = "idle";
        this.port.postMessage({ type: "ended", frame: this.engine.position });
      }
      return true;
    }
    if (this.mode === "pcm") {
      let out = 0;
      while (out < left.length && this.chunks.length > 0) {
        const chunk = this.chunks[0];
        const totalFrames = Math.floor(chunk.samples.length / 2);
        while (out < left.length && chunk.frame < totalFrames) {
          left[out] = chunk.samples[chunk.frame * 2];
          right[out] = chunk.samples[chunk.frame * 2 + 1];
          chunk.frame += 1;
          this.pcmPosition += 1;
          out += 1;
        }
        if (chunk.frame >= totalFrames) {
          this.chunks.shift();
        }
      }
      this.positionBlock += 1;
      if (this.positionBlock % 375 === 0) {
        this.port.postMessage({ type: "position", frame: this.pcmPosition });
      }
      if (this.chunks.length === 0 && this.streamEnded) {
        this.playing = false;
        this.mode = "idle";
        this.port.postMessage({ type: "ended", frame: this.pcmPosition });
      }
    }
    return true;
  }
}

registerProcessor("dawol-player", DawolPlayer);
