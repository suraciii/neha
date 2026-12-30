// One live voice conversation with a 1:1 Chat. The Space answers on
// `/api/voice/session` with JSON control frames and 24 kHz Int16LE speech
// frames, while the browser streams 16 kHz Int16LE microphone frames back.
//
// This module is the facade: the WebSocket protocol, phase coordination, and
// session lifecycle. The microphone graph, playback queue, utterance gate,
// and page-wide call registry live in `./session/`. It imports no page code
// and takes every browser primitive through injection seams so the state
// machine runs in tests without a browser or a server.

import { spaceEndpoints } from "@/generated/endpoints";
import type { VoiceClientFrame, VoiceServerFrame } from "@/generated/voice";
import type { VoiceSessionMode } from "@/shared/dictation";
import { createVoiceCallRegistry } from "./session/callRegistry";
import {
  type CapturePipeline,
  createAudioContext,
  createCapturePipeline,
  resumeAudioContext,
  VOICE_SESSION_CAPTURE_RATE,
  VOICE_SESSION_CAPTURE_WORKLET_URL,
} from "./session/capturePipeline";
import {
  createPlaybackPipeline,
  numberValue,
  type PlaybackPipeline,
  VOICE_SESSION_PLAYBACK_RATE,
  VOICE_SESSION_PLAYER_WORKLET_URL,
} from "./session/playbackPipeline";
import {
  createUtteranceGate,
  type UtteranceGate,
  VOICE_SESSION_VAD,
  type VoiceVadOptions,
} from "./session/utteranceGate";

export type VoiceSessionState = "listening" | "thinking" | "speaking" | "working" | "waiting";

export type VoiceSessionPhase = "idle" | "connecting" | VoiceSessionState | "failed" | "closed";

export type VoiceSessionWaitKind = "approval" | "question" | "credential" | "control_request";

// The engine driving this conversation. Cascade uses the Space's STT, Run,
// and TTS pipeline; native talks to a realtime model and never uses TTS.
export type VoiceSessionEngine = "native" | "cascade";

export interface VoiceSessionEngineChange {
  engine: VoiceSessionEngine;
  reason?: string;
}

// The Screen ownership the Space reports while a voice conversation runs.
// Controlled keeps the microphone live: the Bot is paused, not the User.
export interface VoiceSessionScreenControl {
  controlled: boolean;
  openScreen: boolean;
}

export interface VoiceSessionWait {
  kind: VoiceSessionWaitKind;
  summary: string;
}

export interface VoiceSessionReady {
  stt?: string;
  tts?: string;
  streamingStt: boolean;
  ttsWire: string;
  mode: VoiceSessionMode;
  // Whether the Space drives hands-free utterances from upstream voice
  // activity detection, so the client may stream PCM without start/stop.
  serverVad: boolean;
  // Older Spaces omit the engine; their sessions are always cascade.
  engine: VoiceSessionEngine;
  // The realtime dialog Model, when the Space chose native.
  dialogModel?: string;
}

export interface VoiceSessionLevel {
  rms: number;
  peak: number;
}

export interface VoiceSessionTranscript {
  kind: "partial" | "final";
  text: string;
}

export type VoiceSessionFailureKind =
  | "no-model"
  | "no-tts"
  | "stt-failed"
  | "tts-failed"
  | "run-failed"
  | "rate-limited"
  | "quota"
  | "bad-request"
  | "internal"
  | "no-speech"
  | "realtime-failed"
  | "realtime-unavailable"
  | "voice-delegation-blocked"
  | "screen-controlled"
  | "permission"
  | "unsupported"
  | "recording"
  | "network"
  | "timeout";

export interface VoiceSessionFailure {
  kind: VoiceSessionFailureKind;
  message?: string;
  recoverable: boolean;
}

export type VoiceSessionCloseReason = "hangup" | "failed" | "closed";

export interface VoiceSessionClose {
  reason: VoiceSessionCloseReason;
  failure?: VoiceSessionFailure;
}

export interface VoiceSessionCallbacks {
  onPhase?: (phase: VoiceSessionPhase) => void;
  onState?: (state: VoiceSessionState, detail?: string) => void;
  onTranscript?: (transcript: VoiceSessionTranscript) => void;
  // The unfinished utterance was abandoned (an empty acknowledgment, an
  // utterance-scoped error, or a barge-in): any partial preview is stale.
  onTranscriptClear?: () => void;
  onWaiting?: (waiting: VoiceSessionWait | null) => void;
  onError?: (failure: VoiceSessionFailure) => void;
  onLevel?: (level: VoiceSessionLevel) => void;
  onMode?: (mode: VoiceSessionMode) => void;
  onMute?: (muted: boolean) => void;
  onEngineChanged?: (change: VoiceSessionEngineChange) => void;
  onScreenControl?: (control: VoiceSessionScreenControl) => void;
  onReady?: (ready: VoiceSessionReady) => void;
  onAec?: (active: boolean) => void;
  onClose?: (close: VoiceSessionClose) => void;
}

