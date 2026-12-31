// One dictation recording through the browser's own MediaRecorder and
// WebAudio analyser. No transcode: the take keeps the recorder's container
// (webm/opus when offered, mp4 on Safari), and the analyser measures RMS only
// to drive the composer's waveform and refuse a silent take before upload.

import { setVoiceMicDeviceId, voiceMicDeviceId } from "./preferences";
import { resampleLinear } from "./resample";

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
  // Whether the recorder is emitting 16 kHz mono Int16LE PCM to onPcm. A
  // browser without ScriptProcessor still records the MediaRecorder Blob for
  // the POST path.
  readonly pcmAvailable?: boolean;
}

export const DICTATION_PCM_SAMPLE_RATE = 16000;

// Quantizes mono float samples into the raw 16 kHz Int16LE PCM the streaming
// dictation channel expects.
export function encodePcm16(samples: Float32Array): ArrayBuffer {
  const buffer = new ArrayBuffer(samples.length * 2);
  const view = new DataView(buffer);
  for (let index = 0; index < samples.length; index += 1) {
    const value = Math.max(-1, Math.min(1, samples[index] ?? 0));
    view.setInt16(index * 2, Math.round(value < 0 ? value * 0x8000 : value * 0x7fff), true);
  }
  return buffer;
}

export interface DictationRecorderOptions {
  onLevel?: (level: number) => void;
  // Receives 16 kHz mono Int16LE PCM chunks once local speech is confirmed;
  // a quiet take never reaches this callback.
  onPcm?: (pcm: ArrayBuffer) => void;
  // Called once while recording when the microphone track ends (null, so the
  // captured take can still be finished) or MediaRecorder reports an error.
  onInterrupted?: (failure: DictationRecorderError | null) => void;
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

export function isDictationPermissionError(error: unknown): boolean {
  if (error instanceof DictationRecorderError) return error.kind === "permission";
  const name =
    typeof error === "object" && error !== null && "name" in error
      ? String((error as { name?: unknown }).name ?? "")
      : "";
  return name === "NotAllowedError" || name === "SecurityError" || name === "PermissionDeniedError";
}

function recorderFailureKind(error: unknown): DictationRecorderFailure {
  if (error instanceof DictationRecorderError) return error.kind;
  if (isDictationPermissionError(error)) return "permission";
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
  let pcmProcessor: ScriptProcessorNode | null = null;
  let pcmGain: GainNode | null = null;
  let pcmSource: MediaStreamAudioSourceNode | null = null;
  let pcmAvailable = false;
  let pcmGateOpen = false;
  let pcmFrames: ArrayBuffer[] = [];
  let sampleTimer: ReturnType<typeof setInterval> | null = null;
  let chunks: Blob[] = [];
  let samples: DictationLevelSample[] = [];
  let selectedMime = "";
  let analysisAvailable = false;
  let startedAt = 0;
  let lastSampleAt = 0;
  let settleStopped: (() => void) | null = null;
  let interruptedError: DictationRecorderError | null = null;
  let trackEndedReported = false;
  let removeTrackListeners: Array<() => void> = [];

  const clearTrackListeners = () => {
    for (const remove of removeTrackListeners) {
      try {
        remove();
      } catch {
        // A track that is already gone needs no second removal.
      }
    }
    removeTrackListeners = [];
  };

  const reportInterrupted = (failure: DictationRecorderError | null) => {
    if (cancelled) return;
    if (state === "stopping") {
      if (failure !== null) {
        if (interruptedError === null) interruptedError = failure;
        settleStopped?.();
      }
      return;
    }
    if (state !== "recording") return;
    if (failure === null) {
      if (trackEndedReported) return;
      trackEndedReported = true;
    } else {
      if (interruptedError !== null) return;
      interruptedError = failure;
    }
    if (options.onInterrupted) {
      options.onInterrupted(failure);
      return;
    }
    if (failure === null) {
      // Without a controller callback, end the MediaRecorder gracefully so a
      // later stop() can still return the captured take.
      clearSampling();
      try {
        if (recorder && recorder.state !== "inactive") recorder.stop();
      } catch {
        // A recorder that already stopped keeps its captured chunks.
      }
    }
  };

  const clearSampling = () => {
    if (sampleTimer !== null) {
      clearInterval(sampleTimer);
      sampleTimer = null;
    }
  };

  const release = async (): Promise<void> => {
    clearSampling();
    clearTrackListeners();
    if (recorder) {
      try {
        recorder.ondataavailable = null;
        recorder.onstop = null;
        recorder.onerror = null;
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
    if (pcmProcessor) {
      try {
        pcmProcessor.onaudioprocess = null;
        pcmProcessor.disconnect();
      } catch {
        // Disconnecting a released processor is harmless.
      }
      pcmProcessor = null;
    }
    if (pcmGain) {
      try {
        pcmGain.disconnect();
      } catch {
        // Disconnecting a released gain is harmless.
      }
      pcmGain = null;
    }
    if (pcmSource) {
      try {
        pcmSource.disconnect();
      } catch {
        // Disconnecting a released source is harmless.
      }
      pcmSource = null;
    }
    pcmFrames = [];
    pcmGateOpen = false;
    pcmAvailable = false;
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
    maybeOpenPcmGate();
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

  const emitPcm = (pcm: ArrayBuffer) => {
    if (!options.onPcm) return;
    try {
      options.onPcm(pcm);
    } catch {
      // A broken downstream callback must not stop the recording.
    }
  };

  const maybeOpenPcmGate = () => {
    if (!pcmAvailable || pcmGateOpen || !options.onPcm || !analysisAvailable) return;
    const durationMs = Math.max(0, Math.round(now() - startedAt));
    if (isSilentTake(samples, durationMs)) return;
    pcmGateOpen = true;
    const buffered = pcmFrames;
    pcmFrames = [];
    for (const pcm of buffered) emitPcm(pcm);
  };

  const setupPcmCapture = (mediaStream: MediaStream, context: AudioContext | undefined) => {
    pcmAvailable = false;
    if (!context || !options.onPcm) return;
    if (
      typeof context.createScriptProcessor !== "function" ||
      typeof context.createGain !== "function"
    ) {
      return;
    }
    let processor: ScriptProcessorNode | null = null;
    let gain: GainNode | null = null;
    try {
      processor = context.createScriptProcessor(4096, 1, 1);
      gain = context.createGain();
      try {
        gain.gain.value = 0;
      } catch {
        // A fixed gain still silences the processor's output.
      }
      const source = sourceNode ?? context.createMediaStreamSource(mediaStream);
      if (!sourceNode) pcmSource = source;
      source.connect(processor);
      processor.connect(gain);
      gain.connect(context.destination);
      processor.onaudioprocess = (event) => {
        if (state !== "recording" || cancelled || !pcmAvailable) return;
        const input = event?.inputBuffer?.getChannelData?.(0);
        if (!input || input.length === 0) return;
        const rate = context.sampleRate > 0 ? context.sampleRate : 48_000;
        const resampled = resampleLinear(input, rate, DICTATION_PCM_SAMPLE_RATE);
        const pcm = encodePcm16(resampled);
        if (pcm.byteLength === 0) return;
        if (pcmGateOpen) emitPcm(pcm);
        else pcmFrames.push(pcm);
      };
      pcmProcessor = processor;
      pcmGain = gain;
      pcmAvailable = true;
      // Without an analyser there is no local speech evidence to gate with;
      // preserve the existing non-silent fallback policy and let the streaming
      // client's own RMS gate keep quiet audio off the wire.
      pcmGateOpen = !analysisAvailable;
    } catch {
      if (processor) {
        try {
          processor.onaudioprocess = null;
          processor.disconnect();
        } catch {
          // A partially built graph needs no second disconnect.
        }
      }
      if (gain) {
        try {
          gain.disconnect();
        } catch {
          // A partially built graph needs no second disconnect.
        }
      }
      if (pcmSource) {
        try {
          pcmSource.disconnect();
        } catch {
          // A partially built graph needs no second disconnect.
        }
      }
      pcmAvailable = false;
      pcmGateOpen = false;
      pcmProcessor = null;
      pcmGain = null;
      pcmSource = null;
    }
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
      const onTrackEnded = () => reportInterrupted(null);
      for (const track of mediaStream.getTracks()) {
        if (typeof track.addEventListener !== "function") continue;
        try {
          track.addEventListener("ended", onTrackEnded);
          removeTrackListeners.push(() => track.removeEventListener?.("ended", onTrackEnded));
        } catch {
          // A track without listener support still records normally.
        }
      }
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
      active.onerror = () =>
        reportInterrupted(
          new DictationRecorderError("recording", "the microphone recording was interrupted"),
        );
      setupAnalyser(stream, audioContext ?? undefined);
      setupPcmCapture(stream, audioContext ?? undefined);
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
    if (interruptedError !== null) {
      await release();
      state = "stopped";
      chunks = [];
      samples = [];
      throw interruptedError;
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
    if (interruptedError !== null) {
      await release();
      state = "stopped";
      chunks = [];
      samples = [];
      throw interruptedError;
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

  return {
    start,
    stop,
    cancel,
    dispose,
    get pcmAvailable() {
      return pcmAvailable;
    },
  };
}
