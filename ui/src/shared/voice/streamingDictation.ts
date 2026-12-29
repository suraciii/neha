// One streaming dictation attempt over `/api/voice/dictate`: a JSON start
// frame, raw 16 kHz mono Int16LE PCM frames, then a JSON finish. The socket is
// an optional acceleration of the existing HTTP transcription path: when it
// cannot connect or ends before a final result, the caller still holds the
// recorded Blob and falls back to POST.
//
// Audio stays local until the same local speech evidence the recorder already
// uses for silent-take detection confirms speech. A quiet take therefore never
// sends raw PCM to the Space (or its speech Provider).

import { spaceEndpoints } from "@/generated/endpoints";
import type { VoiceDictateClientFrame, VoiceDictateServerFrame } from "@/generated/voice";
import { SILENCE_PEAK_THRESHOLD } from "@/shared/dictation";
import type { VoiceLocation } from "./voiceSession";

export const DICTATE_READY_TIMEOUT_MS = 10_000;
export const DICTATE_FINAL_TIMEOUT_MS = 130_000;

export interface StreamingDictationSocket {
  binaryType?: string;
  readonly readyState?: number;
  onopen: (() => void) | null;
  onmessage: ((event: { data: unknown }) => void) | null;
  onerror: (() => void) | null;
  onclose: (() => void) | null;
  send(data: string | ArrayBuffer): void;
  close(): void;
}

export interface StreamingDictationStart {
  sttProvider?: string;
  sttModel?: string;
  chat?: string;
  polish: boolean;
}

export interface StreamingDictationOptions extends StreamingDictationStart {
  onPartial?: (text: string) => void;
  // Test and deployment seams: the URL and socket the page uses by default.
  url?: string;
  location?: VoiceLocation | null;
  createSocket?: (url: string) => StreamingDictationSocket;
  readyTimeoutMs?: number;
  finalTimeoutMs?: number;
}

export type StreamingDictationOutcome =
  | { kind: "final"; text: string; rawText: string; polished: boolean }
  | { kind: "empty" }
  | { kind: "error"; code: string; message: string; recoverable: boolean }
  | { kind: "unavailable" }
  | { kind: "cancelled" };

export interface StreamingDictationSession {
  start(): void;
  sendPcm(pcm: ArrayBuffer): void;
  finish(): Promise<StreamingDictationOutcome>;
  cancel(): void;
  dispose(): void;
}

export function voiceDictateUrl(location?: VoiceLocation | null): string {
  const loc =
    location ??
    (typeof globalThis !== "undefined" && "location" in globalThis
      ? (globalThis as { location?: VoiceLocation }).location
      : undefined);
  const protocol = loc?.protocol ?? "http:";
  const host = loc?.host ?? "localhost";
  const secure = protocol === "https:" || protocol === "wss:";
  return `${secure ? "wss:" : "ws:"}//${host}${spaceEndpoints.voiceDictate}`;
}

function browserDictateSocket(url: string): StreamingDictationSocket {
  if (typeof WebSocket !== "function") throw new Error("WebSocket is unavailable");
  return new WebSocket(url) as unknown as StreamingDictationSocket;
}

function isOpenSocket(socket: StreamingDictationSocket): boolean {
  return socket.readyState === undefined || socket.readyState === 1;
}

function pcmRms(pcm: ArrayBuffer): number {
  const samples = new Int16Array(pcm);
  if (samples.length === 0) return 0;
  let sum = 0;
  for (const sample of samples) {
    const normal = sample / 32768;
    sum += normal * normal;
  }
  return Math.sqrt(sum / samples.length);
}

