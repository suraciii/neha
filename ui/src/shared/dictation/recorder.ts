// One dictation recording through the browser's own MediaRecorder and
// WebAudio analyser. No transcode: the take keeps the recorder's container
// (webm/opus when offered, mp4 on Safari), and the analyser measures RMS only
// to drive the composer's waveform and refuse a silent take before upload.

import { setVoiceMicDeviceId, voiceMicDeviceId } from "./preferences";

export type DictationRecorderFailure = "unsupported" | "permission" | "silent" | "recording";

export class DictationRecorderError extends Error {
  readonly kind: DictationRecorderFailure;

  constructor(kind: DictationRecorderFailure, message?: string) {
    super(message ?? kind);
    this.name = "DictationRecorderError";
    this.kind = kind;
  }
}

// An average speech level near this threshold is audible; the constant is the
// peak floor a take's active time is measured against (~ -34 dBFS).
export const SILENCE_PEAK_THRESHOLD = 0.02;
export const SILENCE_MIN_ACTIVE_MS = 120;

export interface DictationLevelSample {
  // Root-mean-square amplitude in 0..1.
  rms: number;
  // How long this sample represents.
  durationMs: number;
}

// A take with no usable sound is not uploaded: Whisper-family Models tend to
// hallucinate on silence, and a silent recording should not spend a request.
export function isSilentTake(
  samples: readonly DictationLevelSample[],
  durationMs: number,
): boolean {
  if (samples.length === 0) return true;
  let activeMs = 0;
  let heard = false;
  for (const sample of samples) {
    if (sample.rms >= SILENCE_PEAK_THRESHOLD) {
      heard = true;
      activeMs += Math.max(0, sample.durationMs);
    }
  }
  if (!heard) return true;
  if (durationMs > 0 && activeMs < SILENCE_MIN_ACTIVE_MS) return true;
  return false;
}

export interface DictationTake {
  blob: Blob;
  durationMs: number;
  mimeType: string;
  silent: boolean;
}

export interface DictationRecorder {
  start(): Promise<void>;
  stop(): Promise<DictationTake>;
  cancel(): Promise<void>;
  dispose(): void;
}

export interface DictationRecorderOptions {
  onLevel?: (level: number) => void;
  // An AudioContext the caller already created and resumed inside the tap's
  // gesture stack. The recorder takes ownership and closes it on release.
  audioContext?: AudioContext;
  // The seams below let a test drive the recorder without real media devices.
  navigator?: Pick<Navigator, "mediaDevices">;
  MediaRecorder?: typeof MediaRecorder;
  AudioContext?: typeof AudioContext;
  now?: () => number;
}

const MIME_CANDIDATES = [
  "audio/webm;codecs=opus",
  "audio/webm",
  "audio/mp4",
  "audio/ogg;codecs=opus",
] as const;

// The device's browser chooses the first container it can record; an empty
// answer lets MediaRecorder pick its own default, which the final Blob type
// is normalised from.
export function pickRecorderMimeType(MediaRecorderImpl: typeof MediaRecorder): string {
  if (!MediaRecorderImpl || typeof MediaRecorderImpl.isTypeSupported !== "function") return "";
  for (const candidate of MIME_CANDIDATES) {
    try {
      if (MediaRecorderImpl.isTypeSupported(candidate)) return candidate;
    } catch {
      // A stub or partial implementation that throws supports nothing.
    }
  }
  return "";
}

function recorderFailureKind(error: unknown): DictationRecorderFailure {
  if (error instanceof DictationRecorderError) return error.kind;
  const name =
    typeof error === "object" && error !== null && "name" in error
      ? String((error as { name?: unknown }).name ?? "")
      : "";
  if (name === "NotAllowedError" || name === "SecurityError" || name === "PermissionDeniedError") {
    return "permission";
  }
  return "recording";
}

