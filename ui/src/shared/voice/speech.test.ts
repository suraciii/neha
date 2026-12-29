import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { VoiceConfig, VoiceModelOption } from "@/shared/api";
import { setBotVoiceChoice, setSpeechVoiceChoice } from "@/shared/dictation";
import { ApiError, api } from "@/shared/http";
import { claimAudioChannel } from "./coordinator";
import { currentSpeakId, type SpeakFailure, type SpeakState, stopSpeak } from "./pcmPlayer";
import { speakText, speechFailureMessageKey, speechStatusMessageKey } from "./speech";
import {
  CARTESIA_DEFAULT_VOICE,
  CARTESIA_VOICES,
  currentTtsApi,
  setVoiceConfigSnapshot,
} from "./voiceConfig";
import { stopVoiceSession } from "./voiceSession";

vi.mock("./voiceSession", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./voiceSession")>();
  return { ...actual, stopVoiceSession: vi.fn() };
});

class FakeAudioContext {
  state = "suspended";
  destination = {};
  audioWorklet = { addModule: vi.fn(async () => undefined) };
  resume = vi.fn(async () => {
    this.state = "running";
  });
  close = vi.fn(async () => {
    this.state = "closed";
  });
}

class FakeAudioWorkletNode {}

class FakeAudio {
  static instances: FakeAudio[] = [];
  src: string;
  onended: (() => void) | null = null;
  onerror: (() => void) | null = null;
  pause = vi.fn();
  play = vi.fn(async () => undefined);

  constructor(src?: string) {
    this.src = src ?? "";
    FakeAudio.instances.push(this);
  }
}

const originalCreateObjectURL = URL.createObjectURL;
const originalRevokeObjectURL = URL.revokeObjectURL;

async function settle(): Promise<void> {
  for (let turn = 0; turn < 20; turn += 1) await Promise.resolve();
  await new Promise((resolve) => setTimeout(resolve, 0));
  for (let turn = 0; turn < 20; turn += 1) await Promise.resolve();
}

beforeEach(() => {
  FakeAudio.instances = [];
  vi.mocked(stopVoiceSession).mockReset();
  vi.stubGlobal("AudioContext", FakeAudioContext);
  vi.stubGlobal("AudioWorkletNode", FakeAudioWorkletNode);
  URL.createObjectURL = vi.fn(() => "blob:neha-speech");
  URL.revokeObjectURL = vi.fn();
});

afterEach(() => {
  stopSpeak();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  localStorage.clear();
  setVoiceConfigSnapshot(null);
  URL.createObjectURL = originalCreateObjectURL;
  URL.revokeObjectURL = originalRevokeObjectURL;
});

