// One live voice conversation with a 1:1 Chat. The Space answers on
// `/api/voice/session` with JSON control frames and 24 kHz Int16LE speech
// frames, while the browser streams 16 kHz Int16LE microphone frames back.
//
// This module is the composition facade: the public contract types, the
// wiring of the session's modules, and the `VoiceSession` handle. The wire
// protocol, connection lifecycle, phase state machine, utterance gate,
// capture pipeline, playback pipeline, and page-wide call registry live in
// `./session/`. It imports no page code and takes every browser primitive
// through injection seams so the state machine runs in tests without a
// browser or a server.

import type { VoiceSessionMode } from "@/shared/dictation";
import { createVoiceCallRegistry } from "./session/callRegistry";
import { type CapturePipeline, createCapturePipeline } from "./session/capturePipeline";
import { createSessionLifecycle, type SessionLifecycle } from "./session/lifecycle";
import { createPhaseCoordinator, type PhaseCoordinator } from "./session/phaseCoordinator";
import { createPlaybackPipeline, type PlaybackPipeline } from "./session/playbackPipeline";
import { createVoiceProtocol, type VoiceProtocol } from "./session/protocol";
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
  stopWork(): void;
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

export type { VoiceCallSummary } from "./session/callRegistry";
export {
  VOICE_SESSION_CAPTURE_RATE,
  VOICE_SESSION_CAPTURE_WORKLET_URL,
} from "./session/capturePipeline";
export {
  VOICE_SESSION_HANDSHAKE_TIMEOUT_MS,
  VOICE_SESSION_PING_INTERVAL_MS,
  type VoiceSessionUrlOptions,
  voiceSessionUrl,
} from "./session/lifecycle";
export {
  VOICE_SESSION_BARGE_ACK_TIMEOUT_MS,
  VOICE_SESSION_FINAL_TIMEOUT_MS,
} from "./session/phaseCoordinator";
export {
  VOICE_SESSION_PLAYBACK_RATE,
  VOICE_SESSION_PLAYBACK_REPORT_INTERVAL_MS,
  VOICE_SESSION_PLAYER_WORKLET_URL,
} from "./session/playbackPipeline";
export { VOICE_SESSION_PROTOCOL } from "./session/protocol";
export { VOICE_SESSION_VAD, type VoiceVadOptions } from "./session/utteranceGate";

