// Browser playback for one voice conversation: the 24 kHz PCM worklet queue,
// the serial MP3 decode chain, barge-in and epoch cancellation, drain
// tracking, and the native playback-progress clock. The lifecycle owns the
// socket and the phase coordinator owns turn transitions; this module only
// queues, drops, and reports audio.

import type { VoiceClientFrame } from "@/generated/voice";
import { resampleLinear } from "../resample";
import type { VoiceSessionFailure, VoiceSessionState } from "../voiceSession";
import { closeAudioContext } from "./capturePipeline";

export const VOICE_SESSION_PLAYER_WORKLET_URL = "/pcm-player.worklet.js";
export const VOICE_SESSION_PLAYBACK_RATE = 24000;
// Native playback progress is reported to the Space at most this often.
export const VOICE_SESSION_PLAYBACK_REPORT_INTERVAL_MS = 100;

type PlaybackAudioFormat = "pcm" | "mp3";

export function numberValue(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) ? Math.trunc(value) : null;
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

export interface PlaybackPipelineDeps {
  closed(): boolean;
  bargePending(): boolean;
  nativeEngine(): boolean;
  serverState(): VoiceSessionState | null;
  setServerState(state: VoiceSessionState): void;
  aecActive(): boolean;
  workletNodeCtor(): typeof AudioWorkletNode | undefined;
  playbackDrainTimeoutMs?: number;
  sendFrame(frame: VoiceClientFrame): void;
  onError(failure: VoiceSessionFailure): void;
  // The Space announced listening while the local queue was still rendering;
  // the facade applies the listening state and clears the utterance buffers.
  onDeferredListening(): void;
  settlePhase(): void;
}

export interface PlaybackPipeline {
  attachContext(context: AudioContext | null): void;
  context(): AudioContext | null;
  node(): AudioWorkletNode | null;
  createNode(): boolean;
  release(): void;
  localPlaybackActive(): boolean;
  hasPendingPlaybackItems(): boolean;
  playbackBlocksHandsFree(): boolean;
  deferredListening(): boolean;
  clearDeferredListening(): void;
  deferListening(): void;
  applyDeferredListening(): void;
  speakingSeq(): number | null;
  bargePosition(): { seq: number; played_ms: number };
  beginSentence(seq: number): void;
  handleAudioEnd(seq: number): void;
  handleBinary(bytes: Uint8Array): void;
  setAudioFormat(format: PlaybackAudioFormat): void;
  flushPlaybackReport(): void;
  clearPlayback(): void;
}

