// The connection and session lifecycle for one voice conversation: the
// session URL, transport socket, handshake/ping timers, AudioContext and
// worklet bootstrap, and the close path that releases every audio resource.

import { spaceEndpoints } from "@/generated/endpoints";
import type { VoiceClientFrame } from "@/generated/voice";
import type { VoiceSessionMode } from "@/shared/dictation";
import type {
  VoiceLocation,
  VoiceSessionClose,
  VoiceSessionCloseReason,
  VoiceSessionFailure,
  VoiceSessionOptions,
  VoiceSessionPhase,
  VoiceSessionPreferences,
  VoiceSessionReady,
  VoiceSessionState,
  VoiceTransport,
} from "../voiceSession";
import {
  type CapturePipeline,
  createAudioContext,
  resumeAudioContext,
  VOICE_SESSION_CAPTURE_RATE,
  VOICE_SESSION_CAPTURE_WORKLET_URL,
} from "./capturePipeline";
import {
  type PlaybackPipeline,
  VOICE_SESSION_PLAYBACK_RATE,
  VOICE_SESSION_PLAYER_WORKLET_URL,
} from "./playbackPipeline";
import { VOICE_SESSION_PROTOCOL } from "./protocol";
import type { UtteranceGate } from "./utteranceGate";

export const VOICE_SESSION_HANDSHAKE_TIMEOUT_MS = 10_000;
export const VOICE_SESSION_PING_INTERVAL_MS = 25_000;

export interface VoiceSessionUrlOptions extends VoiceSessionPreferences {
  mode?: VoiceSessionMode;
}

