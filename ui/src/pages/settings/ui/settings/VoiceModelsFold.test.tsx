import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { api, type VoiceConfig, type VoiceModelOption } from "@/shared/api";
import {
  currentSpeakId,
  dictationVoiceChoice,
  type SpeakState,
  setDictationVoiceChoice,
  setSpeechVoiceChoice,
  speakText,
  speechVoiceChoice,
  stopSpeak,
} from "@/shared/audio";
import { setLocale } from "@/shared/i18n";
import VoiceModelsFold from "./VoiceModelsFold";

vi.mock("@/shared/audio", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/shared/audio")>();
  return {
    ...actual,
    speakText: vi.fn(),
    stopSpeak: vi.fn(),
    currentSpeakId: vi.fn(() => null),
  };
});

const openai: VoiceModelOption = {
  provider_id: "p-openai",
  provider_name: "OpenAI",
  provider_scope: "space",
  model_id: "m-transcribe",
  model: "gpt-4o-transcribe",
  display_name: "GPT-4o Transcribe",
};

const groq: VoiceModelOption = {
  provider_id: "p-groq",
  provider_name: "Groq",
  provider_scope: "space",
  model_id: "m-whisper",
  model: "whisper-large-v3-turbo",
  display_name: "Whisper Large v3 Turbo",
};

function config(overrides: Partial<VoiceConfig> = {}): VoiceConfig {
  return { available: true, auto: openai, models: [openai, groq], ...overrides };
}

const tts1: VoiceModelOption = {
  provider_id: "p-openai",
  provider_name: "OpenAI",
  provider_scope: "space",
  model_id: "m-tts-1",
  model: "tts-1",
  display_name: "TTS 1",
};

const tts2: VoiceModelOption = {
  provider_id: "p-groq",
  provider_name: "Groq",
  provider_scope: "space",
  model_id: "m-tts-2",
  model: "playai-tts",
  display_name: "PlayAI TTS",
};

function speech(overrides: Partial<NonNullable<VoiceConfig["tts"]>> = {}) {
  return { available: true, auto: tts1, models: [tts1, tts2], ...overrides };
}

function speechConfig(overrides: Partial<VoiceConfig> = {}): VoiceConfig {
  return config({ tts: speech(), ...overrides });
}

let activeId: string | null = null;
let activeListener: ((state: SpeakState) => void) | undefined;

function wireSpeech() {
  activeId = null;
  activeListener = undefined;
  vi.mocked(speakText).mockReset();
  vi.mocked(stopSpeak).mockReset();
  vi.mocked(currentSpeakId).mockReset();
  vi.mocked(currentSpeakId).mockImplementation(() => activeId);
  vi.mocked(speakText).mockImplementation((options) => {
    const previousListener = activeListener;
    activeId = options.id;
    activeListener = options.onState;
    if (previousListener) previousListener({ status: "stopped" });
    options.onState?.({ status: "loading" });
  });
  vi.mocked(stopSpeak).mockImplementation(() => {
    const listener = activeListener;
    activeId = null;
    activeListener = undefined;
    listener?.({ status: "stopped" });
  });
}