// The WebSocket methods the session uses. A test injects its own stand-in
// with the same shape as a browser WebSocket.
export interface VoiceTransport {
  binaryType: string;
  send(data: string | ArrayBuffer): void;
  close(): void;
  onopen: ((event: Event) => void) | null;
  onmessage: ((event: MessageEvent) => void) | null;
  onerror: ((event: Event) => void) | null;
  onclose: ((event: CloseEvent) => void) | null;
}

export interface VoiceLocation {
  protocol: string;
  host: string;
}

// The optional speech preferences this Device passes to the Space through the
// session query. Each one is omitted from the URL when unset, so the Space
// falls back to its own automatic choice.
export interface VoiceSessionPreferences {
  sttProviderId?: string;
  sttModelId?: string;
  ttsProviderId?: string;
  ttsModelId?: string;
  voice?: string;
  language?: string;
  // The interface language the Space speaks its transitions and Card briefs in.
  // It is not the transcription language hint above.
  locale?: string;
}

export interface VoiceSessionOptions extends VoiceSessionPreferences {
  chatId: string;
  // The Device's preference; omitted lets the Space's ready frame choose.
  mode?: VoiceSessionMode;
  callbacks?: VoiceSessionCallbacks;
  // Test seams and explicit overrides.
  url?: string;
  location?: VoiceLocation;
  createTransport?: (url: string) => VoiceTransport;
  AudioContext?: typeof AudioContext;
  AudioWorkletNode?: typeof AudioWorkletNode;
  mediaDevices?: Pick<Navigator, "mediaDevices">["mediaDevices"];
  RTCPeerConnection?: typeof RTCPeerConnection;
  createAudio?: (stream: MediaStream) => HTMLAudioElement | null;
  handshakeTimeoutMs?: number;
  pingIntervalMs?: number;
  finalTimeoutMs?: number;
  bargeAckTimeoutMs?: number;
  playbackDrainTimeoutMs?: number;
  vad?: Partial<VoiceVadOptions>;
}

export interface VoiceSession {
  readonly chatId: string;
  start(): Promise<void>;
  stop(): void;
  pressStart(): void;
  pressEnd(): void;
  bargeIn(): void;
  setMode(mode: VoiceSessionMode): void;
  setMuted(muted: boolean): void;
  // Switches the live microphone without ending the conversation; resolves
  // with the actual device now open (null means the system default), or
  // `{ ok: false }` when the old capture was kept. The saved preference only
  // changes on success.
  setInputDevice(deviceId: string | null): Promise<VoiceInputDeviceResult>;
  hangUp(): void;
  phase(): VoiceSessionPhase;
  state(): VoiceSessionState | null;
  mode(): VoiceSessionMode;
  engine(): VoiceSessionEngine;
  muted(): boolean;
  // Whether the User currently holds the Bot's Screen through this call.
  screenControlled(): boolean;
  releaseScreenControl(): void;
  waiting(): VoiceSessionWait | null;
  failure(): VoiceSessionFailure | null;
  level(): VoiceSessionLevel;
  aecActive(): boolean;
  ready(): VoiceSessionReady | null;
}

export interface VoiceInputDeviceResult {
  ok: boolean;
  // The device actually in use after the call; null means the system default
  // (including a stale-saved-device fallback).
  deviceId: string | null;
}

export const VOICE_SESSION_PROTOCOL = 2;
export const VOICE_SESSION_HANDSHAKE_TIMEOUT_MS = 10_000;
export const VOICE_SESSION_PING_INTERVAL_MS = 25_000;
// The server answers a closed utterance with a final transcript, an empty
// acknowledgment, or an utterance-scoped STT error. Its HTTP transcription
// attempt is bounded at 120 s; this slightly longer safety window only
// releases the next-utterance gate if every answer frame is lost.
export const VOICE_SESSION_FINAL_TIMEOUT_MS = 130_000;
// A `barge_in` is answered with a listening/waiting state frame; this safety
// window stops stale frames from being ignored forever if that ack is lost.
export const VOICE_SESSION_BARGE_ACK_TIMEOUT_MS = 3_000;

export type { VoiceCallSummary } from "./session/callRegistry";
export {
  VOICE_SESSION_CAPTURE_RATE,
  VOICE_SESSION_CAPTURE_WORKLET_URL,
} from "./session/capturePipeline";
export {
  VOICE_SESSION_PLAYBACK_RATE,
  VOICE_SESSION_PLAYBACK_REPORT_INTERVAL_MS,
  VOICE_SESSION_PLAYER_WORKLET_URL,
} from "./session/playbackPipeline";
export { VOICE_SESSION_VAD, type VoiceVadOptions } from "./session/utteranceGate";

function appendPreference(parts: string[], key: string, value: string | undefined): void {
  if (value === undefined) return;
  const trimmed = value.trim();
  if (trimmed === "") return;
  parts.push(`${key}=${encodeURIComponent(trimmed)}`);
}

export interface VoiceSessionUrlOptions extends VoiceSessionPreferences {
  mode?: VoiceSessionMode;
}

