import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Model, Provider, VoiceConfig, VoiceModelOption } from "@/shared/api";
import {
  dictationVoiceChoice,
  setDictationVoiceChoice,
  setSpeechVoiceChoice,
  speechVoiceChoice,
  voiceMicDeviceId,
} from "@/shared/dictation";
import { loadAllCatalogs, setLocale } from "@/shared/i18n";
import { currentSpeakId, setVoiceConfigSnapshot, speakText, stopSpeak } from "@/shared/voice";
import VoiceModelsFold, { type VoiceModelsFoldProps } from "./VoiceModelsFold";

vi.mock("@/shared/voice", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/shared/voice")>();
  return {
    ...actual,
    speakText: vi.fn(),
    stopSpeak: vi.fn(),
    currentSpeakId: vi.fn(() => null),
  };
});

const { api } = await import("@/shared/http");

const openaiTranscribe: VoiceModelOption = {
  provider_id: "p-openai",
  provider_name: "OpenAI",
  provider_scope: "space",
  model_id: "m-transcribe",
  model: "gpt-4o-transcribe",
  display_name: "GPT-4o Transcribe",
};

const groqWhisper: VoiceModelOption = {
  provider_id: "p-groq",
  provider_name: "Groq",
  provider_scope: "space",
  model_id: "m-whisper",
  model: "whisper-large-v3-turbo",
  display_name: "Whisper Large v3 Turbo",
};

const openaiTts: VoiceModelOption = {
  provider_id: "p-openai",
  provider_name: "OpenAI",
  provider_scope: "space",
  model_id: "m-tts-1",
  model: "tts-1",
  display_name: "TTS 1",
  api: "openai",
};

const groqTts: VoiceModelOption = {
  provider_id: "p-groq",
  provider_name: "Groq",
  provider_scope: "space",
  model_id: "m-tts-2",
  model: "playai-tts",
  display_name: "PlayAI TTS",
  api: "openai",
};

const cartesiaTts: VoiceModelOption = {
  provider_id: "p-cartesia",
  provider_name: "Cartesia",
  provider_scope: "space",
  model_id: "m-sonic",
  model: "sonic-3.6-2026-08-27",
  display_name: "Sonic 3.6",
  api: "cartesia",
};

function config(overrides: Partial<VoiceConfig> = {}): VoiceConfig {
  return {
    available: true,
    auto: openaiTranscribe,
    models: [openaiTranscribe, groqWhisper],
    tts: { available: true, auto: openaiTts, models: [openaiTts, groqTts] },
    ...overrides,
  };
}

function provider(id: string, name: string, overrides: Partial<Provider> = {}): Provider {
  return {
    id,
    protocol: "openai_responses",
    base_url: `https://${id}.example.invalid/v1`,
    vendor: null,
    name,
    enabled: true,
    scope: "space",
    ...overrides,
  };
}

function speechModel(id: string, providerId: string, speech: "transcribe" | "synthesize"): Model {
  return {
    id,
    name: id,
    provider: providerId,
    context_limit: 0,
    max_output: 0,
    reads_images: false,
    thinks: false,
    tools: false,
    thinking: null,
    thinking_levels: [],
    is_default: false,
    speech,
  };
}

let activeId: string | null = null;
let activeListener: ((state: { status: string }) => void) | undefined;

function wireSpeech() {
  activeId = null;
  activeListener = undefined;
  vi.mocked(speakText).mockReset();
  vi.mocked(stopSpeak).mockReset();
  vi.mocked(currentSpeakId).mockReset();
  vi.mocked(currentSpeakId).mockImplementation(() => activeId);
  vi.mocked(speakText).mockImplementation((options) => {
    activeId = options.id;
    activeListener = options.onState as (state: { status: string }) => void;
    options.onState?.({ status: "loading" } as never);
  });
  vi.mocked(stopSpeak).mockImplementation(() => {
    const listener = activeListener;
    activeId = null;
    activeListener = undefined;
    listener?.({ status: "stopped" });
  });
}

