// One live voice conversation with a 1:1 Chat. The Space answers on
// `/api/voice/session` with JSON control frames and 24 kHz Int16LE speech
// frames, while the browser streams 16 kHz Int16LE microphone frames back.
//
// The module owns the whole session: the WebSocket, the microphone capture
// worklet, the playback worklet, local energy gating (hands-free) or
// hold-to-talk, continuous streaming when the Space drives turns from upstream
// voice activity detection, and the loopback echo cancellation reference. Echo
// filtering lives in the Space: the client reports its real AEC state and
// forwards every transcript it receives. It imports no page code and takes
// every browser primitive through injection seams so the state machine runs
// in tests without a browser or a server.

import { createSignal, untrack } from "solid-js";
import { spaceEndpoints } from "@/generated/endpoints";
import type { VoiceClientFrame, VoiceServerFrame } from "@/generated/voice";
import { setVoiceMicDeviceId, type VoiceSessionMode, voiceMicDeviceId } from "@/shared/dictation";
import { claimAudioChannel } from "./coordinator";
import { LoopbackAec } from "./loopbackAec";
import { resampleLinear } from "./resample";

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

export interface VoiceVadOptions {
  // RMS amplitude (0..1) that reads as speech (~ -36 dBFS).
  speechRms: number;
  // Consecutive loud frames before a hands-free utterance opens.
  speechFrames: number;
  // Quiet frames after which a hands-free utterance closes.
  silenceFrames: number;
  // Frames kept ahead of the trigger so the first syllable is not clipped.
  prebufferFrames: number;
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

export const VOICE_SESSION_CAPTURE_WORKLET_URL = "/pcm-capture.worklet.js";
export const VOICE_SESSION_PLAYER_WORKLET_URL = "/pcm-player.worklet.js";
export const VOICE_SESSION_CAPTURE_RATE = 16000;
export const VOICE_SESSION_PLAYBACK_RATE = 24000;
// New clients advertise the playback clock and native engine negotiation. An
// older Space ignores the query key and stays on cascade.
export const VOICE_SESSION_PROTOCOL = 2;
// Native playback progress is reported to the Space at most this often.
export const VOICE_SESSION_PLAYBACK_REPORT_INTERVAL_MS = 100;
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

export const VOICE_SESSION_VAD: VoiceVadOptions = {
  speechRms: 0.015,
  speechFrames: 2,
  silenceFrames: 40,
  prebufferFrames: 12,
};

// A light adaptive noise gate for continuous server-VAD streaming. The Space
// keeps one upstream recognizer open, so quiet-room frames should not roll
// into it, while a short hangover keeps the tail of speech. The floor starts
// at the minimum threshold and only quiet frames teach it, so an ongoing
// sentence can never raise its own threshold.
const NOISE_GATE_MIN_RMS = 0.004;
const NOISE_GATE_MULTIPLIER = 2.5;
const NOISE_GATE_EMA = 0.05;
const NOISE_GATE_HANGOVER_FRAMES = 8;
const NOISE_GATE_INITIAL_FLOOR = NOISE_GATE_MIN_RMS / NOISE_GATE_MULTIPLIER;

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

function createAudioContext(Context: typeof AudioContext, sampleRate: number): AudioContext | null {
  try {
    return new Context({ sampleRate });
  } catch {
    try {
      return new Context();
    } catch {
      return null;
    }
  }
}

function resumeAudioContext(context: AudioContext): void {
  try {
    const resumed = context.resume();
    if (resumed && typeof resumed.catch === "function") resumed.catch(() => undefined);
  } catch {
    // A context that cannot resume still belongs to the caller for closing.
  }
}

function closeAudioContext(context: AudioContext | null): void {
  if (!context) return;
  try {
    const closed = context.close();
    if (closed && typeof closed.catch === "function") closed.catch(() => undefined);
  } catch {
    // A context that is already closed needs no second close.
  }
}

function stopStream(stream: MediaStream | null): void {
  if (!stream) return;
  try {
    for (const track of stream.getTracks()) {
      try {
        track.stop();
      } catch {
        // A released track stays released.
      }
    }
  } catch {
    // A stream without tracks needs no release.
  }
}

function errorName(error: unknown): string {
  if (typeof error === "object" && error !== null && "name" in error) {
    return String((error as { name?: unknown }).name ?? "");
  }
  return "";
}

function clamp01(value: number): number {
  return Math.max(0, Math.min(1, value));
}

function numberValue(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) ? Math.trunc(value) : null;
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

// Same tolerant Int16LE decoder the read-aloud player uses: a chunk can end
// between the two bytes of a sample, so the leftover byte waits for the next.
function decodePcmChunk(
  bytes: Uint8Array,
  carry: Uint8Array | null,
): { samples: Float32Array; carry: Uint8Array | null } {
  let data = bytes;
  if (carry !== null && carry.length > 0) {
    data = new Uint8Array(carry.length + bytes.length);
    data.set(carry, 0);
    data.set(bytes, carry.length);
  }
  const sampleCount = Math.floor(data.length / 2);
  const nextCarry = data.length % 2 === 1 ? data.slice(data.length - 1) : null;
  if (sampleCount === 0) return { samples: new Float32Array(0), carry: nextCarry };
  const view = new DataView(data.buffer, data.byteOffset, sampleCount * 2);
  const samples = new Float32Array(sampleCount);
  for (let index = 0; index < sampleCount; index += 1) {
    samples[index] = view.getInt16(index * 2, true) / 32768;
  }
  return { samples, carry: nextCarry };
}

type PlaybackAudioFormat = "pcm" | "mp3";

// One MP3 sentence collects its binary chunks until the Space's `audio_end`,
// then decodes as a whole through the serial decode chain.
interface Mp3Sentence {
  seq: number;
  chunks: Uint8Array[];
  ended: boolean;
}

// A PCM sentence that arrived while an earlier MP3 sentence was still
// buffering or decoding stays in arrival order until it can play.
interface HeldPcmSentence {
  seq: number;
  chunks: Uint8Array[];
  ended: boolean;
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
  let aecActive = false;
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
  let playbackDrainTimer: ReturnType<typeof setTimeout> | null = null;

  let workletNodeCtor: typeof AudioWorkletNode | undefined;
  let captureContext: AudioContext | null = null;
  let playbackContext: AudioContext | null = null;
  let captureModule: Promise<void> | null = null;
  let playbackModule: Promise<void> | null = null;
  let stream: MediaStream | null = null;
  let captureSource: MediaStreamAudioSourceNode | null = null;
  let captureNode: AudioWorkletNode | null = null;
  let playbackNode: AudioWorkletNode | null = null;
  let loopback: LoopbackAec | null = null;
  let captureReady = false;
  let captureSwitchId = 0;
  let captureTrackCleanup: Array<() => void> = [];

  // Utterance state. In hands-free mode the energy gate opens and closes the
  // utterance; in hold-to-talk the pointer does.
  let utteranceActive = false;
  let utteranceHadSpeech = false;
  let speechFrames = 0;
  let silenceFrames = 0;
  let prebuffer: ArrayBuffer[] = [];
  let noiseFloor = NOISE_GATE_INITIAL_FLOOR;
  let gateHangover = 0;

