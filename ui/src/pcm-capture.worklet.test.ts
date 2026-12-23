import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { runInNewContext } from "node:vm";
import { describe, expect, it, vi } from "vitest";

const SOURCE = readFileSync(resolve(process.cwd(), "public", "pcm-capture.worklet.js"), "utf8");

interface Processor {
  port: {
    onmessage: ((event: { data: unknown }) => void) | null;
    postMessage: (message: unknown, transfer?: unknown[]) => void;
  };
  process: (inputs: unknown[]) => boolean;
}

interface CapturedFrame {
  rms: number;
  peak: number;
  bytes: ArrayBuffer;
}

interface Allocations {
  float32: number;
  int16: number;
  arrayBuffer: number;
  dataView: number;
}

function loadProcessor(sampleRate = 16000): {
  name: string;
  processor: Processor;
  frames: CapturedFrame[];
  allocations: Allocations;
  postMessage: ReturnType<typeof vi.fn>;
  resetAllocations: () => void;
} {
  const allocations: Allocations = { float32: 0, int16: 0, arrayBuffer: 0, dataView: 0 };
  const frames: CapturedFrame[] = [];
  // The real port structured-clones the payload synchronously; copy the bytes
  // here so the reused sender buffer cannot change a message already sent.
  const postMessage = vi.fn(
    (message: { type?: string; rms?: number; peak?: number; buffer?: ArrayBuffer }) => {
      if (message?.type !== "frame") return;
      frames.push({
        rms: message.rms as number,
        peak: message.peak as number,
        bytes: (message.buffer as ArrayBuffer).slice(0),
      });
    },
  );
  let registered: { name: string; ctor: new () => Processor } | null = null;
  const registerProcessor = vi.fn((name: string, ctor: new () => Processor) => {
    registered = { name, ctor };
  });
  class BaseAudioWorkletProcessor {
    port = { onmessage: null as Processor["port"]["onmessage"], postMessage };
  }
  // Count every array/buffer/view the worklet constructs in its own realm.
  // These stay constructors because the worklet calls them with `new`.
  function CountingFloat32Array(...args: unknown[]): Float32Array {
    allocations.float32 += 1;
    return Reflect.construct(Float32Array, args) as Float32Array;
  }
  function CountingInt16Array(...args: unknown[]): Int16Array {
    allocations.int16 += 1;
    return Reflect.construct(Int16Array, args) as Int16Array;
  }
  function CountingArrayBuffer(...args: unknown[]): ArrayBuffer {
    allocations.arrayBuffer += 1;
    return Reflect.construct(ArrayBuffer, args) as ArrayBuffer;
  }
  function CountingDataView(...args: unknown[]): DataView {
    allocations.dataView += 1;
    return Reflect.construct(DataView, args) as DataView;
  }
  runInNewContext(SOURCE, {
    AudioWorkletProcessor: BaseAudioWorkletProcessor,
    registerProcessor,
    sampleRate,
    Float32Array: CountingFloat32Array as unknown as typeof Float32Array,
    Int16Array: CountingInt16Array as unknown as typeof Int16Array,
    ArrayBuffer: CountingArrayBuffer as unknown as typeof ArrayBuffer,
    DataView: CountingDataView as unknown as typeof DataView,
    Math,
    Number,
  });
  if (registered === null) throw new Error("the worklet registered no processor");
  const entry: { name: string; ctor: new () => Processor } = registered;
  return {
    name: entry.name,
    processor: new entry.ctor(),
    frames,
    allocations,
    postMessage,
    resetAllocations: () => {
      allocations.float32 = 0;
      allocations.int16 = 0;
      allocations.arrayBuffer = 0;
      allocations.dataView = 0;
    },
  };
}

function feed(processor: Processor, samples: number[]): void {
  processor.process([[new Float32Array(samples)]]);
}

// Feeds `total` samples the way the audio thread does: one render quantum at
// a time, so the resampler trims its ring at every 128-sample boundary.
function feedQuanta(processor: Processor, total: number): void {
  for (let offset = 0; offset < total; offset += 128) {
    feed(processor, new Array(Math.min(128, total - offset)).fill(0.25));
  }
}

function int16(data: ArrayBuffer): number[] {
  const view = new DataView(data);
  const samples: number[] = [];
  for (let offset = 0; offset + 1 < data.byteLength; offset += 2) {
    samples.push(view.getInt16(offset, true));
  }
  return samples;
}