describe("speakText request", () => {
  it("stops a live voice conversation before starting any read-aloud", () => {
    const order: string[] = [];
    vi.mocked(stopVoiceSession).mockImplementation(() => {
      order.push("stop-voice");
    });
    // Opening a voice conversation registers its channel with the coordinator;
    // read-aloud claims the speakers and stops it before any request starts.
    const release = claimAudioChannel("voice-session", stopVoiceSession);
    vi.spyOn(api, "synthesizeSpeech").mockImplementation(() => {
      order.push("synthesize");
      return new Promise<Response>(() => undefined);
    });

    speakText({ id: "settings-preview", text: "Sample" });

    expect(stopVoiceSession).toHaveBeenCalledTimes(1);
    expect(order).toEqual(["stop-voice", "synthesize"]);
    release();
    stopSpeak();
  });

  it("stops an inline audio file before it starts reading", () => {
    const stopFile = vi.fn();
    const release = claimAudioChannel("file-player", stopFile);
    vi.spyOn(api, "synthesizeSpeech").mockReturnValue(new Promise<Response>(() => undefined));

    speakText({ id: "msg-1", text: "Hello" });

    expect(stopFile).toHaveBeenCalledTimes(1);
    release();
    stopSpeak();
  });

  it("sends the message context, the device Model override, and the Bot's voice", () => {
    setSpeechVoiceChoice({ providerId: "p1", modelId: "tts-1" });
    setBotVoiceChoice("b1", "nova");
    const synthesize = vi
      .spyOn(api, "synthesizeSpeech")
      .mockReturnValue(new Promise<Response>(() => undefined));
    const states: SpeakState[] = [];

    speakText({
      id: "msg-1",
      text: "Hello there",
      botId: "b1",
      messageId: "msg-1",
      onState: (state) => states.push(state),
    });

    expect(synthesize).toHaveBeenCalledTimes(1);
    const [body, signal] = synthesize.mock.calls[0] ?? [];
    expect(body).toEqual({
      text: "Hello there",
      format: "pcm",
      provider: "p1",
      model: "tts-1",
      bot_id: "b1",
      message_id: "msg-1",
      voice: "nova",
    });
    expect(signal).toBeInstanceOf(AbortSignal);
    expect(states).toEqual([{ status: "loading" }]);
    expect(currentSpeakId()).toBe("msg-1");
    stopSpeak();
    expect(states).toEqual([{ status: "loading" }, { status: "stopped" }]);
  });

  it("keeps the body minimal and lets an explicit voice override the Bot preference", () => {
    const synthesize = vi
      .spyOn(api, "synthesizeSpeech")
      .mockReturnValue(new Promise<Response>(() => undefined));

    speakText({ id: "msg-1", text: "Hi" });
    expect(synthesize.mock.calls[0]?.[0]).toEqual({ text: "Hi", format: "pcm" });

    setBotVoiceChoice("b1", "nova");
    speakText({ id: "msg-2", text: "Hi", botId: "b1", voice: "sage" });
    expect(synthesize.mock.calls[1]?.[0]).toEqual({
      text: "Hi",
      format: "pcm",
      bot_id: "b1",
      voice: "sage",
    });

    // A blank explicit voice falls back to the Bot preference; a cleared Bot
    // voice leaves the Space's default and sends no voice at all.
    speakText({ id: "msg-3", text: "Hi", botId: "b1", voice: "   " });
    expect(synthesize.mock.calls[2]?.[0]).toEqual({
      text: "Hi",
      format: "pcm",
      bot_id: "b1",
      voice: "nova",
    });
    setBotVoiceChoice("b1", null);
    speakText({ id: "msg-4", text: "Hi", botId: "b1", messageId: "" });
    expect(synthesize.mock.calls[3]?.[0]).toEqual({ text: "Hi", format: "pcm", bot_id: "b1" });
    stopSpeak();
  });

  it("resolves a saved Bot voice against the selected TTS Model's API", () => {
    const option = (
      providerId: string,
      modelId: string,
      api: "openai" | "cartesia",
    ): VoiceModelOption => ({
      provider_id: providerId,
      provider_name: providerId,
      provider_scope: "space",
      model_id: modelId,
      model: modelId,
      display_name: modelId,
      api,
    });
    const config: VoiceConfig = {
      available: true,
      auto: null,
      models: [],
      tts: {
        available: true,
        auto: option("p-cartesia", "sonic", "cartesia"),
        models: [option("p-openai", "tts-1", "openai"), option("p-cartesia", "sonic", "cartesia")],
      },
    };
    setVoiceConfigSnapshot(config);
    flush();
    expect(currentTtsApi()).toBe("cartesia");
    const synthesize = vi
      .spyOn(api, "synthesizeSpeech")
      .mockReturnValue(new Promise<Response>(() => undefined));

    setBotVoiceChoice("b1", "alloy");
    speakText({ id: "msg-cartesia", text: "Hi", botId: "b1" });
    expect(synthesize.mock.calls[0]?.[0]).toMatchObject({ voice: CARTESIA_DEFAULT_VOICE });

    setBotVoiceChoice("b1", CARTESIA_VOICES[1]?.id ?? "");
    speakText({ id: "msg-cartesia-curated", text: "Hi", botId: "b1" });
    expect(synthesize.mock.calls[1]?.[0]).toMatchObject({ voice: CARTESIA_VOICES[1]?.id });

    setSpeechVoiceChoice({ providerId: "p-openai", modelId: "tts-1" });
    setBotVoiceChoice("b1", "alloy");
    speakText({ id: "msg-openai", text: "Hi", botId: "b1" });
    expect(synthesize.mock.calls[2]?.[0]).toMatchObject({ voice: "alloy" });
    stopSpeak();
  });

  it("requests MP3 when the browser cannot play streamed PCM", () => {
    vi.stubGlobal("AudioContext", undefined);
    vi.stubGlobal("AudioWorkletNode", undefined);
    const synthesize = vi
      .spyOn(api, "synthesizeSpeech")
      .mockReturnValue(new Promise<Response>(() => undefined));

    speakText({ id: "msg-1", text: "Hi", botId: "b1", messageId: "msg-1" });
    expect(synthesize.mock.calls[0]?.[0]).toEqual({
      text: "Hi",
      format: "mp3",
      bot_id: "b1",
      message_id: "msg-1",
    });
    stopSpeak();
  });
});