  // Playback queue state.
  let speakingSeq: number | null = null;
  let playbackCarry: Uint8Array | null = null;
  let playbackCarrySeq: number | null = null;
  // The server's `done`/`state listening` describes its send queue, not the
  // browser's audio queue. These flags keep the Dock speaking until the player
  // reports that the last queued sample has rendered.
  let playbackAudio = false;
  let playbackDraining = false;
  let playbackAudioGeneration = 0;
  let playbackDrainGeneration = 0;
  let playbackDrainToken: number | null = null;
  let nextPlaybackToken = 0;
  let playbackQueuedMs = 0;
  // Worklet progress reports cumulative rendered samples per sentence seq;
  // this map keeps the locally accumulated played_ms for each seq so native
  // Playback and BargeInAt frames share one clock.
  const playbackProgress = new Map<number, number>();
  let lastPlaybackProgress: { seq: number; played_ms: number } | null = null;
  let playbackReportTimer: ReturnType<typeof setTimeout> | null = null;
  let lastPlaybackReportAt = Number.NEGATIVE_INFINITY;
  let lastReportedPlayback: { seq: number; played_ms: number } | null = null;
  let pendingPlaybackReport: { seq: number; played_ms: number } | null = null;
  let deferredListening = false;
  // The Space sends `audio_format` before the first frame of a new format;
  // every sentence is wholly PCM or wholly MP3. A new session starts at PCM.
  let playbackFormat: PlaybackAudioFormat = "pcm";
  // In-flight MP3 work captures this epoch: barge-in or a cleared queue bumps
  // it, so a late decode result is dropped instead of playing over new speech.
  let playbackEpoch = 0;
  let decodeChain: Promise<void> = Promise.resolve();
  const mp3Sentences = new Map<number, Mp3Sentence>();
  const heldPcmSentences = new Map<number, HeldPcmSentence>();

  // A closed spoken utterance waits for its final transcript before another
  // start can replace the in-flight transcription.
  let awaitingFinal = false;

  // Frames in flight after barge_in are from the cancelled reply until the
  // server acknowledges the interruption with a listening/waiting state.
  let bargePending = false;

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

  function sendBargeIn(): void {
    if (closed || transport === null || !wsOpen) return;
    if (engine === "native") {
      // Native truncation names the sentence and how much of it actually
      // played; the Space clamps this to the audio it sent.
      const seq = lastPlaybackProgress?.seq ?? speakingSeq ?? 0;
      const played_ms =
        lastPlaybackProgress?.seq === seq
          ? lastPlaybackProgress.played_ms
          : (playbackProgress.get(seq) ?? 0);
      sendFrame({ type: "barge_in_at", seq, played_ms });
    } else {
      sendFrame({ type: "barge_in" });
    }
    armBargePending();
  }

  function clearPlaybackDrainTimer(): void {
    if (playbackDrainTimer !== null) {
      clearTimeout(playbackDrainTimer);
      playbackDrainTimer = null;
    }
  }

  function clearPlaybackProgress(): void {
    if (playbackReportTimer !== null) {
      clearTimeout(playbackReportTimer);
      playbackReportTimer = null;
    }
    playbackProgress.clear();
    lastPlaybackProgress = null;
    lastReportedPlayback = null;
    pendingPlaybackReport = null;
    lastPlaybackReportAt = Number.NEGATIVE_INFINITY;
  }

  function sendPlaybackReport(seq: number, playedMs: number): void {
    if (closed || bargePending || engine !== "native") return;
    lastReportedPlayback = { seq, played_ms: playedMs };
    sendFrame({ type: "playback", seq, played_ms: playedMs });
  }

  function flushPlaybackReport(): void {
    if (closed || bargePending || engine !== "native" || pendingPlaybackReport === null) return;
    const pending = pendingPlaybackReport;
    pendingPlaybackReport = null;
    if (
      lastReportedPlayback !== null &&
      lastReportedPlayback.seq === pending.seq &&
      lastReportedPlayback.played_ms === pending.played_ms
    ) {
      return;
    }
    sendPlaybackReport(pending.seq, pending.played_ms);
    lastPlaybackReportAt = Date.now();
  }

  // Native Playback frames are throttled to the report interval, keeping the
  // latest local accumulation for the trailing report.
  function queuePlaybackReport(seq: number, playedMs: number): void {
    if (closed || bargePending || engine !== "native") return;
    if (
      lastReportedPlayback !== null &&
      lastReportedPlayback.seq === seq &&
      lastReportedPlayback.played_ms === playedMs
    ) {
      return;
    }
    const now = Date.now();
    const due = lastPlaybackReportAt + VOICE_SESSION_PLAYBACK_REPORT_INTERVAL_MS;
    if (playbackReportTimer === null && now >= due) {
      sendPlaybackReport(seq, playedMs);
      lastPlaybackReportAt = now;
      return;
    }
    pendingPlaybackReport = { seq, played_ms: playedMs };
    if (playbackReportTimer !== null) return;
    playbackReportTimer = setTimeout(
      () => {
        playbackReportTimer = null;
        flushPlaybackReport();
        lastPlaybackReportAt = Date.now();
      },
      Math.max(0, due - now),
    );
  }

  function clearPlaybackTracking(): void {
    clearPlaybackDrainTimer();
    clearPlaybackProgress();
    playbackAudio = false;
    playbackDraining = false;
    playbackAudioGeneration = 0;
    playbackDrainGeneration = 0;
    playbackDrainToken = null;
    playbackQueuedMs = 0;
  }

  function resetPendingPlayback(): void {
    mp3Sentences.clear();
    heldPcmSentences.clear();
    playbackEpoch += 1;
    decodeChain = Promise.resolve();
  }

  function resetPlaybackState(): void {
    clearPlaybackTracking();
    speakingSeq = null;
    playbackCarry = null;
    playbackCarrySeq = null;
    resetPendingPlayback();
  }

  function hasPendingPlaybackItems(): boolean {
    return mp3Sentences.size > 0 || heldPcmSentences.size > 0;
  }

  function localPlaybackActive(): boolean {
    return playbackAudio || playbackDraining || hasPendingPlaybackItems();
  }

  // Whether an MP3 sentence earlier in this reply is still buffering, decoding,
  // or waiting to post; later PCM frames must not overtake it.
  function hasPendingMp3Before(seq: number): boolean {
    for (const pending of mp3Sentences.keys()) {
      if (pending < seq) return true;
    }
    return false;
  }

  function playbackContextRate(): number {
    const rate = playbackContext?.sampleRate;
    return typeof rate === "number" && rate > 0 ? rate : VOICE_SESSION_PLAYBACK_RATE;
  }

  function postPcmSamples(samples: Float32Array, playbackRate: number, seq: number): void {
    if (playbackNode === null) return;
    const buffer = samples.buffer as ArrayBuffer;
    try {
      playbackNode.port.postMessage({ type: "pcm", buffer, seq }, [buffer]);
      playbackAudio = true;
      playbackAudioGeneration += 1;
      playbackQueuedMs += (samples.length / playbackRate) * 1000;
      if (playbackDraining) armPlaybackDrainTimer();
    } catch {
      // A closed port cannot play; the next sentence still queues normally.
    }
  }

