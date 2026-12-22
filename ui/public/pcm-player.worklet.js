// Streams Float32 mono PCM (24 kHz) queued by the page to the audio output.
// The script is served from the origin root so `worker-src 'self'` admits it;
// it has no imports, no top-level await, and no shared memory.
//
// Message protocol from the page:
//   { type: "pcm", buffer: ArrayBuffer }  Float32 samples, transferred
//   { type: "drain", id? }                the stream has no more samples;
//                                         an optional id is echoed back
//   { type: "stop" }                      abandon everything now
// Replies to the page:
//   { type: "ended", id? }                the last queued sample has been rendered
//   { type: "stopped" }                   a stop request emptied the queue

class NehaPcmPlayerProcessor extends AudioWorkletProcessor {
  constructor() {
    super();
    this.chunks = [];
    this.offset = 0;
    this.draining = false;
    this.drainId = null;
    this.port.onmessage = (event) => {
      const message = event?.data;
      if (!message || typeof message !== "object") return;
      if (message.type === "pcm") {
        const buffer = message.buffer;
        if (!buffer || typeof buffer.byteLength !== "number") return;
        const samples = new Float32Array(buffer);
        if (samples.length > 0) {
          this.chunks.push(samples);
          this.draining = false;
          this.drainId = null;
        }
        return;
      }
      if (message.type === "drain") {
        this.draining = true;
        this.drainId = message.id === undefined ? null : message.id;
        return;
      }
      if (message.type === "stop") {
        this.chunks = [];
        this.offset = 0;
        this.draining = false;
        this.drainId = null;
        this.port.postMessage({ type: "stopped" });
      }
    };
  }

  process(_inputs, outputs) {
    const channels = outputs?.[0] ?? [];
    const frames = channels.length > 0 ? channels[0].length : 0;

    // A drain that arrives with an empty queue (or after the quantum that
    // consumed the last chunk) means nothing is left to render. Reporting it
    // at the start of a later quantum lets the final samples play out first.
    if (this.draining && this.chunks.length === 0) {
      this.draining = false;
      const id = this.drainId;
      this.drainId = null;
      if (id === null || id === undefined) {
        this.port.postMessage({ type: "ended" });
      } else {
        this.port.postMessage({ type: "ended", id });
      }
    }

    if (frames === 0) return true;
    for (let channel = 0; channel < channels.length; channel += 1) {
      channels[channel].fill(0);
    }

    let written = 0;
    while (written < frames && this.chunks.length > 0) {
      const head = this.chunks[0];
      const available = head.length - this.offset;
      if (available <= 0) {
        this.chunks.shift();
        this.offset = 0;
        continue;
      }
      const take = Math.min(available, frames - written);
      const slice = head.subarray(this.offset, this.offset + take);
      for (let channel = 0; channel < channels.length; channel += 1) {
        channels[channel].set(slice, written);
      }
      this.offset += take;
      written += take;
      if (this.offset >= head.length) {
        this.chunks.shift();
        this.offset = 0;
      }
    }
    return true;
  }
}

registerProcessor("neha-pcm-player", NehaPcmPlayerProcessor);
