import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  dictationPolishEnabled,
  setDictationPolishEnabled,
  setDictationVoiceChoice,
} from "@/shared/dictation";
import { ApiError, api, type VoiceConfig, type VoiceModelOption } from "@/shared/http";
import { claimAudioChannel } from "./coordinator";
import {
  createDictation,
  type DictationController,
  type DictationOptions,
  hasActiveDictation,
} from "./dictation";
import { dictationFailureMessageKey } from "./messages";
import type { StreamingDictationSocket } from "./streamingDictation";

const recorderMocks = vi.hoisted(() => ({
  create: vi.fn(),
}));

vi.mock("@/shared/dictation/recorder", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/shared/dictation/recorder")>();
  return {
    ...actual,
    createDictationRecorder: (options: unknown) => recorderMocks.create(options),
  };
});

interface FakeRecorder {
  start: ReturnType<typeof vi.fn>;
  stop: ReturnType<typeof vi.fn>;
  cancel: ReturnType<typeof vi.fn>;
  dispose: ReturnType<typeof vi.fn>;
}

const autoModel: VoiceModelOption = {
  provider_id: "p1",
  provider_name: "OpenAI",
  provider_scope: "space",
  model_id: "m1",
  model: "gpt-4o-transcribe",
  display_name: "GPT-4o Transcribe",
};

const secondModel: VoiceModelOption = {
  provider_id: "p2",
  provider_name: "Groq",
  provider_scope: "personal",
  model_id: "m2",
  model: "whisper-large-v3-turbo",
  display_name: "Whisper Large v3 Turbo",
};

function configOf(models: VoiceModelOption[]): VoiceConfig {
  return { available: models.length > 0, auto: models[0] ?? null, models };
}

function take(overrides: Partial<{ blob: Blob; durationMs: number; silent: boolean }> = {}) {
  return {
    blob: new Blob(["take"], { type: "audio/webm" }),
    durationMs: 1200,
    mimeType: "audio/webm",
    silent: false,
    ...overrides,
  };
}

function installRecorder(overrides: Partial<FakeRecorder> = {}): FakeRecorder {
  const recorder: FakeRecorder = {
    start: vi.fn(async () => {}),
    stop: vi.fn(async () => take()),
    cancel: vi.fn(async () => {}),
    dispose: vi.fn(),
    ...overrides,
  };
  recorderMocks.create.mockReturnValue(recorder);
  return recorder;
}

class FakeDictateSocket implements StreamingDictationSocket {
  url = "";
  binaryType = "";
  readyState = 0;
  onopen: (() => void) | null = null;
  onmessage: ((event: { data: unknown }) => void) | null = null;
  onerror: (() => void) | null = null;
  onclose: (() => void) | null = null;
  sent: Array<string | ArrayBuffer> = [];
  closeCalls = 0;

  send(data: string | ArrayBuffer): void {
    this.sent.push(data);
  }

  close(): void {
    this.closeCalls += 1;
    this.readyState = 3;
  }

  open(): void {
    this.readyState = 1;
    this.onopen?.();
  }

  frame(frame: unknown): void {
    this.onmessage?.({ data: JSON.stringify(frame) });
  }

  closeFromServer(): void {
    this.readyState = 3;
    this.onclose?.();
  }

  jsonFrames(): Array<Record<string, unknown>> {
    return this.sent
      .filter((entry): entry is string => typeof entry === "string")
      .map((entry) => JSON.parse(entry) as Record<string, unknown>);
  }

  binaryFrames(): ArrayBuffer[] {
    return this.sent.filter((entry): entry is ArrayBuffer => entry instanceof ArrayBuffer);
  }
}

function installSocket() {
  const socket = new FakeDictateSocket();
  return {
    socket,
    createSocket: (url: string) => {
      socket.url = url;
      return socket;
    },
  };
}

function pcmFrame(tag: number, rms: number): ArrayBuffer {
  const samples = new Int16Array(320);
  samples.fill(Math.round(rms * 0x7fff));
  samples[0] = tag;
  return samples.buffer;
}

function emitRecorderPcm(frame: ArrayBuffer): void {
  const options = recorderMocks.create.mock.calls.at(-1)?.[0] as
    | { onPcm?: (pcm: ArrayBuffer) => void }
    | undefined;
  if (!options?.onPcm) throw new Error("the recorder did not receive onPcm");
  options.onPcm(frame);
}

class FakeAudioContext {
  static instances: FakeAudioContext[] = [];
  resume = vi.fn(async () => {});
  close = vi.fn(async () => {});
  constructor() {
    FakeAudioContext.instances.push(this);
  }
}

const createdDictations: DictationController[] = [];

function makeDictation(overrides: Partial<DictationOptions> = {}) {
  const inserted: Array<{ text: string; info: { rawText: string; polished: boolean } }> = [];
  const options: DictationOptions = {
    voiceSupported: () => true,
    polishEnabled: () => dictationPolishEnabled(),
    chatId: () => "chat-1",
    onInsert: (text, info) => inserted.push({ text, info }),
    ...overrides,
  };
  const dictation = createDictation(options);
  createdDictations.push(dictation);
  return { dictation, inserted, options };
}

