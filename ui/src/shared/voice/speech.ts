import { botVoiceChoice, speechVoiceChoice } from "@/shared/dictation";
import { ApiError, api, type VoiceSpeechRequest } from "@/shared/http";
import type { MessageKey } from "@/shared/i18n";
import { claimAudioChannel } from "./coordinator";
import {
  isSpeakPlaybackSupported,
  type SpeakFailure,
  SpeakFailureError,
  type SpeakState,
  speak,
  speechFailureFromStatus,
  stopSpeak,
} from "./pcmPlayer";
import { currentTtsApi, resolveVoiceForApi } from "./voiceConfig";

// One read-aloud visit: the reader taps a Bot message, the Space synthesizes
// speech, and the player streams it. The request body takes the device's
// speech Model override and the Bot's chosen voice, falling back to the
// Space's automatic Model and default voice when either is unset.

export interface SpeakTextOptions {
  // What the surface matches against `currentSpeakId`, usually the message id.
  id: string;
  text: string;
  botId?: string;
  messageId?: string;
  // A voice that overrides the Bot's device preference, e.g. a settings sample.
  voice?: string;
  onState?: (state: SpeakState) => void;
}

function isAbortError(error: unknown): boolean {
  return (
    typeof error === "object" &&
    error !== null &&
    "name" in error &&
    (error as { name?: unknown }).name === "AbortError"
  );
}

// A refused request names why: quota or concurrency (429), a missing speech
// Model (400 with the no-model message), auth (401/403), or the upstream.
function classifySpeechError(error: unknown): SpeakFailure {
  if (error instanceof ApiError) return speechFailureFromStatus(error.status, error.message);
  return "network";
}

export function speakText(options: SpeakTextOptions): void {
  // Read-aloud owns the speakers: claiming the channel first silences a live
  // voice conversation or an inline audio file, and any reading, including a
  // Settings preview, ends the session.
  const releaseChannel = claimAudioChannel("read-aloud", stopSpeak);
  let settled = false;
  const forwardState = (state: SpeakState) => {
    if (!settled && state.status !== "loading" && state.status !== "playing") {
      settled = true;
      releaseChannel();
    }
    options.onState?.(state);
  };
  const body: VoiceSpeechRequest = {
    text: options.text,
    format: isSpeakPlaybackSupported() ? "pcm" : "mp3",
  };
  const model = speechVoiceChoice();
  if (model !== null) {
    body.provider = model.providerId;
    body.model = model.modelId;
  }
  if (options.botId !== undefined && options.botId !== "") body.bot_id = options.botId;
  if (options.messageId !== undefined && options.messageId !== "") {
    body.message_id = options.messageId;
  }
  const explicitVoice = options.voice?.trim() ?? "";
  const botVoice = options.botId ? botVoiceChoice(options.botId) : null;
  const requestedVoice = explicitVoice !== "" ? explicitVoice : (botVoice ?? "");
  // A Bot's saved voice belongs to the API of the speech Model that will read
  // the message. Legacy OpenAI names fall back to Cartesia's default (Skylar)
  // instead of sending an invalid voice id upstream.
  const voice = resolveVoiceForApi(requestedVoice, currentTtsApi());
  if (voice !== "") body.voice = voice;

  speak(
    {
      id: options.id,
      start: async (signal) => {
        try {
          return await api.synthesizeSpeech(body, signal);
        } catch (error) {
          // A stopped reading aborts the request; the stop already told the
          // listener, so the abort must not turn into a failure.
          if (isAbortError(error) || signal.aborted) throw error;
          throw new SpeakFailureError(classifySpeechError(error));
        }
      },
    },
    forwardState,
  );
}

// The calm copy each read-aloud failure names.
export function speechFailureMessageKey(failure: SpeakFailure): MessageKey {
  switch (failure) {
    case "no-model":
      return "chatActions.speech.noModel";
    case "rate-limited":
      return "chatActions.speech.rateLimited";
    case "upstream":
      return "chatActions.speech.upstream";
    case "unsupported":
      return "chatActions.speech.unsupported";
    default:
      return "chatActions.speech.failed";
  }
}

// The label or status line each speaking state names: the button during
// loading and playing, the play label once quiet, and the failure line after
// a refusal.
export function speechStatusMessageKey(state: SpeakState): MessageKey {
  switch (state.status) {
    case "loading":
      return "chatActions.speech.loading";
    case "playing":
      return "chatActions.speech.stop";
    case "failed":
      return speechFailureMessageKey(state.failure ?? "network");
    default:
      return "chatActions.speech.play";
  }
}
