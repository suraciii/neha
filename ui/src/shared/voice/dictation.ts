import { createSignal } from "solid-js";
import {
  closeDictationAudioContext,
  createDictationRecorder,
  type DictationRecorder,
  dictationVoiceChoice,
  openDictationAudioContext,
  setDictationVoiceChoice,
} from "@/shared/dictation";
import { ApiError, api, type VoiceModelOption } from "@/shared/http";
import { claimAudioChannel } from "./coordinator";
import {
  createStreamingDictation,
  type StreamingDictationOutcome,
  type StreamingDictationSession,
  type StreamingDictationSocket,
} from "./streamingDictation";

// One dictation visit: speak, transcribe, insert at the caret. The controller
// owns the recording and transcription lifecycle so Chat and Board share the
// same generation guards, retained-Blob retries, and silence interception.

export type DictationPhase = "idle" | "starting" | "recording" | "transcribing" | "failed";

export type DictationFailureKind =
  | "no-model"
  | "network"
  | "rate-limited"
  | "upstream"
  | "rejected"
  | "unsupported"
  | "permission"
  | "recording"
  | "silent"
  | "empty";

export interface DictationFailure {
  kind: DictationFailureKind;
  message?: string;
  retryable: boolean;
}

export interface DictationOptions {
  // Whether this Space advertised voice input. An older Space hides the flow.
  voiceSupported: () => boolean;
  polishEnabled: () => boolean;
  chatId?: () => string | undefined;
  onInsert: (text: string, info: { rawText: string; polished: boolean }) => void;
  onStatus?: (kind: "notice" | "cleared") => void;
  // Test seam for the streaming dictate socket; production uses WebSocket.
  createDictateSocket?: (url: string) => StreamingDictationSocket;
}

export interface DictationController {
  phase: () => DictationPhase;
  partial: () => string;
  elapsedMs: () => number;
  level: () => number;
  locked: () => boolean;
  failure: () => DictationFailure | null;
  retryPending: () => boolean;
  start: () => Promise<void>;
  stop: () => Promise<void>;
  cancel: () => Promise<void>;
  retry: () => Promise<void>;
  dismiss: () => void;
  toggle: () => Promise<void>;
  lock: () => void;
  unlock: () => void;
  dispose: () => void;
}

interface PendingTake {
  blob: Blob;
  durationMs: number;
  mimeType: string;
  provider?: string;
  model?: string;
  streamingOnly?: boolean;
  httpFallbackProvider?: string;
  httpFallbackModel?: string;
}

// The generation guard every async step checks before it writes state or
// inserts text, so a late answer from a cancelled visit is dropped.
export function isCurrentGeneration(generation: number, activeGeneration: number): boolean {
  return generation === activeGeneration;
}

function isAbortError(error: unknown): boolean {
  return (
    typeof error === "object" &&
    error !== null &&
    "name" in error &&
    (error as { name?: unknown }).name === "AbortError"
  );
}

function classifyRequestError(error: unknown): DictationFailure {
  if (error instanceof ApiError) {
    if (error.status === 429) return { kind: "rate-limited", retryable: true };
    if (error.status >= 500) return { kind: "upstream", retryable: true };
    if (error.status === 401 || error.status === 403) {
      return { kind: "rejected", retryable: false };
    }
    return { kind: "rejected", retryable: true };
  }
  return { kind: "network", retryable: true };
}

function recorderFailureKind(error: unknown): DictationFailureKind {
  if (typeof error === "object" && error !== null && "kind" in error) {
    const kind = (error as { kind?: unknown }).kind;
    if (
      kind === "unsupported" ||
      kind === "permission" ||
      kind === "recording" ||
      kind === "silent"
    ) {
      return kind;
    }
  }
  return "recording";
}

const activeDictations = new Set<symbol>();

/** Whether any mounted dictation controller is active or holding a retryable take. */
export function hasActiveDictation(): boolean {
  return activeDictations.size > 0;
}

