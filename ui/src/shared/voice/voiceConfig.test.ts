import { afterEach, describe, expect, it, vi } from "vitest";
import type { VoiceConfig, VoiceModelOption } from "@/shared/api";
import { setSpeechVoiceChoice } from "@/shared/dictation";
import { api } from "@/shared/http";
import {
  CARTESIA_DEFAULT_VOICE,
  CARTESIA_VOICES,
  loadVoiceConfig,
  resolveVoiceForApi,
  setVoiceConfigSnapshot,
  ttsApiForConfig,
  voiceCompatibleWithApi,
} from "./voiceConfig";

function option(providerId: string, modelId: string, api: "openai" | "cartesia"): VoiceModelOption {
  return {
    provider_id: providerId,
    provider_name: providerId,
    provider_scope: "space",
    model_id: modelId,
    model: modelId,
    display_name: modelId,
    api,
  };
}

function config(): VoiceConfig {
  return {
    available: true,
    auto: null,
    models: [],
    tts: {
      available: true,
      auto: option("p-cartesia", "sonic", "cartesia"),
      models: [option("p-openai", "tts-1", "openai"), option("p-cartesia", "sonic", "cartesia")],
    },
  };
}

afterEach(() => {
  setVoiceConfigSnapshot(null);
  setSpeechVoiceChoice(null);
  localStorage.clear();
  vi.restoreAllMocks();
});

describe("voice API metadata", () => {
  it("reads the selected TTS Model's API and falls back to the automatic Model", () => {
    const value = config();
    expect(ttsApiForConfig(value, null)).toBe("cartesia");
    expect(ttsApiForConfig(value, { providerId: "p-openai", modelId: "tts-1" })).toBe("openai");
    expect(ttsApiForConfig(value, { providerId: "p-gone", modelId: "gone" })).toBe("cartesia");
    expect(ttsApiForConfig({ available: true, auto: null, models: [] }, null)).toBeNull();
  });

  it("resolves legacy voices against the selected API", () => {
    expect(resolveVoiceForApi("alloy", "cartesia")).toBe(CARTESIA_DEFAULT_VOICE);
    expect(resolveVoiceForApi("alloy", "openai")).toBe("alloy");
    expect(resolveVoiceForApi(CARTESIA_VOICES[1]?.id ?? "", "openai")).toBe("");
    expect(resolveVoiceForApi(CARTESIA_VOICES[1]?.id ?? "", "cartesia")).toBe(
      CARTESIA_VOICES[1]?.id,
    );
    expect(resolveVoiceForApi("custom-voice", "cartesia")).toBe("custom-voice");
    expect(resolveVoiceForApi("alloy", null)).toBe("alloy");
    expect(voiceCompatibleWithApi("alloy", "cartesia")).toBe(false);
    expect(voiceCompatibleWithApi(CARTESIA_DEFAULT_VOICE, "openai")).toBe(false);
  });

  it("keeps the optional realtime choices separate from TTS API selection", () => {
    const value: VoiceConfig = {
      ...config(),
      realtime: { available: true, auto: null, models: [] },
    };
    expect(ttsApiForConfig(value, null)).toBe("cartesia");
    expect(ttsApiForConfig(value, { providerId: "p-openai", modelId: "tts-1" })).toBe("openai");
  });

  it("caches one VoiceConfig read and forces a fresh read on request", async () => {
    const fetch = vi.spyOn(api, "voiceConfig").mockResolvedValue(config());
    const [first, second] = await Promise.all([loadVoiceConfig(), loadVoiceConfig()]);
    expect(first).toEqual(second);
    expect(fetch).toHaveBeenCalledTimes(1);
    await loadVoiceConfig();
    expect(fetch).toHaveBeenCalledTimes(1);
    await loadVoiceConfig({ force: true });
    expect(fetch).toHaveBeenCalledTimes(2);
  });
});
