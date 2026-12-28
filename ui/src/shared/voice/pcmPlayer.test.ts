import { ReadableStream as NodeReadableStream } from "node:stream/web";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  currentSpeakId,
  isSpeakPlaybackSupported,
  SpeakFailureError,
  type SpeakState,
  speak,
  stopSpeak,
} from "./pcmPlayer";

class FakeAudioContext {
  static instances: FakeAudioContext[] = [];
  static loadWorklet: (url: string) => Promise<void> = async () => undefined;
  // The rate the browser actually granted, even when a different rate was
  // requested; tests set 48 kHz to model a browser that ignores 24 kHz.
  static sampleRateOverride: number | undefined = undefined;
  state = "suspended";
  sampleRate: number;
  destination = { name: "destination" };
  audioWorklet: { addModule: ReturnType<typeof vi.fn> };
  resume = vi.fn(async () => {
    this.state = "running";
  });
  close = vi.fn(async () => {
    this.state = "closed";
  });

  constructor(readonly options?: AudioContextOptions) {
    this.sampleRate = FakeAudioContext.sampleRateOverride ?? options?.sampleRate ?? 24000;
    this.audioWorklet = {
      addModule: vi.fn((url: string) => FakeAudioContext.loadWorklet(url)),
    };
    FakeAudioContext.instances.push(this);
  }
}

class FakeAudioWorkletNode {
  static instances: FakeAudioWorkletNode[] = [];
  port = {
    postMessage: vi.fn(),
    onmessage: null as ((event: { data: unknown }) => void) | null,
  };
  onprocessorerror: (() => void) | null = null;
  disconnect = vi.fn();
  connect = vi.fn();

  constructor(
    readonly context: unknown,
    readonly name: string,
    readonly options?: unknown,
  ) {
    FakeAudioWorkletNode.instances.push(this);
  }

  emit(message: unknown) {
    this.port.onmessage?.({ data: message });
  }
}

class FakeAudio {
  static instances: FakeAudio[] = [];
  static nextPlay: () => Promise<void> = () => Promise.resolve();
  src: string;
  onended: (() => void) | null = null;
  onerror: (() => void) | null = null;
  paused = true;
  pause = vi.fn(() => {
    this.paused = true;
  });
  play = vi.fn(() => {
    return FakeAudio.nextPlay().then(() => {
      this.paused = false;
    });
  });

  constructor(src?: string) {
    this.src = src ?? "";
    FakeAudio.instances.push(this);
  }

  finish() {
    this.onended?.();
  }

  fail() {
    this.onerror?.();
  }
}

const originalCreateObjectURL = URL.createObjectURL;
const originalRevokeObjectURL = URL.revokeObjectURL;
// jsdom leaves ReadableStream out of the test globals; Node's own stream is
// the one the Response constructor it does provide expects.
const WebReadableStream = NodeReadableStream as unknown as typeof ReadableStream;

let objectUrlCount = 0;

function bytesOf(samples: number[]): Uint8Array {
  const bytes = new Uint8Array(samples.length * 2);
  const view = new DataView(bytes.buffer);
  for (let index = 0; index < samples.length; index += 1) {
    const sample = samples[index];
    if (sample !== undefined) view.setInt16(index * 2, sample, true);
  }
  return bytes;
}

function pcmResponse(chunks: Uint8Array[], headers: Record<string, string> = {}): Response {
  const body = new WebReadableStream<Uint8Array>({
    start(controller) {
      for (const chunk of chunks) controller.enqueue(chunk);
      controller.close();
    },
  });
  return new Response(body, {
    status: 200,
    headers: {
      "content-type": "application/octet-stream",
      "x-voice-audio-format": "pcm",
      ...headers,
    },
  });
}

function pendingSource(id: string, onStart?: (signal: AbortSignal) => void) {
  return {
    id,
    start: (signal: AbortSignal) => {
      onStart?.(signal);
      return new Promise<Response>(() => undefined);
    },
  };
}

async function settle(): Promise<void> {
  for (let turn = 0; turn < 20; turn += 1) await Promise.resolve();
  await new Promise((resolve) => setTimeout(resolve, 0));
  for (let turn = 0; turn < 20; turn += 1) await Promise.resolve();
}

