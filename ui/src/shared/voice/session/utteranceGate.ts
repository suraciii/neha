// The hands-free utterance gate for one voice conversation: a pure synchronous
// adaptive noise gate, local VAD counters, and the prebuffer kept ahead of a
// trigger. It owns no timers, no Web Audio, and no socket: the session facade
// supplies the side effects (frames, playback, level reports) through its deps.

import type { VoiceClientFrame } from "@/generated/voice";
import type { VoiceSessionMode } from "@/shared/dictation";
import type { VoiceSessionLevel, VoiceSessionReady, VoiceSessionState } from "../voiceSession";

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

function clamp01(value: number): number {
  return Math.max(0, Math.min(1, value));
}

export interface UtteranceGateDeps {
  vad: VoiceVadOptions;
  closed(): boolean;
  muted(): boolean;
  captureReady(): boolean;
  mode(): VoiceSessionMode;
  serverState(): VoiceSessionState | null;
  aecActive(): boolean;
  nativeEngine(): boolean;
  serverVad(): boolean;
  deferredListening(): boolean;
  localPlaybackActive(): boolean;
  canStartUtterance(allowLocalPlayback?: boolean): boolean;
  awaitingFinal(): boolean;
  wsOpen(): boolean;
  ready(): VoiceSessionReady | null;
  transportOpen(): boolean;
  sendPcm(buffer: ArrayBuffer): void;
  sendFrame(frame: VoiceClientFrame): void;
  sendBargeIn(): void;
  clearPlayback(): void;
  armAwaitingFinal(): void;
  onTranscriptClear(): void;
  reportLevel(level: VoiceSessionLevel): void;
}

export interface UtteranceGate {
  active(): boolean;
  hadSpeech(): boolean;
  handleCaptureMessage(data: unknown): void;
  beginUtterance(source: VoiceSessionMode, flushPrebuffer: boolean): void;
  endUtterance(): void;
  // Clears utterance state, VAD counters, prebuffer, and the noise gate.
  reset(): void;
  // Applies a server-VAD capability change: leaves the local gate clean and
  // abandons an in-flight hands-free utterance.
  resetForServerVad(): void;
  // Clears the VAD counters, prebuffer, and noise floor (mode switch, new input).
  resetVad(): void;
  // Abandons the utterance and its buffered frames without touching the floor.
  clearUtterance(): void;
  // Clears the VAD counters and prebuffer (a finished reply or listening state).
  clearBuffers(): void;
  clearCounters(): void;
  clearPrebuffer(): void;
  resetHangover(): void;
}