export function createVoiceSession(options: VoiceSessionOptions): VoiceSession {
  const callbacks = options.callbacks ?? {};
  const vad: VoiceVadOptions = { ...VOICE_SESSION_VAD, ...options.vad };

  let gate: UtteranceGate;
  let playback: PlaybackPipeline;
  let capture: CapturePipeline;
  let protocol: VoiceProtocol;
  let lifecycle: SessionLifecycle;
  let coordinator: PhaseCoordinator;

  playback = createPlaybackPipeline({
    closed: () => lifecycle.closed(),
    bargePending: () => coordinator.bargePending(),
    nativeEngine: () => coordinator.nativeEngine(),
    serverState: () => coordinator.state(),
    setServerState: (state) => coordinator.setServerState(state),
    aecActive: () => capture.aecActive(),
    workletNodeCtor: () => lifecycle.workletNodeCtor(),
    playbackDrainTimeoutMs: options.playbackDrainTimeoutMs,
    sendFrame: (frame) => protocol.sendFrame(frame),
    onError: (failure) => callbacks.onError?.(failure),
    onDeferredListening: () => coordinator.onDeferredListening(),
    settlePhase: () => coordinator.settlePhaseFromServer(),
  });

  gate = createUtteranceGate({
    vad,
    closed: () => lifecycle.closed(),
    muted: () => coordinator.muted(),
    captureReady: () => capture.ready(),
    mode: () => coordinator.mode(),
    serverState: () => coordinator.state(),
    aecActive: () => capture.aecActive(),
    nativeEngine: () => coordinator.nativeEngine(),
    serverVad: () => coordinator.serverVad(),
    deferredListening: () => playback.deferredListening(),
    localPlaybackActive: () => playback.localPlaybackActive(),
    canStartUtterance: (allowLocalPlayback) => coordinator.canStartUtterance(allowLocalPlayback),
    awaitingFinal: () => coordinator.awaitingFinal(),
    wsOpen: () => lifecycle.wsOpen(),
    ready: () => coordinator.ready(),
    transportOpen: () => lifecycle.transportOpen(),
    sendPcm: (buffer) => protocol.sendPcm(buffer),
    sendFrame: (frame) => protocol.sendFrame(frame),
    sendBargeIn: () => coordinator.sendBargeIn(),
    clearPlayback: () => playback.clearPlayback(),
    armAwaitingFinal: () => coordinator.armAwaitingFinal(),
    onTranscriptClear: () => callbacks.onTranscriptClear?.(),
    reportLevel: (next) => coordinator.reportLevel(next),
  });

  capture = createCapturePipeline(
    {
      closed: () => lifecycle.closed(),
      generation: () => lifecycle.generation(),
      workletNodeCtor: () => lifecycle.workletNodeCtor(),
      playbackContext: () => playback.context(),
      playbackNode: () => playback.node(),
      onCaptureMessage: (data) => gate.handleCaptureMessage(data),
      onError: (failure) => callbacks.onError?.(failure),
      onFatal: (failure) => lifecycle.failFatal(failure),
      onCaptureReady: () => lifecycle.handleCaptureReady(),
      onInputDeviceSwitched: () => gate.resetVad(),
      onAec: (active) => callbacks.onAec?.(active),
      sendFrame: (frame) => protocol.sendFrame(frame),
    },
    {
      mediaDevices: options.mediaDevices,
      RTCPeerConnection: options.RTCPeerConnection,
      createAudio: options.createAudio,
    },
  );

  protocol = createVoiceProtocol({
    closed: () => lifecycle.closed(),
    canSend: () => lifecycle.canSend(),
    sendRaw: (data) => lifecycle.sendRaw(data),
    onReady: (frame) => coordinator.handleReady(frame),
    onEngineChanged: (frame) => coordinator.handleEngineChanged(frame),
    onScreenControl: (frame) => coordinator.handleScreenControl(frame),
    onTurnDetection: (serverVad) => coordinator.applyServerVad(serverVad),
    onAudioFormat: (frame) => coordinator.handleAudioFormat(frame),
    onState: (frame) => coordinator.handleStateFrame(frame),
    onPartialTranscript: (text) => coordinator.handleTranscript("partial", text),
    onFinalTranscript: (text) => coordinator.handleFinalTranscript(text),
    onTranscriptEmpty: () => coordinator.handleTranscriptEmpty(),
    onSpeaking: (frame) => coordinator.handleSpeaking(frame),
    onAudioEnd: (frame) => coordinator.handleAudioEnd(frame),
    onWaiting: (frame) => coordinator.handleWaitingFrame(frame),
    onDone: () => coordinator.handleDone(),
    onError: (frame) => coordinator.handleErrorFrame(frame),
    onBinary: (bytes) => playback.handleBinary(bytes),
  });

  lifecycle = createSessionLifecycle({
    options,
    ready: () => coordinator.ready(),
    failure: () => coordinator.failure(),
    setFailure: (failure) => coordinator.setFailure(failure),
    setPhase: (phase) => coordinator.setPhase(phase),
    state: () => coordinator.state(),
    displayPhaseForState: (state) => coordinator.displayPhaseForState(state),
    clearScreenControlled: () => coordinator.clearScreenControlled(),
    clearAwaitingFinal: () => coordinator.clearAwaitingFinal(),
    clearBargePending: () => coordinator.clearBargePending(),
    resetReplyDone: () => coordinator.resetReplyDone(),
    onError: (failure) => callbacks.onError?.(failure),
    onClose: (close) => callbacks.onClose?.(close),
    onMessage: (data) => protocol.handleMessage(data),
    sendFrame: (frame) => protocol.sendFrame(frame),
    capture,
    playback,
    gate,
  });

  coordinator = createPhaseCoordinator({
    preferredMode: options.mode,
    finalTimeoutMs: options.finalTimeoutMs,
    bargeAckTimeoutMs: options.bargeAckTimeoutMs,
    callbacks,
    closed: () => lifecycle.closed(),
    wsOpen: () => lifecycle.wsOpen(),
    transportOpen: () => lifecycle.transportOpen(),
    failFatal: (failure, notify) => lifecycle.failFatal(failure, notify),
    startPing: () => lifecycle.startPing(),
    clearHandshake: () => lifecycle.clearHandshake(),
    setupAudio: (gen) => lifecycle.setupAudio(gen),
    generation: () => lifecycle.generation(),
    sendFrame: (frame) => protocol.sendFrame(frame),
    captureReady: () => capture.ready(),
    gate,
    playback,
  });

  return {
    chatId: options.chatId,
    start: () => lifecycle.start(),
    stop: () => coordinator.stop(),
    pressStart: () => coordinator.pressStart(),
    pressEnd: () => coordinator.pressEnd(),
    bargeIn: () => coordinator.bargeIn(),
    stopWork: () => coordinator.stopWork(),
    setMode: (mode) => coordinator.setMode(mode),
    setMuted: (muted) => coordinator.setMuted(muted),
    setInputDevice: (deviceId) => capture.setInputDevice(deviceId),
    hangUp: () => lifecycle.hangUp(),
    phase: () => coordinator.phase(),
    state: () => coordinator.state(),
    mode: () => coordinator.mode(),
    engine: () => coordinator.engine(),
    muted: () => coordinator.muted(),
    screenControlled: () => coordinator.screenControlled(),
    releaseScreenControl: () => coordinator.releaseScreenControl(),
    waiting: () => coordinator.waiting(),
    failure: () => coordinator.failure(),
    level: () => coordinator.level(),
    aecActive: () => capture.aecActive(),
    ready: () => coordinator.ready(),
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