function postedPcmCalls(worklet: FakeAudioWorkletNode): Array<{ buffer: ArrayBuffer }> {
  return worklet.port.postMessage.mock.calls
    .map((call) => call[0] as { type?: string; buffer?: ArrayBuffer })
    .filter((message): message is { type: string; buffer: ArrayBuffer } => message?.type === "pcm");
}

beforeEach(() => {
  FakeAudioContext.instances = [];
  FakeAudioContext.loadWorklet = async () => undefined;
  FakeAudioContext.sampleRateOverride = undefined;
  FakeAudioWorkletNode.instances = [];
  FakeAudio.instances = [];
  FakeAudio.nextPlay = () => Promise.resolve();
  objectUrlCount = 0;
  vi.stubGlobal("AudioContext", FakeAudioContext);
  vi.stubGlobal("AudioWorkletNode", FakeAudioWorkletNode);
  vi.stubGlobal("Audio", FakeAudio);
  URL.createObjectURL = vi.fn(() => `blob:neha-${++objectUrlCount}`);
  URL.revokeObjectURL = vi.fn();
});

afterEach(() => {
  stopSpeak();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  URL.createObjectURL = originalCreateObjectURL;
  URL.revokeObjectURL = originalRevokeObjectURL;
  Reflect.deleteProperty(document, "visibilityState");
});

describe("speech playback support", () => {
  it("needs both an AudioContext and an AudioWorkletNode", () => {
    expect(isSpeakPlaybackSupported()).toBe(true);
    vi.stubGlobal("AudioWorkletNode", undefined);
    expect(isSpeakPlaybackSupported()).toBe(false);
    vi.stubGlobal("AudioContext", undefined);
    vi.stubGlobal("AudioWorkletNode", FakeAudioWorkletNode);
    expect(isSpeakPlaybackSupported()).toBe(false);
  });
});