function emitSpeech(state: SpeakState) {
  const listener = activeListener;
  if (state.status === "ended" || state.status === "failed" || state.status === "stopped") {
    activeId = null;
    activeListener = undefined;
  }
  listener?.(state);
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

function openFold(view: ReturnType<typeof render>) {
  flush(() => fireEvent.click(view.getByRole("button", { name: /Voice models/ })));
}

async function loadSelect(view: ReturnType<typeof render>): Promise<HTMLSelectElement> {
  openFold(view);
  return waitFor(() =>
    view.getByRole<HTMLSelectElement>("combobox", { name: "Speech-to-text Model" }),
  );
}

beforeEach(() => {
  setLocale("en-US");
  wireSpeech();
});

afterEach(() => {
  cleanup();
  localStorage.clear();
  vi.restoreAllMocks();
});

describe("VoiceModelsFold", () => {
  it("reads the voice Models on first open and shows the automatic choice and candidates", async () => {
    const pending = deferred<VoiceConfig>();
    const voice = vi.spyOn(api, "voiceConfig").mockReturnValue(pending.promise);
    const view = render(() => <VoiceModelsFold />);

    const summary = view.getByRole("button", { name: /Voice models/ });
    expect(voice).not.toHaveBeenCalled();
    expect(summary.getAttribute("aria-expanded")).toBe("false");
    expect(summary.textContent).toContain("Auto");

    openFold(view);
    expect(voice).toHaveBeenCalledOnce();
    expect(summary.getAttribute("aria-expanded")).toBe("true");
    expect(view.getByText("Loading…")).toBeTruthy();

    pending.resolve(config());
    const select = await waitFor(() =>
      view.getByRole<HTMLSelectElement>("combobox", { name: "Speech-to-text Model" }),
    );
    expect(select.value).toBe("auto");
    expect(Array.from(select.options).map((option) => option.textContent)).toEqual([
      "Auto (recommended)",
      "OpenAI · GPT-4o Transcribe · Space",
      "Groq · Whisper Large v3 Turbo · Space",
    ]);
    expect(view.getByText("Used automatically right now: OpenAI · GPT-4o Transcribe")).toBeTruthy();
    expect(summary.textContent).toContain("Auto · OpenAI · GPT-4o Transcribe");
  });

  it("stores a chosen Model on this device and clears the override when Auto returns", async () => {
    vi.spyOn(api, "voiceConfig").mockResolvedValue(config());
    const view = render(() => <VoiceModelsFold />);
    const select = await loadSelect(view);
    const groqOption = Array.from(select.options).find((option) =>
      option.textContent?.includes("Groq"),
    );
    if (!groqOption) throw new Error("missing Groq option");

    flush(() => fireEvent.change(select, { target: { value: groqOption.value } }));
    expect(dictationVoiceChoice()).toEqual({ providerId: "p-groq", modelId: "m-whisper" });
    expect(JSON.parse(localStorage.getItem("neha.voice.dictation.stt") ?? "null")).toEqual({
      providerId: "p-groq",
      modelId: "m-whisper",
    });
    expect(view.getByRole("button", { name: /Voice models/ }).textContent).toContain(
      "Whisper Large v3 Turbo",
    );

    flush(() => fireEvent.change(select, { target: { value: "auto" } }));
    expect(dictationVoiceChoice()).toBeNull();
    expect(localStorage.getItem("neha.voice.dictation.stt")).toBeNull();
    expect(view.getByRole("button", { name: /Voice models/ }).textContent).toContain(
      "Auto · OpenAI · GPT-4o Transcribe",
    );
  });

  it("keeps a saved choice that is still offered and clears one that is not", async () => {
    setDictationVoiceChoice({ providerId: "p-groq", modelId: "m-whisper" });
    vi.spyOn(api, "voiceConfig").mockResolvedValue(config());
    const kept = render(() => <VoiceModelsFold />);
    const select = await loadSelect(kept);
    const groqOption = Array.from(select.options).find((option) =>
      option.textContent?.includes("Groq"),
    );
    expect(select.value).toBe(groqOption?.value);
    expect(dictationVoiceChoice()).toEqual({ providerId: "p-groq", modelId: "m-whisper" });
    expect(kept.getByRole("button", { name: /Voice models/ }).textContent).toContain(
      "Whisper Large v3 Turbo",
    );
    kept.unmount();

    setDictationVoiceChoice({ providerId: "p-gone", modelId: "m-gone" });
    const stale = render(() => <VoiceModelsFold />);
    expect(stale.getByRole("button", { name: /Voice models/ }).textContent).toContain(
      "Chosen model",
    );
    const staleSelect = await loadSelect(stale);
    expect(staleSelect.value).toBe("auto");
    expect(dictationVoiceChoice()).toBeNull();
    expect(localStorage.getItem("neha.voice.dictation.stt")).toBeNull();
    expect(stale.getByRole("button", { name: /Voice models/ }).textContent).toContain(
      "Auto · OpenAI · GPT-4o Transcribe",
    );
  });

  it("guides the reader to Models when none is available and refreshes the read", async () => {
    const voice = vi
      .spyOn(api, "voiceConfig")
      .mockResolvedValueOnce({ available: false, auto: null, models: [] });
    const view = render(() => <VoiceModelsFold />);
    openFold(view);
    await waitFor(() =>
      expect(view.getByRole("button", { name: /Voice models/ }).textContent).toContain(
        "No usable voice model yet",
      ),
    );
    expect(view.getByText(/Connect a Provider that supports speech-to-text/)).toBeTruthy();
    expect(view.queryByRole("combobox")).toBeNull();

    voice.mockResolvedValueOnce(config());
    flush(() => fireEvent.click(view.getByRole("button", { name: "Refresh" })));
    await waitFor(() =>
      expect(view.getByRole("combobox", { name: "Speech-to-text Model" })).toBeTruthy(),
    );
    expect(voice).toHaveBeenCalledTimes(2);
  });

  it("shows a gentle error when the read fails and retries it", async () => {
    const voice = vi
      .spyOn(api, "voiceConfig")
      .mockRejectedValueOnce(new Error("offline"))
      .mockResolvedValueOnce(config());
    const view = render(() => <VoiceModelsFold />);
    openFold(view);
    await waitFor(() =>
      expect(view.getByText("Could not read the voice models right now.")).toBeTruthy(),
    );
    expect(view.queryByRole("combobox")).toBeNull();

    flush(() => fireEvent.click(view.getByRole("button", { name: "Try again" })));
    await waitFor(() =>
      expect(view.getByRole("combobox", { name: "Speech-to-text Model" })).toBeTruthy(),
    );
    expect(voice).toHaveBeenCalledTimes(2);
    expect(view.queryByText("Could not read the voice models right now.")).toBeNull();
  });
});

describe("VoiceModelsFold speech synthesis", () => {
  function ttsSelect(view: ReturnType<typeof render>): HTMLSelectElement {
    return view.getByRole<HTMLSelectElement>("combobox", { name: "Speech synthesis Model" });
  }

  async function loadSpeech(view: ReturnType<typeof render>): Promise<HTMLSelectElement> {
    openFold(view);
    return waitFor(() => ttsSelect(view));
  }

  it("shows the speech Models, the automatic choice, and the preview control", async () => {
    vi.spyOn(api, "voiceConfig").mockResolvedValue(speechConfig());
    const view = render(() => <VoiceModelsFold />);
    const select = await loadSpeech(view);
    expect(select.value).toBe("auto");
    expect(Array.from(select.options).map((option) => option.textContent)).toEqual([
      "Auto (recommended)",
      "OpenAI · TTS 1 · Space",
      "Groq · PlayAI TTS · Space",
    ]);
    expect(view.getByText("Used automatically right now: OpenAI · TTS 1")).toBeTruthy();
    expect(view.getByRole("button", { name: /Voice models/ }).textContent).toContain(
      "Auto · OpenAI · TTS 1",
    );
    expect(view.getByRole("button", { name: "Preview" })).toBeTruthy();
  });

  it("stores a chosen speech Model on this device and clears it when Auto returns", async () => {
    vi.spyOn(api, "voiceConfig").mockResolvedValue(speechConfig());
    const view = render(() => <VoiceModelsFold />);
    const select = await loadSpeech(view);
    const playai = Array.from(select.options).find((option) =>
      option.textContent?.includes("PlayAI TTS"),
    );
    if (!playai) throw new Error("missing PlayAI TTS option");

    flush(() => fireEvent.change(select, { target: { value: playai.value } }));
    expect(speechVoiceChoice()).toEqual({ providerId: "p-groq", modelId: "m-tts-2" });
    expect(JSON.parse(localStorage.getItem("neha.voice.speech.tts") ?? "null")).toEqual({
      providerId: "p-groq",
      modelId: "m-tts-2",
    });
    expect(view.getByRole("button", { name: /Voice models/ }).textContent).toContain("PlayAI TTS");

    flush(() => fireEvent.change(select, { target: { value: "auto" } }));
    expect(speechVoiceChoice()).toBeNull();
    expect(localStorage.getItem("neha.voice.speech.tts")).toBeNull();
    expect(view.getByRole("button", { name: /Voice models/ }).textContent).toContain(
      "Auto · OpenAI · TTS 1",
    );
  });

  it("keeps a saved speech choice that is still offered and clears one that is not", async () => {
    setSpeechVoiceChoice({ providerId: "p-groq", modelId: "m-tts-2" });
    vi.spyOn(api, "voiceConfig").mockResolvedValue(speechConfig());
    const kept = render(() => <VoiceModelsFold />);
    const select = await loadSpeech(kept);
    const playai = Array.from(select.options).find((option) =>
      option.textContent?.includes("PlayAI TTS"),
    );
    expect(select.value).toBe(playai?.value);
    expect(speechVoiceChoice()).toEqual({ providerId: "p-groq", modelId: "m-tts-2" });
    kept.unmount();

    setSpeechVoiceChoice({ providerId: "p-gone", modelId: "m-gone" });
    const stale = render(() => <VoiceModelsFold />);
    const staleSelect = await loadSpeech(stale);
    expect(staleSelect.value).toBe("auto");
    expect(speechVoiceChoice()).toBeNull();
    expect(localStorage.getItem("neha.voice.speech.tts")).toBeNull();
  });

  it("previews the sample through the shared player and stops it when asked", async () => {
    vi.spyOn(api, "voiceConfig").mockResolvedValue(speechConfig());
    const view = render(() => <VoiceModelsFold />);
    await loadSpeech(view);

    flush(() => fireEvent.click(view.getByRole("button", { name: "Preview" })));
    expect(vi.mocked(speakText)).toHaveBeenCalledTimes(1);
    expect(vi.mocked(speakText).mock.calls[0]?.[0]).toMatchObject({
      id: "settings-preview",
      text: "This is how I will sound when reading replies.",
    });
    expect(view.getByRole("button", { name: "Preparing…" })).toBeTruthy();

    flush(() => emitSpeech({ status: "playing" }));
    const stop = view.getByRole("button", { name: "Stop" });
    expect(stop).toBeTruthy();
    flush(() => fireEvent.click(stop));
    expect(vi.mocked(stopSpeak)).toHaveBeenCalledTimes(1);
    expect(view.getByRole("button", { name: "Preview" })).toBeTruthy();
  });

  it("shows a gentle preview failure and retries it", async () => {
    vi.spyOn(api, "voiceConfig").mockResolvedValue(speechConfig());
    const view = render(() => <VoiceModelsFold />);
    await loadSpeech(view);
    flush(() => fireEvent.click(view.getByRole("button", { name: "Preview" })));
    flush(() => emitSpeech({ status: "failed", failure: "upstream" }));
    expect(view.getByText("Could not play the sample. Try again.")).toBeTruthy();

    flush(() => fireEvent.click(view.getByRole("button", { name: "Preview" })));
    expect(vi.mocked(speakText)).toHaveBeenCalledTimes(2);
    expect(view.queryByText("Could not play the sample. Try again.")).toBeNull();
  });

  it("stops the sample when the fold closes or the page unmounts", async () => {
    vi.spyOn(api, "voiceConfig").mockResolvedValue(speechConfig());
    const view = render(() => <VoiceModelsFold />);
    await loadSpeech(view);
    flush(() => fireEvent.click(view.getByRole("button", { name: "Preview" })));
    flush(() => emitSpeech({ status: "playing" }));
    flush(() => fireEvent.click(view.getByRole("button", { name: /Voice models/ })));
    expect(vi.mocked(stopSpeak)).toHaveBeenCalledTimes(1);

    // Reopen and start another sample; leaving the page stops it too.
    openFold(view);
    flush(() => fireEvent.click(view.getByRole("button", { name: "Preview" })));
    flush(() => emitSpeech({ status: "playing" }));
    view.unmount();
    expect(vi.mocked(stopSpeak)).toHaveBeenCalledTimes(2);
  });

  it("guides the reader when no speech Model is connected without hiding dictation", async () => {
    vi.spyOn(api, "voiceConfig").mockResolvedValue(
      config({ tts: speech({ available: false, auto: null, models: [] }) }),
    );
    const view = render(() => <VoiceModelsFold />);
    openFold(view);
    await waitFor(() =>
      expect(view.getByRole("combobox", { name: "Speech-to-text Model" })).toBeTruthy(),
    );
    expect(
      view.getByText("No speech synthesis Model is connected yet. Add one in Settings → Models."),
    ).toBeTruthy();
    expect(view.queryByRole("combobox", { name: "Speech synthesis Model" })).toBeNull();
    expect(view.queryByRole("button", { name: "Preview" })).toBeNull();
  });

  it("shows the speech guidance on a Space that omits speech synthesis entirely", async () => {
    vi.spyOn(api, "voiceConfig").mockResolvedValue(config());
    const view = render(() => <VoiceModelsFold />);
    openFold(view);
    await waitFor(() =>
      expect(view.getByRole("combobox", { name: "Speech-to-text Model" })).toBeTruthy(),
    );
    expect(
      view.getByText("No speech synthesis Model is connected yet. Add one in Settings → Models."),
    ).toBeTruthy();
  });
});
