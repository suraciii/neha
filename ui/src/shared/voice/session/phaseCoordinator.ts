// The session phase and turn state machine for one voice conversation:
// phase/state/waiting/engine/mode/mute/screen-control state, utterance
// finalization and barge-in timers, and the server frame handlers that move
// those states. It coordinates the utterance gate and playback pipeline; the
// socket lifecycle and wire protocol stay in their own modules.

import type { VoiceClientFrame, VoiceServerFrame } from "@/generated/voice";
import type { VoiceSessionMode } from "@/shared/dictation";
import type {
  VoiceSessionCallbacks,
  VoiceSessionEngine,
  VoiceSessionFailure,
  VoiceSessionLevel,
  VoiceSessionPhase,
  VoiceSessionReady,
  VoiceSessionState,
  VoiceSessionWait,
} from "../voiceSession";
import { numberValue, type PlaybackPipeline } from "./playbackPipeline";
import { asEngine, asMode, asState, asWaitKind, failureFromServerCode } from "./protocol";
import type { UtteranceGate } from "./utteranceGate";

// The server answers a closed utterance with a final transcript, an empty
// acknowledgment, or an utterance-scoped STT error. Its HTTP transcription
// attempt is bounded at 120 s; this slightly longer safety window only
// releases the next-utterance gate if every answer frame is lost.
export const VOICE_SESSION_FINAL_TIMEOUT_MS = 130_000;
// A `barge_in` is answered with a listening/waiting state frame; this safety
// window stops stale frames from being ignored forever if that ack is lost.
export const VOICE_SESSION_BARGE_ACK_TIMEOUT_MS = 3_000;

export interface PhaseCoordinatorDeps {
  preferredMode?: VoiceSessionMode;
  finalTimeoutMs?: number;
  bargeAckTimeoutMs?: number;
  callbacks: VoiceSessionCallbacks;
  closed(): boolean;
  wsOpen(): boolean;
  transportOpen(): boolean;
  failFatal(failure: VoiceSessionFailure, notify?: boolean): void;
  startPing(): void;
  clearHandshake(): void;
  setupAudio(gen: number): Promise<void>;
  generation(): number;
  sendFrame(frame: VoiceClientFrame): void;
  captureReady(): boolean;
  gate: UtteranceGate;
  playback: PlaybackPipeline;
}

export interface PhaseCoordinator {
  phase(): VoiceSessionPhase;
  state(): VoiceSessionState | null;
  mode(): VoiceSessionMode;
  engine(): VoiceSessionEngine;
  muted(): boolean;
  screenControlled(): boolean;
  waiting(): VoiceSessionWait | null;
  failure(): VoiceSessionFailure | null;
  level(): VoiceSessionLevel;
  ready(): VoiceSessionReady | null;
  nativeEngine(): boolean;
  serverVad(): boolean;
  bargePending(): boolean;
  awaitingFinal(): boolean;
  setPhase(next: VoiceSessionPhase): void;
  setFailure(next: VoiceSessionFailure): void;
  setServerState(next: VoiceSessionState): void;
  resetReplyDone(): void;
  clearScreenControlled(): void;
  clearAwaitingFinal(): void;
  armAwaitingFinal(): void;
  clearBargePending(): void;
  sendBargeIn(): void;
  canStartUtterance(allowLocalPlayback?: boolean): boolean;
  displayPhaseForState(state: VoiceSessionState): VoiceSessionPhase;
  settlePhaseFromServer(): void;
  reportLevel(level: VoiceSessionLevel): void;
  onDeferredListening(): void;
  handleReady(frame: Extract<VoiceServerFrame, { type: "ready" }>): void;
  handleEngineChanged(frame: Extract<VoiceServerFrame, { type: "engine_changed" }>): void;
  handleScreenControl(frame: Extract<VoiceServerFrame, { type: "screen_control" }>): void;
  applyServerVad(next: boolean): void;
  handleAudioFormat(frame: Extract<VoiceServerFrame, { type: "audio_format" }>): void;
  handleStateFrame(frame: Extract<VoiceServerFrame, { type: "state" }>): void;
  handleWaitingFrame(frame: Extract<VoiceServerFrame, { type: "waiting" }>): void;
  handleSpeaking(frame: Extract<VoiceServerFrame, { type: "speaking" }>): void;
  handleAudioEnd(frame: Extract<VoiceServerFrame, { type: "audio_end" }>): void;
  handleDone(): void;
  handleErrorFrame(frame: Extract<VoiceServerFrame, { type: "error" }>): void;
  handleTranscript(kind: "partial" | "final", raw: unknown): void;
  handleFinalTranscript(raw: unknown): void;
  handleTranscriptEmpty(): void;
  setMode(next: VoiceSessionMode): void;
  setMuted(next: boolean): void;
  pressStart(): void;
  pressEnd(): void;
  stop(): void;
  bargeIn(): void;
  stopWork(): void;
  releaseScreenControl(): void;
}