export function voiceSessionUrl(
  chatId: string,
  location?: VoiceLocation | null,
  preferences: VoiceSessionUrlOptions = {},
): string {
  const loc =
    location ??
    (typeof globalThis !== "undefined" && "location" in globalThis
      ? (globalThis as { location?: VoiceLocation }).location
      : undefined);
  const protocol = loc?.protocol ?? "http:";
  const host = loc?.host ?? "localhost";
  const secure = protocol === "https:" || protocol === "wss:";
  const parts = [`chat=${encodeURIComponent(chatId)}`, `voice_protocol=${VOICE_SESSION_PROTOCOL}`];
  appendPreference(parts, "mode", preferences.mode);
  appendPreference(parts, "stt_provider", preferences.sttProviderId);
  appendPreference(parts, "stt_model", preferences.sttModelId);
  appendPreference(parts, "tts_provider", preferences.ttsProviderId);
  appendPreference(parts, "tts_model", preferences.ttsModelId);
  appendPreference(parts, "voice", preferences.voice);
  appendPreference(parts, "language", preferences.language);
  appendPreference(parts, "locale", preferences.locale);
  return `${secure ? "wss:" : "ws:"}//${host}${spaceEndpoints.voiceSession}?${parts.join("&")}`;
}

type WebAudioScope = typeof globalThis & {
  webkitAudioContext?: typeof AudioContext;
  AudioWorkletNode?: typeof AudioWorkletNode;
};

function audioContextConstructor(
  override: typeof AudioContext | undefined,
): typeof AudioContext | undefined {
  if (override !== undefined) return override;
  const scope = globalThis as WebAudioScope;
  return scope.AudioContext ?? scope.webkitAudioContext;
}

function audioWorkletNodeConstructor(
  override: typeof AudioWorkletNode | undefined,
): typeof AudioWorkletNode | undefined {
  if (override !== undefined) return override;
  const scope = globalThis as WebAudioScope;
  return typeof scope.AudioWorkletNode === "function" ? scope.AudioWorkletNode : undefined;
}

function asMode(value: unknown): VoiceSessionMode | null {
  return value === "hands_free" || value === "push_to_talk" ? value : null;
}

function asEngine(value: unknown): VoiceSessionEngine | null {
  return value === "native" || value === "cascade" ? value : null;
}

function asState(value: unknown): VoiceSessionState | null {
  return value === "listening" ||
    value === "thinking" ||
    value === "speaking" ||
    value === "working" ||
    value === "waiting"
    ? value
    : null;
}

function asWaitKind(value: unknown): VoiceSessionWaitKind | null {
  return value === "approval" ||
    value === "question" ||
    value === "credential" ||
    value === "control_request"
    ? value
    : null;
}