export function createUtteranceGate(deps: UtteranceGateDeps): UtteranceGate {
  // Utterance state. In hands-free mode the energy gate opens and closes the
  // utterance; in hold-to-talk the pointer does.
  let utteranceActive = false;
  let utteranceHadSpeech = false;
  let speechFrames = 0;
  let silenceFrames = 0;
  let prebuffer: ArrayBuffer[] = [];
  let noiseFloor = NOISE_GATE_INITIAL_FLOOR;
  let gateHangover = 0;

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
  function serverVadStreaming(): boolean {
    return (
      deps.mode() === "hands_free" &&
      (deps.serverVad() || deps.nativeEngine()) &&
      deps.ready() !== null &&
      deps.wsOpen() &&
      deps.transportOpen()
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
    if (deps.nativeEngine() || deps.aecActive()) return false;
    return (
      deps.serverState() === "speaking" || deps.localPlaybackActive() || deps.deferredListening()
    );
  }

  function endUtterance(): void {
    if (!utteranceActive) return;
    const hadSpeech = utteranceHadSpeech;
    utteranceActive = false;
    utteranceHadSpeech = false;
    speechFrames = 0;
    silenceFrames = 0;
    prebuffer = [];
    if (deps.nativeEngine()) return;
    if (hadSpeech) {
      deps.sendFrame({ type: "stop" });
      deps.armAwaitingFinal();
    } else {
      // Nothing was spoken: abandon the reserved utterance on the Space rather
      // than asking it to transcribe silence, and do not hold the next start.
      deps.sendFrame({ type: "cancel" });
      deps.onTranscriptClear();
    }
  }

  function beginUtterance(source: VoiceSessionMode, flushPrebuffer: boolean): void {
    if (deps.closed() || utteranceActive || deps.awaitingFinal()) return;
    // Native talks continuously under the provider's VAD; it has no client
    // start/stop utterance frames. Push-to-talk still gates the microphone
    // locally: holding the control opens the gate, and releasing it closes it.
    if (deps.nativeEngine()) {
      if (deps.mode() !== "push_to_talk" || source !== "push_to_talk") return;
      utteranceActive = true;
      utteranceHadSpeech = false;
      speechFrames = 0;
      silenceFrames = 0;
      prebuffer = [];
      return;
    }
    if (!deps.wsOpen() || deps.ready() === null || !deps.transportOpen()) return;
    const interrupted =
      deps.serverState() === "speaking" ||
      deps.serverState() === "thinking" ||
      deps.serverState() === "working" ||
      deps.localPlaybackActive();
    if (interrupted) {
      // Opening the microphone over the Bot's speech interrupts it first; the
      // server stops the Run and resets its STT state before the new utterance.
      deps.sendBargeIn();
      deps.clearPlayback();
    }
    deps.onTranscriptClear();
    deps.sendFrame({ type: "start", mode: source });
    utteranceActive = true;
    utteranceHadSpeech = false;
    speechFrames = 0;
    silenceFrames = 0;
    if (flushPrebuffer) {
      const pendingFrames = prebuffer;
      prebuffer = [];
      for (const frame of pendingFrames) deps.sendPcm(frame);
    } else {
      prebuffer = [];
    }
  }

  function handleCapturePcm(buffer: ArrayBuffer, rms: number): void {
    if (deps.closed() || deps.muted() || !deps.captureReady()) return;
    if (deps.nativeEngine() && deps.mode() === "hands_free") {
      // Stream the microphone continuously after native Ready, including
      // quiet frames, so the provider's semantic VAD can detect turn end and
      // barge-in. No client utterance gate or noise gate sits here.
      if (deps.wsOpen() && deps.ready() !== null && deps.transportOpen()) deps.sendPcm(buffer);
      return;
    }
    if (serverVadStreaming()) {
      // The Space's upstream VAD drives the utterance; stream the microphone
      // continuously instead of opening a local start/stop segment.
      if (continuousPcmPaused()) return;
      if (!noiseGateAllows(rms)) return;
      deps.sendPcm(buffer);
      return;
    }
    if (utteranceActive) {
      deps.sendPcm(buffer);
      return;
    }
    if (deps.mode() !== "hands_free") return;
    prebuffer.push(buffer);
    while (prebuffer.length > deps.vad.prebufferFrames) prebuffer.shift();
  }

  function handleLevel(rms: number, peak: number): void {
    if (deps.closed()) return;
    const current = deps.muted() ? { rms: 0, peak: 0 } : { rms, peak };
    deps.reportLevel(current);
    if (deps.muted() || !deps.captureReady()) {
      speechFrames = 0;
      silenceFrames = 0;
      return;
    }
    if (deps.mode() === "hands_free" && (deps.serverVad() || deps.nativeEngine())) {
      // Continuous server-VAD streaming: the level meter still moves, but the
      // Space owns utterance start and end, so the local VAD stays idle.
      speechFrames = 0;
      silenceFrames = 0;
      return;
    }
    if (utteranceActive) {
      if (rms >= deps.vad.speechRms) {
        utteranceHadSpeech = true;
        silenceFrames = 0;
      } else if (deps.mode() === "hands_free") {
        silenceFrames += 1;
        if (silenceFrames >= deps.vad.silenceFrames) endUtterance();
      }
      return;
    }
    if (deps.mode() !== "hands_free") {
      speechFrames = 0;
      silenceFrames = 0;
      return;
    }
    if (!deps.canStartUtterance()) {
      speechFrames = 0;
      return;
    }
    // With no loopback echo reference the microphone hears the Bot's own
    // voice. Hands-free speech then never interrupts a reply, or every spoken
    // sentence would cut off its own TTS; hold-to-talk still interrupts.
    if (deps.serverState() === "speaking" && !deps.aecActive()) {
      speechFrames = 0;
      return;
    }
    if (rms >= deps.vad.speechRms) {
      speechFrames += 1;
      if (speechFrames >= deps.vad.speechFrames) {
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
    if (deps.closed() || !deps.captureReady()) return;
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

  return {
    active: () => utteranceActive,
    hadSpeech: () => utteranceHadSpeech,
    handleCaptureMessage,
    beginUtterance,
    endUtterance,
    reset() {
      utteranceActive = false;
      utteranceHadSpeech = false;
      speechFrames = 0;
      silenceFrames = 0;
      prebuffer = [];
      resetNoiseGate();
    },
    resetForServerVad() {
      resetNoiseGate();
      speechFrames = 0;
      silenceFrames = 0;
      prebuffer = [];
      if (deps.mode() === "hands_free") {
        utteranceActive = false;
        utteranceHadSpeech = false;
      }
    },
    resetVad() {
      speechFrames = 0;
      silenceFrames = 0;
      prebuffer = [];
      resetNoiseGate();
    },
    clearUtterance() {
      utteranceActive = false;
      utteranceHadSpeech = false;
      speechFrames = 0;
      silenceFrames = 0;
      prebuffer = [];
    },
    clearBuffers() {
      speechFrames = 0;
      silenceFrames = 0;
      prebuffer = [];
    },
    clearCounters() {
      speechFrames = 0;
      silenceFrames = 0;
    },
    clearPrebuffer() {
      prebuffer = [];
    },
    resetHangover() {
      gateHangover = 0;
    },
  };
}