describe("speak lifecycle", () => {
  it("creates and resumes the AudioContext synchronously before the request is awaited", () => {
    const states: SpeakState[] = [];
    let resumedWhenRequestStarted = false;
    speak(
      {
        id: "m1",
        start: () => {
          const context = FakeAudioContext.instances[0];
          resumedWhenRequestStarted = context?.resume.mock.calls.length === 1;
          return new Promise<Response>(() => undefined);
        },
      },
      (state) => states.push(state),
    );
    expect(resumedWhenRequestStarted).toBe(true);
    expect(FakeAudioContext.instances).toHaveLength(1);
    expect(FakeAudioContext.instances[0]?.options).toEqual({ sampleRate: 24000 });
    expect(states).toEqual([{ status: "loading" }]);
    expect(currentSpeakId()).toBe("m1");
  });

  it("stops immediately, aborts the request, and stays idempotent", () => {
    const states: SpeakState[] = [];
    let signal: AbortSignal | undefined;
    speak(
      pendingSource("m1", (started) => {
        signal = started;
      }),
      (state) => states.push(state),
    );
    const context = FakeAudioContext.instances[0];
    if (!context) throw new Error("no AudioContext");
    expect(states).toEqual([{ status: "loading" }]);

    stopSpeak();
    expect(signal?.aborted).toBe(true);
    expect(context.close).toHaveBeenCalledTimes(1);
    expect(currentSpeakId()).toBeNull();
    expect(states).toEqual([{ status: "loading" }, { status: "stopped" }]);

    stopSpeak();
    expect(states).toHaveLength(2);
    expect(context.close).toHaveBeenCalledTimes(1);
  });

  it("stops the previous reading synchronously when another starts", () => {
    const firstStates: SpeakState[] = [];
    const secondStates: SpeakState[] = [];
    let firstSignal: AbortSignal | undefined;
    speak(
      pendingSource("m1", (signal) => {
        firstSignal = signal;
      }),
      (state) => firstStates.push(state),
    );
    const firstContext = FakeAudioContext.instances[0];
    if (!firstContext) throw new Error("no first AudioContext");

    speak(pendingSource("m2"), (state) => secondStates.push(state));
    expect(currentSpeakId()).toBe("m2");
    expect(firstSignal?.aborted).toBe(true);
    expect(firstContext.close).toHaveBeenCalledTimes(1);
    expect(firstStates).toEqual([{ status: "loading" }, { status: "stopped" }]);
    expect(secondStates).toEqual([{ status: "loading" }]);
    expect(FakeAudioContext.instances).toHaveLength(2);
  });

  it("names the failure a refused request reports", async () => {
    const named: SpeakState[] = [];
    speak(
      {
        id: "m1",
        start: async () => {
          throw new SpeakFailureError("no-model");
        },
      },
      (state) => named.push(state),
    );
    await settle();
    expect(named).toEqual([{ status: "loading" }, { status: "failed", failure: "no-model" }]);
    expect(currentSpeakId()).toBeNull();

    const generic: SpeakState[] = [];
    speak(
      {
        id: "m2",
        start: async () => {
          throw new Error("offline");
        },
      },
      (state) => generic.push(state),
    );
    await settle();
    expect(generic).toEqual([{ status: "loading" }, { status: "failed", failure: "network" }]);
  });

  it("classifies a source that returns a refusal instead of throwing", async () => {
    const rateLimited: SpeakState[] = [];
    speak(
      {
        id: "m1",
        start: async () =>
          new Response(JSON.stringify({ code: "quota", message: "the credit is spent" }), {
            status: 429,
            headers: { "content-type": "application/json" },
          }),
      },
      (state) => rateLimited.push(state),
    );
    await settle();
    expect(rateLimited).toEqual([
      { status: "loading" },
      { status: "failed", failure: "rate-limited" },
    ]);

    const noModel: SpeakState[] = [];
    speak(
      {
        id: "m2",
        start: async () =>
          new Response(
            JSON.stringify({
              code: "bad_request",
              message: "no speech synthesis Model is connected; add one in Models settings",
            }),
            { status: 400, headers: { "content-type": "application/json" } },
          ),
      },
      (state) => noModel.push(state),
    );
    await settle();
    expect(noModel).toEqual([{ status: "loading" }, { status: "failed", failure: "no-model" }]);
  });
});

