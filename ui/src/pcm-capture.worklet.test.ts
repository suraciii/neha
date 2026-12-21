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

function loadProcessor(sampleRate = 16000): {
  name: string;
  processor: Processor;
  postMessage: ReturnType<typeof vi.fn>;
} {
  const postMessage = vi.fn();
  let registered: { name: string; ctor: new () => Processor } | null = null;
  const registerProcessor = vi.fn((name: string, ctor: new () => Processor) => {
    registered = { name, ctor };
  });
  class BaseAudioWorkletProcessor {
    port = { onmessage: null as Processor["port"]["onmessage"], postMessage };
  }
  runInNewContext(SOURCE, {
    AudioWorkletProcessor: BaseAudioWorkletProcessor,
    registerProcessor,
    sampleRate,
    Float32Array,
    ArrayBuffer,
    DataView,
    Math,
    Number,
  });
  if (registered === null) throw new Error("the worklet registered no processor");
  const entry: { name: string; ctor: new () => Processor } = registered;
  return { name: entry.name, processor: new entry.ctor(), postMessage };
}

function feed(processor: Processor, samples: number[]): void {
  processor.process([[new Float32Array(samples)]]);
}

function frames(postMessage: ReturnType<typeof vi.fn>): Array<{
  type: string;
  rms?: number;
  peak?: number;
  buffer?: ArrayBuffer;
}> {
  return postMessage.mock.calls
    .map(
      ([message]) => message as { type: string; buffer?: ArrayBuffer; rms?: number; peak?: number },
    )
    .filter((message) => typeof message === "object" && message !== null);
}

function pcmMessages(postMessage: ReturnType<typeof vi.fn>): ArrayBuffer[] {
  return postMessage.mock.calls
    .map(([message]) => message as { type?: string; buffer?: ArrayBuffer })
    .filter((message) => message?.type === "pcm" && message.buffer instanceof ArrayBuffer)
    .map((message) => message.buffer as ArrayBuffer);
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

  it("emits 20 ms frames of 320 Int16LE samples (640 bytes) with a level pair", () => {
    const { processor, postMessage } = loadProcessor();
    feed(processor, new Array(320).fill(0.5));

    const messages = frames(postMessage);
    expect(messages.map((message) => message.type)).toEqual(["level", "pcm"]);
    expect(messages[0]?.rms).toBeCloseTo(0.5, 5);
    expect(messages[0]?.peak).toBeCloseTo(0.5, 5);

    const buffers = pcmMessages(postMessage);
    expect(buffers).toHaveLength(1);
    expect(buffers[0]?.byteLength).toBe(640);
    const samples = int16(buffers[0] as ArrayBuffer);
    expect(samples).toHaveLength(320);
    expect(samples[0]).toBe(Math.round(0.5 * 0x7fff));
    expect(samples[319]).toBe(Math.round(0.5 * 0x7fff));

    // The transferred frame is the buffer the page receives.
    const transfer = postMessage.mock.calls.find(
      ([message]) => (message as { type?: string }).type === "pcm",
    )?.[1] as unknown[];
    expect(transfer).toHaveLength(1);
    expect(transfer[0]).toBe(buffers[0]);
  });

  it("carries partial input across process quanta and writes little-endian bytes", () => {
    const { processor, postMessage } = loadProcessor();
    // Two full 128-sample render quanta plus 64 samples make exactly 320.
    feed(processor, new Array(128).fill(0));
    feed(processor, new Array(128).fill(0));
    expect(pcmMessages(postMessage)).toHaveLength(0);
    feed(processor, new Array(64).fill(0));
    expect(pcmMessages(postMessage)).toHaveLength(1);

    // A known sample proves the byte order: 0x0201 little-endian is [0x01, 0x02].
    const { processor: second, postMessage: postSecond } = loadProcessor();
    const samples = new Array(320).fill(0);
    samples[0] = 0x0201 / 0x7fff;
    feed(second, samples);
    const bytes = new Uint8Array(pcmMessages(postSecond)[0] as ArrayBuffer);
    expect(Array.from(bytes.slice(0, 2))).toEqual([0x01, 0x02]);

    // Negative samples clamp at the Int16 floor.
    const { processor: third, postMessage: postThird } = loadProcessor();
    feed(third, new Array(320).fill(-1));
    const negative = int16(pcmMessages(postThird)[0] as ArrayBuffer);
    expect(negative[0]).toBe(-32768);
    const { processor: fourth, postMessage: postFourth } = loadProcessor();
    feed(fourth, new Array(320).fill(1));
    expect(int16(pcmMessages(postFourth)[0] as ArrayBuffer)[0]).toBe(32767);
  });

  it("reports zero energy for a silent frame and resets its partial frame on request", () => {
    const { processor, postMessage } = loadProcessor();
    feed(processor, new Array(320).fill(0));
    const level = frames(postMessage).find((message) => message.type === "level");
    expect(level?.rms).toBe(0);
    expect(level?.peak).toBe(0);

    // A partial frame that is reset never turns into a quiet tail frame.
    feed(processor, new Array(100).fill(0.25));
    processor.port.onmessage?.({ data: { type: "reset" } });
    feed(processor, new Array(319).fill(0.25));
    expect(pcmMessages(postMessage)).toHaveLength(1);
    feed(processor, new Array(1).fill(0.25));
    expect(pcmMessages(postMessage)).toHaveLength(2);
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
    // 16 kHz frame for them.
    const { processor, postMessage } = loadProcessor(48000);
    feed(processor, new Array(480).fill(0.25));
    expect(pcmMessages(postMessage)).toHaveLength(0);
    feed(processor, new Array(480).fill(0.25));
    const buffers = pcmMessages(postMessage);
    expect(buffers).toHaveLength(1);
    const samples = int16(buffers[0] as ArrayBuffer);
    expect(samples).toHaveLength(320);
    expect(samples[0]).toBe(Math.round(0.25 * 0x7fff));
    expect(samples[319]).toBe(Math.round(0.25 * 0x7fff));

    // Linear interpolation between two samples in a 1.5x context (24 kHz):
    // output 1 reads position 1.5 between source samples 1 and 2.
    const { processor: two, postMessage: postTwo } = loadProcessor(24000);
    const wave = new Array(480).fill(0);
    for (let index = 0; index < wave.length; index += 1) wave[index] = index % 2 === 0 ? 0 : 0.5;
    feed(two, wave);
    expect(pcmMessages(postTwo)).toHaveLength(1);
    const interpolated = int16(pcmMessages(postTwo)[0] as ArrayBuffer);
    expect(interpolated[0]).toBe(0);
    // Position 1.5 lands halfway between 0.5 and 0.
    expect(interpolated[1]).toBe(Math.round(0.25 * 0x7fff));
  });

  it("stays a classic worklet script with no imports, awaits, or shared memory", () => {
    const code = SOURCE.replace(/\/\*[\s\S]*?\*\//g, "").replace(/\/\/.*$/gm, "");
    expect(code).not.toMatch(/\bimport\b/);
    expect(code).not.toMatch(/\bawait\b/);
    expect(code).not.toContain("SharedArrayBuffer");
  });
});