  function postPlaybackDrain(): void {
    if (playbackNode === null) return;
    const message: { type: "drain"; id?: number } = { type: "drain" };
    if (playbackAudio) {
      const token = ++nextPlaybackToken;
      message.id = token;
      playbackDrainToken = token;
      playbackDrainGeneration = playbackAudioGeneration;
      playbackDraining = true;
      armPlaybackDrainTimer();
    }
    try {
      playbackNode.port.postMessage(message);
    } catch {
      // A closed port has nothing left to play.
    }
  }

  function feedPcmChunk(seq: number, payload: Uint8Array): void {
    if (playbackNode === null || playbackContext === null) return;
    if (playbackCarrySeq !== seq) {
      playbackCarry = null;
      playbackCarrySeq = seq;
    }
    const decoded = decodePcmChunk(payload, playbackCarry);
    playbackCarry = decoded.carry;
    if (decoded.samples.length === 0) return;
    const playbackRate = playbackContextRate();
    const samples =
      playbackRate === VOICE_SESSION_PLAYBACK_RATE
        ? decoded.samples
        : resampleLinear(decoded.samples, VOICE_SESSION_PLAYBACK_RATE, playbackRate);
    if (samples.length === 0) return;
    postPcmSamples(samples, playbackRate, seq);
  }

  // Flushes every held PCM sentence whose MP3 predecessors have already
  // posted, preserving both the sentence order and each frame's boundaries.
  function flushHeldPcm(): void {
    if (heldPcmSentences.size === 0) return;
    const entries = [...heldPcmSentences.values()].sort((left, right) => left.seq - right.seq);
    for (const entry of entries) {
      if (hasPendingMp3Before(entry.seq)) break;
      heldPcmSentences.delete(entry.seq);
      for (const chunk of entry.chunks) feedPcmChunk(entry.seq, chunk);
      if (entry.ended) postPlaybackDrain();
    }
    settleDeferredWhenIdle();
  }

  function settleDeferredWhenIdle(): void {
    if (closed || localPlaybackActive()) return;
    if (deferredListening) settleLocalPlayback();
  }

  // Applies the listening state the Space announced while local audio was
  // still rendering. The next turn numbers its sentences from the start again.
  function applyDeferredListening(): void {
    deferredListening = false;
    serverState = "listening";
    speechFrames = 0;
    silenceFrames = 0;
    prebuffer = [];
    speakingSeq = null;
    playbackCarry = null;
    playbackCarrySeq = null;
  }

  function settlePhaseFromServer(): void {
    if (closed) return;
    if (waiting !== null) {
      setPhase("waiting");
      return;
    }
    setPhase(serverState ?? "listening");
  }

  // The player's queue is empty: clear the local drain tracking and apply any
  // listening transition the Space had queued behind it.
  function settleLocalPlayback(): void {
    // The worklet's final progress may still be waiting behind the throttle;
    // send it before the native clock resets for the next turn.
    flushPlaybackReport();
    clearPlaybackTracking();
    if (deferredListening) applyDeferredListening();
    settlePhaseFromServer();
  }

  function displayPhaseForState(state: VoiceSessionState): VoiceSessionPhase {
    if (state === "waiting") return "waiting";
    if (localPlaybackActive()) return waiting !== null ? "waiting" : "speaking";
    return state;
  }

  // While local audio is still playing, hands-free capture must not open on
  // the Bot's own tail. An active reply with an echo reference keeps its
  // deliberate barge-in path.
  function playbackBlocksHandsFree(): boolean {
    // An MP3 sentence being buffered, decoded, or waiting behind an earlier
    // sentence has no samples in the worklet yet but is still the Bot's voice
    // about to play; keep the microphone from opening on it.
    if (hasPendingPlaybackItems()) return true;
    if (deferredListening || playbackDraining) return true;
    if (playbackAudio) return !(serverState === "speaking" && aecActive);
    return false;
  }

  function resetNoiseGate(): void {
    noiseFloor = NOISE_GATE_INITIAL_FLOOR;
    gateHangover = 0;
  }

  // Whether this captured frame clears the adaptive gate. A quiet frame lowers
  // (or slowly raises) the room's floor; frames inside the hangover keep
  // streaming after speech so the last word is not clipped.
  function noiseGateAllows(rms: number): boolean {
    const threshold = Math.max(noiseFloor * NOISE_GATE_MULTIPLIER, NOISE_GATE_MIN_RMS);
    if (rms >= threshold) {
      gateHangover = NOISE_GATE_HANGOVER_FRAMES;
      return true;
    }
    noiseFloor += (rms - noiseFloor) * (rms < noiseFloor ? 0.2 : NOISE_GATE_EMA);
    if (gateHangover > 0) {
      gateHangover -= 1;
      return true;
    }
    return false;
  }

  // Whether hands-free audio is in server-VAD continuous streaming mode.
  function nativeEngine(): boolean {
    return engine === "native";
  }

  function serverVadStreaming(): boolean {
    return (
      mode === "hands_free" &&
      (serverVad || nativeEngine()) &&
      ready !== null &&
      wsOpen &&
      transport !== null
    );
  }

  // While the Bot's reply is rendering through the speakers and no echo
  // reference is active, keep continuous PCM quiet so the microphone does not
  // feed the Bot's own voice back into the upstream VAD. It resumes as soon as
  // the reply state or playback ends, or the echo reference becomes active.
  function continuousPcmPaused(): boolean {
    // Native talkers are full-duplex: the provider's VAD watches the mic even
    // while it speaks so the reader can interrupt. Cascade keeps its existing
    // no-echo-reference pause so the Bot's tail is not transcribed back.
    if (nativeEngine() || aecActive) return false;
    return serverState === "speaking" || localPlaybackActive() || deferredListening;
  }

  // Applies the Space's current turn-detection capability. Leaving server VAD
  // hands the conversation back to the local energy gate cleanly; push-to-talk
  // keeps its own manual press state either way.
  function applyServerVad(next: boolean): void {
    if (serverVad === next) return;
    serverVad = next;
    if (ready !== null) ready = { ...ready, serverVad: next };
    resetNoiseGate();
    speechFrames = 0;
    silenceFrames = 0;
    prebuffer = [];
    if (mode === "hands_free") {
      utteranceActive = false;
      utteranceHadSpeech = false;
      clearAwaitingFinal();
    }
  }

  function decodedToMono(decoded: AudioBuffer, targetRate: number): Float32Array {
    const length = Math.max(0, Math.trunc(decoded.length));
    const channelCount = Math.max(1, Math.trunc(decoded.numberOfChannels));
    const mono = new Float32Array(length);
    for (let channel = 0; channel < channelCount; channel += 1) {
      const data = decoded.getChannelData(channel);
      const count = Math.min(length, data.length);
      for (let index = 0; index < count; index += 1) {
        mono[index] = (mono[index] ?? 0) + (data[index] ?? 0) / channelCount;
      }
    }
    const sourceRate = decoded.sampleRate;
    if (typeof sourceRate !== "number" || !Number.isFinite(sourceRate) || sourceRate <= 0) {
      return mono;
    }
    return sourceRate === targetRate ? mono : resampleLinear(mono, sourceRate, targetRate);
  }

