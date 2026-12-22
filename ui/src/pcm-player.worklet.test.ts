import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { createContext, runInContext } from "node:vm";
import { describe, expect, it, vi } from "vitest";

const SOURCE = readFileSync(resolve(process.cwd(), "public", "pcm-player.worklet.js"), "utf8");

interface Processor {
  port: {
    onmessage: ((event: { data: unknown }) => void) | null;
    postMessage: (message: unknown) => void;
  };
  process: (inputs: unknown[], outputs?: Float32Array[][]) => boolean;
}

interface Calls {
  shift: number;
  subarray: number;
}

function loadProcessor(): {
  name: string;
  processor: Processor;
  postMessage: ReturnType<typeof vi.fn>;
  calls: Calls;
  resetCalls: () => void;
} {
  const postMessage = vi.fn();
  const calls: Calls = { shift: 0, subarray: 0 };
  let registered: { name: string; ctor: new () => Processor } | null = null;
  class BaseAudioWorkletProcessor {
    port = { onmessage: null as Processor["port"]["onmessage"], postMessage };
  }
  const context = createContext({
    AudioWorkletProcessor: BaseAudioWorkletProcessor,
    registerProcessor: (name: string, ctor: new () => Processor) => {
      registered = { name, ctor };
    },
    __calls: calls,
  });
  // Instrument the realm's own array methods before the worklet runs, so the
  // test observes whether rendering calls shift() or subarray() itself.
  runInContext(
    `
      const __shift = Array.prototype.shift;
      Array.prototype.shift = function (...args) {
        __calls.shift += 1;
        return __shift.apply(this, args);
      };
      const __subarray = Float32Array.prototype.subarray;
      Float32Array.prototype.subarray = function (...args) {
        __calls.subarray += 1;
        return __subarray.apply(this, args);
      };
    `,
    context,
  );
  runInContext(SOURCE, context);
  if (registered === null) throw new Error("the worklet registered no processor");
  const entry: { name: string; ctor: new () => Processor } = registered;
  return {
    name: entry.name,
    processor: new entry.ctor(),
    postMessage,
    calls,
    resetCalls: () => {
      calls.shift = 0;
      calls.subarray = 0;
    },
  };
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

  it("keeps silence on underrun and resumes when the next chunk arrives", () => {
    const { processor } = loadProcessor();
    sendPcm(processor, [0.5]);
    expect(Array.from(quantum(processor, 2)[0] ?? [])).toEqual([0.5, 0]);

    // The queue is empty: the output stays silent, not stale or repeated.
    expect(Array.from(quantum(processor, 3)[0] ?? [])).toEqual([0, 0, 0]);
    sendPcm(processor, [0.25, -0.25]);
    expect(Array.from(quantum(processor, 3)[0] ?? [])).toEqual([0.25, -0.25, 0]);
  });

  it("renders chunks of any size in order without shifting the queue or slicing views", () => {
    const { processor, calls, resetCalls } = loadProcessor();
    const chunkSizes = [1, 7, 128, 3, 200, 5, 480, 176];
    const expected: number[] = [];
    for (const [chunk, size] of chunkSizes.entries()) {
      // The worklet receives Float32 samples; mirror that precision here.
      const samples = Array.from({ length: size }, (_, index) =>
        Math.fround(((chunk * 100 + index) % 97) / 97),
      );
      sendPcm(processor, samples);
      expected.push(...samples);
    }
    expect(expected).toHaveLength(1000);

    resetCalls();
    const rendered: number[] = [];
    while (rendered.length < expected.length) {
      const output = quantum(processor, 128, 2);
      expect(Array.from(output[1] ?? [])).toEqual(Array.from(output[0] ?? []));
      rendered.push(...Array.from(output[0] ?? []));
    }
    expect(rendered.slice(0, expected.length)).toEqual(expected);
    expect(rendered.slice(expected.length).every((sample) => sample === 0)).toBe(true);
    expect(calls.shift).toBe(0);
    expect(calls.subarray).toBe(0);
  });

  it("compacts a long queue in place while keeping the sample stream exact", () => {
    const { processor, calls, resetCalls } = loadProcessor();
    const expected: number[] = [];
    for (let chunk = 0; chunk < 200; chunk += 1) {
      const samples = Array.from({ length: 8 }, (_, index) =>
        Math.fround(((chunk * 8 + index) % 89) / 89),
      );
      sendPcm(processor, samples);
      expected.push(...samples);
    }

    resetCalls();
    const rendered: number[] = [];
    while (rendered.length < expected.length) {
      const output = quantum(processor, 1);
      rendered.push(output[0]?.[0] ?? Number.NaN);
    }
    expect(rendered).toEqual(expected);
    expect(calls.shift).toBe(0);
    expect(calls.subarray).toBe(0);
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