function emitSpeech(status: "playing" | "ended" | "failed" | "stopped") {
  const listener = activeListener;
  if (status === "ended" || status === "failed" || status === "stopped") {
    activeId = null;
    activeListener = undefined;
  }
  listener?.({ status });
}

function row(view: ReturnType<typeof render>): HTMLButtonElement {
  const found = view.container.querySelector<HTMLButtonElement>(".voice-models__row");
  if (!found) throw new Error("no Voice row");
  return found;
}

function dialog(): HTMLElement {
  const found = document.querySelector<HTMLElement>(".voice-models__dialog");
  if (!found) throw new Error("no Voice dialog");
  return found;
}

function openDialog(view: ReturnType<typeof render>) {
  flush(() => fireEvent.click(row(view)));
}

function selectOf(role: "transcribe" | "synthesize"): HTMLSelectElement {
  const found = dialog().querySelector<HTMLSelectElement>(`[data-voice-role="${role}"] select`);
  if (!found) throw new Error(`no ${role} select`);
  return found;
}

// The Models page's own records: the two voice Providers with one speech
// Model each, exactly what makes the row read on its own.
const pageProviders = [provider("p-openai", "OpenAI"), provider("p-groq", "Groq")];
const pageModels = [
  speechModel("m-transcribe", "p-openai", "transcribe"),
  speechModel("m-whisper", "p-groq", "transcribe"),
  speechModel("m-tts-1", "p-openai", "synthesize"),
  speechModel("m-tts-2", "p-groq", "synthesize"),
];

function renderFold(overrides: Partial<VoiceModelsFoldProps> = {}) {
  return render(() => (
    <VoiceModelsFold providers={pageProviders} models={pageModels} {...overrides} />
  ));
}

beforeEach(async () => {
  setVoiceConfigSnapshot(null);
  setLocale("en-US");
  await loadAllCatalogs("en-US");
  await loadAllCatalogs("zh-CN");
  wireSpeech();
});

afterEach(() => {
  cleanup();
  localStorage.clear();
  Reflect.deleteProperty(navigator, "mediaDevices");
  vi.restoreAllMocks();
});

