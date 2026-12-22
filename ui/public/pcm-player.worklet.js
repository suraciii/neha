// Streams Float32 mono PCM (24 kHz) queued by the page to the audio output.
// The script is served from the origin root so `worker-src 'self'` admits it;
// it has no imports, no top-level await, and no shared memory.
//
// The queue keeps a head index over its chunk list instead of shifting the
// array for every consumed chunk, and copies samples straight from the head
// chunk into the output channels. Rendering one quantum therefore allocates
// nothing and moves no array elements.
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
    // Index of the chunk being rendered; entries before it are consumed.
    this.head = 0;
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
        this.clearQueue();
        this.draining = false;
        this.drainId = null;
        this.port.postMessage({ type: "stopped" });
      }
    };
  }

  clearQueue() {
    // Emptying in place keeps the queue array itself allocated for the life of
    // the processor.
    this.chunks.length = 0;
    this.head = 0;
    this.offset = 0;
  }

  // Drops the consumed prefix. When the queue has fully drained the list is
  // emptied in place; for a consumer that lags far behind a fast producer the
  // remaining chunks are moved to the front before the consumed prefix would
  // keep the backing array growing.
  compact() {
    const chunks = this.chunks;
    if (this.head === 0) return;
    if (this.head >= chunks.length) {
      chunks.length = 0;
      this.head = 0;
      return;
    }
    if (this.head < 64 || this.head * 2 < chunks.length) return;
    chunks.copyWithin(0, this.head);
    chunks.length -= this.head;
    this.head = 0;
  }

  process(_inputs, outputs) {
    const channels = outputs?.[0] ?? [];
    const frames = channels.length > 0 ? channels[0].length : 0;

    // A drain that arrives with an empty queue (or after the quantum that
    // consumed the last chunk) means nothing is left to render. Reporting it
    // at the start of a later quantum lets the final samples play out first.
    if (this.draining && this.head >= this.chunks.length) {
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
    const chunks = this.chunks;
    while (written < frames && this.head < chunks.length) {
      const head = chunks[this.head];
      const available = head.length - this.offset;
      if (available <= 0) {
        chunks[this.head] = null;
        this.head += 1;
        this.offset = 0;
        continue;
      }
      const take = Math.min(available, frames - written);
      const from = this.offset;
      for (let channel = 0; channel < channels.length; channel += 1) {
        const output = channels[channel];
        for (let index = 0; index < take; index += 1) {
          output[written + index] = head[from + index];
        }
      }
      this.offset += take;
      written += take;
      if (this.offset >= head.length) {
        chunks[this.head] = null;
        this.head += 1;
        this.offset = 0;
      }
    }
    this.compact();
    return true;
  }
}

registerProcessor("neha-pcm-player", NehaPcmPlayerProcessor);
