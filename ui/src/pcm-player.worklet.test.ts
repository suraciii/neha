import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { runInNewContext } from "node:vm";
import { describe, expect, it, vi } from "vitest";

const SOURCE = readFileSync(resolve(process.cwd(), "public", "pcm-player.worklet.js"), "utf8");

interface Processor {
  port: {
    onmessage: ((event: { data: unknown }) => void) | null;
    postMessage: (message: unknown) => void;
  };
  process: (inputs: unknown[], outputs?: Float32Array[][]) => boolean;
}

function loadProcessor(): {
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
    Float32Array,
    ArrayBuffer,
    Math,
  });
  if (registered === null) throw new Error("the worklet registered no processor");
  const entry: { name: string; ctor: new () => Processor } = registered;
  return { name: entry.name, processor: new entry.ctor(), postMessage };
}

function sendPcm(processor: Processor, samples: number[]): void {
  const data = new Float32Array(samples);
  processor.port.onmessage?.({ data: { type: "pcm", buffer: data.buffer } });
}

function quantum(processor: Processor, frames: number, channels = 1): Float32Array[] {
  const output = Array.from({ length: channels }, () => new Float32Array(frames));
  processor.process([], [output]);
  return output;
}

describe("PCM player worklet", () => {
  it("registers the neha-pcm-player processor", () => {
    const { name } = loadProcessor();
    expect(name).toBe("neha-pcm-player");
  });

  it("plays queued samples in order and copies them to every output channel", () => {
    const { processor } = loadProcessor();
    sendPcm(processor, [0.5, -0.5, 0.25]);

    const first = quantum(processor, 2, 2);
    expect(Array.from(first[0] ?? [])).toEqual([0.5, -0.5]);
    expect(Array.from(first[1] ?? [])).toEqual([0.5, -0.5]);

    const second = quantum(processor, 2, 2);
    expect(Array.from(second[0] ?? [])).toEqual([0.25, 0]);
    expect(Array.from(second[1] ?? [])).toEqual([0.25, 0]);

    const silence = quantum(processor, 3);
    expect(Array.from(silence[0] ?? [])).toEqual([0, 0, 0]);
  });

  it("waits for the queued samples before reporting the end of a drained stream", () => {
    const { processor, postMessage } = loadProcessor();
    sendPcm(processor, [0.5]);
    processor.port.onmessage?.({ data: { type: "drain" } });

    quantum(processor, 2);
    expect(postMessage).not.toHaveBeenCalled();

    const tail = quantum(processor, 2);
    expect(Array.from(tail[0] ?? [])).toEqual([0, 0]);
    expect(postMessage).toHaveBeenCalledTimes(1);
    expect(postMessage).toHaveBeenLastCalledWith({ type: "ended" });

    quantum(processor, 2);
    expect(postMessage).toHaveBeenCalledTimes(1);
  });

  it("reports the end at once for an empty drained stream", () => {
    const { processor, postMessage } = loadProcessor();
    processor.port.onmessage?.({ data: { type: "drain" } });
    processor.process([], [[new Float32Array(2)]]);
    expect(postMessage).toHaveBeenCalledWith({ type: "ended" });
  });

  it("echoes a drain id on ended for callers that correlate drains", () => {
    const { processor, postMessage } = loadProcessor();
    sendPcm(processor, [0.5]);
    processor.port.onmessage?.({ data: { type: "drain", id: 7 } });

    quantum(processor, 2);
    expect(postMessage).not.toHaveBeenCalled();

    quantum(processor, 2);
    expect(postMessage).toHaveBeenCalledTimes(1);
    expect(postMessage).toHaveBeenLastCalledWith({ type: "ended", id: 7 });
  });

  it("empties the queue on a stop and never reports it as ended", () => {
    const { processor, postMessage } = loadProcessor();
    sendPcm(processor, [0.5, 0.5]);
    processor.port.onmessage?.({ data: { type: "stop" } });
    expect(postMessage).toHaveBeenCalledWith({ type: "stopped" });

    const output = quantum(processor, 2);
    expect(Array.from(output[0] ?? [])).toEqual([0, 0]);
    expect(postMessage).toHaveBeenCalledTimes(1);

    // A later chunk plays again after the stop.
    sendPcm(processor, [0.25]);
    const resumed = quantum(processor, 1);
    expect(Array.from(resumed[0] ?? [])).toEqual([0.25]);
  });

  it("stays a classic worklet script with no imports, awaits, or shared memory", () => {
    const code = SOURCE.replace(/\/\*[\s\S]*?\*\//g, "").replace(/\/\/.*$/gm, "");
    expect(code).not.toMatch(/\bimport\b/);
    expect(code).not.toMatch(/\bawait\b/);
    expect(code).not.toContain("SharedArrayBuffer");
  });
});