export function createPhaseCoordinator(deps: PhaseCoordinatorDeps): PhaseCoordinator {
  const finalTimeoutMs = deps.finalTimeoutMs ?? VOICE_SESSION_FINAL_TIMEOUT_MS;
  const bargeAckTimeoutMs = deps.bargeAckTimeoutMs ?? VOICE_SESSION_BARGE_ACK_TIMEOUT_MS;
  const callbacks = deps.callbacks;
  const { gate, playback } = deps;

  let phase: VoiceSessionPhase = "idle";
  let serverState: VoiceSessionState | null = null;
  let mode: VoiceSessionMode =
    deps.preferredMode === "push_to_talk" ? "push_to_talk" : "hands_free";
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

  // A closed spoken utterance waits for its final transcript before another
  // start can replace the in-flight transcription.
  let awaitingFinal = false;
  let finalTimer: ReturnType<typeof setTimeout> | null = null;

  // Frames in flight after barge_in are from the cancelled reply until the
  // server acknowledges the interruption with a listening/waiting state.
  let bargePending = false;
  let bargeTimer: ReturnType<typeof setTimeout> | null = null;

  function setPhase(next: VoiceSessionPhase): void {
    if (phase === next) return;
    phase = next;
    callbacks.onPhase?.(phase);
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
    if (deps.closed() || typeof frame.controlled !== "boolean") return;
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
    if (deps.closed() || !deps.transportOpen() || !deps.wsOpen()) return;
    if (nativeEngine()) {
      // Native truncation names the sentence and how much of it actually
      // played; the Space clamps this to the audio it sent.
      const { seq, played_ms } = playback.bargePosition();
      deps.sendFrame({ type: "barge_in_at", seq, played_ms });
    } else {
      deps.sendFrame({ type: "barge_in" });
    }
    armBargePending();
  }

  function settlePhaseFromServer(): void {
    if (deps.closed()) return;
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

  function canStartUtterance(allowLocalPlayback = false): boolean {
    if (deps.closed() || !deps.wsOpen() || ready === null || !deps.captureReady()) return false;
    if (!deps.transportOpen()) return false;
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
    if (!deps.closed()) setPhase("waiting");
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
    if (deps.closed()) return;
    // Server-VAD barge-in: the Space stops its own reply and returns to
    // listening without a client barge_in or a preceding `done`. Drop the
    // buffered reply audio at once instead of playing the old answer over the
    // new speech. Intermediate states such as thinking or working (a tool may
    // start while the last sentence drains) and a wait (the Space announces a
    // card without stopping playback, then speaks its brief) keep the tail,
    // and a normal turn ends with `done` first, so its tail still renders.
    const serverInterrupted = (serverVad || nativeEngine()) && !replyDone && state === "listening";
    if (serverInterrupted && (playback.localPlaybackActive() || playback.speakingSeq() !== null)) {
      // Report the last rendered position before the interruption drops the
      // playback clock, so the Space truncates at the real cut point.
      playback.flushPlaybackReport();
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
      if (!deps.closed()) setPhase(waiting !== null ? "waiting" : "speaking");
      return;
    }
    playback.applyDeferredListening();
    if (!deps.closed()) setPhase(waiting !== null ? "waiting" : "listening");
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
      deps.failFatal(next);
      return;
    }
    callbacks.onError?.(next);
  }

  function handleAudioFormat(frame: Extract<VoiceServerFrame, { type: "audio_format" }>): void {
    // A format announcement is session-wide, not bound to the cancelled audio:
    // barge-in still drops the old reply's binary frames, but the next reply
    // must be read in the format the Space just announced.
    if (deps.closed()) return;
    const format = frame.format;
    if (format !== "pcm" && format !== "mp3") return;
    playback.setAudioFormat(format);
  }

  // Switching engines changes who owns turn detection and playback seq
  // numbering. Drop local VAD state, queued native audio, and the playback
  // clock so a cascade turn starts clean and never reuses a native seq mark.
  function resetForEngineSwitch(): void {
    // Screen control outlives an engine switch: the Space retains the paused
    // Screen session and sends the authoritative ScreenControl frame.
    serverVad = false;
    if (ready !== null) ready = { ...ready, serverVad: false };
    gate.reset();
    clearAwaitingFinal();
    clearBargePending();
    playback.clearPlayback();
  }

  function handleEngineChanged(frame: Extract<VoiceServerFrame, { type: "engine_changed" }>): void {
    if (deps.closed()) return;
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

  function handleReady(frame: Extract<VoiceServerFrame, { type: "ready" }>): void {
    if (deps.closed() || ready !== null) return;
    deps.clearHandshake();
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
    if (deps.preferredMode === undefined && readyMode !== null) {
      mode = readyMode;
      callbacks.onMode?.(mode);
    }
    if (mode !== info.mode) deps.sendFrame({ type: "mode", mode });
    deps.startPing();
    callbacks.onReady?.(info);
    void deps.setupAudio(deps.generation());
  }

  function handleFinalTranscript(raw: unknown): void {
    clearAwaitingFinal();
    handleTranscript("final", raw);
  }

  function handleTranscriptEmpty(): void {
    // The utterance ended without words; there is no transcript to show,
    // but the next utterance may start.
    clearAwaitingFinal();
    callbacks.onTranscriptClear?.();
  }

  function setMode(next: VoiceSessionMode): void {
    if (next !== "hands_free" && next !== "push_to_talk") return;
    if (mode === next) return;
    mode = next;
    if (gate.active()) gate.endUtterance();
    gate.resetVad();
    callbacks.onMode?.(mode);
    if (ready !== null) deps.sendFrame({ type: "mode", mode });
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

  function pressStart(): void {
    if (deps.closed() || muted || mode !== "push_to_talk") return;
    if (!canStartUtterance(true) || gate.active()) return;
    gate.beginUtterance("push_to_talk", false);
  }

  function pressEnd(): void {
    if (deps.closed() || mode !== "push_to_talk" || !gate.active()) return;
    const hadSpeech = gate.hadSpeech();
    gate.endUtterance();
    if (!hadSpeech) callbacks.onError?.({ kind: "no-speech", recoverable: true });
  }

  function stop(): void {
    if (deps.closed()) return;
    gate.endUtterance();
  }

  function releaseScreenControl(): void {
    // Only a Space that told this client it holds the Screen gets the release
    // frame; an older Space never sends screen_control, so it never sees it.
    if (deps.closed() || !screenControlled || !deps.transportOpen() || !deps.wsOpen()) return;
    deps.sendFrame({ type: "release_screen_control" });
  }

  function bargeIn(): void {
    if (deps.closed()) return;
    gate.clearUtterance();
    clearAwaitingFinal();
    callbacks.onTranscriptClear?.();
    sendBargeIn();
    playback.clearPlayback();
  }

  function stopWork(): void {
    if (deps.closed() || !deps.transportOpen() || !deps.wsOpen()) return;
    deps.sendFrame({ type: "stop_work" });
  }

  return {
    phase: () => phase,
    state: () => serverState,
    mode: () => mode,
    engine: () => engine,
    muted: () => muted,
    screenControlled: () => screenControlled,
    waiting: () => waiting,
    failure: () => failure,
    level: () => level,
    ready: () => ready,
    nativeEngine,
    serverVad: () => serverVad,
    bargePending: () => bargePending,
    awaitingFinal: () => awaitingFinal,
    setPhase,
    setFailure(next) {
      failure = next;
    },
    setServerState(next) {
      serverState = next;
    },
    resetReplyDone() {
      replyDone = false;
    },
    clearScreenControlled,
    clearAwaitingFinal,
    armAwaitingFinal,
    clearBargePending,
    sendBargeIn,
    canStartUtterance,
    displayPhaseForState,
    settlePhaseFromServer,
    reportLevel(next) {
      level = next;
      callbacks.onLevel?.(next);
    },
    onDeferredListening() {
      serverState = "listening";
      gate.clearBuffers();
    },
    handleReady,
    handleEngineChanged,
    handleScreenControl,
    applyServerVad,
    handleAudioFormat,
    handleStateFrame,
    handleWaitingFrame,
    handleSpeaking,
    handleAudioEnd,
    handleDone,
    handleErrorFrame,
    handleTranscript,
    handleFinalTranscript,
    handleTranscriptEmpty,
    setMode,
    setMuted,
    pressStart,
    pressEnd,
    stop,
    bargeIn,
    stopWork,
    releaseScreenControl,
  };
}
