// One reading-aloud playback at a time. The Space streams Int16 PCM (24 kHz)
// which the audio worklet plays as it arrives; a browser without AudioWorklet
// falls back to an MP3 blob through an <audio> element. The module is a
// singleton: a new reading stops the previous one before any request starts,
// and a tap's gesture stack creates and resumes the AudioContext synchronously
// so mobile WebViews admit the sound.

import { resampleLinear } from "./resample";

export type SpeakStatus = "loading" | "playing" | "ended" | "stopped" | "failed";

export type SpeakFailure =
  "no-model" | "rate-limited" | "upstream" | "rejected" | "network" | "unsupported";

export interface SpeakState {
  status: SpeakStatus;
  failure?: SpeakFailure;
}

// What to read: an identity the surface can match against `currentSpeakId`,
// and the one request that answers with the audio stream.
export interface SpeakSource {
  id: string;
  start: (signal: AbortSignal) => Promise<Response>;
}

// A failure named by the request layer so the player reports the same kind the
// Space's answer deserves instead of a generic network error.
export class SpeakFailureError extends Error {
  readonly failure: SpeakFailure;

  constructor(failure: SpeakFailure, message?: string) {
    super(message ?? failure);
    this.name = "SpeakFailureError";
    this.failure = failure;
  }
}

/**
 * The one classification table for a refused speech request. Both a quota
 * refusal and the concurrency limiter answer 429, the model lookup answers 400
 * with the no-model message, and auth refusals answer 401/403.
 */
export function speechFailureFromStatus(status: number, message = ""): SpeakFailure {
  if (status === 429) return "rate-limited";
  if (status === 400 && message.includes("speech synthesis Model")) return "no-model";
  if (status === 401 || status === 403) return "rejected";
  if (status >= 500) return "upstream";
  return "rejected";
}

interface ActivePlayback {
  readonly id: string;
  readonly release: () => void;
  readonly notify: (state: SpeakState) => void;
}

const WORKLET_URL = "/pcm-player.worklet.js";
const WORKLET_NAME = "neha-pcm-player";
// The Space streams 24 kHz mono PCM; matching it keeps the samples untouched.
const PCM_SAMPLE_RATE = 24000;

let active: ActivePlayback | null = null;

type WebAudioScope = typeof globalThis & {
  webkitAudioContext?: typeof AudioContext;
  AudioWorkletNode?: typeof AudioWorkletNode;
};

function audioContextConstructor(): typeof AudioContext | undefined {
  const scope = globalThis as WebAudioScope;
  return scope.AudioContext ?? scope.webkitAudioContext;
}

function audioWorkletNodeConstructor(): typeof AudioWorkletNode | undefined {
  const scope = globalThis as WebAudioScope;
  return typeof scope.AudioWorkletNode === "function" ? scope.AudioWorkletNode : undefined;
}

function audioElementConstructor(): typeof Audio | undefined {
  return typeof Audio === "function" ? Audio : undefined;
}

/** Whether this browser can play a PCM stream through an AudioWorklet. */
export function isSpeakPlaybackSupported(): boolean {
  return (
    typeof audioContextConstructor() === "function" &&
    typeof audioWorkletNodeConstructor() === "function"
  );
}

/** The message whose reading is loading or playing, or null when quiet. */
export function currentSpeakId(): string | null {
  return active === null ? null : active.id;
}

function isAbortError(error: unknown): boolean {
  return (
    typeof error === "object" &&
    error !== null &&
    "name" in error &&
    (error as { name?: unknown }).name === "AbortError"
  );
}

// The context may ignore the requested 24 kHz and run at the device's rate
// (commonly 44.1 or 48 kHz); that rate decides how the 24 kHz stream is
// resampled before it reaches the worklet.
function playbackRateOf(context: AudioContext): number {
  const rate = context.sampleRate;
  return typeof rate === "number" && Number.isFinite(rate) && rate > 0 ? rate : PCM_SAMPLE_RATE;
}