export function createStreamingDictation(
  options: StreamingDictationOptions,
): StreamingDictationSession {
  let socket: StreamingDictationSocket | null = null;
  let started = false;
  let opened = false;
  let disposed = false;
  let cancelled = false;
  let finishing = false;
  let outcome: StreamingDictationOutcome | null = null;
  let ready: { stt: string | null; streaming: boolean } | null = null;
  let lastPartial = "";
  let readyTimer: ReturnType<typeof setTimeout> | null = null;
  let finalTimer: ReturnType<typeof setTimeout> | null = null;
  let finishPromise: Promise<StreamingDictationOutcome> | null = null;
  let waiters: Array<(result: StreamingDictationOutcome) => void> = [];

  // Locally held PCM before local speech is confirmed, and PCM waiting for
  // the Space's Ready frame. Both preserve exact binary order.
  let speechGateOpen = false;
  let gateFrames: ArrayBuffer[] = [];
  let pendingPcm: ArrayBuffer[] = [];

  function clearTimers(): void {
    if (readyTimer !== null) {
      clearTimeout(readyTimer);
      readyTimer = null;
    }
    if (finalTimer !== null) {
      clearTimeout(finalTimer);
      finalTimer = null;
    }
  }

  function detachSocket(ws: StreamingDictationSocket): void {
    ws.onopen = null;
    ws.onmessage = null;
    ws.onerror = null;
    ws.onclose = null;
  }

  function closeSocket(): void {
    const ws = socket;
    socket = null;
    if (!ws) return;
    detachSocket(ws);
    try {
      if (ws.readyState !== 2 && ws.readyState !== 3) ws.close();
    } catch {
      // A socket that is already closing needs no second close.
    }
  }

  function notifyPartial(text: string): void {
    if (disposed) return;
    if (text === lastPartial) return;
    lastPartial = text;
    options.onPartial?.(text);
  }

  function clearPartial(): void {
    if (lastPartial !== "") notifyPartial("");
  }

  function resolveWaiters(result: StreamingDictationOutcome): void {
    const pending = waiters;
    waiters = [];
    for (const resolve of pending) resolve(result);
  }

  function settle(result: StreamingDictationOutcome, notify = true): void {
    if (outcome !== null) return;
    outcome = result;
    clearTimers();
    closeSocket();
    gateFrames = [];
    pendingPcm = [];
    if (notify) clearPartial();
    resolveWaiters(result);
  }

  function failUnavailable(): void {
    settle({ kind: "unavailable" });
  }

  function sendText(frame: VoiceDictateClientFrame): boolean {
    const ws = socket;
    if (!ws || !opened || !isOpenSocket(ws)) return false;
    try {
      ws.send(JSON.stringify(frame));
      return true;
    } catch {
      failUnavailable();
      return false;
    }
  }

  function sendBinary(pcm: ArrayBuffer): void {
    const ws = socket;
    if (!ws || !opened || !isOpenSocket(ws)) return;
    try {
      ws.send(pcm);
    } catch {
      failUnavailable();
    }
  }

  function enqueueAudio(pcm: ArrayBuffer): void {
    if (ready !== null) sendBinary(pcm);
    else pendingPcm.push(pcm);
  }

  function acceptPcm(pcm: ArrayBuffer): void {
    if (!speechGateOpen) {
      gateFrames.push(pcm);
      // The recorder only forwards PCM after its 120 ms local speech
      // confirmation; this gate additionally protects direct callers (and the
      // no-analyser fallback) from uploading quiet pre-speech frames.
      if (pcmRms(pcm) < SILENCE_PEAK_THRESHOLD) return;
      speechGateOpen = true;
      const buffered = gateFrames;
      gateFrames = [];
      for (const frame of buffered) enqueueAudio(frame);
      return;
    }
    enqueueAudio(pcm);
  }

  function handleOpen(ws: StreamingDictationSocket): void {
    if (socket !== ws || disposed || outcome !== null || opened) return;
    opened = true;
    sendText({
      type: "start",
      ...(options.sttProvider === undefined ? {} : { stt_provider: options.sttProvider }),
      ...(options.sttModel === undefined ? {} : { stt_model: options.sttModel }),
      ...(options.chat === undefined ? {} : { chat: options.chat }),
      polish: options.polish,
    });
  }

  function handleReady(frame: Extract<VoiceDictateServerFrame, { type: "ready" }>): void {
    if (ready !== null || disposed || outcome !== null) return;
    ready = {
      stt: typeof frame.stt === "string" ? frame.stt : null,
      streaming: frame.streaming === true,
    };
    if (readyTimer !== null) {
      clearTimeout(readyTimer);
      readyTimer = null;
    }
    const queued = pendingPcm;
    pendingPcm = [];
    for (const pcm of queued) sendBinary(pcm);
  }

  function handleMessage(raw: unknown): void {
    if (disposed || outcome !== null || socket === null) return;
    if (typeof raw !== "string") {
      failUnavailable();
      return;
    }
    let frame: VoiceDictateServerFrame;
    try {
      frame = JSON.parse(raw) as VoiceDictateServerFrame;
    } catch {
      failUnavailable();
      return;
    }
    if (!frame || typeof frame !== "object") {
      failUnavailable();
      return;
    }
    switch (frame.type) {
      case "ready":
        handleReady(frame);
        return;
      case "partial":
        if (ready !== null && typeof frame.text === "string") notifyPartial(frame.text);
        return;
      case "final": {
        if (typeof frame.text !== "string") {
          failUnavailable();
          return;
        }
        const rawText = typeof frame.raw_text === "string" ? frame.raw_text : frame.text;
        settle({
          kind: "final",
          text: frame.text,
          rawText,
          polished: frame.polished === true,
        });
        return;
      }
      case "empty":
        settle({ kind: "empty" });
        return;
      case "error": {
        const code = typeof frame.code === "string" ? frame.code : "error";
        const message = typeof frame.message === "string" ? frame.message : "";
        settle({
          kind: "error",
          code,
          message,
          recoverable: frame.recoverable === true,
        });
        return;
      }
      case "pong":
        return;
      default:
        failUnavailable();
    }
  }

  function start(): void {
    if (started || disposed) return;
    started = true;
    try {
      const url = options.url ?? voiceDictateUrl(options.location);
      const ws = (options.createSocket ?? browserDictateSocket)(url);
      socket = ws;
      try {
        ws.binaryType = "arraybuffer";
      } catch {
        // A transport that refuses the assignment still carries JSON frames.
      }
      ws.onopen = () => handleOpen(ws);
      ws.onmessage = (event) => {
        if (socket === ws) handleMessage(event?.data);
      };
      ws.onerror = () => {
        if (socket === ws) failUnavailable();
      };
      ws.onclose = () => {
        if (socket === ws && outcome === null) failUnavailable();
      };
      readyTimer = setTimeout(() => {
        readyTimer = null;
        if (socket === ws && ready === null && outcome === null) failUnavailable();
      }, options.readyTimeoutMs ?? DICTATE_READY_TIMEOUT_MS);
      // A test double may start already open; a real WebSocket starts at 0.
      if (isOpenSocket(ws)) handleOpen(ws);
    } catch {
      failUnavailable();
    }
  }

  function sendPcm(pcm: ArrayBuffer): void {
    if (disposed || outcome !== null || finishing || cancelled) return;
    if (!(pcm instanceof ArrayBuffer) || pcm.byteLength === 0) return;
    acceptPcm(pcm);
  }

  function finish(): Promise<StreamingDictationOutcome> {
    if (finishPromise !== null) return finishPromise;
    if (outcome !== null) {
      finishPromise = Promise.resolve(outcome);
      return finishPromise;
    }
    if (disposed || cancelled) {
      settle({ kind: "cancelled" }, false);
      finishPromise = Promise.resolve({ kind: "cancelled" });
      return finishPromise;
    }
    if (!socket || !ready || !speechGateOpen) {
      // The Space never became ready for streaming or no speech cleared the
      // local gate; keep the Blob for POST.
      settle({ kind: "unavailable" });
      finishPromise = Promise.resolve({ kind: "unavailable" });
      return finishPromise;
    }
    finishing = true;
    finishPromise = new Promise((resolve) => {
      waiters.push(resolve);
    });
    if (!sendText({ type: "finish" })) {
      finishPromise = Promise.resolve(outcome ?? { kind: "unavailable" });
      return finishPromise;
    }
    finalTimer = setTimeout(() => {
      finalTimer = null;
      if (outcome === null) failUnavailable();
    }, options.finalTimeoutMs ?? DICTATE_FINAL_TIMEOUT_MS);
    return finishPromise;
  }

  function cancel(): void {
    if (disposed) return;
    cancelled = true;
    if (outcome !== null) return;
    if (socket && opened && isOpenSocket(socket)) {
      try {
        socket.send(JSON.stringify({ type: "cancel" }));
      } catch {
        // Closing below is what the reader asked for.
      }
    }
    settle({ kind: "cancelled" });
  }

  function dispose(): void {
    if (disposed) return;
    disposed = true;
    const result = outcome ?? { kind: "cancelled" };
    if (outcome === null) outcome = result;
    clearTimers();
    closeSocket();
    gateFrames = [];
    pendingPcm = [];
    resolveWaiters(result);
  }

  return { start, sendPcm, finish, cancel, dispose };
}
