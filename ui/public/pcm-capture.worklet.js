// Captures microphone Float32 mono audio and posts 16 kHz Int16LE PCM frames
// of 20 ms (320 samples, 640 bytes) together with the frame's RMS and peak
// level in one message. The script is served from the origin root so
// `worker-src 'self'` admits it; it has no imports, no top-level await, and no
// shared memory.
//
// The page runs this in a 16 kHz AudioContext. A browser that ignores the
// requested rate is still handled: input at another rate is resampled here so
// every frame keeps the 16 kHz / 20 ms shape the voice session expects.
//
// Every buffer the processor uses lives as long as the processor: an input
// ring for the resampling path, one output buffer and view for the frame being
// filled, and one message object. No array, view, or buffer is allocated on
// the audio thread after construction.
//
// Message protocol from the page:
//   { type: "reset" }                     drop the buffered partial frame
// Message to the page:
//   { type: "frame", rms, peak, buffer }  one 20 ms frame of Int16LE samples
//                                         (buffer is a structured clone)

const TARGET_RATE = 16000;
const FRAME_MS = 20;
const FRAME_SAMPLES = (TARGET_RATE * FRAME_MS) / 1000;
const FRAME_BYTES = FRAME_SAMPLES * 2;
// The ring only holds input waiting for interpolation, so it must cover one
// render quantum (128 frames) plus the one-sample lookahead. A power of two
// lets the index arithmetic use a mask; oversized quanta are streamed in
// chunks instead of exceeding it.
const INPUT_CAPACITY = 2048;
const INPUT_MASK = INPUT_CAPACITY - 1;

class NehaPcmCaptureProcessor extends AudioWorkletProcessor {
  constructor() {
    super();
    this.rate =
      typeof sampleRate === "number" && Number.isFinite(sampleRate) && sampleRate > 0
        ? sampleRate
        : TARGET_RATE;
    this.step = this.rate / TARGET_RATE;
    // Input ring for the resampling path: the pending samples occupy
    // [inputStart, inputStart + inputCount) in ring order, and `position` is
    // the fractional read position relative to the first pending sample.
    this.inputRing = new Float32Array(INPUT_CAPACITY);
    this.inputStart = 0;
    this.inputCount = 0;
    this.position = 0;
    // The frame being filled. Samples are quantized as they arrive, so the
    // completed frame never needs a Float32 copy.
    this.frameBytes = new ArrayBuffer(FRAME_BYTES);
    this.frameView = new DataView(this.frameBytes);
    this.frameLength = 0;
    this.levelSum = 0;
    this.peak = 0;
    // One reused message. postMessage clones the payload synchronously, so
    // filling the next frame after the call cannot change the message sent.
    this.frame = { type: "frame", rms: 0, peak: 0, buffer: this.frameBytes };
    this.port.onmessage = (event) => {
      const message = event?.data;
      if (message && typeof message === "object" && message.type === "reset") this.reset();
    };
  }

  reset() {
    this.inputStart = 0;
    this.inputCount = 0;
    this.position = 0;
    this.frameLength = 0;
    this.levelSum = 0;
    this.peak = 0;
  }

  // Writes `samples` into the ring and consumes as much as the read position
  // can interpolate. A normal 128-frame render quantum fits in a single pass;
  // larger input is streamed through the ring in chunks.
  append(samples) {
    let offset = 0;
    while (offset < samples.length) {
      if (this.inputCount === INPUT_CAPACITY) this.resample();
      const free = INPUT_CAPACITY - this.inputCount;
      const take = Math.min(free, samples.length - offset);
      let write = (this.inputStart + this.inputCount) & INPUT_MASK;
      for (let index = 0; index < take; index += 1) {
        this.inputRing[write] = samples[offset + index];
        write = (write + 1) & INPUT_MASK;
      }
      this.inputCount += take;
      offset += take;
      this.resample();
    }
  }

  // Linear interpolation from the ring at `position`, then discards the
  // consumed head so the ring only keeps the unconsumed tail (at most one
  // sample).
  resample() {
    const count = this.inputCount;
    const ring = this.inputRing;
    const start = this.inputStart;
    for (;;) {
      const index = Math.floor(this.position);
      const fraction = this.position - index;
      const needed = fraction === 0 ? index : index + 1;
      if (needed >= count) break;
      const first = ring[(start + index) & INPUT_MASK];
      const next = fraction === 0 ? first : ring[(start + index + 1) & INPUT_MASK];
      this.push(first + (next - first) * fraction);
      this.position += this.step;
    }
    this.trim();
  }

  trim() {
    const consumed = Math.floor(this.position);
    if (consumed <= 0) return;
    if (consumed >= this.inputCount) {
      // The whole ring is consumed. Keep the read position's overshoot past
      // the dropped samples relative to the next sample that will arrive, not
      // relative to the first one the ring held.
      this.position = Math.max(0, this.position - this.inputCount);
      this.inputStart = 0;
      this.inputCount = 0;
      return;
    }
    this.inputStart = (this.inputStart + consumed) & INPUT_MASK;
    this.inputCount -= consumed;
    this.position -= consumed;
  }

  // Quantizes one 16 kHz sample and folds it into the pending frame. Clamping
  // and the level math run once, on the same single-precision value the former
  // Float32 frame held, so the bytes and levels stay identical.
  push(sample) {
    const value = Math.fround(sample);
    const clamped = value < -1 ? -1 : value > 1 ? 1 : value;
    const magnitude = clamped < 0 ? -clamped : clamped;
    if (magnitude > this.peak) this.peak = magnitude;
    this.levelSum += clamped * clamped;
    const quantized = clamped < 0 ? clamped * 0x8000 : clamped * 0x7fff;
    this.frameView.setInt16(this.frameLength * 2, Math.round(quantized), true);
    this.frameLength += 1;
    if (this.frameLength === FRAME_SAMPLES) this.emitFrame();
  }

  emitFrame() {
    const message = this.frame;
    message.rms = Math.sqrt(this.levelSum / FRAME_SAMPLES);
    message.peak = this.peak;
    // No transfer list: the port clones the buffer, so the receiver gets its
    // own ArrayBuffer and this one is free for the next frame immediately.
    this.port.postMessage(message);
    this.frameLength = 0;
    this.levelSum = 0;
    this.peak = 0;
  }

  process(inputs) {
    const input = inputs && inputs[0] && inputs[0][0];
    if (!input || input.length === 0) return true;

    // The direct path keeps 16 kHz input sample-exact; the resampling path is
    // only for a browser that gave the context another hardware rate.
    if (this.step === 1) {
      for (let index = 0; index < input.length; index += 1) this.push(input[index]);
      return true;
    }

    this.append(input);
    return true;
  }
}

registerProcessor("neha-pcm-capture", NehaPcmCaptureProcessor);