function createAudioContext(): AudioContext | null {
  const Context = audioContextConstructor();
  if (!Context) return null;
  try {
    return new Context({ sampleRate: PCM_SAMPLE_RATE });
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
    // A context that cannot resume only loses playback.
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

// The response names its audio format explicitly; the content type is the
// fallback for an older or proxied answer, and PCM is the default the player
// prefers.
function responseAudioFormat(response: Response): "pcm" | "mp3" {
  const named = response.headers.get("x-voice-audio-format")?.trim().toLowerCase();
  if (named === "pcm" || named === "mp3") return named;
  const contentType = (response.headers.get("content-type") ?? "")
    .split(";")[0]
    ?.trim()
    .toLowerCase();
  if (contentType === "audio/mpeg" || contentType === "audio/mp3") return "mp3";
  return "pcm";
}

// Int16 little-endian bytes to Float32 samples. A chunk can end on an odd byte
// when the upstream cuts between the two halves of a sample, so the leftover
// byte waits for the next chunk.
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

/**
 * Stops the current reading synchronously, releasing the worklet or audio
 * element and revoking its blob URL. The source's listener hears `stopped`
 * before this returns; repeating the call is a no-op.
 */
export function stopSpeak(): void {
  const playback = active;
  if (playback === null) return;
  active = null;
  playback.release();
  playback.notify({ status: "stopped" });
}

/**
 * Starts reading a source, stopping any reading already under way. The new
 * AudioContext is created and resumed inside the caller's gesture stack before
 * the request is awaited.
 */
export function speak(source: SpeakSource, onState?: (state: SpeakState) => void): void {
  stopSpeak();

  const controller = new AbortController();
  let released = false;
  let context: AudioContext | null = null;
  let node: AudioWorkletNode | null = null;
  let audio: HTMLAudioElement | null = null;
  let objectUrl: string | null = null;
  let reader: ReadableStreamDefaultReader<Uint8Array> | null = null;

  // Gesture stack: the context is created and resumed synchronously, before
  // any network await can let the tap's activation expire.
  context = createAudioContext();
  if (context !== null) resumeAudioContext(context);

  function release(): void {
    if (released) return;
    released = true;
    try {
      controller.abort();
    } catch {
      // An already aborted signal stays aborted.
    }
    if (reader !== null) {
      const pending = reader;
      reader = null;
      try {
        void pending.cancel().catch(() => undefined);
      } catch {
        // A released reader needs no second cancel.
      }
    }
    if (node !== null) {
      const worklet = node;
      node = null;
      try {
        worklet.port.postMessage({ type: "stop" });
      } catch {
        // A node whose port closed is already quiet.
      }
      worklet.port.onmessage = null;
      worklet.onprocessorerror = null;
      try {
        worklet.disconnect();
      } catch {
        // Disconnecting a released node is harmless.
      }
    }
    if (audio !== null) {
      const element = audio;
      audio = null;
      element.onended = null;
      element.onerror = null;
      try {
        element.pause();
      } catch {
        // A paused or released element stays quiet.
      }
    }
    if (objectUrl !== null) {
      const url = objectUrl;
      objectUrl = null;
      try {
        URL.revokeObjectURL(url);
      } catch {
        // Revoking an unknown URL is harmless.
      }
    }
    closeAudioContext(context);
    context = null;
  }

  const playback: ActivePlayback = {
    id: source.id,
    release,
    notify: (state) => onState?.(state),
  };
  active = playback;

  // Settles the playback once, detaching it before the listener runs so
  // `currentSpeakId` is already null inside the callback.
  function settle(state: SpeakState): void {
    if (active !== playback) return;
    active = null;
    release();
    onState?.(state);
  }

  function fail(failure: SpeakFailure): void {
    settle({ status: "failed", failure });
  }

  function finish(): void {
    settle({ status: "ended" });
  }

  // The request layer names the failure kind; a stream or element error that
  // reaches this layer is a transport failure.
  function failureOf(error: unknown): SpeakFailure {
    return error instanceof SpeakFailureError ? error.failure : "network";
  }

  async function failureFromResponse(response: Response): Promise<SpeakFailure> {
    let message = "";
    try {
      const body = (await response.json()) as { message?: unknown };
      if (typeof body.message === "string") message = body.message;
    } catch {
      // A refusal without a JSON body still carries its status.
    }
    return speechFailureFromStatus(response.status, message);
  }

  async function playPcm(response: Response): Promise<void> {
    if (context === null) throw new SpeakFailureError("unsupported");
    const worklet = context.audioWorklet as AudioWorklet | undefined;
    if (!worklet || typeof worklet.addModule !== "function") {
      throw new SpeakFailureError("unsupported");
    }
    const NodeCtor = audioWorkletNodeConstructor();
    if (!NodeCtor) throw new SpeakFailureError("unsupported");
    try {
      await worklet.addModule(WORKLET_URL);
    } catch {
      throw new SpeakFailureError("unsupported");
    }
    if (active !== playback) return;
    if (context === null) return;
    let workletNode: AudioWorkletNode;
    try {
      workletNode = new NodeCtor(context, WORKLET_NAME, {
        numberOfInputs: 0,
        numberOfOutputs: 1,
      });
    } catch {
      throw new SpeakFailureError("unsupported");
    }
    node = workletNode;
    workletNode.port.onmessage = (event: MessageEvent) => {
      const message = event.data as { type?: unknown } | null;
      if (message?.type === "ended") finish();
    };
    workletNode.onprocessorerror = () => fail("unsupported");
    try {
      workletNode.connect(context.destination);
    } catch {
      throw new SpeakFailureError("unsupported");
    }
    if (!response.body) throw new SpeakFailureError("network");
    const stream = response.body.getReader();
    reader = stream;
    const playbackRate = playbackRateOf(context);
    let carry: Uint8Array | null = null;
    let started = false;
    try {
      for (;;) {
        const { done, value } = await stream.read();
        if (active !== playback) return;
        if (done) break;
        if (!value || value.byteLength === 0) continue;
        const decoded = decodePcmChunk(value, carry);
        carry = decoded.carry;
        if (decoded.samples.length === 0) continue;
        const samples = resampleLinear(decoded.samples, PCM_SAMPLE_RATE, playbackRate);
        if (!started) {
          started = true;
          playback.notify({ status: "playing" });
        }
        const buffer = samples.buffer as ArrayBuffer;
        workletNode.port.postMessage({ type: "pcm", buffer }, [buffer]);
      }
    } catch (error) {
      if (active !== playback || isAbortError(error) || controller.signal.aborted) return;
      throw new SpeakFailureError("network");
    }
    if (active !== playback) return;
    reader = null;
    workletNode.port.postMessage({ type: "drain" });
  }

  async function playMp3(response: Response): Promise<void> {
    let blob: Blob;
    try {
      blob = await response.blob();
    } catch (error) {
      if (active !== playback || isAbortError(error) || controller.signal.aborted) return;
      throw new SpeakFailureError("network");
    }
    if (active !== playback) return;
    let url: string;
    try {
      if (typeof URL.createObjectURL !== "function") throw new Error("blob URLs unavailable");
      url = URL.createObjectURL(blob);
    } catch {
      throw new SpeakFailureError("unsupported");
    }
    objectUrl = url;
    const AudioCtor = audioElementConstructor();
    if (!AudioCtor) throw new SpeakFailureError("unsupported");
    let element: HTMLAudioElement;
    try {
      element = new AudioCtor(url);
    } catch {
      throw new SpeakFailureError("unsupported");
    }
    audio = element;
    element.onended = () => finish();
    element.onerror = () => fail("network");
    let played: Promise<void> | undefined;
    try {
      played = element.play();
    } catch (error) {
      failPlay(error);
      return;
    }
    if (played && typeof played.then === "function") {
      try {
        await played;
      } catch (error) {
        failPlay(error);
        return;
      }
    }
    if (active !== playback) return;
    playback.notify({ status: "playing" });
  }

  function failPlay(error: unknown): void {
    if (active !== playback || isAbortError(error) || controller.signal.aborted) return;
    const name =
      typeof error === "object" && error !== null && "name" in error
        ? String((error as { name?: unknown }).name ?? "")
        : "";
    fail(name === "NotAllowedError" ? "rejected" : "network");
  }

  async function run(): Promise<void> {
    try {
      let response: Response;
      try {
        response = await source.start(controller.signal);
      } catch (error) {
        if (active !== playback || isAbortError(error) || controller.signal.aborted) return;
        fail(failureOf(error));
        return;
      }
      if (active !== playback) {
        const body = response.body;
        if (body) void body.cancel().catch(() => undefined);
        return;
      }
      if (!response.ok) {
        const failure = await failureFromResponse(response);
        if (active !== playback) return;
        fail(failure);
        return;
      }
      if (responseAudioFormat(response) === "mp3") {
        await playMp3(response);
      } else {
        await playPcm(response);
      }
    } catch (error) {
      if (active !== playback || isAbortError(error) || controller.signal.aborted) return;
      fail(failureOf(error));
    }
  }

  playback.notify({ status: "loading" });
  if (active === playback) void run();
}

// Leaving the page or hiding the Electron window silences the reading; the
// singleton is never unmounted, so these listeners live for the page's life.
let stopHooksInstalled = false;

function installStopHooks(): void {
  if (stopHooksInstalled) return;
  if (typeof document === "undefined" && typeof window === "undefined") return;
  stopHooksInstalled = true;
  if (typeof document !== "undefined") {
    document.addEventListener("visibilitychange", () => {
      if (document.visibilityState === "hidden" || document.hidden) stopSpeak();
    });
  }
  if (typeof window !== "undefined") {
    window.addEventListener("neha:window-hidden", () => stopSpeak());
  }
}

installStopHooks();