// MediaRecorder's MIME type may carry a codec parameter; the server accepts the
// base audio type and the blob is easier to reason about without parameters.
function normalizedMimeType(mime: string | undefined): string {
  const base = (mime ?? "").split(";")[0]?.trim().toLowerCase() ?? "";
  if (base.startsWith("audio/") && base.length > "audio/".length) return base;
  return "audio/webm";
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

function recorderAudioConstraints(deviceId: string | null): MediaTrackConstraints {
  return deviceId === null
    ? { echoCancellation: true, noiseSuppression: true, autoGainControl: true }
    : {
        echoCancellation: true,
        noiseSuppression: true,
        autoGainControl: true,
        deviceId: { exact: deviceId },
      };
}

function isMissingInputDeviceError(error: unknown): boolean {
  if (typeof error !== "object" || error === null || !("name" in error)) return false;
  const name = String((error as { name?: unknown }).name ?? "");
  return (
    name === "OverconstrainedError" || name === "NotFoundError" || name === "DevicesNotFoundError"
  );
}

function audioContextConstructor(
  override: typeof AudioContext | undefined,
): typeof AudioContext | undefined {
  if (override !== undefined) return override;
  const scope = globalThis as typeof globalThis & {
    AudioContext?: typeof AudioContext;
    webkitAudioContext?: typeof AudioContext;
  };
  return scope.AudioContext ?? scope.webkitAudioContext;
}

// Creates and resumes the AudioContext synchronously inside the caller's
// gesture stack (a click, tap, or pointerdown). A later permission prompt or
// config read would otherwise leave the context suspended on Android WebView,
// where the analyser would report silence for a real recording.
export function openDictationAudioContext(): AudioContext | null {
  const Context = audioContextConstructor(undefined);
  if (!Context) return null;
  try {
    const context = new Context();
    try {
      const resumed = context.resume?.();
      if (resumed && typeof resumed.catch === "function") resumed.catch(() => undefined);
    } catch {
      // A context that cannot resume still belongs to the caller for closing.
    }
    return context;
  } catch {
    return null;
  }
}

// Closes a context that never reached a recorder, quietly and exactly once.
export function closeDictationAudioContext(context: AudioContext | null): void {
  if (!context) return;
  try {
    const closed = context.close?.();
    if (closed && typeof closed.catch === "function") closed.catch(() => undefined);
  } catch {
    // A context that is already closed needs no second close.
  }
}

function readRms(analyser: AnalyserNode): number | null {
  const size = analyser.fftSize > 0 ? analyser.fftSize : 256;
  try {
    if (typeof analyser.getFloatTimeDomainData === "function") {
      const data = new Float32Array(size);
      analyser.getFloatTimeDomainData(data);
      let sum = 0;
      for (const value of data) sum += value * value;
      return Math.sqrt(sum / data.length);
    }
    if (typeof analyser.getByteTimeDomainData === "function") {
      const data = new Uint8Array(size);
      analyser.getByteTimeDomainData(data);
      let sum = 0;
      for (const value of data) {
        const normal = (value - 128) / 128;
        sum += normal * normal;
      }
      return Math.sqrt(sum / data.length);
    }
  } catch {
    return null;
  }
  return null;
}

export function createDictationRecorder(options: DictationRecorderOptions = {}): DictationRecorder {
  const now = options.now ?? (() => Date.now());
  let state: "idle" | "starting" | "recording" | "stopping" | "stopped" | "cancelled" = "idle";
  let cancelled = false;
  let stream: MediaStream | null = null;
  let recorder: MediaRecorder | null = null;
  let audioContext: AudioContext | null = null;
  let sourceNode: MediaStreamAudioSourceNode | null = null;
  let analyser: AnalyserNode | null = null;
  let sampleTimer: ReturnType<typeof setInterval> | null = null;
  let chunks: Blob[] = [];
  let samples: DictationLevelSample[] = [];
  let selectedMime = "";
  let analysisAvailable = false;
  let startedAt = 0;
  let lastSampleAt = 0;
  let settleStopped: (() => void) | null = null;

  const clearSampling = () => {
    if (sampleTimer !== null) {
      clearInterval(sampleTimer);
      sampleTimer = null;
    }
  };

  const release = async (): Promise<void> => {
    clearSampling();
    if (recorder) {
      try {
        recorder.ondataavailable = null;
        recorder.onstop = null;
      } catch {
        // An already released recorder keeps no handler.
      }
      recorder = null;
    }
    if (sourceNode) {
      try {
        sourceNode.disconnect();
      } catch {
        // Disconnecting a released node is harmless.
      }
      sourceNode = null;
    }
    if (analyser) {
      try {
        analyser.disconnect();
      } catch {
        // Disconnecting a released node is harmless.
      }
      analyser = null;
    }
    stopStream(stream);
    stream = null;
    if (audioContext) {
      const context = audioContext;
      audioContext = null;
      try {
        const closed = context.close?.();
        if (closed && typeof closed.catch === "function") closed.catch(() => undefined);
      } catch {
        // A closed context needs no second close.
      }
    }
    analysisAvailable = false;
  };

  const sample = () => {
    if (state !== "recording" || !analyser) return;
    const at = now();
    const elapsed = Math.max(0, at - lastSampleAt);
    lastSampleAt = at;
    const rms = readRms(analyser);
    if (rms === null) return;
    samples.push({ rms, durationMs: elapsed });
    const level = Math.min(1, Math.max(0, rms));
    options.onLevel?.(level);
  };

  const startSampling = () => {
    if (!analyser) return;
    analyzeStartedAt();
    lastSampleAt = now();
    sampleTimer = setInterval(sample, 50);
  };

  const analyzeStartedAt = () => {
    // Recorded separately so a stopped take measures its own duration.
    startedAt = now();
  };

  const setupAnalyser = (mediaStream: MediaStream, context: AudioContext | undefined) => {
    analysisAvailable = false;
    if (!context || typeof context.createMediaStreamSource !== "function") return;
    if (typeof context.createAnalyser !== "function") return;
    try {
      const node = context.createMediaStreamSource(mediaStream);
      const next = context.createAnalyser();
      try {
        next.fftSize = 256;
      } catch {
        // A fixed-size analyser keeps its own default.
      }
      node.connect(next);
      sourceNode = node;
      analyser = next;
      analysisAvailable = true;
    } catch {
      // Level and silence detection degrade; recording itself stays available
      // and the take is treated as non-silent so no audio is dropped.
      sourceNode = null;
      analyser = null;
      analysisAvailable = false;
    }
  };

  async function start(): Promise<void> {
    if (state === "recording" || state === "starting") return;
    if (state !== "idle") {
      throw new DictationRecorderError("recording", "the recorder has already been used");
    }
    state = "starting";
    // Reuse the context the caller primed in its gesture stack; otherwise
    // create and resume one synchronously here, before the permission prompt.
    if (options.audioContext) {
      audioContext = options.audioContext;
    } else {
      const Context = audioContextConstructor(options.AudioContext);
      if (Context) {
        try {
          const context = new Context();
          audioContext = context;
          try {
            const resumed = context.resume?.();
            if (resumed && typeof resumed.catch === "function") resumed.catch(() => undefined);
          } catch {
            // A context that cannot resume only loses level metering.
          }
        } catch {
          audioContext = null;
        }
      }
    }
    try {
      const nav = options.navigator ?? (typeof navigator !== "undefined" ? navigator : undefined);
      const devices = nav?.mediaDevices;
      if (!devices || typeof devices.getUserMedia !== "function") {
        throw new DictationRecorderError("unsupported", "this page cannot open a microphone");
      }
      let mediaStream: MediaStream;
      const preferred = voiceMicDeviceId();
      try {
        mediaStream = await devices.getUserMedia({
          audio: recorderAudioConstraints(preferred),
        });
      } catch (error) {
        if (preferred === null || !isMissingInputDeviceError(error)) {
          throw new DictationRecorderError(recorderFailureKind(error));
        }
        // The saved microphone disappeared (unplugged, or another browser
        // profile): forget it and record with the default input.
        setVoiceMicDeviceId(null);
        try {
          mediaStream = await devices.getUserMedia({
            audio: recorderAudioConstraints(null),
          });
        } catch (fallbackError) {
          throw new DictationRecorderError(recorderFailureKind(fallbackError));
        }
      }
      if (cancelled) {
        stopStream(mediaStream);
        throw new DictationRecorderError("recording", "the recording was cancelled");
      }
      stream = mediaStream;
      const RecorderImpl =
        options.MediaRecorder ?? (typeof MediaRecorder !== "undefined" ? MediaRecorder : undefined);
      if (!RecorderImpl) {
        throw new DictationRecorderError("unsupported", "MediaRecorder is unavailable");
      }
      selectedMime = pickRecorderMimeType(RecorderImpl);
      let active: MediaRecorder;
      try {
        active = selectedMime
          ? new RecorderImpl(stream, { mimeType: selectedMime })
          : new RecorderImpl(stream);
      } catch (error) {
        throw new DictationRecorderError(recorderFailureKind(error));
      }
      recorder = active;
      chunks = [];
      samples = [];
      active.ondataavailable = (event: BlobEvent) => {
        if (event.data && event.data.size > 0) chunks.push(event.data);
      };
      setupAnalyser(stream, audioContext ?? undefined);
      startedAt = now();
      try {
        active.start(100);
      } catch (error) {
        throw new DictationRecorderError(recorderFailureKind(error));
      }
      state = "recording";
      startSampling();
    } catch (error) {
      await release();
      if (!cancelled) state = "idle";
      if (error instanceof DictationRecorderError) throw error;
      throw new DictationRecorderError(recorderFailureKind(error));
    }
  }

  async function stop(): Promise<DictationTake> {
    if (state !== "recording" || !recorder || !stream) {
      throw new DictationRecorderError("recording", "no recording is running");
    }
    state = "stopping";
    clearSampling();
    const active = recorder;
    const recordedMime = selectedMime || "audio/webm";
    const mimeType = normalizedMimeType(active.mimeType || recordedMime);
    const stopped = new Promise<void>((resolve) => {
      settleStopped = () => {
        settleStopped = null;
        resolve();
      };
      active.onstop = () => settleStopped?.();
    });
    try {
      if (active.state === "inactive") {
        active.onstop?.(new Event("stop"));
      } else {
        active.stop();
      }
    } catch (error) {
      await release();
      state = "stopped";
      throw new DictationRecorderError(recorderFailureKind(error));
    }
    await stopped;
    if (cancelled) {
      await release();
      throw new DictationRecorderError("recording", "the recording was cancelled");
    }
    const durationMs = Math.max(0, Math.round(now() - startedAt));
    const blob = new Blob(chunks, { type: mimeType });
    const silent = analysisAvailable ? isSilentTake(samples, durationMs) : false;
    await release();
    state = "stopped";
    chunks = [];
    samples = [];
    return { blob, durationMs, mimeType, silent };
  }

  async function cancel(): Promise<void> {
    if (state === "stopped") return;
    cancelled = true;
    if (state === "cancelled") {
      await release();
      return;
    }
    const wasStarting = state === "starting";
    state = "cancelled";
    if (wasStarting) {
      // The pending getUserMedia resolution releases its tracks when it lands.
      await release();
      return;
    }
    settleStopped?.();
    const active = recorder;
    if (active) {
      try {
        active.ondataavailable = null;
        active.onstop = null;
        if (active.state !== "inactive") active.stop();
      } catch {
        // The recorder is being discarded either way.
      }
    }
    await release();
    chunks = [];
    samples = [];
  }

  function dispose(): void {
    cancelled = true;
    void cancel();
  }

  return { start, stop, cancel, dispose };
}