export function createPlaybackPipeline(deps: PlaybackPipelineDeps): PlaybackPipeline {
  let playbackContext: AudioContext | null = null;
  let playbackNode: AudioWorkletNode | null = null;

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
  let playbackDrainTimer: ReturnType<typeof setTimeout> | null = null;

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
    if (deps.closed() || deps.bargePending() || !deps.nativeEngine()) return;
    lastReportedPlayback = { seq, played_ms: playedMs };
    deps.sendFrame({ type: "playback", seq, played_ms: playedMs });
  }

  function flushPlaybackReport(): void {
    if (deps.closed() || deps.bargePending() || !deps.nativeEngine()) return;
    if (pendingPlaybackReport === null) return;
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
    if (deps.closed() || deps.bargePending() || !deps.nativeEngine()) return;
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
    if (deps.closed() || localPlaybackActive()) return;
    if (deferredListening) settleLocalPlayback();
  }

  // Applies the listening state the Space announced while local audio was
  // still rendering. The next turn numbers its sentences from the start again.
  function applyDeferredListening(): void {
    deferredListening = false;
    deps.onDeferredListening();
    speakingSeq = null;
    playbackCarry = null;
    playbackCarrySeq = null;
  }

  // The player's queue is empty: clear the local drain tracking and apply any
  // listening transition the Space had queued behind it.
  function settleLocalPlayback(): void {
    // The worklet's final progress may still be waiting behind the throttle;
    // send it before the native clock resets for the next turn.
    flushPlaybackReport();
    clearPlaybackTracking();
    if (deferredListening) applyDeferredListening();
    deps.settlePhase();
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
    if (playbackAudio) return !(deps.serverState() === "speaking" && deps.aecActive());
    return false;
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
    if (entry === undefined || deps.closed() || epoch !== playbackEpoch) return;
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
    if (deps.closed() || epoch !== playbackEpoch || mp3Sentences.get(seq) !== entry) return;
    mp3Sentences.delete(seq);
    if (samples === null) {
      // One broken sentence must not silence the rest of the reply.
      deps.onError({ kind: "tts-failed", recoverable: true });
      flushHeldPcm();
      settleDeferredWhenIdle();
      return;
    }
    if (samples.length > 0) postPcmSamples(samples, playbackRate, seq);
    postPlaybackDrain();
    flushHeldPcm();
  }

  function setAudioFormat(format: PlaybackAudioFormat): void {
    playbackFormat = format;
    // A partial PCM sample belongs to the old format; never carry it across.
    playbackCarry = null;
    playbackCarrySeq = null;
  }

  function armPlaybackDrainTimer(): void {
    clearPlaybackDrainTimer();
    const delay =
      deps.playbackDrainTimeoutMs ?? Math.max(1_000, Math.ceil(playbackQueuedMs) + 1_000);
    playbackDrainTimer = setTimeout(() => {
      playbackDrainTimer = null;
      if (!localPlaybackActive()) return;
      if (hasPendingPlaybackItems()) resetPendingPlayback();
      // A lost `ended` must not strand the Dock in Speaking forever.
      settleLocalPlayback();
    }, delay);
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
    if (hadDeferred && !deps.closed()) {
      applyDeferredListening();
      deps.settlePhase();
    }
  }

  function beginSentence(seq: number): void {
    if (deferredListening) {
      // A new sentence means the deferred listening state was already stale.
      deferredListening = false;
      deps.setServerState("speaking");
    }
    speakingSeq = seq;
    playbackCarry = null;
    playbackCarrySeq = seq;
  }

  function handleAudioEnd(seq: number): void {
    if (deps.bargePending()) return;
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

  function handleBinary(bytes: Uint8Array): void {
    if (deps.closed() || deps.bargePending() || bytes.length < 4) return;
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
    if (deps.closed() || deps.bargePending() || !deps.nativeEngine() || !localPlaybackActive()) {
      return;
    }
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
    if (deps.closed()) return;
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

  function createNode(): boolean {
    const ctor = deps.workletNodeCtor();
    if (playbackContext === null || ctor === undefined) return false;
    try {
      const node = new ctor(playbackContext, "neha-pcm-player", {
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

  function release(): void {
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
    closeAudioContext(playbackContext);
    playbackContext = null;
    playbackFormat = "pcm";
    resetPlaybackState();
    deferredListening = false;
  }

  return {
    attachContext(context) {
      playbackContext = context;
    },
    context: () => playbackContext,
    node: () => playbackNode,
    createNode,
    release,
    localPlaybackActive,
    hasPendingPlaybackItems,
    playbackBlocksHandsFree,
    deferredListening: () => deferredListening,
    clearDeferredListening() {
      deferredListening = false;
    },
    deferListening() {
      deferredListening = true;
      if (playbackDrainTimer === null) armPlaybackDrainTimer();
    },
    applyDeferredListening,
    speakingSeq: () => speakingSeq,
    bargePosition() {
      // Native truncation names the sentence and how much of it actually
      // played; the Space clamps this to the audio it sent.
      const seq = lastPlaybackProgress?.seq ?? speakingSeq ?? 0;
      const played_ms =
        lastPlaybackProgress?.seq === seq
          ? lastPlaybackProgress.played_ms
          : (playbackProgress.get(seq) ?? 0);
      return { seq, played_ms };
    },
    beginSentence,
    handleAudioEnd,
    handleBinary,
    setAudioFormat,
    flushPlaybackReport,
    clearPlayback,
  };
}
