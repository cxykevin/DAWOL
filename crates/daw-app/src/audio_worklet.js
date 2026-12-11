// SPDX-License-Identifier: AGPL-3.0-or-later
// Minimal AudioWorklet transport for PCM rendered by daw-audio-host.
// The DSP stays in Rust/offline; this processor only sequences interleaved
// stereo samples without touching the main thread.

class DawolPlayer extends AudioWorkletProcessor {
  constructor() {
    super();
    this.samples = null;
    this.frame = 0;
    this.playing = false;
    this.port.onmessage = (event) => {
      const message = event.data;
      if (message === "stop") {
        this.playing = false;
        return;
      }
      if (!message || message.type !== "play") {
        return;
      }
      this.samples = message.samples;
      this.frame = Number(message.frame) || 0;
      this.playing = true;
    };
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
    if (!this.playing || !this.samples) {
      return true;
    }
    const totalFrames = Math.floor(this.samples.length / 2);
    for (let index = 0; index < left.length && this.frame < totalFrames; index += 1) {
      left[index] = this.samples[this.frame * 2];
      right[index] = this.samples[this.frame * 2 + 1];
      this.frame += 1;
    }
    if (this.frame >= totalFrames) {
      this.playing = false;
      this.port.postMessage({ type: "ended" });
    }
    return true;
  }
}

registerProcessor("dawol-player", DawolPlayer);