  function scheduleMp3Decode(seq: number): void {
    const epoch = playbackEpoch;
    decodeChain = decodeChain.then(() => decodeMp3Sentence(seq, epoch)).catch(() => undefined);
  }

  async function decodeMp3Sentence(seq: number, epoch: number): Promise<void> {
    const entry = mp3Sentences.get(seq);
    if (entry === undefined || closed || epoch !== playbackEpoch) return;
    const context = playbackContext;
    const playbackRate = playbackContextRate();
    let samples: Float32Array | null = null;
    try {
      if (context === null || typeof context.decodeAudioData !== "function") {
        throw new Error("decodeAudioData is unavailable");
      }
      let total = 0;
      for (const chunk of entry.chunks) total += chunk.length;
      const joined = new Uint8Array(total);
      let offset = 0;
      for (const chunk of entry.chunks) {
        joined.set(chunk, offset);
        offset += chunk.length;
      }
      const decoded = await context.decodeAudioData(joined.buffer as ArrayBuffer);
      samples = decodedToMono(decoded, playbackRate);
    } catch {
      samples = null;
    }
    if (closed || epoch !== playbackEpoch || mp3Sentences.get(seq) !== entry) return;
    mp3Sentences.delete(seq);
    if (samples === null) {
      // One broken sentence must not silence the rest of the reply.
      callbacks.onError?.({ kind: "tts-failed", recoverable: true });
      flushHeldPcm();
      settleDeferredWhenIdle();
      return;
    }
    if (samples.length > 0) postPcmSamples(samples, playbackRate, seq);
    postPlaybackDrain();
    flushHeldPcm();
  }

  function handleAudioFormat(frame: Extract<VoiceServerFrame, { type: "audio_format" }>): void {
    // A format announcement is session-wide, not bound to the cancelled audio:
    // barge-in still drops the old reply's binary frames, but the next reply
    // must be read in the format the Space just announced.
    if (closed) return;
    const format = frame.format;
    if (format !== "pcm" && format !== "mp3") return;
    playbackFormat = format;
    // A partial PCM sample belongs to the old format; never carry it across.
    playbackCarry = null;
    playbackCarrySeq = null;
  }

