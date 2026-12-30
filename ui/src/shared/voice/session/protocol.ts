// The WebSocket wire protocol for one voice conversation: server frame
// validation and dispatch, client frame encoding, and the failure vocabulary
// the Space reports. It owns no session state; the phase coordinator and
// playback pipeline handle the frames it routes.

import type { VoiceClientFrame, VoiceServerFrame } from "@/generated/voice";
import type { VoiceSessionMode } from "@/shared/dictation";
import type {
  VoiceSessionEngine,
  VoiceSessionFailure,
  VoiceSessionState,
  VoiceSessionWaitKind,
} from "../voiceSession";

export const VOICE_SESSION_PROTOCOL = 2;

export function numberValue(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) ? Math.trunc(value) : null;
}

export function asMode(value: unknown): VoiceSessionMode | null {
  return value === "hands_free" || value === "push_to_talk" ? value : null;
}

export function asEngine(value: unknown): VoiceSessionEngine | null {
  return value === "native" || value === "cascade" ? value : null;
}

export function asState(value: unknown): VoiceSessionState | null {
  return value === "listening" ||
    value === "thinking" ||
    value === "speaking" ||
    value === "working" ||
    value === "waiting"
    ? value
    : null;
}

export function asWaitKind(value: unknown): VoiceSessionWaitKind | null {
  return value === "approval" ||
    value === "question" ||
    value === "credential" ||
    value === "control_request"
    ? value
    : null;
}

export function failureFromServerCode(code: string, message?: string): VoiceSessionFailure {
  switch (code) {
    case "no_model":
      return { kind: "no-model", message, recoverable: false };
    case "no_tts":
      return { kind: "no-tts", message, recoverable: false };
    case "realtime_failed":
      return { kind: "realtime-failed", message, recoverable: true };
    case "realtime_unavailable":
      return { kind: "realtime-unavailable", message, recoverable: true };
    case "voice_delegation_blocked":
      return { kind: "voice-delegation-blocked", message, recoverable: true };
    case "screen_controlled":
      return { kind: "screen-controlled", message, recoverable: true };
    case "stt_failed":
      return { kind: "stt-failed", message, recoverable: true };
    case "tts_failed":
      return { kind: "tts-failed", message, recoverable: true };
    case "run_failed":
      return { kind: "run-failed", message, recoverable: true };
    case "rate_limited":
      return { kind: "rate-limited", message, recoverable: true };
    case "quota":
      return { kind: "quota", message, recoverable: true };
    case "bad_request":
      return { kind: "bad-request", message, recoverable: true };
    default:
      return { kind: "internal", message, recoverable: true };
  }
}

export interface VoiceProtocolDeps {
  closed(): boolean;
  canSend(): boolean;
  sendRaw(data: string | ArrayBuffer): void;
  onReady(frame: Extract<VoiceServerFrame, { type: "ready" }>): void;
  onEngineChanged(frame: Extract<VoiceServerFrame, { type: "engine_changed" }>): void;
  onScreenControl(frame: Extract<VoiceServerFrame, { type: "screen_control" }>): void;
  onTurnDetection(serverVad: boolean): void;
  onAudioFormat(frame: Extract<VoiceServerFrame, { type: "audio_format" }>): void;
  onState(frame: Extract<VoiceServerFrame, { type: "state" }>): void;
  onPartialTranscript(text: unknown): void;
  onFinalTranscript(text: unknown): void;
  onTranscriptEmpty(): void;
  onSpeaking(frame: Extract<VoiceServerFrame, { type: "speaking" }>): void;
  onAudioEnd(frame: Extract<VoiceServerFrame, { type: "audio_end" }>): void;
  onWaiting(frame: Extract<VoiceServerFrame, { type: "waiting" }>): void;
  onDone(): void;
  onError(frame: Extract<VoiceServerFrame, { type: "error" }>): void;
  onBinary(bytes: Uint8Array): void;
}

export interface VoiceProtocol {
  handleMessage(data: unknown): Promise<void>;
  sendFrame(frame: VoiceClientFrame): void;
  sendPcm(buffer: ArrayBuffer): void;
}

export function createVoiceProtocol(deps: VoiceProtocolDeps): VoiceProtocol {
  // Every control frame the client sends is one of the generated
  // `VoiceClientFrame` shapes, so a renamed field fails the type check instead
  // of surprising an older or newer Space at runtime.
  function sendFrame(frame: VoiceClientFrame): void {
    if (!deps.canSend()) return;
    try {
      deps.sendRaw(JSON.stringify(frame));
    } catch {
      // A socket that is closing drops the frame; its close event reports it.
    }
  }

  function sendPcm(buffer: ArrayBuffer): void {
    if (!deps.canSend()) return;
    try {
      deps.sendRaw(buffer);
    } catch {
      // A socket that is closing drops the frame; its close event reports it.
    }
  }

  function handleJson(raw: string): void {
    let parsed: unknown;
    try {
      parsed = JSON.parse(raw);
    } catch {
      return;
    }
    if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) return;
    const { type } = parsed as { type?: unknown };
    if (typeof type !== "string") return;
    // The generated union names every frame the Space sends; the fields it
    // marks `string` are still narrowed at each read site, and optional fields
    // stay optional so an older Space that omits them keeps working.
    const frame = parsed as VoiceServerFrame;
    switch (frame.type) {
      case "ready":
        deps.onReady(frame);
        break;
      case "engine_changed":
        deps.onEngineChanged(frame);
        break;
      case "screen_control":
        deps.onScreenControl(frame);
        break;
      case "turn_detection":
        deps.onTurnDetection(frame.server_vad === true);
        break;
      case "audio_format":
        deps.onAudioFormat(frame);
        break;
      case "state":
        deps.onState(frame);
        break;
      case "partial_transcript":
        deps.onPartialTranscript(frame.text);
        break;
      case "final_transcript":
        deps.onFinalTranscript(frame.text);
        break;
      case "transcript_empty":
        deps.onTranscriptEmpty();
        break;
      case "speaking":
        deps.onSpeaking(frame);
        break;
      case "audio_end":
        deps.onAudioEnd(frame);
        break;
      case "waiting":
        deps.onWaiting(frame);
        break;
      case "done":
        deps.onDone();
        break;
      case "error":
        deps.onError(frame);
        break;
      case "pong":
        break;
      default:
        break;
    }
  }

  async function handleMessage(data: unknown): Promise<void> {
    if (deps.closed()) return;
    if (typeof data === "string") {
      handleJson(data);
      return;
    }
    let bytes: Uint8Array | null = null;
    if (data instanceof ArrayBuffer) {
      bytes = new Uint8Array(data);
    } else if (ArrayBuffer.isView(data)) {
      bytes = new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
    } else if (typeof Blob !== "undefined" && data instanceof Blob) {
      try {
        bytes = new Uint8Array(await data.arrayBuffer());
      } catch {
        return;
      }
    }
    if (bytes !== null && !deps.closed()) deps.onBinary(bytes);
  }

  return { handleMessage, sendFrame, sendPcm };
}