export function createDictation(options: DictationOptions): DictationController {
  const [phase, setPhaseSignal] = createSignal<DictationPhase>("idle");
  const [partial, setPartialSignal] = createSignal("");
  const [elapsedMs, setElapsedMs] = createSignal(0);
  const [level, setLevel] = createSignal(0);
  const [locked, setLocked] = createSignal(false);
  const [failure, setFailure] = createSignal<DictationFailure | null>(null);
  const [pending, setPendingSignal] = createSignal<PendingTake | null>(null);

  let disposed = false;
  let currentPhase: DictationPhase = "idle";
  let currentPending: PendingTake | null = null;
  const activeToken = Symbol("dictation");
  const syncActive = () => {
    const activePhase =
      currentPhase === "starting" ||
      currentPhase === "recording" ||
      currentPhase === "transcribing";
    if (!disposed && (activePhase || currentPending !== null)) {
      activeDictations.add(activeToken);
    } else {
      activeDictations.delete(activeToken);
    }
  };
  let releaseAudioChannel: (() => void) | null = null;
  const releaseDictationChannel = () => {
    releaseAudioChannel?.();
    releaseAudioChannel = null;
  };
  const claimDictationChannel = () => {
    releaseDictationChannel();
    releaseAudioChannel = claimAudioChannel("dictation", () => {
      // Read-aloud, a file player, or a live call took the audio channel:
      // discard this dictation instead of recording or transcribing alongside.
      void cancel();
    });
  };
  const setPhase = (next: DictationPhase) => {
    currentPhase = next;
    setPhaseSignal(next);
    if (next === "idle" || next === "failed") releaseDictationChannel();
    syncActive();
  };
  const setPending = (next: PendingTake | null) => {
    currentPending = next;
    setPendingSignal(next);
    syncActive();
  };
  let generation = 0;
  let recorder: DictationRecorder | null = null;
  let streaming: StreamingDictationSession | null = null;
  let abortController: AbortController | null = null;
  let elapsedTimer: ReturnType<typeof setInterval> | null = null;
  let startedAt = 0;
  let pendingStop = false;
  let selectedProvider: string | undefined;
  let selectedModel: string | undefined;
  let selectedStreamingOnly = false;
  let httpFallbackProvider: string | undefined;
  let httpFallbackModel: string | undefined;
  const clearSelectedModels = () => {
    selectedProvider = undefined;
    selectedModel = undefined;
    selectedStreamingOnly = false;
    httpFallbackProvider = undefined;
    httpFallbackModel = undefined;
  };
  // Primed inside the tap's gesture stack before the first await, then handed
  // to the recorder (which closes it) or closed here when recording never
  // starts. It is never left suspended or dangling.
  let primedAudioContext: AudioContext | null = null;

  const isCurrent = (activeGeneration: number) =>
    !disposed && isCurrentGeneration(activeGeneration, generation);

  const notify = (kind: "notice" | "cleared") => options.onStatus?.(kind);

  const releasePrimedAudioContext = () => {
    const context = primedAudioContext;
    primedAudioContext = null;
    closeDictationAudioContext(context);
  };

  const stopStreaming = (dispose: boolean) => {
    const active = streaming;
    streaming = null;
    if (!active) return;
    try {
      if (dispose) active.dispose();
      else active.cancel();
    } catch {
      // A closing socket is best effort.
    }
  };

  const completeWithText = (text: string, rawText: string, polished: boolean) => {
    setPending(null);
    clearSelectedModels();
    setFailure(null);
    setLocked(false);
    setElapsedMs(0);
    setLevel(0);
    setPartialSignal("");
    setPhase("idle");
    notify("cleared");
    options.onInsert(text, { rawText, polished });
  };

  const failEmpty = (canRetry = true) => {
    if (!canRetry) {
      setPending(null);
      clearSelectedModels();
    }
    setPhase("failed");
    setFailure({ kind: "empty", retryable: canRetry });
    setLocked(false);
    setPartialSignal("");
    notify("notice");
  };

  const clearElapsedTimer = () => {
    if (elapsedTimer !== null) {
      clearInterval(elapsedTimer);
      elapsedTimer = null;
    }
  };

  const startElapsedTimer = (activeGeneration: number) => {
    clearElapsedTimer();
    startedAt = Date.now();
    setElapsedMs(0);
    elapsedTimer = setInterval(() => {
      if (!isCurrent(activeGeneration) || phase() !== "recording") return;
      setElapsedMs(Math.max(0, Date.now() - startedAt));
    }, 100);
  };

  async function runTranscription(record: PendingTake, activeGeneration: number) {
    if (!isCurrent(activeGeneration)) return;
    setFailure(null);
    setPhase("transcribing");
    setPartialSignal("");
    setLevel(0);
    const controller = new AbortController();
    abortController = controller;
    const chat = options.chatId?.();
    try {
      const result = await api.transcribeAudio(record.blob, {
        polish: options.polishEnabled(),
        durationMs: record.durationMs,
        ...(record.provider === undefined ? {} : { provider: record.provider }),
        ...(record.model === undefined ? {} : { model: record.model }),
        ...(chat === undefined || chat === "" ? {} : { chat }),
        signal: controller.signal,
      });
      if (!isCurrent(activeGeneration) || controller.signal.aborted) return;
      if (abortController === controller) abortController = null;
      const text = typeof result?.text === "string" ? result.text : "";
      const rawText = typeof result?.raw_text === "string" ? result.raw_text : text;
      if (text.trim() === "") {
        failEmpty();
        return;
      }
      completeWithText(text, rawText, text !== rawText);
    } catch (error) {
      if (abortController === controller) abortController = null;
      if (!isCurrent(activeGeneration) || controller.signal.aborted || isAbortError(error)) {
        return;
      }
      const next = classifyRequestError(error);
      if (!next.retryable) {
        setPending(null);
        clearSelectedModels();
      }
      setPhase("failed");
      setFailure(next);
      setLocked(false);
      setLevel(0);
      setPartialSignal("");
      notify("notice");
    }
  }

  function startStreaming(activeGeneration: number) {
    stopStreaming(true);
    const createSocket = options.createDictateSocket;
    if (createSocket === undefined && typeof WebSocket !== "function") return;
    try {
      const chat = options.chatId?.();
      const session = createStreamingDictation({
        ...(selectedProvider === undefined ? {} : { sttProvider: selectedProvider }),
        ...(selectedModel === undefined ? {} : { sttModel: selectedModel }),
        ...(chat === undefined || chat === "" ? {} : { chat }),
        polish: options.polishEnabled(),
        ...(createSocket === undefined ? {} : { createSocket }),
        onPartial: (text) => {
          if (!isCurrent(activeGeneration) || phase() !== "recording") return;
          setPartialSignal(text);
        },
      });
      streaming = session;
      session.start();
    } catch {
      streaming = null;
    }
  }

  function classifyStreamingError(code: string): DictationFailure {
    const normalized = code.trim().toLowerCase();
    if (normalized === "no_model" || normalized === "no-model") {
      return { kind: "no-model", retryable: false };
    }
    if (normalized === "rate_limited" || normalized === "rate-limited" || normalized === "quota") {
      return { kind: "rate-limited", retryable: true };
    }
    if (
      normalized === "unauthorized" ||
      normalized === "forbidden" ||
      normalized === "not_found" ||
      normalized === "cancelled" ||
      normalized === "rejected"
    ) {
      return { kind: "rejected", retryable: false };
    }
    if (normalized === "unsupported") return { kind: "unsupported", retryable: false };
    if (normalized === "invalid_argument" || normalized === "bad_request") {
      return { kind: "rejected", retryable: false };
    }
    if (normalized === "empty") return { kind: "empty", retryable: true };
    return { kind: "upstream", retryable: true };
  }

  function failStreaming(
    error: Extract<StreamingDictationOutcome, { kind: "error" }>,
    canRetryHttp: boolean,
  ) {
    // Keep the recorded Blob only when a manual POST Retry can plausibly
    // succeed; authorization/validation failures or streaming-only Models
    // without an HTTP fallback cannot be retried via POST.
    const classified = classifyStreamingError(error.code);
    const next: DictationFailure = canRetryHttp ? classified : { ...classified, retryable: false };
    if (!next.retryable) {
      setPending(null);
      clearSelectedModels();
    }
    setPhase("failed");
    setFailure(next);
    setLocked(false);
    setLevel(0);
    setPartialSignal("");
    notify("notice");
  }

  async function finishTranscription(record: PendingTake, activeGeneration: number) {
    const active = streaming;
    let outcome: StreamingDictationOutcome | null = null;
    if (active !== null) {
      try {
        outcome = await active.finish();
      } catch {
        outcome = { kind: "unavailable" };
      } finally {
        if (streaming === active) streaming = null;
      }
    }
    if (!isCurrent(activeGeneration)) return;
    setPartialSignal("");
    const canRetryHttp = !record.streamingOnly || Boolean(record.httpFallbackProvider);
    if (outcome?.kind === "final") {
      if (outcome.text.trim() === "") {
        failEmpty(canRetryHttp);
        return;
      }
      completeWithText(outcome.text, outcome.rawText || outcome.text, outcome.polished);
      return;
    }
    if (outcome?.kind === "empty") {
      failEmpty(canRetryHttp);
      return;
    }
    if (outcome?.kind === "error" && !outcome.recoverable) {
      failStreaming(outcome, canRetryHttp);
      return;
    }
    if (outcome?.kind === "cancelled") return;
    // A recoverable error, a closed/unavailable socket, or no streaming
    // attempt at all keeps the recorded Blob and uses the existing POST path
    // ONLY when an HTTP-capable transcription Model exists. Streaming-only
    // Models (e.g. Deepgram Nova/Flux) are rejected by `/api/voice/transcribe`.
    if (!canRetryHttp) {
      setPending(null);
      clearSelectedModels();
      setPhase("failed");
      setFailure(
        outcome?.kind === "error"
          ? { ...classifyStreamingError(outcome.code), retryable: false }
          : { kind: "upstream", retryable: false },
      );
      setLocked(false);
      setLevel(0);
      notify("notice");
      return;
    }
    const httpRecord: PendingTake = record.streamingOnly
      ? {
          ...record,
          provider: record.httpFallbackProvider,
          model: record.httpFallbackModel,
          streamingOnly: false,
        }
      : record;
    setPending(httpRecord);
    await runTranscription(httpRecord, activeGeneration);
  }

  async function start(): Promise<void> {
    if (disposed) return;
    const current = phase();
    if (current === "starting" || current === "recording" || current === "transcribing") return;
    stopStreaming(true);
    clearElapsedTimer();
    pendingStop = false;
    setPending(null);
    setFailure(null);
    setElapsedMs(0);
    setLevel(0);
    setPartialSignal("");
    setLocked(false);
    setPhase("idle");
    notify("cleared");

    if (!options.voiceSupported()) {
      setFailure({ kind: "unsupported", retryable: false });
      notify("notice");
      return;
    }

    // Claiming the channel silences read-aloud and file audio before the
    // microphone opens; another channel claiming later cancels this visit.
    claimDictationChannel();
    // Priming happens synchronously in the gesture stack, before the config
    // read or any permission prompt can let the autoplay gesture expire.
    primedAudioContext = openDictationAudioContext();
    const activeGeneration = ++generation;
    setPhase("starting");

    let config: Awaited<ReturnType<typeof api.voiceConfig>>;
    try {
      config = await api.voiceConfig();
    } catch (error) {
      if (!isCurrent(activeGeneration)) return;
      releasePrimedAudioContext();
      setPhase("idle");
      setLocked(false);
      setFailure(classifyRequestError(error));
      notify("notice");
      return;
    }
    if (!isCurrent(activeGeneration)) return;

    let choice: VoiceModelOption | null = null;
    if (config.available && config.models.length > 0) {
      const saved = dictationVoiceChoice();
      if (saved) {
        choice =
          config.models.find(
            (model) => model.provider_id === saved.providerId && model.model_id === saved.modelId,
          ) ?? null;
        if (!choice) setDictationVoiceChoice(null);
      }
      if (!choice) choice = config.auto ?? config.models[0] ?? null;
    }
    if (!config.available || config.models.length === 0 || choice === null) {
      // Refuse before touching the microphone: no Model means no recording.
      releasePrimedAudioContext();
      setPhase("idle");
      setLocked(false);
      setFailure({ kind: "no-model", retryable: false });
      notify("notice");
      return;
    }

    selectedProvider = choice.provider_id;
    selectedModel = choice.model_id;
    selectedStreamingOnly = Boolean(choice.streaming_only);
    const httpFallback = selectedStreamingOnly
      ? config.auto && !config.auto.streaming_only
        ? config.auto
        : (config.models.find((model) => !model.streaming_only) ?? null)
      : null;
    httpFallbackProvider = httpFallback?.provider_id;
    httpFallbackModel = httpFallback?.model_id;
    const primed = primedAudioContext;
    primedAudioContext = null;
    let activeRecorder: DictationRecorder;
    try {
      activeRecorder = createDictationRecorder({
        ...(primed === null ? {} : { audioContext: primed }),
        onLevel: (value) => {
          if (!isCurrent(activeGeneration)) return;
          if (phase() === "recording") setLevel(value);
        },
        onPcm: (pcm) => {
          if (!isCurrent(activeGeneration) || phase() !== "recording") return;
          streaming?.sendPcm(pcm);
        },
        onInterrupted: (failure) => {
          if (!isCurrent(activeGeneration) || recorder !== activeRecorder) return;
          if (phase() !== "recording") return;
          if (failure === null) {
            // The microphone track ended (for example it was unplugged):
            // finish the take through the normal stop path so usable speech
            // still transcribes and a silent take gets its calm notice.
            void stop();
            return;
          }
          void (async () => {
            if (recorder === activeRecorder) recorder = null;
            clearElapsedTimer();
            stopStreaming(false);
            clearSelectedModels();
            setPartialSignal("");
            setLevel(0);
            setLocked(false);
            setPhase("failed");
            setFailure({ kind: "recording", retryable: true });
            notify("notice");
            try {
              await activeRecorder.cancel();
            } catch {
              // Releasing an interrupted recorder is best effort.
            }
          })();
        },
      });
    } catch {
      closeDictationAudioContext(primed);
      clearSelectedModels();
      setPhase("idle");
      setLocked(false);
      setFailure({ kind: "recording", retryable: true });
      notify("notice");
      return;
    }
    recorder = activeRecorder;
    try {
      await activeRecorder.start();
    } catch (error) {
      if (recorder === activeRecorder) recorder = null;
      if (!isCurrent(activeGeneration)) {
        void activeRecorder.cancel();
        return;
      }
      void activeRecorder.cancel();
      clearSelectedModels();
      const kind = recorderFailureKind(error);
      setPhase("idle");
      setLevel(0);
      setLocked(false);
      setFailure({ kind, retryable: kind === "recording" });
      notify("notice");
      return;
    }
    if (!isCurrent(activeGeneration)) {
      if (recorder === activeRecorder) recorder = null;
      void activeRecorder.cancel();
      return;
    }
    setPhase("recording");
    startElapsedTimer(activeGeneration);
    if (activeRecorder.pcmAvailable !== false) startStreaming(activeGeneration);
    if (pendingStop) {
      pendingStop = false;
      await stop();
    }
  }

  async function stop(): Promise<void> {
    if (disposed) return;
    const current = phase();
    if (current === "starting") {
      pendingStop = true;
      return;
    }
    if (current !== "recording") return;
    const activeGeneration = generation;
    const activeRecorder = recorder;
    if (!activeRecorder) {
      stopStreaming(false);
      setPartialSignal("");
      setPhase("idle");
      return;
    }
    clearElapsedTimer();
    setLocked(false);
    setPhase("transcribing");
    setPartialSignal("");
    let take: Awaited<ReturnType<DictationRecorder["stop"]>>;
    try {
      take = await activeRecorder.stop();
    } catch {
      if (recorder === activeRecorder) recorder = null;
      stopStreaming(false);
      if (!isCurrent(activeGeneration)) return;
      setPhase("idle");
      setLevel(0);
      clearSelectedModels();
      setFailure({ kind: "recording", retryable: true });
      notify("notice");
      return;
    }
    if (recorder === activeRecorder) recorder = null;
    if (!isCurrent(activeGeneration)) {
      stopStreaming(true);
      return;
    }
    setLevel(0);
    setElapsedMs(take.durationMs);
    if (take.silent) {
      // A silent take never becomes a request and never keeps a Blob to retry.
      stopStreaming(false);
      clearSelectedModels();
      setPending(null);
      setPartialSignal("");
      setPhase("idle");
      setFailure({ kind: "silent", retryable: false });
      notify("notice");
      return;
    }
    const record: PendingTake = {
      blob: take.blob,
      durationMs: take.durationMs,
      mimeType: take.mimeType,
      ...(selectedProvider === undefined ? {} : { provider: selectedProvider }),
      ...(selectedModel === undefined ? {} : { model: selectedModel }),
      ...(selectedStreamingOnly ? { streamingOnly: true } : {}),
      ...(httpFallbackProvider === undefined ? {} : { httpFallbackProvider }),
      ...(httpFallbackModel === undefined ? {} : { httpFallbackModel }),
    };
    setPending(record);
    await finishTranscription(record, activeGeneration);
  }

  async function retry(): Promise<void> {
    if (disposed) return;
    const record = pending();
    if (record === null || phase() !== "failed") return;
    if (record.streamingOnly) {
      if (!record.httpFallbackProvider) {
        setPending(null);
        clearSelectedModels();
        setFailure({ kind: "upstream", retryable: false });
        notify("notice");
        return;
      }
      const fallbackRecord: PendingTake = {
        ...record,
        provider: record.httpFallbackProvider,
        model: record.httpFallbackModel,
        streamingOnly: false,
      };
      setPending(fallbackRecord);
      stopStreaming(true);
      setPartialSignal("");
      await runTranscription(fallbackRecord, generation);
      return;
    }
    stopStreaming(true);
    setPartialSignal("");
    await runTranscription(record, generation);
  }

  async function cancel(): Promise<void> {
    if (disposed) return;
    generation += 1;
    clearElapsedTimer();
    pendingStop = false;
    stopStreaming(false);
    setPartialSignal("");
    const controller = abortController;
    abortController = null;
    controller?.abort();
    releasePrimedAudioContext();
    const activeRecorder = recorder;
    recorder = null;
    clearSelectedModels();
    setPending(null);
    setFailure(null);
    setLevel(0);
    setElapsedMs(0);
    setLocked(false);
    setPhase("idle");
    notify("cleared");
    if (activeRecorder) {
      try {
        await activeRecorder.cancel();
      } catch {
        // Releasing a discarded take is best effort.
      }
    }
  }

  function dismiss(): void {
    if (disposed) return;
    stopStreaming(true);
    setPartialSignal("");
    setPending(null);
    clearSelectedModels();
    if (phase() === "failed" || phase() === "idle") setPhase("idle");
    setFailure(null);
    setLevel(0);
    setLocked(false);
    notify("cleared");
  }

  async function toggle(): Promise<void> {
    if (disposed) return;
    const current = phase();
    if (current === "recording") {
      await stop();
      return;
    }
    if (current === "transcribing") {
      await cancel();
      return;
    }
    if (current === "starting") return;
    await start();
  }

  function lock(): void {
    if (disposed) return;
    if (phase() === "recording" || phase() === "starting") setLocked(true);
  }

  function unlock(): void {
    if (disposed) return;
    setLocked(false);
  }

  function dispose(): void {
    if (disposed) return;
    disposed = true;
    activeDictations.delete(activeToken);
    releaseDictationChannel();
    generation += 1;
    clearElapsedTimer();
    pendingStop = false;
    stopStreaming(true);
    const controller = abortController;
    abortController = null;
    controller?.abort();
    releasePrimedAudioContext();
    const activeRecorder = recorder;
    recorder = null;
    clearSelectedModels();
    // The owning component is unmounting, so no reactive write runs inside its
    // cleanup scope; every async result is dropped by the disposed guard.
    if (activeRecorder) {
      try {
        activeRecorder.dispose();
      } catch {
        // The page is going away; the recorder is best effort.
      }
    }
  }

  return {
    phase,
    partial,
    elapsedMs,
    level,
    locked,
    failure,
    retryPending: () => phase() === "failed" && pending() !== null,
    start,
    stop,
    cancel,
    retry,
    dismiss,
    toggle,
    lock,
    unlock,
    dispose,
  };
}