function appendPreference(parts: string[], key: string, value: string | undefined): void {
  if (value === undefined) return;
  const trimmed = value.trim();
  if (trimmed === "") return;
  parts.push(`${key}=${encodeURIComponent(trimmed)}`);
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

function browserTransport(url: string): VoiceTransport {
  if (typeof WebSocket !== "function") throw new Error("WebSocket is unavailable");
  return new WebSocket(url) as unknown as VoiceTransport;
}

export interface LifecycleDeps {
  options: VoiceSessionOptions;
  ready(): VoiceSessionReady | null;
  failure(): VoiceSessionFailure | null;
  setFailure(failure: VoiceSessionFailure): void;
  setPhase(next: VoiceSessionPhase): void;
  state(): VoiceSessionState | null;
  displayPhaseForState(state: VoiceSessionState): VoiceSessionPhase;
  clearScreenControlled(): void;
  clearAwaitingFinal(): void;
  clearBargePending(): void;
  resetReplyDone(): void;
  onError(failure: VoiceSessionFailure): void;
  onClose(close: VoiceSessionClose): void;
  onMessage(data: unknown): Promise<void>;
  sendFrame(frame: VoiceClientFrame): void;
  capture: CapturePipeline;
  playback: PlaybackPipeline;
  gate: UtteranceGate;
}

export interface SessionLifecycle {
  start(): Promise<void>;
  hangUp(): void;
  closed(): boolean;
  wsOpen(): boolean;
  transportOpen(): boolean;
  generation(): number;
  workletNodeCtor(): typeof AudioWorkletNode | undefined;
  canSend(): boolean;
  sendRaw(data: string | ArrayBuffer): void;
  handleCaptureReady(): void;
  failFatal(failure: VoiceSessionFailure, notify?: boolean): void;
  startPing(): void;
  clearHandshake(): void;
  setupAudio(gen: number): Promise<void>;
}

export function createSessionLifecycle(deps: LifecycleDeps): SessionLifecycle {
  const options = deps.options;
  const handshakeTimeoutMs = options.handshakeTimeoutMs ?? VOICE_SESSION_HANDSHAKE_TIMEOUT_MS;
  const pingIntervalMs = options.pingIntervalMs ?? VOICE_SESSION_PING_INTERVAL_MS;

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

  let workletNodeCtor: typeof AudioWorkletNode | undefined;
  let captureModule: Promise<void> | null = null;
  let playbackModule: Promise<void> | null = null;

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

  function startPing(): void {
    if (pingTimer !== null) return;
    pingTimer = setInterval(() => {
      deps.sendFrame({ type: "ping" });
    }, pingIntervalMs);
  }

  function releaseAudio(): void {
    deps.capture.release();
    deps.playback.release();
    captureModule = null;
    playbackModule = null;
    deps.gate.reset();
    deps.resetReplyDone();
  }

  function finish(reason: VoiceSessionCloseReason, closeFailure?: VoiceSessionFailure): void {
    if (closed) return;
    closed = true;
    setupGeneration += 1;
    deps.clearScreenControlled();
    deps.clearAwaitingFinal();
    deps.clearBargePending();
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
    if (closeFailure !== undefined) deps.setFailure(closeFailure);
    deps.setPhase(closeFailure !== undefined || reason === "failed" ? "failed" : "closed");
    if (settleStart !== null) {
      const settle = settleStart;
      settleStart = null;
      settle();
    }
    if (!closeNotified) {
      closeNotified = true;
      deps.onClose({
        reason,
        ...(closeFailure === undefined ? {} : { failure: closeFailure }),
      });
    }
  }

  function failFatal(next: VoiceSessionFailure, notify = true): void {
    if (closed) return;
    deps.setFailure(next);
    if (notify) deps.onError(next);
    finish("failed", next);
  }

  function handleTransportClose(): void {
    if (closed) return;
    if (deps.ready() === null) {
      failFatal({ kind: "network", recoverable: true });
      return;
    }
    const currentFailure = deps.failure();
    if (currentFailure !== null) {
      finish("failed", currentFailure);
      return;
    }
    const next: VoiceSessionFailure = { kind: "network", recoverable: true };
    deps.onError(next);
    finish("closed", next);
  }

  function handleCaptureReady(): void {
    deps.setPhase(deps.displayPhaseForState(deps.state() ?? "listening"));
    if (settleStart !== null) {
      const settle = settleStart;
      settleStart = null;
      settle();
    }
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
    if (!deps.playback.createNode()) {
      failFatal({ kind: "unsupported", recoverable: false });
      return;
    }
    const loopbackTask = deps.capture.startLoopback(gen);
    await deps.capture.startMicrophone(gen);
    await loopbackTask;
  }

  function start(): Promise<void> {
    if (startPromise !== null) return startPromise;
    startPromise = new Promise<void>((resolve) => {
      settleStart = resolve;
    });
    if (started) return startPromise;
    started = true;
    deps.setPhase("connecting");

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
    deps.capture.attachContext(captureContext);
    deps.playback.attachContext(playbackContext);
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
      void deps.onMessage(event?.data);
    };
    socket.onerror = () => {
      // Browsers follow an error with close; the close handler reports it.
    };
    socket.onclose = () => {
      handleTransportClose();
    };
    handshakeTimer = setTimeout(() => {
      handshakeTimer = null;
      if (!closed && deps.ready() === null) failFatal({ kind: "timeout", recoverable: true });
    }, handshakeTimeoutMs);
    return startPromise;
  }

  function hangUp(): void {
    if (closed) return;
    finish("hangup");
  }

  function canSend(): boolean {
    return !closed && transport !== null && wsOpen;
  }

  function sendRaw(data: string | ArrayBuffer): void {
    if (closed || transport === null || !wsOpen) return;
    try {
      transport.send(data);
    } catch {
      // A socket that is closing drops the frame; its close event reports it.
    }
  }

  return {
    start,
    hangUp,
    closed: () => closed,
    wsOpen: () => wsOpen,
    transportOpen: () => transport !== null,
    generation: () => setupGeneration,
    workletNodeCtor: () => workletNodeCtor,
    canSend,
    sendRaw,
    handleCaptureReady,
    failFatal,
    startPing,
    clearHandshake,
    setupAudio,
  };
}