describe("PCM playback", () => {
  it("streams decoded PCM chunks through the worklet and ends on the worklet's word", async () => {
    const states: SpeakState[] = [];
    speak(
      {
        id: "m1",
        start: async () => pcmResponse([bytesOf([0, 16384]), bytesOf([-16384, 8192])]),
      },
      (state) => states.push(state),
    );
    expect(states).toEqual([{ status: "loading" }]);
    await settle();

    const context = FakeAudioContext.instances[0];
    if (!context) throw new Error("no AudioContext");
    expect(context.audioWorklet.addModule).toHaveBeenCalledWith("/pcm-player.worklet.js");
    const worklet = FakeAudioWorkletNode.instances[0];
    if (!worklet) throw new Error("no AudioWorkletNode");
    expect(worklet.name).toBe("neha-pcm-player");
    expect(worklet.options).toEqual({ numberOfInputs: 0, numberOfOutputs: 1 });
    expect(worklet.connect).toHaveBeenCalledWith(context.destination);

    const chunks = postedPcmCalls(worklet);
    expect(chunks).toHaveLength(2);
    expect(Array.from(new Float32Array(chunks[0]?.buffer ?? new ArrayBuffer(0)))).toEqual([0, 0.5]);
    expect(Array.from(new Float32Array(chunks[1]?.buffer ?? new ArrayBuffer(0)))).toEqual([
      -0.5, 0.25,
    ]);
    // Each chunk's samples are transferred to the worklet, not copied.
    const firstCall = worklet.port.postMessage.mock.calls.find(
      (call) => (call[0] as { type?: string })?.type === "pcm",
    );
    if (!firstCall) throw new Error("no PCM chunk was posted");
    expect(firstCall[1]).toEqual([(firstCall[0] as { buffer: ArrayBuffer }).buffer]);
    expect(worklet.port.postMessage).toHaveBeenLastCalledWith({ type: "drain" });
    expect(states).toEqual([{ status: "loading" }, { status: "playing" }]);
    expect(currentSpeakId()).toBe("m1");

    worklet.emit({ type: "ended" });
    expect(states).toEqual([{ status: "loading" }, { status: "playing" }, { status: "ended" }]);
    expect(currentSpeakId()).toBeNull();
    expect(worklet.disconnect).toHaveBeenCalled();
    expect(context.close).toHaveBeenCalledTimes(1);
  });

  it("keeps a sample split across chunk boundaries and reports playing on its first chunk", async () => {
    const states: SpeakState[] = [];
    const stream = bytesOf([16384, -16384]);
    speak(
      {
        id: "m1",
        start: async () => pcmResponse([stream.slice(0, 1), stream.slice(1)]),
      },
      (state) => states.push(state),
    );
    await settle();
    const worklet = FakeAudioWorkletNode.instances[0];
    if (!worklet) throw new Error("no AudioWorkletNode");
    const chunks = postedPcmCalls(worklet);
    expect(chunks).toHaveLength(1);
    expect(Array.from(new Float32Array(chunks[0]?.buffer ?? new ArrayBuffer(0)))).toEqual([
      0.5, -0.5,
    ]);
    expect(states).toEqual([{ status: "loading" }, { status: "playing" }]);
  });

  it("resamples a 24 kHz stream to a 48 kHz context while keeping its duration", async () => {
    FakeAudioContext.sampleRateOverride = 48000;
    const states: SpeakState[] = [];
    const samples = Array.from({ length: 240 }, (_, index) =>
      Math.round(Math.sin(index / 8) * 16000),
    );
    speak({ id: "m1", start: async () => pcmResponse([bytesOf(samples)]) }, (state) =>
      states.push(state),
    );
    await settle();
    const context = FakeAudioContext.instances[0];
    if (!context) throw new Error("no AudioContext");
    expect(context.options).toEqual({ sampleRate: 24000 });
    expect(context.sampleRate).toBe(48000);
    const worklet = FakeAudioWorkletNode.instances[0];
    if (!worklet) throw new Error("no AudioWorkletNode");
    const chunks = postedPcmCalls(worklet);
    expect(chunks).toHaveLength(1);
    const rendered = new Float32Array(chunks[0]?.buffer ?? new ArrayBuffer(0));
    // 240 samples at 24 kHz is 10 ms; at 48 kHz the same speech is 480 samples.
    expect(rendered).toHaveLength(480);
    expect(rendered.length / 48000).toBeCloseTo(samples.length / 24000, 10);
    // The waveform keeps its shape: the first sample and the peak stay close.
    expect(rendered[0]).toBeCloseTo(samples[0]! / 32768, 5);
    expect(Math.max(...rendered)).toBeCloseTo(Math.max(...samples) / 32768, 2);
    expect(states).toEqual([{ status: "loading" }, { status: "playing" }]);
  });

  it("fails as unsupported when the worklet module cannot load", async () => {
    FakeAudioContext.loadWorklet = async () => {
      throw new Error("failed to load the worklet");
    };
    const states: SpeakState[] = [];
    speak({ id: "m1", start: async () => pcmResponse([bytesOf([0])]) }, (state) =>
      states.push(state),
    );
    await settle();
    expect(states).toEqual([{ status: "loading" }, { status: "failed", failure: "unsupported" }]);
    expect(FakeAudioWorkletNode.instances).toHaveLength(0);
    expect(FakeAudioContext.instances[0]?.close).toHaveBeenCalledTimes(1);
    expect(currentSpeakId()).toBeNull();
  });

  it("fails as unsupported when the browser has no AudioWorkletNode", async () => {
    vi.stubGlobal("AudioWorkletNode", undefined);
    const states: SpeakState[] = [];
    speak({ id: "m1", start: async () => pcmResponse([bytesOf([0])]) }, (state) =>
      states.push(state),
    );
    await settle();
    expect(states).toEqual([{ status: "loading" }, { status: "failed", failure: "unsupported" }]);
  });

  it("stops a playing stream synchronously and cancels its reader", async () => {
    const states: SpeakState[] = [];
    const body = new WebReadableStream<Uint8Array>({
      start(controller) {
        controller.enqueue(bytesOf([16384]));
      },
    });
    speak(
      {
        id: "m1",
        start: async () =>
          new Response(body, {
            status: 200,
            headers: { "x-voice-audio-format": "pcm" },
          }),
      },
      (state) => states.push(state),
    );
    await settle();
    expect(states).toEqual([{ status: "loading" }, { status: "playing" }]);
    const worklet = FakeAudioWorkletNode.instances[0];
    const context = FakeAudioContext.instances[0];
    if (!worklet || !context) throw new Error("no playback resources");

    stopSpeak();
    expect(states).toEqual([{ status: "loading" }, { status: "playing" }, { status: "stopped" }]);
    expect(worklet.port.postMessage).toHaveBeenLastCalledWith({ type: "stop" });
    expect(worklet.disconnect).toHaveBeenCalled();
    expect(context.close).toHaveBeenCalledTimes(1);
    expect(currentSpeakId()).toBeNull();

    // The cancelled read resolves after the stop without reporting anything.
    await settle();
    expect(states).toHaveLength(3);
  });

  it("reports a network failure when the stream breaks after playing", async () => {
    const states: SpeakState[] = [];
    const stream: { controller: ReadableStreamDefaultController<Uint8Array> | null } = {
      controller: null,
    };
    const body = new WebReadableStream<Uint8Array>({
      start(controller) {
        stream.controller = controller;
        controller.enqueue(bytesOf([16384]));
      },
    });
    speak(
      {
        id: "m1",
        start: async () =>
          new Response(body, {
            status: 200,
            headers: { "x-voice-audio-format": "pcm" },
          }),
      },
      (state) => states.push(state),
    );
    await settle();
    expect(states).toEqual([{ status: "loading" }, { status: "playing" }]);

    stream.controller?.error(new Error("connection reset"));
    await settle();
    expect(states).toEqual([
      { status: "loading" },
      { status: "playing" },
      { status: "failed", failure: "network" },
    ]);
    expect(currentSpeakId()).toBeNull();
  });

  it("reports a crashing worklet processor as unsupported", async () => {
    const states: SpeakState[] = [];
    speak({ id: "m1", start: async () => pcmResponse([bytesOf([100])]) }, (state) =>
      states.push(state),
    );
    await settle();
    const worklet = FakeAudioWorkletNode.instances[0];
    if (!worklet) throw new Error("no AudioWorkletNode");
    worklet.onprocessorerror?.();
    expect(states).toEqual([
      { status: "loading" },
      { status: "playing" },
      { status: "failed", failure: "unsupported" },
    ]);
    expect(worklet.disconnect).toHaveBeenCalled();
  });
});