describe("PCM capture worklet", () => {
  it("registers the neha-pcm-capture processor", () => {
    const { name } = loadProcessor();
    expect(name).toBe("neha-pcm-capture");
  });

  it("posts level and PCM together as one 20 ms frame message of 320 Int16LE samples", () => {
    const { processor, frames, postMessage } = loadProcessor();
    feed(processor, new Array(320).fill(0.5));

    expect(postMessage).toHaveBeenCalledTimes(1);
    expect(postMessage.mock.calls[0]).toHaveLength(1);
    expect(frames).toHaveLength(1);
    const frame = frames[0];
    expect(frame?.rms).toBeCloseTo(0.5, 5);
    expect(frame?.peak).toBeCloseTo(0.5, 5);
    expect(frame?.bytes.byteLength).toBe(640);
    const samples = int16(frame?.bytes as ArrayBuffer);
    expect(samples).toHaveLength(320);
    expect(samples[0]).toBe(Math.round(0.5 * 0x7fff));
    expect(samples[319]).toBe(Math.round(0.5 * 0x7fff));
  });

  it("carries partial input across process quanta and writes little-endian bytes", () => {
    const { processor, frames } = loadProcessor();
    // Two full 128-sample render quanta plus 64 samples make exactly 320.
    feed(processor, new Array(128).fill(0));
    feed(processor, new Array(128).fill(0));
    expect(frames).toHaveLength(0);
    feed(processor, new Array(64).fill(0));
    expect(frames).toHaveLength(1);

    // A known sample proves the byte order: 0x0201 little-endian is [0x01, 0x02].
    const { processor: second, frames: secondFrames } = loadProcessor();
    const samples = new Array(320).fill(0);
    samples[0] = 0x0201 / 0x7fff;
    feed(second, samples);
    const bytes = new Uint8Array(secondFrames[0]?.bytes as ArrayBuffer);
    expect(Array.from(bytes.slice(0, 2))).toEqual([0x01, 0x02]);

    // Clamping at both Int16 ends.
    const { processor: third, frames: thirdFrames } = loadProcessor();
    feed(third, new Array(320).fill(-1));
    expect(int16(thirdFrames[0]?.bytes as ArrayBuffer)[0]).toBe(-32768);
    const { processor: fourth, frames: fourthFrames } = loadProcessor();
    feed(fourth, new Array(320).fill(1));
    expect(int16(fourthFrames[0]?.bytes as ArrayBuffer)[0]).toBe(32767);
  });

  it("reports zero energy for a silent frame and resets its partial frame on request", () => {
    const { processor, frames } = loadProcessor();
    feed(processor, new Array(320).fill(0));
    expect(frames[0]?.rms).toBe(0);
    expect(frames[0]?.peak).toBe(0);

    // A partial frame that is reset never turns into a quiet tail frame.
    feed(processor, new Array(100).fill(0.25));
    processor.port.onmessage?.({ data: { type: "reset" } });
    feed(processor, new Array(319).fill(0.25));
    expect(frames).toHaveLength(1);
    feed(processor, new Array(1).fill(0.25));
    expect(frames).toHaveLength(2);

    // A reset also drops the resampling path's partial output.
    const resampled = loadProcessor(48000);
    feed(resampled.processor, new Array(480).fill(0.5));
    expect(resampled.frames).toHaveLength(0);
    resampled.processor.port.onmessage?.({ data: { type: "reset" } });
    feed(resampled.processor, new Array(480).fill(0.5));
    expect(resampled.frames).toHaveLength(0);
    feed(resampled.processor, new Array(480).fill(0.5));
    expect(resampled.frames).toHaveLength(1);
  });

  it("does not emit frames when no microphone input arrives", () => {
    const { processor, postMessage } = loadProcessor();
    processor.process([]);
    processor.process([[]]);
    expect(postMessage).not.toHaveBeenCalled();

    // Unknown page messages are ignored.
    processor.port.onmessage?.({ data: { type: "unknown" } });
    processor.port.onmessage?.({ data: null });
    expect(postMessage).not.toHaveBeenCalled();
  });

  it("resamples a hardware-rate context to 16 kHz frames", () => {
    // 48 kHz delivers 960 samples per 20 ms; the worklet emits one 320-sample
    // 16 kHz frame for them, whether they arrive as one block or as quanta.
    const { processor, frames } = loadProcessor(48000);
    feed(processor, new Array(480).fill(0.25));
    expect(frames).toHaveLength(0);
    feed(processor, new Array(480).fill(0.25));
    expect(frames).toHaveLength(1);
    const samples = int16(frames[0]?.bytes as ArrayBuffer);
    expect(samples).toHaveLength(320);
    expect(samples[0]).toBe(Math.round(0.25 * 0x7fff));
    expect(samples[319]).toBe(Math.round(0.25 * 0x7fff));

    const block = loadProcessor(48000);
    feed(block.processor, new Array(960).fill(0.25));
    expect(block.frames).toHaveLength(1);
    expect(int16(block.frames[0]?.bytes as ArrayBuffer)[0]).toBe(Math.round(0.25 * 0x7fff));

    // Linear interpolation between two samples in a 1.5x context (24 kHz):
    // output 1 reads position 1.5 between source samples 1 and 2.
    const { processor: two, frames: twoFrames } = loadProcessor(24000);
    const wave = new Array(480).fill(0);
    for (let index = 0; index < wave.length; index += 1) wave[index] = index % 2 === 0 ? 0 : 0.5;
    feed(two, wave);
    expect(twoFrames).toHaveLength(1);
    const interpolated = int16(twoFrames[0]?.bytes as ArrayBuffer);
    expect(interpolated[0]).toBe(0);
    // Position 1.5 lands halfway between 0.5 and 0.
    expect(interpolated[1]).toBe(Math.round(0.25 * 0x7fff));
  });

  it("streams a block larger than its input ring without dropping frames", () => {
    // 5000 samples at 48 kHz is well past the preallocated ring, so the
    // resampler passes it through in chunks; a steady signal must still fill
    // complete 320-sample frames.
    const { processor, frames } = loadProcessor(48000);
    feed(processor, new Array(5000).fill(0.25));
    expect(frames).toHaveLength(5);
    for (const frame of frames) {
      expect(frame.rms).toBeCloseTo(0.25, 5);
      expect(frame.peak).toBeCloseTo(0.25, 5);
      const samples = int16(frame.bytes);
      expect(samples).toHaveLength(320);
      expect(samples[0]).toBe(Math.round(0.25 * 0x7fff));
      expect(samples[319]).toBe(Math.round(0.25 * 0x7fff));
    }
  });

  it("emits exactly 16,000 samples per second at 48 kHz and 44.1 kHz", () => {
    // 48 kHz delivers 48,000 samples per second; the worklet must emit
    // exactly 16,000 16 kHz samples (50 frames) with no +0.78% drift. The
    // extra 640 samples would complete a 51st frame if the trim dropped the
    // ring's fractional overshoot.
    const at48 = loadProcessor(48000);
    feedQuanta(at48.processor, 48000);
    expect(at48.frames).toHaveLength(50);
    expect(at48.frames.reduce((count, frame) => count + int16(frame.bytes).length, 0)).toBe(16000);
    feedQuanta(at48.processor, 640);
    expect(at48.frames).toHaveLength(50);

    // 44.1 kHz delivers 44,100 samples per second; the non-integer rate ratio
    // still emits 16,000 samples within one sample, and the extra 820 samples
    // do not complete a 51st frame.
    const at44 = loadProcessor(44100);
    feedQuanta(at44.processor, 44100);
    expect(at44.frames).toHaveLength(50);
    const samples44 = at44.frames.reduce((count, frame) => count + int16(frame.bytes).length, 0);
    expect(Math.abs(samples44 - 16000)).toBeLessThanOrEqual(1);
    feedQuanta(at44.processor, 820);
    expect(at44.frames).toHaveLength(50);
  });

  it("posts a distinct snapshot for every frame while reusing its buffers", () => {
    const { processor, frames } = loadProcessor();
    const levels = [0.1, 0.2, 0.3, 0.4];
    for (const level of levels) feed(processor, new Array(320).fill(level));
    expect(frames).toHaveLength(levels.length);
    for (const [index, level] of levels.entries()) {
      const frame = frames[index];
      expect(frame?.rms).toBeCloseTo(level, 5);
      expect(int16(frame?.bytes as ArrayBuffer)[0]).toBe(Math.round(Math.fround(level) * 0x7fff));
    }
  });

  it("allocates no array, buffer, or view on the audio thread while streaming", () => {
    const direct = loadProcessor();
    direct.resetAllocations();
    for (let frame = 0; frame < 20; frame += 1) feed(direct.processor, new Array(320).fill(0.5));
    expect(direct.frames).toHaveLength(20);
    expect(direct.postMessage).toHaveBeenCalledTimes(20);
    expect(direct.allocations).toEqual({ float32: 0, int16: 0, arrayBuffer: 0, dataView: 0 });

    const resampled = loadProcessor(48000);
    resampled.resetAllocations();
    for (let quantum = 0; quantum < 300; quantum += 1) {
      feed(resampled.processor, new Array(128).fill(0.25));
    }
    expect(resampled.frames.length).toBeGreaterThan(0);
    expect(resampled.postMessage).toHaveBeenCalledTimes(resampled.frames.length);
    expect(resampled.allocations).toEqual({ float32: 0, int16: 0, arrayBuffer: 0, dataView: 0 });
  });

  it("stays a classic worklet script with no imports, awaits, or shared memory", () => {
    const code = SOURCE.replace(/\/\*[\s\S]*?\*\//g, "").replace(/\/\/.*$/gm, "");
    expect(code).not.toMatch(/\bimport\b/);
    expect(code).not.toMatch(/\bawait\b/);
    expect(code).not.toContain("SharedArrayBuffer");
  });
});
