import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { api, type VoiceConfig, type VoiceModelOption } from "@/shared/api";
import { dictationVoiceChoice, setDictationVoiceChoice } from "@/shared/audio";
import { setLocale } from "@/shared/i18n";
import VoiceModelsFold from "./VoiceModelsFold";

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

beforeEach(() => setLocale("en-US"));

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