describe("MP3 fallback", () => {
  function mp3Response(headers: Record<string, string> = { "content-type": "audio/mpeg" }) {
    return new Response(new Blob(["mp3-bytes"], { type: "audio/mpeg" }), {
      status: 200,
      headers,
    });
  }

  it("plays an MP3 answer through an audio element and releases its blob URL at the end", async () => {
    const states: SpeakState[] = [];
    speak({ id: "m1", start: async () => mp3Response() }, (state) => states.push(state));
    await settle();
    expect(FakeAudioWorkletNode.instances).toHaveLength(0);
    const audio = FakeAudio.instances[0];
    if (!audio) throw new Error("no Audio element");
    const url = (URL.createObjectURL as unknown as ReturnType<typeof vi.fn>).mock.results[0]
      ?.value as string;
    expect(audio.src).toBe(url);
    expect(audio.play).toHaveBeenCalledTimes(1);
    expect(states).toEqual([{ status: "loading" }, { status: "playing" }]);
    expect(currentSpeakId()).toBe("m1");

    audio.finish();
    expect(states).toEqual([{ status: "loading" }, { status: "playing" }, { status: "ended" }]);
    expect(audio.pause).toHaveBeenCalled();
    expect(URL.revokeObjectURL).toHaveBeenCalledWith(url);
    expect(FakeAudioContext.instances[0]?.close).toHaveBeenCalledTimes(1);
    expect(currentSpeakId()).toBeNull();
  });

  it("stops an MP3 reading and revokes its blob URL", async () => {
    const states: SpeakState[] = [];
    speak(
      {
        id: "m1",
        start: async () => mp3Response({ "x-voice-audio-format": "mp3" }),
      },
      (state) => states.push(state),
    );
    await settle();
    const audio = FakeAudio.instances[0];
    if (!audio) throw new Error("no Audio element");
    const url = audio.src;

    stopSpeak();
    expect(states).toEqual([{ status: "loading" }, { status: "playing" }, { status: "stopped" }]);
    expect(audio.pause).toHaveBeenCalledTimes(1);
    expect(URL.revokeObjectURL).toHaveBeenCalledWith(url);
    expect(currentSpeakId()).toBeNull();

    // A late ended event belongs to no reading any more.
    audio.finish();
    expect(states).toHaveLength(3);
  });

  it("does not report playing when stopped while play is still pending", async () => {
    const play: { resolve: (() => void) | null } = { resolve: null };
    FakeAudio.nextPlay = () =>
      new Promise<void>((resolve) => {
        play.resolve = resolve;
      });
    const states: SpeakState[] = [];
    speak({ id: "m1", start: async () => mp3Response() }, (state) => states.push(state));
    await settle();
    expect(states).toEqual([{ status: "loading" }]);

    stopSpeak();
    expect(states).toEqual([{ status: "loading" }, { status: "stopped" }]);
    play.resolve?.();
    await settle();
    expect(states).toEqual([{ status: "loading" }, { status: "stopped" }]);
  });

  it("reports a refused autoplay and releases the element", async () => {
    FakeAudio.nextPlay = () =>
      Promise.reject(Object.assign(new Error("blocked"), { name: "NotAllowedError" }));
    const states: SpeakState[] = [];
    speak({ id: "m1", start: async () => mp3Response() }, (state) => states.push(state));
    await settle();
    expect(states).toEqual([{ status: "loading" }, { status: "failed", failure: "rejected" }]);
    expect(URL.revokeObjectURL).toHaveBeenCalled();
    expect(FakeAudio.instances[0]?.pause).toHaveBeenCalled();
    expect(currentSpeakId()).toBeNull();
  });

  it("prefers the named audio format over the content type", async () => {
    speak({
      id: "m1",
      start: async () =>
        mp3Response({ "content-type": "audio/mpeg", "x-voice-audio-format": "pcm" }),
    });
    await settle();
    expect(FakeAudioWorkletNode.instances).toHaveLength(1);
    expect(FakeAudio.instances).toHaveLength(0);

    speak({
      id: "m2",
      start: async () =>
        mp3Response({ "content-type": "application/octet-stream", "x-voice-audio-format": "mp3" }),
    });
    await settle();
    expect(FakeAudio.instances).toHaveLength(1);
    expect(currentSpeakId()).toBe("m2");
  });
});

describe("global stop hooks", () => {
  it("stops when the Electron window hides or the page becomes hidden", () => {
    const hiddenStates: SpeakState[] = [];
    speak(pendingSource("m1"), (state) => hiddenStates.push(state));
    window.dispatchEvent(new Event("neha:window-hidden"));
    expect(hiddenStates).toEqual([{ status: "loading" }, { status: "stopped" }]);
    expect(currentSpeakId()).toBeNull();

    const visibilityStates: SpeakState[] = [];
    speak(pendingSource("m2"), (state) => visibilityStates.push(state));
    Object.defineProperty(document, "visibilityState", {
      configurable: true,
      value: "hidden",
    });
    document.dispatchEvent(new Event("visibilitychange"));
    expect(visibilityStates).toEqual([{ status: "loading" }, { status: "stopped" }]);
    expect(currentSpeakId()).toBeNull();

    // A visible page keeps reading.
    speak(pendingSource("m3"));
    Object.defineProperty(document, "visibilityState", {
      configurable: true,
      value: "visible",
    });
    document.dispatchEvent(new Event("visibilitychange"));
    expect(currentSpeakId()).toBe("m3");
  });
});
