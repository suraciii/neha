// Captures microphone Float32 mono audio and posts 16 kHz Int16LE PCM frames
// of 20 ms (320 samples, 640 bytes) plus the frame's RMS and peak level.
// The script is served from the origin root so `worker-src 'self'` admits it;
// it has no imports, no top-level await, and no shared memory.
//
// The page runs this in a 16 kHz AudioContext. A browser that ignores the
// requested rate is still handled: input at another rate is resampled here so
// every frame keeps the 16 kHz / 20 ms shape the voice session expects.
//
// Message protocol from the page:
//   { type: "reset" }                     drop the buffered partial frame
// Replies to the page:
//   { type: "level", rms, peak }          0..1 amplitude of one 20 ms frame
//   { type: "pcm", buffer: ArrayBuffer }  Int16LE samples, transferred

const TARGET_RATE = 16000;
const FRAME_MS = 20;
const FRAME_SAMPLES = (TARGET_RATE * FRAME_MS) / 1000;

class NehaPcmCaptureProcessor extends AudioWorkletProcessor {
  constructor() {
    super();
    this.rate =
      typeof sampleRate === "number" && Number.isFinite(sampleRate) && sampleRate > 0
        ? sampleRate
        : TARGET_RATE;
    this.step = this.rate / TARGET_RATE;
    this.input = new Float32Array(0);
    // Fractional read position into `input`, in input samples.
    this.position = 0;
    this.frame = new Float32Array(FRAME_SAMPLES);
    this.frameLength = 0;
    this.port.onmessage = (event) => {
      const message = event?.data;
      if (message && typeof message === "object" && message.type === "reset") {
        this.input = new Float32Array(0);
        this.position = 0;
        this.frameLength = 0;
      }
    };
  }

  append(samples) {
    if (samples.length === 0) return;
    const merged = new Float32Array(this.input.length + samples.length);
    merged.set(this.input, 0);
    merged.set(samples, this.input.length);
    this.input = merged;
  }

  // Drops input samples that lie before the read position so the buffer only
  // grows with the current process call.
  trim() {
    const consumed = Math.floor(this.position);
    if (consumed <= 0) return;
    if (consumed >= this.input.length) {
      this.input = new Float32Array(0);
      this.position = Math.max(0, this.position - consumed);
      return;
    }
    this.input = this.input.slice(consumed);
    this.position -= consumed;
  }

  emitFrame() {
    const frame = this.frame;
    let sum = 0;
    let peak = 0;
    const bytes = new ArrayBuffer(frame.length * 2);
    const view = new DataView(bytes);
    for (let index = 0; index < frame.length; index += 1) {
      const sample = Math.max(-1, Math.min(1, frame[index]));
      const magnitude = Math.abs(sample);
      if (magnitude > peak) peak = magnitude;
      sum += sample * sample;
      const value = sample < 0 ? sample * 0x8000 : sample * 0x7fff;
      view.setInt16(index * 2, Math.round(value), true);
    }
    const rms = Math.sqrt(sum / frame.length);
    this.frame = new Float32Array(FRAME_SAMPLES);
    this.frameLength = 0;
    this.port.postMessage({ type: "level", rms, peak });
    this.port.postMessage({ type: "pcm", buffer: bytes }, [bytes]);
  }

  push(sample) {
    this.frame[this.frameLength] = sample;
    this.frameLength += 1;
    if (this.frameLength === FRAME_SAMPLES) this.emitFrame();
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
    for (;;) {
      const index = Math.floor(this.position);
      const fraction = this.position - index;
      const needed = fraction === 0 ? index : index + 1;
      if (needed >= this.input.length) break;
      const first = this.input[index];
      const next = fraction === 0 ? first : this.input[index + 1];
      this.push(first + (next - first) * fraction);
      this.position += this.step;
    }
    this.trim();
    return true;
  }
}

registerProcessor("neha-pcm-capture", NehaPcmCaptureProcessor);