  function armPlaybackDrainTimer(): void {
    clearPlaybackDrainTimer();
    const delay =
      options.playbackDrainTimeoutMs ?? Math.max(1_000, Math.ceil(playbackQueuedMs) + 1_000);
    playbackDrainTimer = setTimeout(() => {
      playbackDrainTimer = null;
      if (!localPlaybackActive()) return;
      if (hasPendingPlaybackItems()) resetPendingPlayback();
      // A lost `ended` must not strand the Dock in Speaking forever.
      settleLocalPlayback();
    }, delay);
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

  function clearPlayback(): void {
    const hadDeferred = deferredListening;
    resetPlaybackState();
    if (playbackNode !== null) {
      try {
        playbackNode.port.postMessage({ type: "stop" });
      } catch {
        // A worklet whose port closed is already quiet.
      }
    }
    if (hadDeferred && !closed) {
      applyDeferredListening();
      settlePhaseFromServer();
    }
  }

  function releaseAudio(): void {
    teardownCapture();
    if (playbackNode !== null) {
      const node = playbackNode;
      playbackNode = null;
      node.port.onmessage = null;
      node.onprocessorerror = null;
      try {
        node.port.postMessage({ type: "stop" });
      } catch {
        // A closed port needs no stop.
      }
      try {
        node.disconnect();
      } catch {
        // Disconnecting a released node is harmless.
      }
    }
    if (loopback !== null) {
      const instance = loopback;
      loopback = null;
      instance.close();
    }
    closeAudioContext(captureContext);
    closeAudioContext(playbackContext);
    captureContext = null;
    playbackContext = null;
    captureModule = null;
    playbackModule = null;
    captureReady = false;
    aecActive = false;
    utteranceActive = false;
    utteranceHadSpeech = false;
    speechFrames = 0;
    silenceFrames = 0;
    prebuffer = [];
    resetNoiseGate();
    replyDone = false;
    playbackFormat = "pcm";
    resetPlaybackState();
    deferredListening = false;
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
    if (closed || !wsOpen || ready === null || !captureReady || transport === null) return false;
    if (awaitingFinal) return false;
    if (!allowLocalPlayback && playbackBlocksHandsFree()) return false;
    if (waiting !== null && waiting.kind !== "question") return false;
    if (serverState === "waiting" && waiting?.kind !== "question") return false;
    return true;
  }

  function endUtterance(): void {
    if (!utteranceActive) return;
    const hadSpeech = utteranceHadSpeech;
    utteranceActive = false;
    utteranceHadSpeech = false;
    speechFrames = 0;
    silenceFrames = 0;
    prebuffer = [];
    if (hadSpeech) {
      sendFrame({ type: "stop" });
      armAwaitingFinal();
    } else {
      // Nothing was spoken: abandon the reserved utterance on the Space rather
      // than asking it to transcribe silence, and do not hold the next start.
      sendFrame({ type: "cancel" });
      callbacks.onTranscriptClear?.();
    }
  }

  function beginUtterance(source: VoiceSessionMode, flushPrebuffer: boolean): void {
    if (closed || utteranceActive || awaitingFinal) return;
    // Native talks continuously under the provider's VAD; it has no client
    // start/stop utterance frames.
    if (nativeEngine()) return;
    if (!wsOpen || ready === null || transport === null) return;
    const interrupted =
      serverState === "speaking" ||
      serverState === "thinking" ||
      serverState === "working" ||
      localPlaybackActive();
    if (interrupted) {
      // Opening the microphone over the Bot's speech interrupts it first; the
      // server stops the Run and resets its STT state before the new utterance.
      sendBargeIn();
      clearPlayback();
    }
    callbacks.onTranscriptClear?.();
    sendFrame({ type: "start", mode: source });
    utteranceActive = true;
    utteranceHadSpeech = false;
    speechFrames = 0;
    silenceFrames = 0;
    if (flushPrebuffer) {
      const pendingFrames = prebuffer;
      prebuffer = [];
      for (const frame of pendingFrames) sendPcm(frame);
    } else {
      prebuffer = [];
    }
  }

  function handleCapturePcm(buffer: ArrayBuffer, rms: number): void {
    if (closed || muted || !captureReady) return;
    if (nativeEngine()) {
      // Stream the microphone continuously after native Ready, including
      // quiet frames, so the provider's semantic VAD can detect turn end and
      // barge-in. No client utterance gate or noise gate sits here.
      if (wsOpen && ready !== null && transport !== null) sendPcm(buffer);
      return;
    }
    if (serverVadStreaming()) {
      // The Space's upstream VAD drives the utterance; stream the microphone
      // continuously instead of opening a local start/stop segment.
      if (continuousPcmPaused()) return;
      if (!noiseGateAllows(rms)) return;
      sendPcm(buffer);
      return;
    }
    if (utteranceActive) {
      sendPcm(buffer);
      return;
    }
    if (mode !== "hands_free") return;
    prebuffer.push(buffer);
    while (prebuffer.length > vad.prebufferFrames) prebuffer.shift();
  }

  function handleLevel(rms: number, peak: number): void {
    if (closed) return;
    const current = muted ? { rms: 0, peak: 0 } : { rms, peak };
    level = current;
    callbacks.onLevel?.(current);
    if (muted || !captureReady) {
      speechFrames = 0;
      silenceFrames = 0;
      return;
    }
    if (mode === "hands_free" && (serverVad || nativeEngine())) {
      // Continuous server-VAD streaming: the level meter still moves, but the
      // Space owns utterance start and end, so the local VAD stays idle.
      speechFrames = 0;
      silenceFrames = 0;
      return;
    }
    if (utteranceActive) {
      if (rms >= vad.speechRms) {
        utteranceHadSpeech = true;
        silenceFrames = 0;
      } else if (mode === "hands_free") {
        silenceFrames += 1;
        if (silenceFrames >= vad.silenceFrames) endUtterance();
      }
      return;
    }
    if (mode !== "hands_free") {
      speechFrames = 0;
      silenceFrames = 0;
      return;
    }
    if (!canStartUtterance()) {
      speechFrames = 0;
      return;
    }
    // With no loopback echo reference the microphone hears the Bot's own
    // voice. Hands-free speech then never interrupts a reply, or every spoken
    // sentence would cut off its own TTS; hold-to-talk still interrupts.
    if (serverState === "speaking" && !aecActive) {
      speechFrames = 0;
      return;
    }
    if (rms >= vad.speechRms) {
      speechFrames += 1;
      if (speechFrames >= vad.speechFrames) {
        speechFrames = 0;
        beginUtterance("hands_free", true);
        // The loud frames that opened the gate are speech even if the room is
        // silent again before the next level report.
        if (utteranceActive) utteranceHadSpeech = true;
      }
    } else {
      speechFrames = 0;
    }
  }

  function handleCaptureMessage(data: unknown): void {
    if (closed || !captureReady) return;
    const message = data as
      | { type?: unknown; buffer?: unknown; rms?: unknown; peak?: unknown }
      | null
      | undefined;
    if (!message || typeof message !== "object") return;
    // One capture frame carries its level and PCM together; the level opens
    // or closes an utterance before the frame itself is routed.
    if (message.type === "frame") {
      const rms =
        typeof message.rms === "number" && Number.isFinite(message.rms) ? clamp01(message.rms) : 0;
      const peak =
        typeof message.peak === "number" && Number.isFinite(message.peak)
          ? clamp01(message.peak)
          : 0;
      handleLevel(rms, peak);
      if (
        typeof message.buffer === "object" &&
        message.buffer !== null &&
        typeof (message.buffer as ArrayBuffer).byteLength === "number"
      ) {
        handleCapturePcm(message.buffer as ArrayBuffer, rms);
      }
    }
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
    deferredListening = false;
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
    if (state === "listening") {
      speechFrames = 0;
      silenceFrames = 0;
    }
    if (closed) return;
    // Server-VAD barge-in: the Space stops its own reply and returns to
    // listening without a client barge_in or a preceding `done`. Drop the
    // buffered reply audio at once instead of playing the old answer over the
    // new speech. Intermediate states such as thinking or working (a tool may
    // start while the last sentence drains) and a wait (the Space announces a
    // card without stopping playback, then speaks its brief) keep the tail,
    // and a normal turn ends with `done` first, so its tail still renders.
    const serverInterrupted = (serverVad || nativeEngine()) && !replyDone && state === "listening";
    if (serverInterrupted && (localPlaybackActive() || speakingSeq !== null)) {
      clearPlayback();
    }
    if (state !== "listening" && state !== "waiting") replyDone = false;
    if (state === "listening" && localPlaybackActive() && !serverInterrupted) {
      // The Space has no more frames to send, but the listener's queue is
      // still rendering. Hold the listening transition until the player ends,
      // and consume `replyDone` so a subsequent server-VAD `listening` frame
      // interrupts the draining tail instead of letting it play over speech.
      replyDone = false;
      deferredListening = true;
      if (playbackDrainTimer === null) armPlaybackDrainTimer();
      setPhase(waiting !== null ? "waiting" : "speaking");
      callbacks.onState?.(state, detail);
      return;
    }
    serverState = state;
    deferredListening = false;
    setPhase(displayPhaseForState(state));
    callbacks.onState?.(state, detail);
  }

  function handleSpeaking(frame: Extract<VoiceServerFrame, { type: "speaking" }>): void {
    if (bargePending) return;
    const seq = numberValue(frame.seq);
    if (seq === null) return;
    replyDone = false;
    if (deferredListening) {
      // A new sentence means the deferred listening state was already stale.
      deferredListening = false;
      serverState = "speaking";
    }
    speakingSeq = seq;
    playbackCarry = null;
    playbackCarrySeq = seq;
  }

  function handleAudioEnd(frame: Extract<VoiceServerFrame, { type: "audio_end" }>): void {
    if (bargePending) return;
    const seq = numberValue(frame.seq);
    if (seq === null) return;
    if (speakingSeq === null || seq !== speakingSeq || playbackNode === null) return;
    if (playbackFormat === "mp3") {
      const entry = mp3Sentences.get(seq);
      if (entry !== undefined && !entry.ended) {
        entry.ended = true;
        scheduleMp3Decode(seq);
      }
      return;
    }
    if (hasPendingMp3Before(seq) || heldPcmSentences.has(seq)) {
      let held = heldPcmSentences.get(seq);
      if (held === undefined) {
        held = { seq, chunks: [], ended: false };
        heldPcmSentences.set(seq, held);
      }
      held.ended = true;
      if (!hasPendingMp3Before(seq)) flushHeldPcm();
      return;
    }
    postPlaybackDrain();
  }

  function handleDone(): void {
    replyDone = true;
    if (waiting !== null) {
      waiting = null;
      callbacks.onWaiting?.(null);
    }
    speechFrames = 0;
    silenceFrames = 0;
    prebuffer = [];
    if (localPlaybackActive()) {
      deferredListening = true;
      if (playbackDrainTimer === null) armPlaybackDrainTimer();
      if (!closed) setPhase(waiting !== null ? "waiting" : "speaking");
      return;
    }
    serverState = "listening";
    deferredListening = false;
    // The reply is fully played; the next turn may number its sentences from
    // the start again.
    speakingSeq = null;
    playbackCarry = null;
    playbackCarrySeq = null;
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
      utteranceActive = false;
      utteranceHadSpeech = false;
      speechFrames = 0;
      silenceFrames = 0;
      prebuffer = [];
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

  function handleBinary(bytes: Uint8Array): void {
    if (closed || bargePending || bytes.length < 4) return;
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    const seq = view.getUint32(0, false);
    // Speech frames belong to the sentence named by the last `speaking` frame.
    // Old sequence numbers (a barge-in's leftovers) are dropped.
    if (speakingSeq === null || seq < speakingSeq) return;
    if (seq > speakingSeq) speakingSeq = seq;
    const payload = bytes.subarray(4);
    if (payload.length === 0 || playbackNode === null || playbackContext === null) return;
    if (playbackFormat === "mp3") {
      let entry = mp3Sentences.get(seq);
      if (entry === undefined) {
        entry = { seq, chunks: [], ended: false };
        mp3Sentences.set(seq, entry);
      }
      entry.chunks.push(payload.slice());
      return;
    }
    if (hasPendingMp3Before(seq) || heldPcmSentences.has(seq)) {
      let held = heldPcmSentences.get(seq);
      if (held === undefined) {
        held = { seq, chunks: [], ended: false };
        heldPcmSentences.set(seq, held);
      }
      held.chunks.push(payload.slice());
      if (!hasPendingMp3Before(seq)) flushHeldPcm();
      return;
    }
    feedPcmChunk(seq, payload);
  }

  function handlePlayerProgress(message: {
    seq?: unknown;
    rendered_samples?: unknown;
    sample_rate?: unknown;
  }): void {
    if (closed || bargePending || engine !== "native" || !localPlaybackActive()) return;
    const seq = numberValue(message.seq);
    const rendered = numberValue(message.rendered_samples);
    const rate = numberValue(message.sample_rate);
    if (seq === null || rendered === null || rate === null || rate <= 0 || rendered < 0) return;
    const playedMs = Math.floor((rendered * 1000) / rate);
    const played = Math.max(playbackProgress.get(seq) ?? 0, playedMs);
    playbackProgress.set(seq, played);
    lastPlaybackProgress = { seq, played_ms: played };
    queuePlaybackReport(seq, played);
  }

  function handlePlayerMessage(data: unknown): void {
    if (closed) return;
    const message = data as
      | {
          type?: unknown;
          id?: unknown;
          seq?: unknown;
          rendered_samples?: unknown;
          sample_rate?: unknown;
        }
      | null
      | undefined;
    if (!message || typeof message !== "object") return;
    if (message.type === "progress") {
      handlePlayerProgress(message);
      return;
    }
    if (message.type !== "ended") return;
    if (!localPlaybackActive()) return;
    // Buffered or decoding sentences still owe audio; wait for the drain that
    // follows them instead of settling early on a previous sentence's ended.
    if (hasPendingPlaybackItems()) return;
    const id = message.id;
    if (playbackDrainToken !== null) {
      if (id !== undefined && id !== null && id !== playbackDrainToken) return;
      // Audio queued after the drain was requested is not covered by that
      // report; wait for its own drain.
      if (playbackAudioGeneration !== playbackDrainGeneration) return;
    } else if (id !== undefined && id !== null) {
      return;
    }
    settleLocalPlayback();
  }

  // Switching engines changes who owns turn detection and playback seq
  // numbering. Drop local VAD state, queued native audio, and the playback
  // clock so a cascade turn starts clean and never reuses a native seq mark.
  function resetForEngineSwitch(): void {
    clearScreenControlled();
    serverVad = false;
    if (ready !== null) ready = { ...ready, serverVad: false };
    resetNoiseGate();
    speechFrames = 0;
    silenceFrames = 0;
    prebuffer = [];
    utteranceActive = false;
    utteranceHadSpeech = false;
    clearAwaitingFinal();
    clearBargePending();
    clearPlayback();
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
    if (bytes !== null && !closed) handleBinary(bytes);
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

  function createPlaybackNode(): boolean {
    if (playbackContext === null || workletNodeCtor === undefined) return false;
    try {
      const node = new workletNodeCtor(playbackContext, "neha-pcm-player", {
        numberOfInputs: 0,
        numberOfOutputs: 1,
      });
      playbackNode = node;
      node.port.onmessage = (event) => handlePlayerMessage(event?.data);
      node.onprocessorerror = () => undefined;
      node.connect(playbackContext.destination);
      return true;
    } catch {
      playbackNode = null;
      return false;
    }
  }

  // The Space filters its own speech out of the transcript, so it needs the
  // truth about this browser's echo reference: without one, a hands-free room
  // can hear the Bot and any text can be the room's copy of it.
  function clientAudioFormats(): Array<string> | undefined {
    if (playbackContext === null) return undefined;
    if (typeof playbackContext.decodeAudioData !== "function") return undefined;
    return ["pcm", "mp3"];
  }

  function reportAec(active: boolean): void {
    aecActive = active;
    const audioFormats = clientAudioFormats();
    sendFrame({
      type: "client_info",
      aec_active: active,
      ...(audioFormats === undefined ? {} : { audio_formats: audioFormats }),
    });
    callbacks.onAec?.(active);
  }

  async function startLoopback(gen: number): Promise<void> {
    if (playbackContext === null) return;
    const instance = new LoopbackAec(playbackContext, {
      ...(options.RTCPeerConnection === undefined
        ? {}
        : { RTCPeerConnection: options.RTCPeerConnection }),
      ...(options.createAudio === undefined ? {} : { createAudio: options.createAudio }),
    });
    loopback = instance;
    let active = false;
    try {
      active = await instance.start();
    } catch {
      active = false;
    }
    if (gen !== setupGeneration || closed) {
      instance.close();
      return;
    }
    if (!active) {
      if (loopback === instance) loopback = null;
      instance.close();
      reportAec(false);
      return;
    }
    if (playbackNode !== null) {
      try {
        playbackNode.disconnect();
        playbackNode.connect(instance.destination);
      } catch {
        // The direct connection is gone; keep the session silent-safe rather
        // than throwing during setup.
      }
    }
    reportAec(true);
  }

  function captureAudioConstraints(deviceId: string | null): MediaTrackConstraints {
    const base: MediaTrackConstraints = {
      echoCancellation: true,
      noiseSuppression: true,
      autoGainControl: true,
      channelCount: 1,
    };
    return deviceId === null ? base : { ...base, deviceId: { exact: deviceId } };
  }

  function isMissingInputDeviceError(error: unknown): boolean {
    if (typeof error !== "object" || error === null || !("name" in error)) return false;
    const name = String((error as { name?: unknown }).name ?? "");
    return (
      name === "OverconstrainedError" || name === "NotFoundError" || name === "DevicesNotFoundError"
    );
  }

  function failMicrophoneOpen(error: unknown, gen: number): void {
    if (gen !== setupGeneration || closed) return;
    const name = errorName(error);
    const kind =
      name === "NotAllowedError" || name === "SecurityError" || name === "PermissionDeniedError"
        ? "permission"
        : "recording";
    failFatal({ kind, recoverable: false });
  }

  function microphoneDevices() {
    return (
      options.mediaDevices ??
      (typeof navigator !== "undefined" ? navigator.mediaDevices : undefined)
    );
  }

  async function requestMicrophoneStream(
    devices: NonNullable<ReturnType<typeof microphoneDevices>>,
    deviceId: string | null,
  ): Promise<MediaStream> {
    return devices.getUserMedia({ audio: captureAudioConstraints(deviceId) });
  }

  function detachCapture(node: AudioWorkletNode, source: MediaStreamAudioSourceNode | null): void {
    node.port.onmessage = null;
    node.onprocessorerror = null;
    try {
      node.port.postMessage({ type: "reset" });
    } catch {
      // A closed port needs no reset.
    }
    try {
      node.disconnect();
    } catch {
      // Disconnecting a released node is harmless.
    }
    if (source !== null) {
      try {
        source.disconnect();
      } catch {
        // Disconnecting a released source is harmless.
      }
    }
  }

  function unwatchCaptureTracks(): void {
    const cleanups = captureTrackCleanup;
    captureTrackCleanup = [];
    for (const cleanup of cleanups) cleanup();
  }

  function watchCaptureTracks(
    mediaStream: MediaStream,
    gen: number,
    allowEndedFallback = true,
  ): void {
    unwatchCaptureTracks();
    let tracks: MediaStreamTrack[];
    try {
      tracks = typeof mediaStream.getAudioTracks === "function" ? mediaStream.getAudioTracks() : [];
    } catch {
      return;
    }
    for (const track of tracks) {
      if (!track || typeof track.addEventListener !== "function") continue;
      const onEnded = () => {
        if (stream !== mediaStream || gen !== setupGeneration || closed || !captureReady) return;
        unwatchCaptureTracks();
        if (!allowEndedFallback) {
          callbacks.onError?.({ kind: "recording", recoverable: true });
          return;
        }
        void switchInputDevice(null, false);
      };
      track.addEventListener("ended", onEnded, { once: true });
      captureTrackCleanup.push(() => {
        try {
          if (typeof track.removeEventListener === "function") {
            track.removeEventListener("ended", onEnded);
          }
        } catch {
          // A released track needs no listener cleanup.
        }
      });
    }
  }

  function teardownCapture(): void {
    unwatchCaptureTracks();
    const node = captureNode;
    captureNode = null;
    const source = captureSource;
    captureSource = null;
    if (node !== null) {
      detachCapture(node, source);
    } else if (source !== null) {
      try {
        source.disconnect();
      } catch {
        // Disconnecting a released source is harmless.
      }
    }
    stopStream(stream);
    stream = null;
  }

  function attachCapture(
    mediaStream: MediaStream,
  ): { node: AudioWorkletNode; source: MediaStreamAudioSourceNode } | null {
    if (captureContext === null || workletNodeCtor === undefined) return null;
    let node: AudioWorkletNode | null = null;
    let source: MediaStreamAudioSourceNode | null = null;
    try {
      node = new workletNodeCtor(captureContext, "neha-pcm-capture", {
        numberOfInputs: 1,
        numberOfOutputs: 1,
        channelCount: 1,
      });
      node.port.onmessage = (event) => handleCaptureMessage(event?.data);
      node.onprocessorerror = () => undefined;
      source = captureContext.createMediaStreamSource(mediaStream);
      source.connect(node);
      node.connect(captureContext.destination);
      return { node, source };
    } catch {
      if (node !== null) detachCapture(node, source);
      else if (source !== null) {
        try {
          source.disconnect();
        } catch {
          // Disconnecting a released source is harmless.
        }
      }
      return null;
    }
  }

  async function switchInputDevice(
    deviceId: string | null,
    allowEndedFallback: boolean,
  ): Promise<VoiceInputDeviceResult> {
    const preferred = deviceId === null || deviceId.trim() === "" ? null : deviceId.trim();
    if (closed) return { ok: false, deviceId: voiceMicDeviceId() };
    if (!captureReady || captureContext === null || workletNodeCtor === undefined) {
      // No live capture to swap: remember the choice for the next recording
      // or conversation.
      setVoiceMicDeviceId(preferred);
      return { ok: true, deviceId: preferred };
    }
    const devices = microphoneDevices();
    if (!devices || typeof devices.getUserMedia !== "function") {
      return { ok: false, deviceId: voiceMicDeviceId() };
    }
    const gen = setupGeneration;
    const switchId = ++captureSwitchId;
    const current = () => gen === setupGeneration && !closed && switchId === captureSwitchId;
    let mediaStream: MediaStream;
    let used: string | null = preferred;
    try {
      mediaStream = await requestMicrophoneStream(devices, preferred);
    } catch (error) {
      if (!current()) return { ok: false, deviceId: voiceMicDeviceId() };
      if (preferred === null || !isMissingInputDeviceError(error)) {
        callbacks.onError?.({ kind: "recording", recoverable: true });
        return { ok: false, deviceId: voiceMicDeviceId() };
      }
      // The chosen microphone disappeared: fall back to the default input,
      // but only while this attempt is still the current one.
      try {
        mediaStream = await requestMicrophoneStream(devices, null);
      } catch {
        if (!current()) return { ok: false, deviceId: voiceMicDeviceId() };
        callbacks.onError?.({ kind: "recording", recoverable: true });
        return { ok: false, deviceId: voiceMicDeviceId() };
      }
      used = null;
    }
    if (!current()) {
      stopStream(mediaStream);
      return { ok: false, deviceId: voiceMicDeviceId() };
    }
    const capture = attachCapture(mediaStream);
    if (capture === null) {
      stopStream(mediaStream);
      callbacks.onError?.({ kind: "recording", recoverable: true });
      return { ok: false, deviceId: voiceMicDeviceId() };
    }
    const oldNode = captureNode;
    const oldSource = captureSource;
    const oldStream = stream;
    captureNode = capture.node;
    captureSource = capture.source;
    stream = mediaStream;
    watchCaptureTracks(mediaStream, gen, allowEndedFallback);
    if (oldNode !== null) {
      detachCapture(oldNode, oldSource);
    } else if (oldSource !== null) {
      try {
        oldSource.disconnect();
      } catch {
        // Disconnecting a released source is harmless.
      }
    }
    stopStream(oldStream);
    // Frames, room noise, and VAD counters from the old device would belong
    // to the wrong microphone; the new capture starts them cleanly.
    prebuffer = [];
    speechFrames = 0;
    silenceFrames = 0;
    resetNoiseGate();
    // Commit the preference only after the new capture is live. A stale
    // fallback clears only the failed saved id, never a newer saved choice.
    if (used === null && preferred !== null) {
      if (voiceMicDeviceId() === preferred) setVoiceMicDeviceId(null);
    } else {
      setVoiceMicDeviceId(used);
    }
    return { ok: true, deviceId: used };
  }

  function setInputDevice(deviceId: string | null): Promise<VoiceInputDeviceResult> {
    return switchInputDevice(deviceId, true);
  }

  async function startMicrophone(gen: number): Promise<void> {
    const devices = microphoneDevices();
    if (!devices || typeof devices.getUserMedia !== "function") {
      if (gen === setupGeneration && !closed)
        failFatal({ kind: "unsupported", recoverable: false });
      return;
    }
    const preferred = voiceMicDeviceId();
    let mediaStream: MediaStream;
    let usedDefaultFallback = false;
    try {
      mediaStream = await requestMicrophoneStream(devices, preferred);
    } catch (error) {
      if (gen !== setupGeneration || closed) return;
      if (preferred === null || !isMissingInputDeviceError(error)) {
        failMicrophoneOpen(error, gen);
        return;
      }
      // The saved microphone disappeared: retry with the default input, but
      // keep the saved choice until the fallback capture is actually ready.
      try {
        mediaStream = await requestMicrophoneStream(devices, null);
      } catch (fallbackError) {
        failMicrophoneOpen(fallbackError, gen);
        return;
      }
      usedDefaultFallback = true;
    }
    if (gen !== setupGeneration || closed) {
      stopStream(mediaStream);
      return;
    }
    if (usedDefaultFallback && preferred !== null && voiceMicDeviceId() === preferred) {
      setVoiceMicDeviceId(null);
    }
    const capture = attachCapture(mediaStream);
    if (capture === null) {
      stopStream(mediaStream);
      if (gen === setupGeneration && !closed) {
        failFatal({ kind: "unsupported", recoverable: false });
      }
      return;
    }
    stream = mediaStream;
    captureNode = capture.node;
    captureSource = capture.source;
    captureReady = true;
    watchCaptureTracks(mediaStream, gen);
    if (gen !== setupGeneration || closed) return;
    setPhase(displayPhaseForState(serverState ?? "listening"));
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
      if (gen === setupGeneration && !closed)
        failFatal({ kind: "unsupported", recoverable: false });
      return;
    }
    if (gen !== setupGeneration || closed) return;
    if (!createPlaybackNode()) {
      failFatal({ kind: "unsupported", recoverable: false });
      return;
    }
    const loopbackTask = startLoopback(gen);
    await startMicrophone(gen);
    await loopbackTask;
  }

  function pressStart(): void {
    if (closed || muted || mode !== "push_to_talk") return;
    if (!canStartUtterance(true) || utteranceActive) return;
    beginUtterance("push_to_talk", false);
  }

  function pressEnd(): void {
    if (closed || mode !== "push_to_talk" || !utteranceActive) return;
    const hadSpeech = utteranceHadSpeech;
    endUtterance();
    if (!hadSpeech) callbacks.onError?.({ kind: "no-speech", recoverable: true });
  }

  function stop(): void {
    if (closed) return;
    endUtterance();
  }

  function releaseScreenControl(): void {
    // Only a Space that told this client it holds the Screen gets the release
    // frame; an older Space never sends screen_control, so it never sees it.
    if (closed || !screenControlled || transport === null || !wsOpen) return;
    sendFrame({ type: "release_screen_control" });
  }

  function bargeIn(): void {
    if (closed) return;
    utteranceActive = false;
    utteranceHadSpeech = false;
    speechFrames = 0;
    silenceFrames = 0;
    prebuffer = [];
    clearAwaitingFinal();
    callbacks.onTranscriptClear?.();
    sendBargeIn();
    clearPlayback();
  }

  function setMode(next: VoiceSessionMode): void {
    if (next !== "hands_free" && next !== "push_to_talk") return;
    if (mode === next) return;
    mode = next;
    if (utteranceActive) endUtterance();
    speechFrames = 0;
    silenceFrames = 0;
    prebuffer = [];
    resetNoiseGate();
    callbacks.onMode?.(mode);
    if (ready !== null) sendFrame({ type: "mode", mode });
  }

  function setMuted(next: boolean): void {
    if (muted === next) return;
    muted = next;
    if (muted && utteranceActive) endUtterance();
    speechFrames = 0;
    silenceFrames = 0;
    if (muted) {
      prebuffer = [];
      gateHangover = 0;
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
    captureContext = createAudioContext(Context, VOICE_SESSION_CAPTURE_RATE);
    playbackContext = createAudioContext(Context, VOICE_SESSION_PLAYBACK_RATE);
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
    aecActive: () => aecActive,
    ready: () => ready,
  };
}

// One voice conversation runs at a time across the whole page, like the
// single read-aloud player. The Chat opens one, and surfaces that must yield
// (read-aloud) call the module-level stop; hiding the window keeps the call.
let currentSession: VoiceSession | null = null;

export interface VoiceCallSummary {
  active: boolean;
  phase: VoiceSessionPhase;
  muted: boolean;
  chatId: string | null;
}

const idleVoiceCall: VoiceCallSummary = {
  active: false,
  phase: "idle",
  muted: false,
  chatId: null,
};
const [voiceCall, setVoiceCall] = createSignal<VoiceCallSummary>(idleVoiceCall);

/**
 * A small reactive summary of the live voice conversation for surfaces
 * outside the Chat (the desktop companion snapshot). It updates on open,
 * close, phase, and mute changes without polling, and stays idle when no
 * conversation exists.
 */
export function voiceCallSummary(): VoiceCallSummary {
  return voiceCall();
}

function publishVoiceCall(session: VoiceSession | null): void {
  if (session === null) {
    setVoiceCall(idleVoiceCall);
    return;
  }
  setVoiceCall({
    active: true,
    phase: session.phase(),
    muted: session.muted(),
    chatId: session.chatId,
  });
}

/// Keeps one terminal failure visible to surfaces outside the Chat, so the
/// Companion Bar can tell the user why a hidden-window call did not start.
/// A normal hang-up returns to the idle summary.
function publishClosedVoiceCall(close: VoiceSessionClose): void {
  if (close.reason === "failed" || close.failure !== undefined) {
    setVoiceCall({
      active: false,
      phase: "failed",
      muted: false,
      chatId: null,
    });
  } else {
    setVoiceCall(idleVoiceCall);
  }
}

export function currentVoiceSession(): VoiceSession | null {
  return currentSession;
}

export function openVoiceSession(options: VoiceSessionOptions): VoiceSession {
  // A live conversation owns the speakers and the microphone: claiming the
  // voice-session channel stops read-aloud and any inline audio file. The
  // previous session, if any, is hung up below like before.
  const releaseChannel = claimAudioChannel("voice-session", stopVoiceSession);
  stopVoiceSession();
  const callbacks = options.callbacks;
  let session: VoiceSession;
  const publish = () => {
    if (currentSession === session) publishVoiceCall(session);
  };
  session = createVoiceSession({
    ...options,
    callbacks: {
      ...callbacks,
      onPhase: (phase) => {
        // Publish before user callbacks so a throwing consumer cannot leave
        // the reactive call summary stale.
        publish();
        callbacks?.onPhase?.(phase);
      },
      onMute: (muted) => {
        publish();
        callbacks?.onMute?.(muted);
      },
      onClose: (close) => {
        if (currentSession === session) currentSession = null;
        // The release is token-scoped, so a session closed after a newer one
        // claimed the channel leaves the newer claim alone.
        releaseChannel();
        if (currentSession === null) {
          publishClosedVoiceCall(close);
        } else {
          publishVoiceCall(currentSession);
        }
        callbacks?.onClose?.(close);
      },
    },
  });
  currentSession = session;
  publishVoiceCall(session);
  return session;
}

export function clearVoiceCallFailure(): void {
  if (currentSession === null && untrack(voiceCall).phase === "failed") {
    setVoiceCall(idleVoiceCall);
  }
}

export function stopVoiceSession(): void {
  const session = currentSession;
  if (session === null) {
    clearVoiceCallFailure();
    return;
  }
  currentSession = null;
  publishVoiceCall(null);
  session.hangUp();
}