async function recordingDictation(overrides: Partial<DictationOptions> = {}) {
  vi.spyOn(api, "voiceConfig").mockResolvedValue(configOf([autoModel]));
  const setup = makeDictation(overrides);
  await setup.dictation.start();
  expect(setup.dictation.phase()).toBe("recording");
  return setup;
}

beforeEach(() => {
  localStorage.clear();
  recorderMocks.create.mockReset();
  FakeAudioContext.instances = [];
  // Existing tests exercise the POST path; streaming tests supply their own
  // socket through the controller seam.
  vi.stubGlobal("WebSocket", undefined);
});

afterEach(() => {
  for (const dictation of createdDictations.splice(0)) dictation.dispose();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  localStorage.clear();
});

describe("the dictation controller", () => {
  it("refuses an older Space without reading config or opening a microphone", async () => {
    const config = vi.spyOn(api, "voiceConfig");
    const { dictation } = makeDictation({ voiceSupported: () => false });
    await dictation.start();
    expect(config).not.toHaveBeenCalled();
    expect(recorderMocks.create).not.toHaveBeenCalled();
    expect(dictation.phase()).toBe("idle");
    expect(dictation.failure()).toMatchObject({ kind: "unsupported", retryable: false });
    expect(dictation.retryPending()).toBe(false);
  });

  it("shows the no-model notice without waking the microphone and closes the primed context", async () => {
    vi.stubGlobal("AudioContext", FakeAudioContext);
    vi.spyOn(api, "voiceConfig").mockResolvedValue(configOf([]));
    const { dictation } = makeDictation();
    await dictation.start();
    expect(recorderMocks.create).not.toHaveBeenCalled();
    expect(dictation.phase()).toBe("idle");
    expect(dictation.failure()).toMatchObject({ kind: "no-model", retryable: false });
    expect(dictation.retryPending()).toBe(false);
    // The context is created at the gesture and closed when recording is refused.
    expect(FakeAudioContext.instances).toHaveLength(1);
    expect(FakeAudioContext.instances[0]?.resume).toHaveBeenCalledTimes(1);
    expect(FakeAudioContext.instances[0]?.close).toHaveBeenCalledTimes(1);
  });

  it("creates and resumes the AudioContext synchronously before awaiting config", async () => {
    const created: FakeAudioContext[] = [];
    class CountingContext extends FakeAudioContext {
      constructor() {
        super();
        created.push(this);
      }
    }
    vi.stubGlobal("AudioContext", CountingContext);
    let resolveConfig: (value: VoiceConfig) => void = () => {};
    const configPromise = new Promise<VoiceConfig>((resolve) => {
      resolveConfig = resolve;
    });
    vi.spyOn(api, "voiceConfig").mockReturnValue(configPromise);
    const inserted = vi.fn();
    const { dictation } = makeDictation({ onInsert: inserted });

    const started = dictation.start();
    // Before any await settles, the gesture already primed the audio context.
    expect(created).toHaveLength(1);
    expect(created[0]?.resume).toHaveBeenCalledTimes(1);
    expect(recorderMocks.create).not.toHaveBeenCalled();

    const recorder = installRecorder();
    resolveConfig(configOf([autoModel]));
    await started;
    expect(dictation.phase()).toBe("recording");
    expect(recorderMocks.create).toHaveBeenCalledTimes(1);
    expect(recorderMocks.create.mock.calls[0]?.[0]).toMatchObject({
      audioContext: created[0],
    });
    expect(recorder.start).toHaveBeenCalledTimes(1);
    await dictation.cancel();
  });

  it("closes the primed context when the config read fails", async () => {
    let context: FakeAudioContext | undefined;
    class CountingContext extends FakeAudioContext {
      constructor() {
        super();
        context = this;
      }
    }
    vi.stubGlobal("AudioContext", CountingContext);
    vi.spyOn(api, "voiceConfig").mockRejectedValue(new TypeError("network down"));
    const { dictation } = makeDictation();
    await dictation.start();
    expect(dictation.phase()).toBe("idle");
    expect(dictation.failure()).toMatchObject({ kind: "network", retryable: true });
    expect(context?.close).toHaveBeenCalledTimes(1);
    expect(recorderMocks.create).not.toHaveBeenCalled();
  });

  it("sends a non-silent take with the auto Model and inserts polished text", async () => {
    const recorder = installRecorder();
    const transcribe = vi.spyOn(api, "transcribeAudio").mockResolvedValue({
      raw_text: "um hello world",
      text: "Hello, world.",
    });
    const { dictation, inserted } = await recordingDictation();
    await dictation.stop();
    expect(recorder.stop).toHaveBeenCalledTimes(1);
    const [blob, options] = transcribe.mock.calls[0] ?? [];
    expect(blob).toBeInstanceOf(Blob);
    expect(options).toMatchObject({
      polish: true,
      durationMs: 1200,
      provider: "p1",
      model: "m1",
      chat: "chat-1",
    });
    expect(options?.signal).toBeInstanceOf(AbortSignal);
    expect(inserted).toEqual([
      { text: "Hello, world.", info: { rawText: "um hello world", polished: true } },
    ]);
    expect(dictation.phase()).toBe("idle");
    expect(dictation.failure()).toBeNull();
  });

  it("uses the saved Model override and clears an override the Space no longer offers", async () => {
    const transcribe = vi
      .spyOn(api, "transcribeAudio")
      .mockResolvedValue({ raw_text: "hi", text: "hi" });
    vi.spyOn(api, "voiceConfig").mockResolvedValue(configOf([autoModel, secondModel]));
    setDictationVoiceChoice({ providerId: "p2", modelId: "m2" });
    setDictationPolishEnabled(false);
    installRecorder();
    const { dictation } = makeDictation();
    await dictation.start();
    await dictation.stop();
    expect(transcribe.mock.calls[0]?.[1]).toMatchObject({
      provider: "p2",
      model: "m2",
      polish: false,
    });

    // A saved choice the Space no longer lists falls back to auto and clears.
    transcribe.mockClear();
    setDictationVoiceChoice({ providerId: "gone", modelId: "gone" });
    recorderMocks.create.mockReset();
    installRecorder();
    const second = makeDictation();
    await second.dictation.start();
    await second.dictation.stop();
    expect(localStorage.getItem("neha.voice.dictation.stt")).toBeNull();
    expect(transcribe.mock.calls[0]?.[1]).toMatchObject({ provider: "p1", model: "m1" });
  });

  it("claims the dictation audio channel to stop read-aloud and file audio", async () => {
    installRecorder();
    const stopRead = vi.fn();
    const releaseRead = claimAudioChannel("read-aloud", stopRead);
    try {
      const first = await recordingDictation();
      expect(stopRead).toHaveBeenCalledTimes(1);
      await first.dictation.cancel();
    } finally {
      releaseRead();
    }

    const stopFile = vi.fn();
    const releaseFile = claimAudioChannel("file-player", stopFile);
    try {
      const second = await recordingDictation();
      expect(stopFile).toHaveBeenCalledTimes(1);
      await second.dictation.cancel();
    } finally {
      releaseFile();
    }

    // Another audio owner claiming the channel cancels the live dictation.
    const stopThird = vi.fn();
    const releaseThird = claimAudioChannel("read-aloud", stopThird);
    try {
      const third = await recordingDictation();
      expect(stopThird).toHaveBeenCalledTimes(1);
      const takeover = claimAudioChannel("file-player", vi.fn());
      await Promise.resolve();
      expect(third.dictation.phase()).toBe("idle");
      expect(third.dictation.failure()).toBeNull();
      takeover();
    } finally {
      releaseThird();
    }
  });

  it("finishes a recording when the microphone ends and reports recorder errors for retry", async () => {
    installRecorder();
    const transcribe = vi
      .spyOn(api, "transcribeAudio")
      .mockResolvedValue({ raw_text: "kept", text: "kept" });
    const first = await recordingDictation();
    const firstOptions = recorderMocks.create.mock.calls.at(-1)?.[0] as
      | { onInterrupted?: (failure: unknown) => void }
      | undefined;
    firstOptions?.onInterrupted?.(null);
    for (let turn = 0; turn < 12; turn += 1) await Promise.resolve();
    expect(transcribe).toHaveBeenCalledTimes(1);
    expect(first.inserted[0]?.text).toBe("kept");
    expect(first.dictation.phase()).toBe("idle");

    const second = await recordingDictation();
    const secondOptions = recorderMocks.create.mock.calls.at(-1)?.[0] as
      | { onInterrupted?: (failure: unknown) => void }
      | undefined;
    secondOptions?.onInterrupted?.(new Error("the microphone recording was interrupted"));
    for (let turn = 0; turn < 4; turn += 1) await Promise.resolve();
    expect(second.dictation.phase()).toBe("failed");
    expect(second.dictation.failure()).toMatchObject({ kind: "recording", retryable: true });
    expect(dictationFailureMessageKey({ kind: "recording", retryable: true })).toBe(
      "chatActions.dictation.failed.recording",
    );
  });

  it("intercepts a silent take locally with zero transcription requests", async () => {
    installRecorder({ stop: vi.fn(async () => take({ silent: true })) });
    const transcribe = vi.spyOn(api, "transcribeAudio");
    const { dictation, inserted } = await recordingDictation();
    await dictation.stop();
    expect(transcribe).not.toHaveBeenCalled();
    expect(inserted).toEqual([]);
    expect(dictation.phase()).toBe("idle");
    expect(dictation.failure()).toMatchObject({ kind: "silent", retryable: false });
    expect(dictation.retryPending()).toBe(false);
  });

  it("keeps the blob on an upstream failure and retries without recording again", async () => {
    installRecorder();
    const transcribe = vi
      .spyOn(api, "transcribeAudio")
      .mockRejectedValueOnce(new ApiError(500, "unavailable", "upstream failed"))
      .mockResolvedValueOnce({ raw_text: "hi", text: "hi" });
    const { dictation, inserted } = await recordingDictation();
    await dictation.stop();
    expect(dictation.phase()).toBe("failed");
    expect(dictation.failure()).toMatchObject({ kind: "upstream", retryable: true });
    expect(dictation.retryPending()).toBe(true);
    expect(inserted).toEqual([]);

    await dictation.retry();
    expect(transcribe).toHaveBeenCalledTimes(2);
    expect(transcribe.mock.calls[1]?.[0]).toBe(transcribe.mock.calls[0]?.[0]);
    expect(recorderMocks.create).toHaveBeenCalledTimes(1);
    expect(inserted).toEqual([{ text: "hi", info: { rawText: "hi", polished: false } }]);
    expect(dictation.phase()).toBe("idle");
    expect(dictation.failure()).toBeNull();
  });

  it("classifies rate limits, network failures, rejections, and empty text", async () => {
    const config = vi.spyOn(api, "voiceConfig").mockResolvedValue(configOf([autoModel]));
    const transcribe = vi
      .spyOn(api, "transcribeAudio")
      .mockRejectedValueOnce(new ApiError(429, "rate_limited", "busy"));
    installRecorder();
    const first = makeDictation();
    await first.dictation.start();
    await first.dictation.stop();
    expect(first.dictation.failure()).toMatchObject({ kind: "rate-limited", retryable: true });
    expect(first.dictation.retryPending()).toBe(true);

    transcribe.mockRejectedValueOnce(new TypeError("Failed to fetch"));
    recorderMocks.create.mockReset();
    installRecorder();
    config.mockResolvedValue(configOf([autoModel]));
    const second = makeDictation();
    await second.dictation.start();
    await second.dictation.stop();
    expect(second.dictation.failure()).toMatchObject({ kind: "network", retryable: true });
    expect(second.dictation.retryPending()).toBe(true);

    transcribe.mockRejectedValueOnce(new ApiError(401, "unauthorized", "sign in again"));
    recorderMocks.create.mockReset();
    installRecorder();
    const third = makeDictation();
    await third.dictation.start();
    await third.dictation.stop();
    expect(third.dictation.phase()).toBe("failed");
    expect(third.dictation.failure()).toMatchObject({ kind: "rejected", retryable: false });
    expect(third.dictation.retryPending()).toBe(false);
    const calls = transcribe.mock.calls.length;
    await third.dictation.retry();
    expect(transcribe).toHaveBeenCalledTimes(calls);

    transcribe.mockResolvedValueOnce({ raw_text: "", text: "   " });
    recorderMocks.create.mockReset();
    installRecorder();
    const fourth = makeDictation();
    await fourth.dictation.start();
    await fourth.dictation.stop();
    expect(fourth.dictation.phase()).toBe("failed");
    expect(fourth.dictation.failure()).toMatchObject({ kind: "empty", retryable: true });
    expect(fourth.dictation.retryPending()).toBe(true);
  });

  it("drops a late transcription result after cancel and aborts its request", async () => {
    installRecorder();
    let resolveTranscribe: (value: { raw_text: string; text: string }) => void = () => {};
    let signal: AbortSignal | undefined;
    const transcribe = vi.spyOn(api, "transcribeAudio").mockImplementation((_blob, options) => {
      signal = options.signal;
      return new Promise((resolve) => {
        resolveTranscribe = resolve;
      });
    });
    const { dictation, inserted } = await recordingDictation();
    const stopping = dictation.stop();
    await Promise.resolve();
    await Promise.resolve();
    expect(dictation.phase()).toBe("transcribing");
    await dictation.cancel();
    expect(signal?.aborted).toBe(true);
    expect(dictation.phase()).toBe("idle");
    resolveTranscribe({ raw_text: "late", text: "late" });
    await stopping;
    expect(transcribe).toHaveBeenCalledTimes(1);
    expect(inserted).toEqual([]);
    expect(dictation.phase()).toBe("idle");
    expect(dictation.failure()).toBeNull();
  });

  it("reports a recorder permission failure without keeping a retry blob", async () => {
    const denied = Object.assign(new Error("denied"), { kind: "permission" });
    installRecorder({ start: vi.fn(async () => Promise.reject(denied)) });
    vi.spyOn(api, "voiceConfig").mockResolvedValue(configOf([autoModel]));
    const { dictation } = makeDictation();
    await dictation.start();
    expect(dictation.phase()).toBe("idle");
    expect(dictation.failure()).toMatchObject({ kind: "permission", retryable: false });
    expect(dictation.retryPending()).toBe(false);
  });

  it("cancels while starting when a second gesture arrives and closes the primed context", async () => {
    vi.stubGlobal("AudioContext", FakeAudioContext);
    let releaseConfig: (value: VoiceConfig) => void = () => {};
    vi.spyOn(api, "voiceConfig").mockReturnValue(
      new Promise((resolve) => {
        releaseConfig = resolve;
      }),
    );
    const { dictation } = makeDictation();
    const pending = dictation.start();
    expect(FakeAudioContext.instances[0]?.resume).toHaveBeenCalledTimes(1);
    await dictation.cancel();
    expect(FakeAudioContext.instances[0]?.close).toHaveBeenCalledTimes(1);
    releaseConfig(configOf([autoModel]));
    await pending;
    expect(recorderMocks.create).not.toHaveBeenCalled();
    expect(dictation.phase()).toBe("idle");
  });

  it("tracks active dictation across recording, failed retryable takes, dismissal, and dispose", async () => {
    expect(hasActiveDictation()).toBe(false);
    installRecorder();
    vi.spyOn(api, "transcribeAudio").mockRejectedValue(new TypeError("offline"));
    const { dictation } = await recordingDictation();
    expect(hasActiveDictation()).toBe(true);

    await dictation.stop();
    expect(dictation.phase()).toBe("failed");
    expect(dictation.retryPending()).toBe(true);
    expect(hasActiveDictation()).toBe(true);

    flush(() => dictation.dismiss());
    expect(dictation.phase()).toBe("idle");
    expect(hasActiveDictation()).toBe(false);

    // Disposing while recording immediately clears the active set.
    const second = await recordingDictation();
    expect(hasActiveDictation()).toBe(true);
    second.dictation.dispose();
    expect(hasActiveDictation()).toBe(false);

    // Non-retryable 403 leaves phase="failed" with no pending take and must not block reloads.
    vi.spyOn(api, "transcribeAudio").mockRejectedValue(
      new ApiError(403, "forbidden", "voice forbidden"),
    );
    const third = await recordingDictation();
    expect(hasActiveDictation()).toBe(true);
    await third.dictation.stop();
    expect(third.dictation.phase()).toBe("failed");
    expect(third.dictation.retryPending()).toBe(false);
    expect(hasActiveDictation()).toBe(false);
  });

  it("streams Start, PCM, Partial, and Final without calling POST", async () => {
    installRecorder();
    const socket = installSocket();
    const transcribe = vi.spyOn(api, "transcribeAudio");
    const { dictation, inserted } = await recordingDictation({
      createDictateSocket: socket.createSocket,
    });
    expect(socket.socket.url).toBe("ws://localhost:3000/api/voice/dictate");
    socket.socket.open();
    expect(socket.socket.jsonFrames()).toEqual([
      {
        type: "start",
        stt_provider: "p1",
        stt_model: "m1",
        chat: "chat-1",
        polish: true,
      },
    ]);
    expect(socket.socket.jsonFrames()[0]).not.toHaveProperty("language");
    socket.socket.frame({ type: "ready", stt: "gpt-4o-transcribe", streaming: true });

    const quiet1 = pcmFrame(1, 0);
    const quiet2 = pcmFrame(2, 0);
    const loud = Array.from({ length: 6 }, (_, index) => pcmFrame(10 + index, 0.2));
    for (const frame of [quiet1, quiet2, ...loud]) emitRecorderPcm(frame);
    expect(socket.socket.binaryFrames()).toEqual([quiet1, quiet2, ...loud]);

    socket.socket.frame({ type: "partial", text: "hello" });
    socket.socket.frame({ type: "partial", text: "hello world" });
    flush();
    expect(dictation.partial()).toBe("hello world");

    const stopping = dictation.stop();
    await Promise.resolve();
    flush();
    expect(socket.socket.jsonFrames().at(-1)).toEqual({ type: "finish" });
    expect(dictation.phase()).toBe("transcribing");
    expect(dictation.partial()).toBe("");
    socket.socket.frame({
      type: "final",
      text: "Hello, world.",
      raw_text: "hello world",
      polished: true,
    });
    await stopping;
    expect(inserted).toEqual([
      { text: "Hello, world.", info: { rawText: "hello world", polished: true } },
    ]);
    expect(transcribe).not.toHaveBeenCalled();
    expect(dictation.phase()).toBe("idle");
    expect(dictation.failure()).toBeNull();
    expect(dictation.retryPending()).toBe(false);
    expect(socket.socket.closeCalls).toBeGreaterThanOrEqual(1);
  });

  it("cancels a silent take without sending PCM or Finish", async () => {
    installRecorder({ stop: vi.fn(async () => take({ silent: true })) });
    const socket = installSocket();
    const transcribe = vi.spyOn(api, "transcribeAudio");
    const { dictation, inserted } = await recordingDictation({
      createDictateSocket: socket.createSocket,
    });
    socket.socket.open();
    socket.socket.frame({ type: "ready", stt: "gpt-4o-transcribe", streaming: true });
    emitRecorderPcm(pcmFrame(1, 0));
    emitRecorderPcm(pcmFrame(2, 0.001));
    await dictation.stop();
    expect(socket.socket.binaryFrames()).toEqual([]);
    expect(socket.socket.jsonFrames().some((frame) => frame.type === "finish")).toBe(false);
    expect(socket.socket.jsonFrames().at(-1)).toEqual({ type: "cancel" });
    expect(socket.socket.closeCalls).toBeGreaterThanOrEqual(1);
    expect(transcribe).not.toHaveBeenCalled();
    expect(inserted).toEqual([]);
    expect(dictation.phase()).toBe("idle");
    expect(dictation.failure()).toMatchObject({ kind: "silent", retryable: false });
  });

  it("turns a streaming Empty into the existing empty failure and POST Retry", async () => {
    installRecorder();
    const socket = installSocket();
    const transcribe = vi.spyOn(api, "transcribeAudio").mockResolvedValue({
      raw_text: "second take",
      text: "Second take.",
    });
    const { dictation, inserted } = await recordingDictation({
      createDictateSocket: socket.createSocket,
    });
    socket.socket.open();
    socket.socket.frame({ type: "ready", stt: "whisper-1", streaming: false });
    emitRecorderPcm(pcmFrame(1, 0.2));
    const stopping = dictation.stop();
    await Promise.resolve();
    socket.socket.frame({ type: "empty" });
    await stopping;
    expect(dictation.phase()).toBe("failed");
    expect(dictation.failure()).toMatchObject({ kind: "empty", retryable: true });
    expect(dictation.retryPending()).toBe(true);
    expect(transcribe).not.toHaveBeenCalled();
    expect(inserted).toEqual([]);

    await dictation.retry();
    expect(transcribe).toHaveBeenCalledTimes(1);
    expect(inserted).toEqual([
      { text: "Second take.", info: { rawText: "second take", polished: true } },
    ]);
    expect(dictation.phase()).toBe("idle");
  });

  it("keeps recording after a recoverable streaming Error and POSTs the Blob once on Finish", async () => {
    const blob = new Blob(["the full take"], { type: "audio/webm" });
    const recorder = installRecorder({ stop: vi.fn(async () => take({ blob })) });
    const socket = installSocket();
    const transcribe = vi.spyOn(api, "transcribeAudio").mockResolvedValue({
      raw_text: "after the cap",
      text: "After the cap.",
    });
    const { dictation, inserted } = await recordingDictation({
      createDictateSocket: socket.createSocket,
    });
    socket.socket.open();
    socket.socket.frame({ type: "ready", stt: "gpt-4o-transcribe", streaming: true });
    socket.socket.frame({ type: "partial", text: "still speaking" });
    flush();
    expect(dictation.partial()).toBe("still speaking");

    // The Space reports the 130 s utterance cap as recoverable (invalid_argument
    // + recoverable:true). The code must not outrank recoverable: recording
    // continues and the retained Blob finishes through POST.
    socket.socket.frame({
      type: "error",
      code: "invalid_argument",
      message: "The dictation exceeded the maximum length.",
      recoverable: true,
    });
    flush();
    expect(dictation.phase()).toBe("recording");
    expect(dictation.failure()).toBeNull();
    expect(dictation.retryPending()).toBe(false);
    expect(dictation.partial()).toBe("");
    expect(socket.socket.closeCalls).toBeGreaterThanOrEqual(1);
    expect(recorder.stop).not.toHaveBeenCalled();
    expect(transcribe).not.toHaveBeenCalled();

    // Audio arriving after the Error neither breaks the recording nor opens a
    // second utterance on the closed socket.
    emitRecorderPcm(pcmFrame(1, 0.2));
    expect(socket.socket.binaryFrames()).toEqual([]);

    await dictation.stop();
    expect(recorder.stop).toHaveBeenCalledTimes(1);
    expect(transcribe).toHaveBeenCalledTimes(1);
    expect(transcribe.mock.calls[0]?.[0]).toBe(blob);
    expect(inserted).toEqual([
      { text: "After the cap.", info: { rawText: "after the cap", polished: true } },
    ]);
    expect(dictation.phase()).toBe("idle");
    expect(dictation.failure()).toBeNull();
    expect(dictation.retryPending()).toBe(false);
    expect(socket.socket.jsonFrames().some((frame) => frame.type === "finish")).toBe(false);
  });

  it("falls back to POST when a recoverable streaming Error arrives before Final", async () => {
    installRecorder();
    const socket = installSocket();
    const transcribe = vi.spyOn(api, "transcribeAudio").mockResolvedValue({
      raw_text: "fallback text",
      text: "Fallback text.",
    });
    const { dictation, inserted } = await recordingDictation({
      createDictateSocket: socket.createSocket,
    });
    socket.socket.open();
    socket.socket.frame({ type: "ready", stt: "whisper-1", streaming: false });
    socket.socket.frame({ type: "partial", text: "draft" });
    flush();
    expect(dictation.partial()).toBe("draft");
    socket.socket.frame({
      type: "error",
      code: "stt_failed",
      message: "The streaming Provider failed.",
      recoverable: true,
    });
    flush();
    expect(dictation.partial()).toBe("");

    await dictation.stop();
    expect(transcribe).toHaveBeenCalledTimes(1);
    expect(transcribe.mock.calls[0]?.[0]).toBeInstanceOf(Blob);
    expect(inserted).toEqual([
      { text: "Fallback text.", info: { rawText: "fallback text", polished: true } },
    ]);
    expect(dictation.phase()).toBe("idle");
  });

  it("falls back to POST when a recoverable Start Error arrives before Ready", async () => {
    installRecorder();
    const socket = installSocket();
    const transcribe = vi.spyOn(api, "transcribeAudio").mockResolvedValue({
      raw_text: "posted",
      text: "Posted.",
    });
    const { dictation, inserted } = await recordingDictation({
      createDictateSocket: socket.createSocket,
    });
    socket.socket.open();
    socket.socket.frame({
      type: "error",
      code: "rate_limited",
      message: "Try the HTTP endpoint.",
      recoverable: true,
    });
    await dictation.stop();
    expect(transcribe).toHaveBeenCalledTimes(1);
    expect(inserted).toEqual([{ text: "Posted.", info: { rawText: "posted", polished: true } }]);
    expect(dictation.phase()).toBe("idle");
  });

  it("shows a non-recoverable Error after Finish and allows a POST Retry without duplicates", async () => {
    installRecorder();
    const socket = installSocket();
    const transcribe = vi.spyOn(api, "transcribeAudio").mockResolvedValue({
      raw_text: "retried",
      text: "Retried.",
    });
    const { dictation, inserted } = await recordingDictation({
      createDictateSocket: socket.createSocket,
    });
    socket.socket.open();
    socket.socket.frame({ type: "ready", stt: "gpt-4o-transcribe", streaming: true });
    emitRecorderPcm(pcmFrame(1, 0.2));
    const stopping = dictation.stop();
    await Promise.resolve();
    socket.socket.frame({
      type: "error",
      code: "stt_failed",
      message: "Streaming ended.",
      recoverable: false,
    });
    await stopping;
    expect(transcribe).not.toHaveBeenCalled();
    expect(dictation.phase()).toBe("failed");
    expect(dictation.failure()).toMatchObject({ kind: "upstream", retryable: true });
    expect(dictation.retryPending()).toBe(true);
    expect(inserted).toEqual([]);

    await dictation.retry();
    expect(transcribe).toHaveBeenCalledTimes(1);
    expect(inserted).toEqual([{ text: "Retried.", info: { rawText: "retried", polished: true } }]);
    expect(dictation.phase()).toBe("idle");
  });

  it("keeps authorization Errors non-retryable and never POSTs them again", async () => {
    const transcribe = vi.spyOn(api, "transcribeAudio");
    for (const code of ["unauthorized", "forbidden"]) {
      recorderMocks.create.mockReset();
      installRecorder();
      const socket = installSocket();
      const { dictation, inserted } = await recordingDictation({
        createDictateSocket: socket.createSocket,
      });
      socket.socket.open();
      socket.socket.frame({ type: "ready", stt: "gpt-4o-transcribe", streaming: true });
      emitRecorderPcm(pcmFrame(1, 0.2));
      const stopping = dictation.stop();
      await Promise.resolve();
      socket.socket.frame({
        type: "error",
        code,
        message: "Not allowed.",
        recoverable: false,
      });
      await stopping;
      expect(dictation.phase()).toBe("failed");
      expect(dictation.failure()).toMatchObject({ kind: "rejected", retryable: false });
      expect(dictation.retryPending()).toBe(false);
      expect(transcribe).not.toHaveBeenCalled();
      expect(inserted).toEqual([]);

      await dictation.retry();
      expect(transcribe).not.toHaveBeenCalled();
      expect(inserted).toEqual([]);
      expect(dictation.phase()).toBe("failed");
    }
  });

  it("falls back to POST when the socket drops after Finish or cannot be created", async () => {
    installRecorder();
    const socket = installSocket();
    const transcribe = vi
      .spyOn(api, "transcribeAudio")
      .mockResolvedValue({ raw_text: "dropped", text: "Dropped." });
    const first = await recordingDictation({ createDictateSocket: socket.createSocket });
    socket.socket.open();
    socket.socket.frame({ type: "ready", stt: "gpt-4o-transcribe", streaming: true });
    emitRecorderPcm(pcmFrame(1, 0.2));
    const stopping = first.dictation.stop();
    await Promise.resolve();
    socket.socket.closeFromServer();
    await stopping;
    expect(transcribe).toHaveBeenCalledTimes(1);
    expect(first.inserted).toEqual([
      { text: "Dropped.", info: { rawText: "dropped", polished: true } },
    ]);

    transcribe.mockClear();
    recorderMocks.create.mockReset();
    installRecorder();
    const second = await recordingDictation({
      createDictateSocket: () => {
        throw new Error("no streaming socket");
      },
    });
    await second.dictation.stop();
    expect(transcribe).toHaveBeenCalledTimes(1);
    expect(second.inserted).toEqual([
      { text: "Dropped.", info: { rawText: "dropped", polished: true } },
    ]);
  });

  it("closes the socket and drops late results when cancelled during Finish or recording", async () => {
    installRecorder();
    const socket = installSocket();
    const transcribe = vi.spyOn(api, "transcribeAudio");
    const { dictation, inserted } = await recordingDictation({
      createDictateSocket: socket.createSocket,
    });
    socket.socket.open();
    socket.socket.frame({ type: "ready", stt: "gpt-4o-transcribe", streaming: true });
    emitRecorderPcm(pcmFrame(1, 0.2));
    socket.socket.frame({ type: "partial", text: "unfinished" });
    const stopping = dictation.stop();
    await Promise.resolve();
    flush();
    await dictation.cancel();
    flush();
    expect(dictation.phase()).toBe("idle");
    expect(dictation.partial()).toBe("");
    expect(dictation.failure()).toBeNull();
    expect(socket.socket.jsonFrames().at(-1)).toEqual({ type: "cancel" });
    expect(socket.socket.closeCalls).toBeGreaterThanOrEqual(1);
    socket.socket.frame({
      type: "final",
      text: "late",
      raw_text: "late",
      polished: false,
    });
    await stopping;
    expect(inserted).toEqual([]);
    expect(transcribe).not.toHaveBeenCalled();

    recorderMocks.create.mockReset();
    installRecorder();
    const secondSocket = installSocket();
    const second = await recordingDictation({
      createDictateSocket: secondSocket.createSocket,
    });
    secondSocket.socket.open();
    secondSocket.socket.frame({ type: "ready", stt: "whisper-1", streaming: false });
    second.dictation.dispose();
    expect(secondSocket.socket.closeCalls).toBeGreaterThanOrEqual(1);
  });

  it("falls back to HTTP POST when a non-silent take sent zero PCM over the streaming socket", async () => {
    installRecorder();
    const socket = installSocket();
    const transcribe = vi.spyOn(api, "transcribeAudio").mockResolvedValue({
      raw_text: "from blob",
      text: "From blob.",
    });
    const { dictation, inserted } = await recordingDictation({
      createDictateSocket: socket.createSocket,
    });
    socket.socket.open();
    socket.socket.frame({ type: "ready", stt: "gpt-4o-transcribe", streaming: true });

    await dictation.stop();
    expect(socket.socket.jsonFrames().some((frame) => frame.type === "finish")).toBe(false);
    expect(transcribe).toHaveBeenCalledTimes(1);
    expect(transcribe.mock.calls[0]?.[0]).toBeInstanceOf(Blob);
    expect(inserted).toEqual([
      { text: "From blob.", info: { rawText: "from blob", polished: true } },
    ]);
    expect(dictation.phase()).toBe("idle");
  });

  it("routes streaming-only fallback and retry to an HTTP-capable Model and fails non-retryable without one", async () => {
    const fluxOption = {
      provider_id: "p-deepgram",
      provider_name: "Deepgram",
      provider_scope: "space" as const,
      model_id: "m-flux",
      model: "flux-general-en",
      display_name: "Deepgram Flux",
      streaming_only: true,
    };
    const whisperOption = {
      provider_id: "p-openai",
      provider_name: "OpenAI",
      provider_scope: "space" as const,
      model_id: "m-whisper",
      model: "whisper-1",
      display_name: "Whisper",
    };

    // 1. Streaming-only primary with an HTTP-capable fallback: recoverable error
    //    and non-recoverable Retry both POST the HTTP fallback, never Flux.
    installRecorder();
    const socket = installSocket();
    vi.spyOn(api, "voiceConfig").mockResolvedValue({
      available: true,
      auto: fluxOption,
      models: [fluxOption, whisperOption],
    });
    const transcribe = vi.spyOn(api, "transcribeAudio").mockResolvedValue({
      raw_text: "from whisper",
      text: "From Whisper.",
    });
    const { dictation, inserted } = makeDictation({
      createDictateSocket: socket.createSocket,
    });
    await dictation.start();
    socket.socket.open();
    socket.socket.frame({ type: "ready", stt: "flux-general-en", streaming: true });
    emitRecorderPcm(pcmFrame(1, 0.2));
    const stopping = dictation.stop();
    await Promise.resolve();
    socket.socket.frame({
      type: "error",
      code: "stt_failed",
      message: "Flux dropped.",
      recoverable: false,
    });
    await stopping;
    expect(dictation.phase()).toBe("failed");
    expect(transcribe).not.toHaveBeenCalled();

    await dictation.retry();
    expect(transcribe).toHaveBeenCalledTimes(1);
    expect(transcribe.mock.calls[0]?.[1]).toMatchObject({
      provider: "p-openai",
      model: "m-whisper",
    });
    expect(inserted).toEqual([
      { text: "From Whisper.", info: { rawText: "from whisper", polished: true } },
    ]);

    // 2. Streaming-only primary with NO HTTP-capable Model: fails cleanly and
    //    never POSTs the streaming-only Model to /api/voice/transcribe.
    transcribe.mockClear();
    recorderMocks.create.mockReset();
    installRecorder();
    const soloSocket = installSocket();
    vi.spyOn(api, "voiceConfig").mockResolvedValue({
      available: true,
      auto: fluxOption,
      models: [fluxOption],
    });
    const solo = makeDictation({ createDictateSocket: soloSocket.createSocket });
    await solo.dictation.start();
    soloSocket.socket.open();
    soloSocket.socket.frame({ type: "ready", stt: "flux-general-en", streaming: true });
    emitRecorderPcm(pcmFrame(1, 0.2));
    const soloStop = solo.dictation.stop();
    await Promise.resolve();
    soloSocket.socket.frame({
      type: "error",
      code: "stt_failed",
      message: "Flux dropped.",
      recoverable: true,
    });
    await soloStop;
    expect(transcribe).not.toHaveBeenCalled();
    expect(solo.dictation.phase()).toBe("failed");
    expect(solo.dictation.failure()).toMatchObject({ kind: "upstream", retryable: false });
    expect(solo.dictation.retryPending()).toBe(false);
    await solo.dictation.retry();
    expect(transcribe).not.toHaveBeenCalled();

    // 3. Streaming-only without HTTP fallback also marks non-recoverable errors
    //    (e.g. rate_limited) and empty transcripts non-retryable while keeping
    //    their original failure kind instead of showing a dead Retry button.
    for (const [frame, expectedKind] of [
      [
        { type: "error", code: "rate_limited", message: "Busy.", recoverable: false },
        "rate-limited",
      ],
      [{ type: "empty" }, "empty"],
    ] as const) {
      recorderMocks.create.mockReset();
      installRecorder();
      const nextSocket = installSocket();
      vi.spyOn(api, "voiceConfig").mockResolvedValue({
        available: true,
        auto: fluxOption,
        models: [fluxOption],
      });
      const visit = makeDictation({ createDictateSocket: nextSocket.createSocket });
      await visit.dictation.start();
      nextSocket.socket.open();
      nextSocket.socket.frame({ type: "ready", stt: "flux-general-en", streaming: true });
      emitRecorderPcm(pcmFrame(1, 0.2));
      const waitStop = visit.dictation.stop();
      await Promise.resolve();
      nextSocket.socket.frame(frame);
      await waitStop;
      expect(visit.dictation.phase()).toBe("failed");
      expect(visit.dictation.failure()).toMatchObject({ kind: expectedKind, retryable: false });
      expect(visit.dictation.retryPending()).toBe(false);
      expect(transcribe).not.toHaveBeenCalled();
    }
  });
});
