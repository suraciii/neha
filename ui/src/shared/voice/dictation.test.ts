import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  dictationPolishEnabled,
  setDictationPolishEnabled,
  setDictationVoiceChoice,
} from "@/shared/dictation";
import { ApiError, api, type VoiceConfig, type VoiceModelOption } from "@/shared/http";
import {
  createDictation,
  type DictationController,
  type DictationOptions,
  hasActiveDictation,
} from "./dictation";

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
});
