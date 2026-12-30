// Browser microphone capture for one voice conversation: AudioContext
// creation, the capture worklet, microphone hot-switch and unplug fallback,
// and the local loopback echo reference. The session facade owns the socket
// and protocol; this module only owns the microphone-side audio graph.

import type { VoiceClientFrame } from "@/generated/voice";
import { setVoiceMicDeviceId, voiceMicDeviceId } from "@/shared/dictation";
import { LoopbackAec } from "../loopbackAec";
import type { VoiceInputDeviceResult, VoiceSessionFailure } from "../voiceSession";

export const VOICE_SESSION_CAPTURE_WORKLET_URL = "/pcm-capture.worklet.js";
export const VOICE_SESSION_CAPTURE_RATE = 16000;

export function createAudioContext(
  Context: typeof AudioContext,
  sampleRate: number,
): AudioContext | null {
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

export function resumeAudioContext(context: AudioContext): void {
  try {
    const resumed = context.resume();
    if (resumed && typeof resumed.catch === "function") resumed.catch(() => undefined);
  } catch {
    // A context that cannot resume still belongs to the caller for closing.
  }
}

export function closeAudioContext(context: AudioContext | null): void {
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

export interface CapturePipelineOptions {
  mediaDevices?: Pick<Navigator, "mediaDevices">["mediaDevices"];
  RTCPeerConnection?: typeof RTCPeerConnection;
  createAudio?: (stream: MediaStream) => HTMLAudioElement | null;
}

export interface CapturePipelineDeps {
  closed(): boolean;
  generation(): number;
  workletNodeCtor(): typeof AudioWorkletNode | undefined;
  playbackContext(): AudioContext | null;
  playbackNode(): AudioWorkletNode | null;
  onCaptureMessage(data: unknown): void;
  onError(failure: VoiceSessionFailure): void;
  onFatal(failure: VoiceSessionFailure): void;
  // The microphone is live and still belongs to the current setup generation.
  onCaptureReady(): void;
  // A new input device is live; frames from the old one must not leak in.
  onInputDeviceSwitched(): void;
  onAec(active: boolean): void;
  sendFrame(frame: VoiceClientFrame): void;
}

export interface CapturePipeline {
  attachContext(context: AudioContext | null): void;
  ready(): boolean;
  aecActive(): boolean;
  startMicrophone(gen: number): Promise<void>;
  setInputDevice(deviceId: string | null): Promise<VoiceInputDeviceResult>;
  startLoopback(gen: number): Promise<void>;
  release(): void;
}

export function createCapturePipeline(
  deps: CapturePipelineDeps,
  options: CapturePipelineOptions = {},
): CapturePipeline {
  let captureContext: AudioContext | null = null;
  let stream: MediaStream | null = null;
  let captureSource: MediaStreamAudioSourceNode | null = null;
  let captureNode: AudioWorkletNode | null = null;
  let loopback: LoopbackAec | null = null;
  let captureReady = false;
  let aecActive = false;
  let captureSwitchId = 0;
  let captureTrackCleanup: Array<() => void> = [];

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
    if (gen !== deps.generation() || deps.closed()) return;
    const name = errorName(error);
    const kind =
      name === "NotAllowedError" || name === "SecurityError" || name === "PermissionDeniedError"
        ? "permission"
        : "recording";
    deps.onFatal({ kind, recoverable: false });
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
        if (stream !== mediaStream || gen !== deps.generation() || deps.closed() || !captureReady) {
          return;
        }
        unwatchCaptureTracks();
        if (!allowEndedFallback) {
          deps.onError({ kind: "recording", recoverable: true });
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
    const ctor = deps.workletNodeCtor();
    if (captureContext === null || ctor === undefined) return null;
    let node: AudioWorkletNode | null = null;
    let source: MediaStreamAudioSourceNode | null = null;
    try {
      node = new ctor(captureContext, "neha-pcm-capture", {
        numberOfInputs: 1,
        numberOfOutputs: 1,
        channelCount: 1,
      });
      node.port.onmessage = (event) => deps.onCaptureMessage(event?.data);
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
    if (deps.closed()) return { ok: false, deviceId: voiceMicDeviceId() };
    if (!captureReady || captureContext === null || deps.workletNodeCtor() === undefined) {
      // No live capture to swap: remember the choice for the next recording
      // or conversation.
      setVoiceMicDeviceId(preferred);
      return { ok: true, deviceId: preferred };
    }
    const devices = microphoneDevices();
    if (!devices || typeof devices.getUserMedia !== "function") {
      return { ok: false, deviceId: voiceMicDeviceId() };
    }
    const gen = deps.generation();
    const switchId = ++captureSwitchId;
    const current = () =>
      gen === deps.generation() && !deps.closed() && switchId === captureSwitchId;
    let mediaStream: MediaStream;
    let used: string | null = preferred;
    try {
      mediaStream = await requestMicrophoneStream(devices, preferred);
    } catch (error) {
      if (!current()) return { ok: false, deviceId: voiceMicDeviceId() };
      if (preferred === null || !isMissingInputDeviceError(error)) {
        deps.onError({ kind: "recording", recoverable: true });
        return { ok: false, deviceId: voiceMicDeviceId() };
      }
      // The chosen microphone disappeared: fall back to the default input,
      // but only while this attempt is still the current one.
      try {
        mediaStream = await requestMicrophoneStream(devices, null);
      } catch {
        if (!current()) return { ok: false, deviceId: voiceMicDeviceId() };
        deps.onError({ kind: "recording", recoverable: true });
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
      deps.onError({ kind: "recording", recoverable: true });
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
    deps.onInputDeviceSwitched();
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
      if (gen === deps.generation() && !deps.closed()) {
        deps.onFatal({ kind: "unsupported", recoverable: false });
      }
      return;
    }
    const preferred = voiceMicDeviceId();
    let mediaStream: MediaStream;
    let usedDefaultFallback = false;
    try {
      mediaStream = await requestMicrophoneStream(devices, preferred);
    } catch (error) {
      if (gen !== deps.generation() || deps.closed()) return;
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
    if (gen !== deps.generation() || deps.closed()) {
      stopStream(mediaStream);
      return;
    }
    if (usedDefaultFallback && preferred !== null && voiceMicDeviceId() === preferred) {
      setVoiceMicDeviceId(null);
    }
    const capture = attachCapture(mediaStream);
    if (capture === null) {
      stopStream(mediaStream);
      if (gen === deps.generation() && !deps.closed()) {
        deps.onFatal({ kind: "unsupported", recoverable: false });
      }
      return;
    }
    stream = mediaStream;
    captureNode = capture.node;
    captureSource = capture.source;
    captureReady = true;
    watchCaptureTracks(mediaStream, gen);
    if (gen !== deps.generation() || deps.closed()) return;
    deps.onCaptureReady();
  }

  // The Space filters its own speech out of the transcript, so it needs the
  // truth about this browser's echo reference: without one, a hands-free room
  // can hear the Bot and any text can be the room's copy of it.
  function clientAudioFormats(): Array<string> | undefined {
    const context = deps.playbackContext();
    if (context === null) return undefined;
    if (typeof context.decodeAudioData !== "function") return undefined;
    return ["pcm", "mp3"];
  }

  function reportAec(active: boolean): void {
    aecActive = active;
    const audioFormats = clientAudioFormats();
    deps.sendFrame({
      type: "client_info",
      aec_active: active,
      ...(audioFormats === undefined ? {} : { audio_formats: audioFormats }),
    });
    deps.onAec(active);
  }

  async function startLoopback(gen: number): Promise<void> {
    const playbackContext = deps.playbackContext();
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
    if (gen !== deps.generation() || deps.closed()) {
      instance.close();
      return;
    }
    if (!active) {
      if (loopback === instance) loopback = null;
      instance.close();
      reportAec(false);
      return;
    }
    const playbackNode = deps.playbackNode();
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

  function release(): void {
    teardownCapture();
    if (loopback !== null) {
      const instance = loopback;
      loopback = null;
      instance.close();
    }
    closeAudioContext(captureContext);
    captureContext = null;
    captureReady = false;
    aecActive = false;
  }

  return {
    attachContext(context) {
      captureContext = context;
    },
    ready: () => captureReady,
    aecActive: () => aecActive,
    startMicrophone,
    setInputDevice,
    startLoopback,
    release,
  };
}