describe("VoiceModelsFold", () => {
  it("states the automatic voices on its row and reads them once for the dialog", async () => {
    const voice = vi.spyOn(api, "voiceConfig").mockResolvedValue(config());
    const view = renderFold();

    await waitFor(() => expect(row(view).textContent).toContain("Auto · OpenAI"));
    expect(voice).toHaveBeenCalledOnce();
    expect(row(view).getAttribute("aria-haspopup")).toBe("dialog");
    expect(document.querySelector(".voice-models__dialog")).toBeNull();

    openDialog(view);
    expect(document.querySelector(".voice-models__dialog")).toBeTruthy();
    await waitFor(() => expect(selectOf("transcribe").value).toBe("auto"));
    expect(Array.from(selectOf("transcribe").options).map((option) => option.textContent)).toEqual([
      "Auto (recommended)",
      "OpenAI · GPT-4o Transcribe · Space",
      "Groq · Whisper Large v3 Turbo · Space",
    ]);
    expect(
      within(dialog()).getByText("Used automatically right now: OpenAI · GPT-4o Transcribe"),
    ).toBeTruthy();
    expect(selectOf("synthesize").value).toBe("auto");
    expect(voice).toHaveBeenCalledOnce();
  });

  it("tags streaming-only dictation Models and shows the automatic live voice Model read-only", async () => {
    const deepgramFlux: VoiceModelOption = {
      ...openaiTranscribe,
      provider_id: "p-deepgram",
      provider_name: "Deepgram",
      model_id: "m-flux",
      model: "flux-general-en",
      display_name: "Deepgram Flux",
      streaming_only: true,
    };
    const liveModel = {
      provider_id: "p-dashscope",
      provider_name: "DashScope",
      provider_scope: "space" as const,
      model_id: "m-omni",
      model: "qwen3.5-omni-flash-realtime",
      display_name: "Qwen3.5 Omni Realtime",
    };
    vi.spyOn(api, "voiceConfig").mockResolvedValue(
      config({
        auto: deepgramFlux,
        models: [deepgramFlux, openaiTranscribe],
        realtime: { available: true, auto: liveModel, models: [liveModel] },
      }),
    );
    const view = renderFold();
    await waitFor(() => expect(row(view).textContent).toContain("Auto · Deepgram"));
    openDialog(view);
    await waitFor(() => expect(selectOf("transcribe")).toBeTruthy());
    expect(Array.from(selectOf("transcribe").options).map((option) => option.textContent)).toEqual([
      "Auto (recommended)",
      "Deepgram · Deepgram Flux · Space · Streaming only",
      "OpenAI · GPT-4o Transcribe · Space",
    ]);
    expect(within(dialog()).getAllByText("Streaming only").length).toBeGreaterThanOrEqual(1);
    expect(within(dialog()).getByText("Live voice")).toBeTruthy();
    expect(within(dialog()).getByText("Qwen3.5 Omni Realtime")).toBeTruthy();
    expect(within(dialog()).getByText("DashScope")).toBeTruthy();
    expect(
      within(dialog()).getByText("Selected automatically for live voice conversations."),
    ).toBeTruthy();
    expect(within(dialog()).queryByRole("combobox", { name: "Live voice" })).toBeNull();
  });

  it("names a realtime-only live voice setup instead of claiming no voice Provider exists", async () => {
    const liveModel = {
      provider_id: "p-dashscope",
      provider_name: "DashScope",
      provider_scope: "space" as const,
      model_id: "m-omni",
      model: "qwen3.5-omni-flash-realtime",
      display_name: "Qwen3.5 Omni Realtime",
    };
    vi.spyOn(api, "voiceConfig").mockResolvedValue(
      config({
        available: false,
        auto: null,
        models: [],
        tts: { available: false, auto: null, models: [] },
        realtime: { available: true, auto: liveModel, models: [liveModel] },
      }),
    );
    const view = renderFold({ providers: [], models: [] });
    openDialog(view);
    await waitFor(() => expect(row(view).textContent).toContain("Auto · DashScope"));
    expect(within(dialog()).getByText("Live voice")).toBeTruthy();
    expect(within(dialog()).getByText("Qwen3.5 Omni Realtime")).toBeTruthy();
    expect(within(dialog()).queryByText("No voice Provider is connected yet.")).toBeNull();
  });

  it("lists Cartesia TTS only under Read aloud and selects it for previews", async () => {
    vi.spyOn(api, "voiceConfig").mockResolvedValue(
      config({
        tts: { available: true, auto: cartesiaTts, models: [cartesiaTts, openaiTts] },
      }),
    );
    const view = renderFold();
    await waitFor(() => expect(row(view).textContent).toContain("Auto · OpenAI, Cartesia"));
    openDialog(view);
    await waitFor(() => expect(selectOf("synthesize")).toBeTruthy());
    expect(Array.from(selectOf("synthesize").options).map((option) => option.textContent)).toEqual([
      "Auto (recommended)",
      "Cartesia · Sonic 3.6 · Space",
      "OpenAI · TTS 1 · Space",
    ]);
    // Cartesia is TTS-only: its Model never appears as a dictation candidate.
    expect(Array.from(selectOf("transcribe").options).map((option) => option.textContent)).toEqual([
      "Auto (recommended)",
      "OpenAI · GPT-4o Transcribe · Space",
      "Groq · Whisper Large v3 Turbo · Space",
    ]);
    flush(() =>
      fireEvent.change(selectOf("synthesize"), {
        target: { value: JSON.stringify(["p-cartesia", "m-sonic"]) },
      }),
    );
    expect(speechVoiceChoice()).toEqual({ providerId: "p-cartesia", modelId: "m-sonic" });
    flush(() => fireEvent.click(within(dialog()).getByRole("button", { name: "Preview" })));
    expect(speakText).toHaveBeenCalled();
  });

  it("stores each role's chosen Model on this device and clears it when Auto returns", async () => {
    vi.spyOn(api, "voiceConfig").mockResolvedValue(config());
    const view = renderFold();
    openDialog(view);
    await waitFor(() => expect(selectOf("transcribe")).toBeTruthy());

    flush(() =>
      fireEvent.change(selectOf("transcribe"), {
        target: { value: JSON.stringify(["p-groq", "m-whisper"]) },
      }),
    );
    expect(dictationVoiceChoice()).toEqual({ providerId: "p-groq", modelId: "m-whisper" });
    flush(() =>
      fireEvent.change(selectOf("synthesize"), {
        target: { value: JSON.stringify(["p-groq", "m-tts-2"]) },
      }),
    );
    expect(speechVoiceChoice()).toEqual({ providerId: "p-groq", modelId: "m-tts-2" });
    expect(row(view).textContent).toContain("Whisper Large v3 Turbo · PlayAI TTS");

    flush(() => fireEvent.change(selectOf("transcribe"), { target: { value: "auto" } }));
    expect(dictationVoiceChoice()).toBeNull();
    expect(localStorage.getItem("neha.voice.dictation.stt")).toBeNull();
  });

  it("offers a Microphone block only with multiple labelled inputs and stores the choice", async () => {
    Object.defineProperty(navigator, "mediaDevices", {
      configurable: true,
      value: {
        enumerateDevices: vi.fn(async () => [
          {
            kind: "audioinput",
            deviceId: "mic-built-in",
            label: "MacBook Microphone",
            groupId: "",
            toJSON: () => ({}),
          },
          {
            kind: "audioinput",
            deviceId: "mic-usb",
            label: "USB Studio Mic",
            groupId: "",
            toJSON: () => ({}),
          },
        ]),
        addEventListener: vi.fn(),
        removeEventListener: vi.fn(),
      },
    });
    vi.spyOn(api, "voiceConfig").mockResolvedValue(config());
    const view = renderFold();
    await waitFor(() => expect(row(view).textContent).toContain("Auto · OpenAI"));
    openDialog(view);
    await waitFor(() => expect(selectOf("transcribe")).toBeTruthy());
    const select = await waitFor(() =>
      within(dialog()).getByRole<HTMLSelectElement>("combobox", { name: "Microphone" }),
    );
    expect(Array.from(select.options).map((option) => option.textContent)).toEqual([
      "System default",
      "MacBook Microphone",
      "USB Studio Mic",
    ]);
    expect(select.value).toBe("");
    flush(() => fireEvent.change(select, { target: { value: "mic-usb" } }));
    expect(localStorage.getItem("neha.voice.mic")).toBe("mic-usb");
    expect(voiceMicDeviceId()).toBe("mic-usb");

    // Reopening reads the saved device, and System default clears it.
    flush(() => fireEvent.click(within(dialog()).getByRole("button", { name: "Close" })));
    openDialog(view);
    const reopened = await waitFor(() =>
      within(dialog()).getByRole<HTMLSelectElement>("combobox", { name: "Microphone" }),
    );
    expect(reopened.value).toBe("mic-usb");
    flush(() => fireEvent.change(reopened, { target: { value: "" } }));
    expect(localStorage.getItem("neha.voice.mic")).toBeNull();
  });

  it("hides the Microphone block for one input or before permission exposes labels", async () => {
    Object.defineProperty(navigator, "mediaDevices", {
      configurable: true,
      value: {
        enumerateDevices: vi.fn(async () => [
          {
            kind: "audioinput",
            deviceId: "mic-built-in",
            label: "MacBook Microphone",
            groupId: "",
            toJSON: () => ({}),
          },
        ]),
        addEventListener: vi.fn(),
        removeEventListener: vi.fn(),
      },
    });
    vi.spyOn(api, "voiceConfig").mockResolvedValue(config());
    const single = renderFold();
    openDialog(single);
    await waitFor(() => expect(selectOf("transcribe")).toBeTruthy());
    await waitFor(() => expect(navigator.mediaDevices.enumerateDevices).toHaveBeenCalled());
    expect(within(dialog()).queryByRole("combobox", { name: "Microphone" })).toBeNull();
    single.unmount();

    Object.defineProperty(navigator, "mediaDevices", {
      configurable: true,
      value: {
        enumerateDevices: vi.fn(async () => [
          {
            kind: "audioinput",
            deviceId: "mic-a",
            label: "",
            groupId: "",
            toJSON: () => ({}),
          },
          {
            kind: "audioinput",
            deviceId: "mic-b",
            label: "",
            groupId: "",
            toJSON: () => ({}),
          },
        ]),
        addEventListener: vi.fn(),
        removeEventListener: vi.fn(),
      },
    });
    const unpermitted = renderFold();
    openDialog(unpermitted);
    await waitFor(() => expect(selectOf("transcribe")).toBeTruthy());
    await waitFor(() => expect(navigator.mediaDevices.enumerateDevices).toHaveBeenCalled());
    expect(within(dialog()).queryByRole("combobox", { name: "Microphone" })).toBeNull();
  });

  it("clears a saved choice the Space no longer offers", async () => {
    setDictationVoiceChoice({ providerId: "p-gone", modelId: "m-gone" });
    setSpeechVoiceChoice({ providerId: "p-gone", modelId: "m-gone" });
    vi.spyOn(api, "voiceConfig").mockResolvedValue(config());
    const view = renderFold();

    await waitFor(() => expect(row(view).textContent).toContain("Auto · OpenAI"));
    openDialog(view);
    await waitFor(() => expect(selectOf("transcribe").value).toBe("auto"));
    expect(dictationVoiceChoice()).toBeNull();
    expect(speechVoiceChoice()).toBeNull();
  });

  it("re-reads the candidates when a speech Model or its Provider changes underneath", async () => {
    const voice = vi.spyOn(api, "voiceConfig").mockResolvedValue(config());
    const [models, setModels] = createSignal<Model[]>([
      speechModel("m-transcribe", "p-openai", "transcribe"),
    ]);
    const [providers, setProviders] = createSignal<Provider[]>([provider("p-openai", "OpenAI")]);
    const view = render(() => <VoiceModelsFold providers={providers()} models={models()} />);
    await waitFor(() => expect(voice).toHaveBeenCalledOnce());

    // Turning the only dictation Model off in the list below changes what the
    // automatic choice can be, so the row must not keep the stale provider.
    flush(() =>
      setModels([
        { ...speechModel("m-transcribe", "p-openai", "transcribe"), overrides: { enabled: false } },
      ]),
    );
    await waitFor(() => expect(voice).toHaveBeenCalledTimes(2));
    expect(view.container).toBeTruthy();
    flush(() => setProviders([provider("p-openai", "OpenAI", { enabled: false })]));
    await waitFor(() => expect(voice).toHaveBeenCalledTimes(3));
  });

  it("explains a paused voice Provider and takes the reader to it", async () => {
    vi.spyOn(api, "voiceConfig").mockResolvedValue({
      available: false,
      auto: null,
      models: [],
      tts: { available: false, auto: null, models: [] },
    });
    const onShowProvider = vi.fn();
    const view = renderFold({
      providers: [provider("p-openai", "OpenAI", { enabled: false })],
      models: [speechModel("m-transcribe", "p-openai", "transcribe")],
      onShowProvider,
    });

    await waitFor(() => expect(row(view).textContent).toContain("No usable voice model yet"));
    openDialog(view);
    await waitFor(() => expect(within(dialog()).getByText("OpenAI is disabled.")).toBeTruthy());
    flush(() => fireEvent.click(within(dialog()).getByRole("button", { name: "View Provider" })));
    expect(onShowProvider).toHaveBeenCalledWith("p-openai");
    expect(document.querySelector(".voice-models__dialog")).toBeNull();
  });

  it("offers to add a Provider when no voice Provider exists", async () => {
    vi.spyOn(api, "voiceConfig").mockResolvedValue({
      available: false,
      auto: null,
      models: [],
      tts: { available: false, auto: null, models: [] },
    });
    const onAddProvider = vi.fn();
    const voice = vi.spyOn(api, "voiceConfig").mockResolvedValue({
      available: false,
      auto: null,
      models: [],
      tts: { available: false, auto: null, models: [] },
    });
    const view = renderFold({ providers: [], models: [], onAddProvider });

    // A Models list with no speech Model leaves the voice routes alone until
    // the reader asks for the dialog.
    expect(voice).not.toHaveBeenCalled();
    expect(row(view).textContent).toContain("Auto");
    openDialog(view);
    await waitFor(() => expect(row(view).textContent).toContain("No usable voice model yet"));
    // Both roles are empty for the same reason, so one hint names it once and
    // one Add Provider is the whole next step.
    await waitFor(() =>
      expect(within(dialog()).getByText("No voice Provider is connected yet.")).toBeTruthy(),
    );
    expect(within(dialog()).queryAllByText("No voice Provider is connected yet.")).toHaveLength(1);
    const adds = within(dialog()).getAllByRole("button", { name: "Add Provider" });
    expect(adds).toHaveLength(1);
    flush(() => fireEvent.click(adds[0] as HTMLElement));
    expect(onAddProvider).toHaveBeenCalledOnce();
    expect(document.querySelector(".voice-models__dialog")).toBeNull();
  });

  it("keeps a chosen Model on reopen and still describes Auto in words", async () => {
    vi.spyOn(api, "voiceConfig").mockResolvedValue(config());
    const view = renderFold();
    await waitFor(() => expect(row(view).textContent).toContain("Auto · OpenAI"));
    openDialog(view);
    await waitFor(() => expect(selectOf("transcribe").value).toBe("auto"));

    // The automatic choice names itself in words, not only by the word Auto.
    const described = selectOf("transcribe").getAttribute("aria-describedby");
    expect(described).toBeTruthy();
    expect(document.getElementById(described ?? "")?.textContent).toBe(
      "Used automatically right now: OpenAI · GPT-4o Transcribe",
    );

    flush(() =>
      fireEvent.change(selectOf("transcribe"), {
        target: { value: JSON.stringify(["p-groq", "m-whisper"]) },
      }),
    );
    expect(selectOf("transcribe").value).toBe(JSON.stringify(["p-groq", "m-whisper"]));
    expect(selectOf("transcribe").getAttribute("aria-describedby")).toBeNull();

    // Closing and reopening keeps the reader's stored choice: the device
    // preference, not the automatic one, is what the field shows.
    flush(() => fireEvent.click(within(dialog()).getByRole("button", { name: "Close" })));
    openDialog(view);
    await waitFor(() => expect(selectOf("transcribe")).toBeTruthy());
    expect(selectOf("transcribe").value).toBe(JSON.stringify(["p-groq", "m-whisper"]));
    expect(row(view).textContent).toContain("Whisper Large v3 Turbo");
    expect(dictationVoiceChoice()).toEqual({ providerId: "p-groq", modelId: "m-whisper" });
  });

  it("reopens with fresh candidates only after the page bumps reopen", async () => {
    const voice = vi.spyOn(api, "voiceConfig").mockResolvedValue(config());
    const [reopen, setReopen] = createSignal(0);
    const view = render(() => (
      <VoiceModelsFold providers={pageProviders} models={pageModels} reopen={reopen()} />
    ));
    await waitFor(() => expect(voice).toHaveBeenCalledOnce());
    expect(document.querySelector(".voice-models__dialog")).toBeNull();

    flush(() => setReopen((value) => value + 1));
    await waitFor(() => expect(document.querySelector(".voice-models__dialog")).toBeTruthy());
    expect(voice).toHaveBeenCalledTimes(2);
    // Closing the dialog keeps it closed on an unchanged reopen value.
    flush(() => fireEvent.click(within(dialog()).getByRole("button", { name: "Close" })));
    expect(document.querySelector(".voice-models__dialog")).toBeNull();
    expect(view.container.querySelectorAll(".voice-models__row")).toHaveLength(1);
  });

  it("guides the reader when no Model matches a role without pretending it works", async () => {
    vi.spyOn(api, "voiceConfig").mockResolvedValue(
      config({ tts: { available: false, auto: null, models: [] } }),
    );
    const onShowProvider = vi.fn();
    const view = renderFold({
      providers: [provider("p-openai", "OpenAI")],
      models: [
        {
          ...speechModel("m-tts-1", "p-openai", "synthesize"),
          overrides: { enabled: false },
        },
      ],
      onShowProvider,
    });
    openDialog(view);
    await waitFor(() => expect(selectOf("transcribe")).toBeTruthy());
    expect(within(dialog()).getByText("Read-aloud Models on OpenAI are disabled.")).toBeTruthy();
    expect(dialog().querySelector('[data-voice-role="synthesize"] select')).toBeNull();
    // Toggling the Model that the list already turned off is the reader's next
    // step, and the page owns that Provider's controls.
    flush(() => fireEvent.click(within(dialog()).getByRole("button", { name: "View Provider" })));
    expect(onShowProvider).toHaveBeenCalledWith("p-openai");
  });

  it("previews the sample through the shared player and stops it when the dialog closes", async () => {
    vi.spyOn(api, "voiceConfig").mockResolvedValue(config());
    const view = renderFold();
    openDialog(view);
    await waitFor(() => expect(selectOf("synthesize")).toBeTruthy());

    flush(() => fireEvent.click(within(dialog()).getByRole("button", { name: "Preview" })));
    expect(vi.mocked(speakText).mock.calls[0]?.[0]).toMatchObject({
      id: "settings-preview",
      text: "This is how I will sound when reading replies.",
    });
    expect(within(dialog()).getByRole("button", { name: "Preparing…" })).toBeTruthy();

    flush(() => emitSpeech("playing"));
    flush(() => fireEvent.click(within(dialog()).getByRole("button", { name: "Stop" })));
    expect(vi.mocked(stopSpeak)).toHaveBeenCalledOnce();
    flush(() => fireEvent.click(within(dialog()).getByRole("button", { name: "Close" })));
    expect(document.querySelector(".voice-models__dialog")).toBeNull();
  });

  it("shows a gentle read failure and retries it from the row", async () => {
    const voice = vi
      .spyOn(api, "voiceConfig")
      .mockRejectedValueOnce(new Error("offline"))
      .mockResolvedValueOnce(config());
    const view = renderFold();
    await waitFor(() => expect(voice).toHaveBeenCalledOnce());
    await waitFor(() => expect(voice).toHaveBeenCalledOnce());
    openDialog(view);
    await waitFor(() =>
      expect(within(dialog()).getByText("Could not read the voice models right now.")).toBeTruthy(),
    );
    flush(() => fireEvent.click(within(dialog()).getByRole("button", { name: "Try again" })));
    await waitFor(() => expect(selectOf("transcribe")).toBeTruthy());
    expect(voice).toHaveBeenCalledTimes(2);
    expect(within(dialog()).queryByText("Could not read the voice models right now.")).toBeNull();
  });

  it("loads and refreshes voice config when only a realtime-only Model is configured", async () => {
    const liveModel = {
      provider_id: "p-dashscope",
      provider_name: "DashScope",
      provider_scope: "space" as const,
      model_id: "m-omni",
      model: "qwen3.5-omni-flash-realtime",
      display_name: "Qwen3.5 Omni Realtime",
    };
    const voice = vi.spyOn(api, "voiceConfig").mockResolvedValue(
      config({
        available: false,
        auto: null,
        models: [],
        tts: { available: false, auto: null, models: [] },
        realtime: { available: true, auto: liveModel, models: [liveModel] },
      }),
    );
    const realtimeModel: Model = {
      id: "m-omni",
      name: "qwen3.5-omni-flash-realtime",
      provider: "p-dashscope",
      context_limit: 0,
      max_output: 0,
      reads_images: false,
      thinks: false,
      tools: false,
      thinking: null,
      thinking_levels: [],
      is_default: false,
      realtime: "dash_scope_qwen_omni",
    };
    const [models, setModels] = createSignal<Model[]>([realtimeModel]);
    const view = render(() => (
      <VoiceModelsFold providers={[provider("p-dashscope", "DashScope")]} models={models()} />
    ));
    await waitFor(() => expect(row(view).textContent).toContain("Auto · DashScope"));
    expect(voice).toHaveBeenCalledTimes(1);

    // Toggling the realtime-only Model updates the fingerprint and refreshes voice config.
    flush(() => setModels([{ ...realtimeModel, overrides: { enabled: false } }]));
    await waitFor(() => expect(voice).toHaveBeenCalledTimes(2));
  });
});