describe("speakText failures", () => {
  const cases: Array<{ label: string; error: unknown; failure: SpeakFailure }> = [
    {
      label: "spent quota",
      error: new ApiError(429, "quota", "over quota"),
      failure: "rate-limited",
    },
    {
      label: "busy limiter",
      error: new ApiError(429, "rate_limited", "slow down"),
      failure: "rate-limited",
    },
    {
      label: "no speech Model",
      error: new ApiError(
        400,
        "bad_request",
        "no speech synthesis Model is connected; add one in Models settings",
      ),
      failure: "no-model",
    },
    {
      label: "invalid request",
      error: new ApiError(400, "bad_request", "the voice is invalid"),
      failure: "rejected",
    },
    {
      label: "signed out",
      error: new ApiError(401, "unauthorized", "sign in"),
      failure: "rejected",
    },
    {
      label: "forbidden",
      error: new ApiError(403, "forbidden", "not allowed"),
      failure: "rejected",
    },
    {
      label: "upstream error",
      error: new ApiError(502, "upstream", "bad gateway"),
      failure: "upstream",
    },
    { label: "network down", error: new TypeError("Failed to fetch"), failure: "network" },
  ];

  it.each(cases)("maps a $label refusal to $failure", async ({ error, failure }) => {
    vi.spyOn(api, "synthesizeSpeech").mockRejectedValue(error);
    const states: SpeakState[] = [];
    speakText({ id: "msg-1", text: "Hi", onState: (state) => states.push(state) });
    await settle();
    expect(states).toEqual([{ status: "loading" }, { status: "failed", failure }]);
    expect(currentSpeakId()).toBeNull();
  });

  it("does not turn a stop's abort into a failure", async () => {
    vi.spyOn(api, "synthesizeSpeech").mockImplementation(
      (_body, signal) =>
        new Promise<Response>((_resolve, reject) => {
          signal?.addEventListener("abort", () => {
            reject(new DOMException("The operation was aborted.", "AbortError"));
          });
        }),
    );
    const states: SpeakState[] = [];
    speakText({ id: "msg-1", text: "Hi", onState: (state) => states.push(state) });
    expect(states).toEqual([{ status: "loading" }]);

    stopSpeak();
    expect(states).toEqual([{ status: "loading" }, { status: "stopped" }]);
    await settle();
    expect(states).toEqual([{ status: "loading" }, { status: "stopped" }]);
    expect(currentSpeakId()).toBeNull();
  });

  it("hands the response the Space streams back to the player", async () => {
    vi.stubGlobal("AudioContext", undefined);
    vi.stubGlobal("AudioWorkletNode", undefined);
    vi.stubGlobal("Audio", FakeAudio);
    vi.spyOn(api, "synthesizeSpeech").mockResolvedValue(
      new Response(new Blob(["mp3"]), {
        status: 200,
        headers: { "content-type": "audio/mpeg" },
      }),
    );
    const states: SpeakState[] = [];
    speakText({ id: "msg-1", text: "Hi", onState: (state) => states.push(state) });
    await settle();
    expect(FakeAudio.instances[0]?.src).toBe("blob:neha-speech");
    expect(states).toEqual([{ status: "loading" }, { status: "playing" }]);

    FakeAudio.instances[0]?.onended?.();
    expect(states).toEqual([{ status: "loading" }, { status: "playing" }, { status: "ended" }]);
    expect(URL.revokeObjectURL).toHaveBeenCalledWith("blob:neha-speech");
  });
});

describe("speech copy keys", () => {
  it("maps every failure to the calm key the surface shows", () => {
    expect(speechFailureMessageKey("no-model")).toBe("chatActions.speech.noModel");
    expect(speechFailureMessageKey("rate-limited")).toBe("chatActions.speech.rateLimited");
    expect(speechFailureMessageKey("upstream")).toBe("chatActions.speech.upstream");
    expect(speechFailureMessageKey("unsupported")).toBe("chatActions.speech.unsupported");
    expect(speechFailureMessageKey("rejected")).toBe("chatActions.speech.failed");
    expect(speechFailureMessageKey("network")).toBe("chatActions.speech.failed");
  });

  it("maps every speaking state to its button label or failure line", () => {
    expect(speechStatusMessageKey({ status: "loading" })).toBe("chatActions.speech.loading");
    expect(speechStatusMessageKey({ status: "playing" })).toBe("chatActions.speech.stop");
    expect(speechStatusMessageKey({ status: "ended" })).toBe("chatActions.speech.play");
    expect(speechStatusMessageKey({ status: "stopped" })).toBe("chatActions.speech.play");
    expect(speechStatusMessageKey({ status: "failed", failure: "no-model" })).toBe(
      "chatActions.speech.noModel",
    );
    expect(speechStatusMessageKey({ status: "failed" })).toBe("chatActions.speech.failed");
  });
});
