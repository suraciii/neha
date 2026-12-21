// Device-level Voice preferences. They follow the same `neha.*` localStorage
// conventions as locale and theme: a browser profile keeps them, and the
// Space never stores or shares them.

const POLISH_KEY = "neha.voice.dictation.polish";
const VOICE_CHOICE_KEY = "neha.voice.dictation.stt";

// One explicit Model override for dictation, addressed by the Provider and
// Model identifiers the voice config answer names.
export interface VoiceModelChoice {
  providerId: string;
  modelId: string;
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
  try {
    const raw = localStorage.getItem(VOICE_CHOICE_KEY);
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

export function setDictationVoiceChoice(choice: VoiceModelChoice | null): void {
  try {
    if (choice === null) {
      localStorage.removeItem(VOICE_CHOICE_KEY);
      return;
    }
    localStorage.setItem(
      VOICE_CHOICE_KEY,
      JSON.stringify({ providerId: choice.providerId, modelId: choice.modelId }),
    );
  } catch {
    // Storage is best effort; the automatic choice stays usable.
  }
}
