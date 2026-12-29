import { createSignal } from "solid-js";

// Device-level Voice preferences. They follow the same `neha.*` localStorage
// conventions as locale and theme: a browser profile keeps them, and the
// Space never stores or shares them.

const POLISH_KEY = "neha.voice.dictation.polish";
const VOICE_CHOICE_KEY = "neha.voice.dictation.stt";
const SPEECH_VOICE_CHOICE_KEY = "neha.voice.speech.tts";
const BOT_VOICE_CHOICE_KEY = "neha.voice.speech.botVoice";
const VOICE_SESSION_MODE_KEY = "neha.voice.session.mode";
const MICROPHONE_DEVICE_KEY = "neha.voice.mic";

// Surfaces that show the selected TTS API (the Bot voice picker) follow the
// device's speech Model choice without re-reading localStorage on every frame.
const [speechChoiceRevision, setSpeechChoiceRevision] = createSignal(0);

export function speechVoiceChoiceRevision(): number {
  return speechChoiceRevision();
}

// How a voice conversation decides when the User is speaking: open hands-free
// with local energy detection, or held down like a walkie-talkie. The Device
// keeps the preference and a Space's `ready` frame may name its own default.
export type VoiceSessionMode = "hands_free" | "push_to_talk";

// One explicit Model override for dictation, addressed by the Provider and
// Model identifiers the voice config answer names.
export interface VoiceModelChoice {
  providerId: string;
  modelId: string;
}

// The named voices the reading-aloud Models accept. The Bot panel offers them
// as one dropdown; the Space passes the chosen name through to its upstream.
export const SPEECH_VOICES: readonly string[] = [
  "alloy",
  "ash",
  "ballad",
  "coral",
  "echo",
  "fable",
  "onyx",
  "nova",
  "sage",
  "shimmer",
  "verse",
];

function readVoiceChoice(key: string): VoiceModelChoice | null {
  try {
    const raw = localStorage.getItem(key);
    if (raw === null) return null;
    const parsed: unknown = JSON.parse(raw);
    if (typeof parsed !== "object" || parsed === null) return null;
    const candidate = parsed as { providerId?: unknown; modelId?: unknown };
    if (
      typeof candidate.providerId !== "string" ||
      typeof candidate.modelId !== "string" ||
      candidate.providerId === "" ||
      candidate.modelId === ""
    ) {
      return null;
    }
    return { providerId: candidate.providerId, modelId: candidate.modelId };
  } catch {
    return null;
  }
}

function writeVoiceChoice(key: string, choice: VoiceModelChoice | null): void {
  try {
    if (choice === null) {
      localStorage.removeItem(key);
      return;
    }
    localStorage.setItem(
      key,
      JSON.stringify({ providerId: choice.providerId, modelId: choice.modelId }),
    );
  } catch {
    // Storage is best effort; the automatic choice stays usable.
  }
}

// Dictation tidies spoken transcripts unless the reader turned that off.
export function dictationPolishEnabled(): boolean {
  try {
    return localStorage.getItem(POLISH_KEY) !== "false";
  } catch {
    return true;
  }
}

export function setDictationPolishEnabled(enabled: boolean): void {
  try {
    localStorage.setItem(POLISH_KEY, enabled ? "true" : "false");
  } catch {
    // A private window or a full storage quota keeps the default quietly.
  }
}

// The saved Model override, or null for automatic selection.
export function dictationVoiceChoice(): VoiceModelChoice | null {
  return readVoiceChoice(VOICE_CHOICE_KEY);
}

export function setDictationVoiceChoice(choice: VoiceModelChoice | null): void {
  writeVoiceChoice(VOICE_CHOICE_KEY, choice);
}

// The saved speech synthesis Model override, or null for automatic selection.
export function speechVoiceChoice(): VoiceModelChoice | null {
  return readVoiceChoice(SPEECH_VOICE_CHOICE_KEY);
}

export function setSpeechVoiceChoice(choice: VoiceModelChoice | null): void {
  writeVoiceChoice(SPEECH_VOICE_CHOICE_KEY, choice);
  setSpeechChoiceRevision((current) => current + 1);
}

// One JSON map of the Bot id to the voice this device reads its replies with.
// A corrupt or partial value is ignored entry by entry so one bad voice never
// takes the other Bots' choices down with it.
function readBotVoiceMap(): Record<string, string> {
  try {
    const raw = localStorage.getItem(BOT_VOICE_CHOICE_KEY);
    if (raw === null) return {};
    const parsed: unknown = JSON.parse(raw);
    if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) return {};
    const voices: Record<string, string> = {};
    for (const [botId, value] of Object.entries(parsed as Record<string, unknown>)) {
      if (botId !== "" && typeof value === "string" && value.trim() !== "") {
        voices[botId] = value.trim();
      }
    }
    return voices;
  } catch {
    return {};
  }
}

function writeBotVoiceMap(voices: Record<string, string>): void {
  try {
    if (Object.keys(voices).length === 0) {
      localStorage.removeItem(BOT_VOICE_CHOICE_KEY);
      return;
    }
    localStorage.setItem(BOT_VOICE_CHOICE_KEY, JSON.stringify(voices));
  } catch {
    // Storage is best effort; the default voice stays usable.
  }
}

// The Bot's chosen reading voice on this device, or null for the default.
export function botVoiceChoice(botId: string): string | null {
  if (botId === "") return null;
  const voices = readBotVoiceMap();
  const voice = voices[botId];
  return voice === undefined ? null : voice;
}

// Saves one Bot's reading voice on this device; null or blank restores the
// default voice, and the key disappears once no Bot has a choice.
export function setBotVoiceChoice(botId: string, voice: string | null): void {
  if (botId === "") return;
  const voices = readBotVoiceMap();
  const next = (voice ?? "").trim();
  if (next === "") {
    if (!(botId in voices)) return;
    delete voices[botId];
  } else {
    voices[botId] = next;
  }
  writeBotVoiceMap(voices);
}

// A missing, unreadable, or unknown stored value falls back to hands-free, so
// a corrupt preference can never leave the voice dock in a broken mode.
export function voiceSessionMode(): VoiceSessionMode {
  try {
    return localStorage.getItem(VOICE_SESSION_MODE_KEY) === "push_to_talk"
      ? "push_to_talk"
      : "hands_free";
  } catch {
    return "hands_free";
  }
}

export function setVoiceSessionMode(mode: VoiceSessionMode): void {
  try {
    localStorage.setItem(
      VOICE_SESSION_MODE_KEY,
      mode === "push_to_talk" ? "push_to_talk" : "hands_free",
    );
  } catch {
    // Storage is best effort; the default hands-free mode stays usable.
  }
}

// The chosen microphone deviceId on this device, or null for the browser's
// default input. Dictation and a live voice conversation both honor it.
export function voiceMicDeviceId(): string | null {
  try {
    const value = localStorage.getItem(MICROPHONE_DEVICE_KEY);
    if (value === null) return null;
    const trimmed = value.trim();
    return trimmed === "" ? null : trimmed;
  } catch {
    return null;
  }
}

// Saves one microphone choice; null or blank restores the browser default.
export function setVoiceMicDeviceId(deviceId: string | null): void {
  try {
    const next = (deviceId ?? "").trim();
    if (next === "") {
      localStorage.removeItem(MICROPHONE_DEVICE_KEY);
      return;
    }
    localStorage.setItem(MICROPHONE_DEVICE_KEY, next);
  } catch {
    // Storage is best effort; the browser default stays usable.
  }
}