function failureFromServerCode(code: string, message?: string): VoiceSessionFailure {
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

function browserTransport(url: string): VoiceTransport {
  if (typeof WebSocket !== "function") throw new Error("WebSocket is unavailable");
  return new WebSocket(url) as unknown as VoiceTransport;
}

export function createVoiceSession(options: VoiceSessionOptions): VoiceSession {
  const callbacks = options.callbacks ?? {};
  const vad: VoiceVadOptions = { ...VOICE_SESSION_VAD, ...options.vad };
  const handshakeTimeoutMs = options.handshakeTimeoutMs ?? VOICE_SESSION_HANDSHAKE_TIMEOUT_MS;
  const pingIntervalMs = options.pingIntervalMs ?? VOICE_SESSION_PING_INTERVAL_MS;
  const finalTimeoutMs = options.finalTimeoutMs ?? VOICE_SESSION_FINAL_TIMEOUT_MS;
  const bargeAckTimeoutMs = options.bargeAckTimeoutMs ?? VOICE_SESSION_BARGE_ACK_TIMEOUT_MS;

  let phase: VoiceSessionPhase = "idle";
  let serverState: VoiceSessionState | null = null;
  let mode: VoiceSessionMode = options.mode === "push_to_talk" ? "push_to_talk" : "hands_free";
  let muted = false;
  let waiting: VoiceSessionWait | null = null;
  let failure: VoiceSessionFailure | null = null;
  let ready: VoiceSessionReady | null = null;
  let engine: VoiceSessionEngine = "cascade";
  // Independent of waiting: controlling the Screen pauses the Bot while the
  // microphone and smalltalk stay available.
  let screenControlled = false;
  let level: VoiceSessionLevel = { rms: 0, peak: 0 };
  // Server-driven turn detection: hands-free PCM streams continuously while
  // this is true; a TurnDetection frame or an utterance error can drop it back
  // to the local energy gate for the rest of this session.
  let serverVad = false;
  // Whether the Space already ended the current reply with `done`; a listening
  // state without it is a server-VAD barge-in and drops the local playback.
  let replyDone = false;

  let transport: VoiceTransport | null = null;
  let wsOpen = false;
  let started = false;
  let closed = false;
  let closeNotified = false;
  let setupGeneration = 0;
  let settleStart: (() => void) | null = null;
  let startPromise: Promise<void> | null = null;
  let handshakeTimer: ReturnType<typeof setTimeout> | null = null;
  let pingTimer: ReturnType<typeof setInterval> | null = null;
  let finalTimer: ReturnType<typeof setTimeout> | null = null;
  let bargeTimer: ReturnType<typeof setTimeout> | null = null;

  let workletNodeCtor: typeof AudioWorkletNode | undefined;
  let captureModule: Promise<void> | null = null;
  let playbackModule: Promise<void> | null = null;

  // A closed spoken utterance waits for its final transcript before another
  // start can replace the in-flight transcription.
  let awaitingFinal = false;

  // Frames in flight after barge_in are from the cancelled reply until the
  // server acknowledges the interruption with a listening/waiting state.
  let bargePending = false;

  let gate: UtteranceGate;
  let capture: CapturePipeline;

  const playback: PlaybackPipeline = createPlaybackPipeline({
    closed: () => closed,
    bargePending: () => bargePending,
    nativeEngine: () => nativeEngine(),
    serverState: () => serverState,
    setServerState: (state) => {
      serverState = state;
    },
    aecActive: () => capture.aecActive(),
    workletNodeCtor: () => workletNodeCtor,
    playbackDrainTimeoutMs: options.playbackDrainTimeoutMs,
    sendFrame: (frame) => sendFrame(frame),
    onError: (failure) => callbacks.onError?.(failure),
    onDeferredListening: () => {
      serverState = "listening";
      gate.clearBuffers();
    },
    settlePhase: () => settlePhaseFromServer(),
  });

  gate = createUtteranceGate({
    vad,
    closed: () => closed,
    muted: () => muted,
    captureReady: () => capture.ready(),
    mode: () => mode,
    serverState: () => serverState,
    aecActive: () => capture.aecActive(),
    nativeEngine: () => nativeEngine(),
    serverVad: () => serverVad,
    deferredListening: () => playback.deferredListening(),
    localPlaybackActive: () => playback.localPlaybackActive(),
    canStartUtterance: (allowLocalPlayback) => canStartUtterance(allowLocalPlayback),
    awaitingFinal: () => awaitingFinal,
    wsOpen: () => wsOpen,
    ready: () => ready,
    transportOpen: () => transport !== null,
    sendPcm: (buffer) => sendPcm(buffer),
    sendFrame: (frame) => sendFrame(frame),
    sendBargeIn: () => sendBargeIn(),
    clearPlayback: () => playback.clearPlayback(),
    armAwaitingFinal: () => armAwaitingFinal(),
    onTranscriptClear: () => callbacks.onTranscriptClear?.(),
    reportLevel: (next) => {
      level = next;
      callbacks.onLevel?.(next);
    },
  });

  capture = createCapturePipeline(
    {
      closed: () => closed,
      generation: () => setupGeneration,
      workletNodeCtor: () => workletNodeCtor,
      playbackContext: () => playback.context(),
      playbackNode: () => playback.node(),
      onCaptureMessage: (data) => gate.handleCaptureMessage(data),
      onError: (failure) => callbacks.onError?.(failure),
      onFatal: (failure) => failFatal(failure),
      onCaptureReady: () => {
        setPhase(displayPhaseForState(serverState ?? "listening"));
        if (settleStart !== null) {
          const settle = settleStart;
          settleStart = null;
          settle();
        }
      },
      onInputDeviceSwitched: () => gate.resetVad(),
      onAec: (active) => callbacks.onAec?.(active),
      sendFrame: (frame) => sendFrame(frame),
    },
    {
      mediaDevices: options.mediaDevices,
      RTCPeerConnection: options.RTCPeerConnection,
      createAudio: options.createAudio,
    },
  );

  function setPhase(next: VoiceSessionPhase): void {
    if (phase === next) return;
    phase = next;
    callbacks.onPhase?.(phase);
  }

  function clearHandshake(): void {
    if (handshakeTimer !== null) {
      clearTimeout(handshakeTimer);
      handshakeTimer = null;
    }
  }

  function clearTimers(): void {
    clearHandshake();
    if (pingTimer !== null) {
      clearInterval(pingTimer);
      pingTimer = null;
    }
  }

  function clearAwaitingFinal(): void {
    if (finalTimer !== null) {
      clearTimeout(finalTimer);
      finalTimer = null;
    }
    awaitingFinal = false;
  }

  function armAwaitingFinal(): void {
    clearAwaitingFinal();
    awaitingFinal = true;
    finalTimer = setTimeout(() => {
      finalTimer = null;
      awaitingFinal = false;
    }, finalTimeoutMs);
  }

  function clearBargePending(): void {
    if (bargeTimer !== null) {
      clearTimeout(bargeTimer);
      bargeTimer = null;
    }
    bargePending = false;
  }

  function armBargePending(): void {
    clearBargePending();
    bargePending = true;
    bargeTimer = setTimeout(() => {
      bargeTimer = null;
      bargePending = false;
    }, bargeAckTimeoutMs);
  }

  function clearScreenControlled(): void {
    if (!screenControlled) return;
    screenControlled = false;
    callbacks.onScreenControl?.({ controlled: false, openScreen: false });
  }

  function handleScreenControl(frame: Extract<VoiceServerFrame, { type: "screen_control" }>): void {
    if (closed || typeof frame.controlled !== "boolean") return;
    screenControlled = frame.controlled;
    callbacks.onScreenControl?.({
      controlled: screenControlled,
      openScreen: frame.open_screen === true,
    });
  }

  function nativeEngine(): boolean {
    return engine === "native";
  }

  function sendBargeIn(): void {
    if (closed || transport === null || !wsOpen) return;
    if (nativeEngine()) {
      // Native truncation names the sentence and how much of it actually
      // played; the Space clamps this to the audio it sent.
      const { seq, played_ms } = playback.bargePosition();
      sendFrame({ type: "barge_in_at", seq, played_ms });
    } else {
      sendFrame({ type: "barge_in" });
    }
    armBargePending();
  }

  function settlePhaseFromServer(): void {
    if (closed) return;
    if (waiting !== null) {
      setPhase("waiting");
      return;
    }
    setPhase(serverState ?? "listening");
  }

  function displayPhaseForState(state: VoiceSessionState): VoiceSessionPhase {
    if (state === "waiting") return "waiting";
    if (playback.localPlaybackActive()) return waiting !== null ? "waiting" : "speaking";
    return state;
  }

  // Applies the Space's current turn-detection capability. Leaving server VAD
  // hands the conversation back to the local energy gate cleanly; push-to-talk
  // keeps its own manual press state either way.
  function applyServerVad(next: boolean): void {
    if (serverVad === next) return;
    serverVad = next;
    if (ready !== null) ready = { ...ready, serverVad: next };
    gate.resetForServerVad();
    if (mode === "hands_free") clearAwaitingFinal();
  }

  function startPing(): void {
    if (pingTimer !== null) return;
    pingTimer = setInterval(() => {
      sendFrame({ type: "ping" });
    }, pingIntervalMs);
  }

  // Every control frame the client sends is one of the generated
  // `VoiceClientFrame` shapes, so a renamed field fails the type check instead
  // of surprising an older or newer Space at runtime.
  function sendFrame(frame: VoiceClientFrame): void {
    if (closed || transport === null || !wsOpen) return;
    try {
      transport.send(JSON.stringify(frame));
    } catch {
      // A socket that is closing drops the frame; its close event reports it.
    }
  }

  function sendPcm(buffer: ArrayBuffer): void {
    if (closed || transport === null || !wsOpen) return;
    try {
      transport.send(buffer);
    } catch {
      // A socket that is closing drops the frame; its close event reports it.
    }
  }

  function releaseAudio(): void {
    capture.release();
    playback.release();
    captureModule = null;
    playbackModule = null;
    gate.reset();
    replyDone = false;
  }

  function finish(reason: VoiceSessionCloseReason, closeFailure?: VoiceSessionFailure): void {
    if (closed) return;
    closed = true;
    setupGeneration += 1;
    clearScreenControlled();
    clearAwaitingFinal();
    clearBargePending();
    clearTimers();
    releaseAudio();
    const socket = transport;
    transport = null;
    wsOpen = false;
    if (socket !== null) {
      socket.onopen = null;
      socket.onmessage = null;
      socket.onerror = null;
      socket.onclose = null;
      try {
        socket.close();
      } catch {
        // A socket that is already closing needs no second close.
      }
    }
    if (closeFailure !== undefined) failure = closeFailure;
    setPhase(closeFailure !== undefined || reason === "failed" ? "failed" : "closed");
    if (settleStart !== null) {
      const settle = settleStart;
      settleStart = null;
      settle();
    }
    if (!closeNotified) {
      closeNotified = true;
      callbacks.onClose?.({
        reason,
        ...(closeFailure === undefined ? {} : { failure: closeFailure }),
      });
    }
  }

  function failFatal(next: VoiceSessionFailure, notify = true): void {
    if (closed) return;
    failure = next;
    if (notify) callbacks.onError?.(next);
    finish("failed", next);
  }

  function handleTransportClose(): void {
    if (closed) return;
    if (ready === null) {
      failFatal({ kind: "network", recoverable: true });
      return;
    }
    if (failure !== null) {
      finish("failed", failure);
      return;
    }
    const next: VoiceSessionFailure = { kind: "network", recoverable: true };
    callbacks.onError?.(next);
    finish("closed", next);
  }

  function canStartUtterance(allowLocalPlayback = false): boolean {
    if (closed || !wsOpen || ready === null || !capture.ready() || transport === null) return false;
    if (awaitingFinal) return false;
    if (!allowLocalPlayback && playback.playbackBlocksHandsFree()) return false;
    if (waiting !== null && waiting.kind !== "question") return false;
    if (serverState === "waiting" && waiting?.kind !== "question") return false;
    return true;
  }

  function handleTranscript(kind: "partial" | "final", raw: unknown): void {
    const text = typeof raw === "string" ? raw : "";
    if (text.trim() === "") return;
    // Echo filtering belongs to the Space, which compares the transcript with
    // the sentences it recently sent; whatever arrives here is the User's.
    callbacks.onTranscript?.({ kind, text });
  }

  function handleWaitingFrame(frame: Extract<VoiceServerFrame, { type: "waiting" }>): void {
    const kind = asWaitKind(frame.kind);
    if (kind === null) return;
    const summary = typeof frame.summary === "string" ? frame.summary : "";
    playback.clearDeferredListening();
    waiting = { kind, summary };
    callbacks.onWaiting?.(waiting);
    if (!closed) setPhase("waiting");
  }

  function handleStateFrame(frame: Extract<VoiceServerFrame, { type: "state" }>): void {
    const state = asState(frame.state);
    if (state === null) return;
    const detail =
      typeof frame.detail === "string" && frame.detail !== "" ? frame.detail : undefined;
    if (state === "listening" || state === "waiting") clearBargePending();
    if (state !== "waiting" && waiting !== null) {
      waiting = null;
      callbacks.onWaiting?.(null);
    }
    if (state === "listening") gate.clearCounters();
    if (closed) return;
    // Server-VAD barge-in: the Space stops its own reply and returns to
    // listening without a client barge_in or a preceding `done`. Drop the
    // buffered reply audio at once instead of playing the old answer over the
    // new speech. Intermediate states such as thinking or working (a tool may
    // start while the last sentence drains) and a wait (the Space announces a
    // card without stopping playback, then speaks its brief) keep the tail,
    // and a normal turn ends with `done` first, so its tail still renders.
    const serverInterrupted = (serverVad || nativeEngine()) && !replyDone && state === "listening";
    if (serverInterrupted && (playback.localPlaybackActive() || playback.speakingSeq() !== null)) {
      playback.clearPlayback();
    }
    if (state !== "listening" && state !== "waiting") replyDone = false;
    if (state === "listening" && playback.localPlaybackActive() && !serverInterrupted) {
      // The Space has no more frames to send, but the listener's queue is
      // still rendering. Hold the listening transition until the player ends,
      // and consume `replyDone` so a subsequent server-VAD `listening` frame
      // interrupts the draining tail instead of letting it play over speech.
      replyDone = false;
      playback.deferListening();
      setPhase(waiting !== null ? "waiting" : "speaking");
      callbacks.onState?.(state, detail);
      return;
    }
    serverState = state;
    playback.clearDeferredListening();
    setPhase(displayPhaseForState(state));
    callbacks.onState?.(state, detail);
  }

  function handleSpeaking(frame: Extract<VoiceServerFrame, { type: "speaking" }>): void {
    if (bargePending) return;
    const seq = numberValue(frame.seq);
    if (seq === null) return;
    replyDone = false;
    playback.beginSentence(seq);
  }

  function handleAudioEnd(frame: Extract<VoiceServerFrame, { type: "audio_end" }>): void {
    if (bargePending) return;
    const seq = numberValue(frame.seq);
    if (seq === null) return;
    playback.handleAudioEnd(seq);
  }

  function handleDone(): void {
    replyDone = true;
    if (waiting !== null) {
      waiting = null;
      callbacks.onWaiting?.(null);
    }
    gate.clearBuffers();
    if (playback.localPlaybackActive()) {
      playback.deferListening();
      if (!closed) setPhase(waiting !== null ? "waiting" : "speaking");
      return;
    }
    playback.applyDeferredListening();
    if (!closed) setPhase(waiting !== null ? "waiting" : "listening");
  }

  function handleErrorFrame(frame: Extract<VoiceServerFrame, { type: "error" }>): void {
    const code = typeof frame.code === "string" ? frame.code : "internal";
    // A streaming transcription failure ends server-driven turn detection for
    // this session; the Space usually sends TurnDetection first, but a lost
    // frame must not leave hands-free audio streaming with no one listening.
    if (code === "stt_failed" && serverVad) applyServerVad(false);
    // Only an error that ended the utterance's own transcription releases the
    // next-utterance gate; a TTS/run error from other work must not let a new
    // start overtake the still-running transcription.
    if (frame.utterance === true || code === "stt_failed") {
      clearAwaitingFinal();
      callbacks.onTranscriptClear?.();
    }
    if (frame.start_refused === true) {
      // The previous utterance is still transcribing; drop only the local
      // utterance this rejected start had opened and re-arm the original
      // gate until its final, empty acknowledgment, or utterance error.
      gate.clearUtterance();
      armAwaitingFinal();
    }
    const message = typeof frame.message === "string" ? frame.message : undefined;
    const next = failureFromServerCode(code, message);
    if (next.kind === "no-model" || next.kind === "no-tts") {
      failFatal(next);
      return;
    }
    callbacks.onError?.(next);
  }

  function handleAudioFormat(frame: Extract<VoiceServerFrame, { type: "audio_format" }>): void {
    // A format announcement is session-wide, not bound to the cancelled audio:
    // barge-in still drops the old reply's binary frames, but the next reply
    // must be read in the format the Space just announced.
    if (closed) return;
    const format = frame.format;
    if (format !== "pcm" && format !== "mp3") return;
    playback.setAudioFormat(format);
  }

  // Switching engines changes who owns turn detection and playback seq
  // numbering. Drop local VAD state, queued native audio, and the playback
  // clock so a cascade turn starts clean and never reuses a native seq mark.
  function resetForEngineSwitch(): void {
    clearScreenControlled();
    serverVad = false;
    if (ready !== null) ready = { ...ready, serverVad: false };
    gate.reset();
    clearAwaitingFinal();
    clearBargePending();
    playback.clearPlayback();
  }

  function handleEngineChanged(frame: Extract<VoiceServerFrame, { type: "engine_changed" }>): void {
    if (closed) return;
    const next = asEngine(frame.engine);
    if (next === null) return;
    const reason = typeof frame.reason === "string" ? frame.reason : undefined;
    const changed = next !== engine;
    engine = next;
    if (ready !== null) ready = { ...ready, engine: next };
    if (changed) resetForEngineSwitch();
    callbacks.onEngineChanged?.({
      engine: next,
      ...(reason === undefined ? {} : { reason }),
    });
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
        handleReady(frame);
        break;
      case "engine_changed":
        handleEngineChanged(frame);
        break;
      case "screen_control":
        handleScreenControl(frame);
        break;
      case "turn_detection":
        applyServerVad(frame.server_vad === true);
        break;
      case "audio_format":
        handleAudioFormat(frame);
        break;
      case "state":
        handleStateFrame(frame);
        break;
      case "partial_transcript":
        handleTranscript("partial", frame.text);
        break;
      case "final_transcript":
        clearAwaitingFinal();
        handleTranscript("final", frame.text);
        break;
      case "transcript_empty":
        // The utterance ended without words; there is no transcript to show,
        // but the next utterance may start.
        clearAwaitingFinal();
        callbacks.onTranscriptClear?.();
        break;
      case "speaking":
        handleSpeaking(frame);
        break;
      case "audio_end":
        handleAudioEnd(frame);
        break;
      case "waiting":
        handleWaitingFrame(frame);
        break;
      case "done":
        handleDone();
        break;
      case "error":
        handleErrorFrame(frame);
        break;
      case "pong":
        break;
      default:
        break;
    }
  }

  async function handleMessage(data: unknown): Promise<void> {
    if (closed) return;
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
    if (bytes !== null && !closed) playback.handleBinary(bytes);
  }

  function handleReady(frame: Extract<VoiceServerFrame, { type: "ready" }>): void {
    if (closed || ready !== null) return;
    clearHandshake();
    const readyMode = asMode(frame.mode);
    const readyEngine = asEngine(frame.engine) ?? "cascade";
    const dialogModel =
      typeof frame.dialog_model === "string" && frame.dialog_model.trim() !== ""
        ? frame.dialog_model
        : undefined;
    const info: VoiceSessionReady = {
      stt: typeof frame.stt === "string" ? frame.stt : undefined,
      tts: typeof frame.tts === "string" ? frame.tts : undefined,
      streamingStt: frame.streaming_stt === true,
      ttsWire: typeof frame.tts_wire === "string" ? frame.tts_wire : "http",
      mode: readyMode ?? "hands_free",
      serverVad: frame.server_vad === true,
      engine: readyEngine,
      ...(dialogModel === undefined ? {} : { dialogModel }),
    };
    engine = readyEngine;
    serverVad = info.serverVad;
    ready = info;
    if (options.mode === undefined && readyMode !== null) {
      mode = readyMode;
      callbacks.onMode?.(mode);
    }
    if (mode !== info.mode) sendFrame({ type: "mode", mode });
    startPing();
    callbacks.onReady?.(info);
    void setupAudio(setupGeneration);
  }

  async function setupAudio(gen: number): Promise<void> {
    try {
      await Promise.all([captureModule, playbackModule]);
    } catch {
      if (gen === setupGeneration && !closed) {
        failFatal({ kind: "unsupported", recoverable: false });
      }
      return;
    }
    if (gen !== setupGeneration || closed) return;
    if (!playback.createNode()) {
      failFatal({ kind: "unsupported", recoverable: false });
      return;
    }
    const loopbackTask = capture.startLoopback(gen);
    await capture.startMicrophone(gen);
    await loopbackTask;
  }

  function setInputDevice(deviceId: string | null): Promise<VoiceInputDeviceResult> {
    return capture.setInputDevice(deviceId);
  }

  function pressStart(): void {
    if (closed || muted || mode !== "push_to_talk") return;
    if (!canStartUtterance(true) || gate.active()) return;
    gate.beginUtterance("push_to_talk", false);
  }

  function pressEnd(): void {
    if (closed || mode !== "push_to_talk" || !gate.active()) return;
    const hadSpeech = gate.hadSpeech();
    gate.endUtterance();
    if (!hadSpeech) callbacks.onError?.({ kind: "no-speech", recoverable: true });
  }

  function stop(): void {
    if (closed) return;
    gate.endUtterance();
  }

  function releaseScreenControl(): void {
    // Only a Space that told this client it holds the Screen gets the release
    // frame; an older Space never sends screen_control, so it never sees it.
    if (closed || !screenControlled || transport === null || !wsOpen) return;
    sendFrame({ type: "release_screen_control" });
  }

  function bargeIn(): void {
    if (closed) return;
    gate.clearUtterance();
    clearAwaitingFinal();
    callbacks.onTranscriptClear?.();
    sendBargeIn();
    playback.clearPlayback();
  }

  function setMode(next: VoiceSessionMode): void {
    if (next !== "hands_free" && next !== "push_to_talk") return;
    if (mode === next) return;
    mode = next;
    if (gate.active()) gate.endUtterance();
    gate.resetVad();
    callbacks.onMode?.(mode);
    if (ready !== null) sendFrame({ type: "mode", mode });
  }

  function setMuted(next: boolean): void {
    if (muted === next) return;
    muted = next;
    if (muted && gate.active()) gate.endUtterance();
    gate.clearCounters();
    if (muted) {
      gate.clearPrebuffer();
      gate.resetHangover();
      level = { rms: 0, peak: 0 };
      callbacks.onLevel?.(level);
    }
    callbacks.onMute?.(muted);
  }

  function hangUp(): void {
    if (closed) return;
    finish("hangup");
  }

  function start(): Promise<void> {
    if (startPromise !== null) return startPromise;
    startPromise = new Promise<void>((resolve) => {
      settleStart = resolve;
    });
    if (started) return startPromise;
    started = true;
    setPhase("connecting");

    // Gesture stack: the context is created and resumed synchronously and the
    // worklet modules start loading before any network or permission await.
    const Context = audioContextConstructor(options.AudioContext);
    workletNodeCtor = audioWorkletNodeConstructor(options.AudioWorkletNode);
    if (Context === undefined || workletNodeCtor === undefined) {
      failFatal({ kind: "unsupported", recoverable: false });
      return startPromise;
    }
    const captureContext = createAudioContext(Context, VOICE_SESSION_CAPTURE_RATE);
    const playbackContext = createAudioContext(Context, VOICE_SESSION_PLAYBACK_RATE);
    capture.attachContext(captureContext);
    playback.attachContext(playbackContext);
    if (
      captureContext === null ||
      playbackContext === null ||
      !captureContext.audioWorklet ||
      !playbackContext.audioWorklet
    ) {
      failFatal({ kind: "unsupported", recoverable: false });
      return startPromise;
    }
    resumeAudioContext(captureContext);
    resumeAudioContext(playbackContext);
    try {
      captureModule = captureContext.audioWorklet.addModule(VOICE_SESSION_CAPTURE_WORKLET_URL);
      playbackModule = playbackContext.audioWorklet.addModule(VOICE_SESSION_PLAYER_WORKLET_URL);
    } catch {
      failFatal({ kind: "unsupported", recoverable: false });
      return startPromise;
    }
    captureModule.catch(() => undefined);
    playbackModule.catch(() => undefined);

    let socket: VoiceTransport;
    try {
      const url = options.url ?? voiceSessionUrl(options.chatId, options.location, options);
      socket = (options.createTransport ?? browserTransport)(url);
    } catch {
      failFatal({ kind: "network", recoverable: true });
      return startPromise;
    }
    transport = socket;
    try {
      socket.binaryType = "arraybuffer";
    } catch {
      // A transport that refuses the assignment still delivers frames.
    }
    socket.onopen = () => {
      wsOpen = true;
    };
    socket.onmessage = (event) => {
      void handleMessage(event?.data);
    };
    socket.onerror = () => {
      // Browsers follow an error with close; the close handler reports it.
    };
    socket.onclose = () => {
      handleTransportClose();
    };
    handshakeTimer = setTimeout(() => {
      handshakeTimer = null;
      if (!closed && ready === null) failFatal({ kind: "timeout", recoverable: true });
    }, handshakeTimeoutMs);
    return startPromise;
  }

  return {
    chatId: options.chatId,
    start,
    stop,
    pressStart,
    pressEnd,
    bargeIn,
    setMode,
    setMuted,
    setInputDevice,
    hangUp,
    phase: () => phase,
    state: () => serverState,
    mode: () => mode,
    engine: () => engine,
    muted: () => muted,
    screenControlled: () => screenControlled,
    releaseScreenControl,
    waiting: () => waiting,
    failure: () => failure,
    level: () => level,
    aecActive: () => capture.aecActive(),
    ready: () => ready,
  };
}

// One voice conversation runs at a time across the whole page, like the
// single read-aloud player. The Chat opens one, and surfaces that must yield
// (read-aloud) call the module-level stop; hiding the window keeps the call.
const voiceCallRegistry = createVoiceCallRegistry(createVoiceSession);

export const voiceCallSummary = voiceCallRegistry.voiceCallSummary;
export const currentVoiceSession = voiceCallRegistry.currentVoiceSession;
export const openVoiceSession = voiceCallRegistry.openVoiceSession;
export const clearVoiceCallFailure = voiceCallRegistry.clearVoiceCallFailure;
export const stopVoiceSession = voiceCallRegistry.stopVoiceSession;
