// One cached read of the Space's speech Models, shared by the Settings voice
// list, the Bot panel voice picker, and read-aloud. The VoiceConfig names the
// TTS API (`api`) of each Model; the client never classifies Model names to
// decide between OpenAI and Cartesia voices.

import { createSignal, untrack } from "solid-js";
import type { VoiceSpeechApi } from "@/generated/voice";
import type { VoiceConfig } from "@/shared/api";
import {
  SPEECH_VOICES,
  speechVoiceChoice,
  speechVoiceChoiceRevision,
  type VoiceModelChoice,
} from "@/shared/dictation";
import { api } from "@/shared/http";

// Cartesia's default read-aloud voice: Skylar.
export const CARTESIA_DEFAULT_VOICE = "db6b0ed5-d5d3-463d-ae85-518a07d3c2b4";

export interface CartesiaVoice {
  id: string;
  name: string;
  default?: boolean;
}

// Cartesia's curated official voices. The full Cartesia voice library is out
// of scope; a reader can still enter a custom voice id.
export const CARTESIA_VOICES: readonly CartesiaVoice[] = [
  { id: CARTESIA_DEFAULT_VOICE, name: "Skylar", default: true },
  { id: "47c38ca4-5f35-497b-b1a3-415245fb35e1", name: "Daniel" },
  { id: "9626c31c-bec5-4cca-baa8-f8ba9e84c8bc", name: "Jacqueline" },
  { id: "62ae83ad-4f6a-430b-af41-a9bede9286ca", name: "Gemma" },
  { id: "ef191366-f52f-447a-a398-ed8c0f2943a1", name: "Archie" },
];

const CARTESIA_VOICE_IDS = new Set(CARTESIA_VOICES.map((voice) => voice.id));

const [voiceConfig, setVoiceConfig] = createSignal<VoiceConfig | null>(null);
let requestSeq = 0;
let inFlight: { id: number; promise: Promise<VoiceConfig> } | null = null;

export function currentVoiceConfig(): VoiceConfig | null {
  return voiceConfig();
}

/** Sets the cached read (tests or an immediate surface read). */
export function setVoiceConfigSnapshot(config: VoiceConfig | null): void {
  requestSeq += 1;
  inFlight = null;
  setVoiceConfig(config);
}

/** Clears the cached read, e.g. when the signed-in Account changes. */
export function resetVoiceConfig(): void {
  setVoiceConfigSnapshot(null);
}

/**
 * Reads the Space's speech Models once and shares the answer. A forced read
 * (a Provider or Model changed underneath) supersedes any read in flight.
 */
export function loadVoiceConfig(options: { force?: boolean } = {}): Promise<VoiceConfig> {
  const cached = untrack(voiceConfig);
  if (options.force !== true && cached !== null) return Promise.resolve(cached);
  if (options.force !== true && inFlight !== null) return inFlight.promise;

  const id = ++requestSeq;
  const promise = api.voiceConfig().then(
    (result) => {
      if (inFlight?.id === id) inFlight = null;
      if (id === requestSeq) setVoiceConfig(result);
      return result;
    },
    (error) => {
      if (inFlight?.id === id) inFlight = null;
      throw error;
    },
  );
  inFlight = { id, promise };
  return promise;
}

/** The API of the TTS Model a read-aloud request would use. */
export function ttsApiForConfig(
  config: VoiceConfig | null | undefined,
  choice: VoiceModelChoice | null,
): VoiceSpeechApi | null {
  const tts = config?.tts;
  if (!tts) return null;
  if (choice !== null) {
    const chosen = tts.models.find(
      (model) => model.provider_id === choice.providerId && model.model_id === choice.modelId,
    );
    if (chosen !== undefined) return chosen.api ?? null;
  }
  return tts.auto?.api ?? null;
}

/** The current TTS API, including an explicit device Model choice. */
export function currentTtsApi(): VoiceSpeechApi | null {
  speechVoiceChoiceRevision();
  return ttsApiForConfig(currentVoiceConfig(), speechVoiceChoice());
}

/** Whether a voice id belongs to the selected speech API. */
export function voiceCompatibleWithApi(
  voice: string,
  api: VoiceSpeechApi | null | undefined,
): boolean {
  if (voice === "") return true;
  if (api === "cartesia") return !SPEECH_VOICES.includes(voice);
  if (api === "openai") return !CARTESIA_VOICE_IDS.has(voice);
  return true;
}

/**
 * A voice safe to send to the selected API. A legacy OpenAI name under
 * Cartesia falls back to Skylar; a Cartesia voice under OpenAI falls back to
 * the Provider default (no explicit voice). Unknown APIs keep the stored
 * value so an older Space behaves as before.
 */
export function resolveVoiceForApi(
  voice: string | null | undefined,
  api: VoiceSpeechApi | null | undefined,
): string {
  const value = (voice ?? "").trim();
  if (value === "" || voiceCompatibleWithApi(value, api)) return value;
  return api === "cartesia" ? CARTESIA_DEFAULT_VOICE : "";
}
