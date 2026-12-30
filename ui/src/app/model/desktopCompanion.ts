// Bridges the active Space page to the Neha Desktop companion (floating orb
// and unified Quick Ask bar). Keeps one authoritative Record: every message
// sent from the companion enters the Bot's real Chat via `message_send`, and
// its live reply stream is projected back to the companion bar.

import { createEffect, createSignal, onCleanup, untrack } from "solid-js";
import { type ChatState, liveActionSummary } from "@/pages/chat";
import type { Chat, Commands, InFlightMode, RecordEvent, VoiceModelOption } from "@/shared/api";
import {
  COMPANION_START_DICTATION_EVENT,
  COMPANION_START_VOICE_EVENT,
  type CompanionAttachment,
  type CompanionBot,
  type CompanionBotState,
  type CompanionCommand,
  type CompanionContextChip,
  type CompanionDictationResult,
  type CompanionHistoryTurn,
  type CompanionPendingKind,
  type CompanionReply,
  type CompanionSnapshotPayload,
  setDesktopVoicePreflight,
  spacePageBridge,
} from "@/shared/desktop";
import {
  dictationPolishEnabled,
  dictationVoiceChoice,
  setDictationVoiceChoice,
} from "@/shared/dictation";
import { ApiError, api } from "@/shared/http";
import { locale } from "@/shared/i18n";
import { isFeatureEnabled } from "@/shared/lib/flags";
import { actionLabel } from "@/shared/lib/tools";
import {
  clearVoiceCallFailure,
  currentVoiceSession,
  stopVoiceSession,
  voiceCallSummary,
} from "@/shared/voice";
import type { ShellState } from "./store";

const MAX_PENDING_RUN_EVENTS = 64;
const MAX_COMPANION_HISTORY = 3;
// The Companion may ask to start voice before the newly opened Chat's Composer
// has mounted. Re-dispatch the start event until it acknowledges, bounded so a
// Space without a listening Composer never retries forever.
const COMPANION_START_RETRY_MS = 20;
const COMPANION_START_TIMEOUT_MS = 500;

export interface DesktopCompanionDeps {
  commands: Commands;
  chatState: ChatState;
  shellState: ShellState;
  inFlightMode: () => InFlightMode;
  openChat: (chat: Chat, messageId?: string | null) => Promise<void> | void;
  openCompanionSettings: () => void;
}

/**
 * Copies a snapshot into plain JSON objects inside the reactive computation so
 * Solid tracks every nested field while stripping `createStore` `Proxy`
 * wrappers before crossing Electron's `contextBridge` `structuredClone`.
 */
function cloneForIpc<T>(value: T): T {
  return JSON.parse(JSON.stringify(value)) as T;
}

function decodeBase64File(attachment: CompanionAttachment): File | null {
  try {
    const binary = atob(attachment.base64);
    const bytes = new Uint8Array(binary.length);
    for (let idx = 0; idx < binary.length; idx += 1) {
      bytes[idx] = binary.charCodeAt(idx);
    }
    return new File([bytes], attachment.name, { type: attachment.mediaType });
  } catch {
    return null;
  }
}

function sanitizeSingleLine(value: string): string {
  return value
    .replace(/[\r\n]+/g, " ")
    .replace(/\s+/g, " ")
    .trim();
}

function sanitizeHeaderSegment(value: string): string {
  return sanitizeSingleLine(value).replace(/\]/g, ")");
}

function decodeBase64Blob(base64: string, mimeType: string): Blob | null {
  try {
    const binary = atob(base64);
    const bytes = new Uint8Array(binary.length);
    for (let idx = 0; idx < binary.length; idx += 1) {
      bytes[idx] = binary.charCodeAt(idx);
    }
    return new Blob([bytes], { type: mimeType });
  } catch {
    return null;
  }
}
/**
 * Formats Point-and-Chat dual-track accessibility context alongside the user's
 * message text so the Bot receives both cropped screenshots (uploaded as Files)
 * and structured app/window/text context in its real Chat Record.
 */
export function formatCompanionContextsPrompt(
  userText: string,
  contexts: readonly CompanionContextChip[] | undefined,
): string {
  const trimmed = userText.trim();
  if (!contexts || contexts.length === 0) return userText;
  const blocks: string[] = [];
  for (const chip of contexts) {
    const headerParts: string[] = [];
    for (const rawPart of [chip.appName, chip.windowTitle, chip.label]) {
      const part = sanitizeHeaderSegment(rawPart);
      if (part !== "" && !headerParts.includes(part)) {
        headerParts.push(part);
      }
    }
    const header = headerParts.length > 0 ? headerParts.join(" — ") : "Screen selection";
    const lines = [`[Screen context: ${header}]`];
    const normalizedUrl = chip.url ? sanitizeSingleLine(chip.url) : "";
    if (normalizedUrl !== "") lines.push(`URL: ${normalizedUrl}`);
    const normalizedText = chip.textPreview
      .replace(/\r\n?/g, "\n")
      .replace(/\n[ \t]*\n+/g, "\n")
      .trim();
    if (normalizedText !== "") {
      lines.push(normalizedText);
    }
    blocks.push(lines.join("\n"));
  }
  const prefix = blocks.join("\n\n");
  return trimmed ? `${prefix}\n\n${trimmed}` : prefix;
}

function botStateFor(
  chatState: ChatState,
  chatId: string | null,
): {
  state: CompanionBotState;
  waiting: number;
} {
  if (!chatId) return { state: "idle", waiting: 0 };
  let waiting = 0;
  for (const approval of Object.values(chatState.pending)) {
    if (approval.chat === chatId) waiting += 1;
  }
  for (const request of Object.values(chatState.requests)) {
    if (request.chat === chatId) waiting += 1;
  }
  for (const question of Object.values(chatState.questions)) {
    if (
      question.chat === chatId &&
      question.decision === null &&
      !question.expired &&
      !question.closed
    ) {
      waiting += 1;
    }
  }
  if (waiting > 0) return { state: "waiting", waiting };
  const runs = chatState.runs[chatId];
  const activeStates = runs ? Object.values(runs.active) : [];
  if (activeStates.some((phase) => phase === "running" || phase === "queued")) {
    return { state: "working", waiting: 0 };
  }
  if (chatState.unread[chatId]) return { state: "unread", waiting: 0 };
  return { state: "idle", waiting: 0 };
}

export interface DesktopCompanionController {
  onRecordEvent: (event: RecordEvent) => void;
}

export function installDesktopCompanion(deps: DesktopCompanionDeps): DesktopCompanionController {
  const [reply, setReply] = createSignal<CompanionReply | null>(null);
  const [history, setHistory] = createSignal<CompanionHistoryTurn[]>([]);
  const [dictation, setDictation] = createSignal<CompanionDictationResult | null>(null);
  let trackedRunId: string | null = null;
  let trackedChatId: string | null = null;
  let trackedBotId: string | null = null;
  let lastPromptSummary = "";
  let awaitingRunId = false;
  let pendingRunEvents: RecordEvent[] = [];
  let activeSend: { stopped: boolean } | null = null;
  const inFlightSends = new Map<string, { stopped: boolean }>();
  // A fresh identity per signed-in session keeps receipts from a send started
  // before sign-out from acting in the next session.
  let sessionToken = {};
  let dictationSeq = 0;
  let voiceStartSeq = 0;
  let lastCompanionSnapshot: CompanionSnapshotPayload | null = null;
  let dictationAbortController: AbortController | null = null;
  const pendingCompanionStarts = new Set<() => void>();
  const pendingVoiceStarts = new Set<() => void>();
  function cancelPendingVoiceStarts(): void {
    voiceStartSeq += 1;
    for (const cancel of pendingVoiceStarts) cancel();
    pendingVoiceStarts.clear();
  }
  onCleanup(() => {
    cancelPendingVoiceStarts();
    for (const cancel of pendingCompanionStarts) cancel();
    pendingCompanionStarts.clear();
  });

  function dispatchCompanionStart(eventName: string, botId: string): void {
    let settled = false;
    let attempts = 0;
    let timer: ReturnType<typeof setTimeout> | null = null;
    const isVoice = eventName === COMPANION_START_VOICE_EVENT;
    const cancel = () => {
      if (timer !== null) {
        clearTimeout(timer);
        timer = null;
      }
      settled = true;
      pendingCompanionStarts.delete(cancel);
      if (isVoice) pendingVoiceStarts.delete(cancel);
    };
    const finish = () => {
      if (settled) return;
      settled = true;
      if (timer !== null) {
        clearTimeout(timer);
        timer = null;
      }
      pendingCompanionStarts.delete(cancel);
      if (isVoice) pendingVoiceStarts.delete(cancel);
    };
    pendingCompanionStarts.add(cancel);
    if (isVoice) pendingVoiceStarts.add(cancel);
    const attempt = () => {
      if (settled) return;
      attempts += 1;
      window.dispatchEvent(new CustomEvent(eventName, { detail: { botId, onHandled: finish } }));
      if (settled) return;
      if (attempts * COMPANION_START_RETRY_MS >= COMPANION_START_TIMEOUT_MS) {
        finish();
        return;
      }
      timer = setTimeout(attempt, COMPANION_START_RETRY_MS);
    };
    attempt();
  }

  function findChatForBot(botId: string): Chat | null {
    return deps.chatState.chats.find((chat) => chat.bot === botId) ?? null;
  }

  function updateTrackedReply(
    updater: (current: CompanionReply | null) => CompanionReply | null,
  ): void {
    setReply((current) => updater(current));
  }

  function applyRecordEvent(event: RecordEvent): void {
    if (!trackedChatId) return;
    const data = (event.data ?? {}) as Record<string, unknown>;

    if (event.kind === "neha.action.started") {
      if (!trackedRunId || data.run !== trackedRunId) return;
      const tool = typeof data.tool === "string" ? data.tool : "";
      if (!tool) return;
      const server =
        typeof data.server === "string" && data.server.trim() !== "" ? data.server : null;
      const summary =
        liveActionSummary(tool, server, data.arguments) ?? actionLabel(tool, null, server !== null);
      if (!summary) return;
      updateTrackedReply((current) => {
        if (!current) return current;
        return {
          ...current,
          status: current.text ? "streaming" : "working",
          activity: summary,
          pendingKind: null,
        };
      });
      return;
    }

    if (event.kind === "neha.run.reply") {
      if (!trackedRunId || data.run !== trackedRunId) return;
      const content = typeof data.content === "string" ? data.content : "";
      if (!content) return;
      updateTrackedReply((current) => {
        if (!current) return current;
        return {
          ...current,
          status: "streaming",
          text: content,
          activity: null,
          pendingKind: null,
        };
      });
      return;
    }

    if (event.kind === "neha.message.added") {
      if (data.chat !== trackedChatId) return;
      const runId = typeof data.run === "string" ? data.run : null;
      if (!trackedRunId || runId !== trackedRunId) return;
      const text = typeof data.text === "string" ? data.text : "";
      const messageId = typeof data.message === "string" ? data.message : null;
      updateTrackedReply((current) => {
        if (!current) return current;
        return {
          ...current,
          status: "done",
          messageId: messageId ?? current.messageId,
          text: text || current.text,
          activity: null,
          pendingKind: null,
        };
      });
      return;
    }

    if (event.kind === "neha.run.finished") {
      if (!trackedRunId || data.run !== trackedRunId) return;
      const status = typeof data.status === "string" ? data.status : "";
      const cancelled = status === "cancelled";
      const failed = status === "failed";
      updateTrackedReply((current) => {
        if (!current) return current;
        if (cancelled) {
          if (current.text.trim() === "") return null;
          return {
            ...current,
            status: "done",
            activity: null,
            pendingKind: null,
            error: null,
          };
        }
        return {
          ...current,
          status: failed ? "error" : "done",
          activity: null,
          pendingKind: null,
          error: failed
            ? typeof data.error === "string" && data.error.trim() !== ""
              ? data.error.trim()
              : current.error || "Could not complete request."
            : current.error,
        };
      });
      return;
    }

    if (
      event.kind === "neha.run.waiting" &&
      trackedRunId !== null &&
      data.run === trackedRunId &&
      ((data.reason as string) === "control_request" || (data.reason as string) === "takeover")
    ) {
      updateTrackedReply((current) => {
        if (!current || current.status === "done" || current.status === "error") return current;
        return {
          ...current,
          status: "waiting",
          pendingKind: "control_request",
        };
      });
      return;
    }

    const pendingKind: CompanionPendingKind | null =
      event.kind === "neha.approval.requested"
        ? "approval"
        : event.kind === "neha.question.requested"
          ? "question"
          : event.kind === "neha.vault.requested"
            ? "credential"
            : null;
    if (
      pendingKind &&
      data.chat === trackedChatId &&
      !(typeof data.run === "string" && trackedRunId !== null && data.run !== trackedRunId)
    ) {
      updateTrackedReply((current) => {
        if (!current || current.status === "done" || current.status === "error") return current;
        return {
          ...current,
          status: "waiting",
          pendingKind,
        };
      });
    }
  }

  function handleRecordEvent(event: RecordEvent): void {
    if (!trackedChatId) return;
    if (awaitingRunId && trackedRunId === null) {
      if (pendingRunEvents.length < MAX_PENDING_RUN_EVENTS) {
        pendingRunEvents.push(event);
      }
      return;
    }
    applyRecordEvent(event);
  }

  async function ensureChatForBot(botId: string): Promise<Chat | null> {
    const existing = findChatForBot(botId);
    if (existing) return existing;
    try {
      const opened = await deps.commands.command("chat_open", { bot: botId });
      if (opened?.chat) return findChatForBot(botId) ?? opened.chat;
    } catch {
      // Caller reports unavailable chat.
    }
    return null;
  }

  async function handleSend(command: Extract<CompanionCommand, { type: "send" }>): Promise<void> {
    const send = { stopped: false };
    const sendSession = sessionToken;
    activeSend = send;
    inFlightSends.set(command.requestId, send);
    const abandoned = () => activeSend !== send || send.stopped;
    try {
      const bot = deps.chatState.bots.find((known) => known.id === command.botId);
      if (!bot) {
        setReply({
          requestId: command.requestId,
          botId: command.botId,
          chatId: null,
          messageId: null,
          status: "error",
          text: "",
          activity: null,
          pendingKind: null,
          error: "That Bot is no longer available in this Space.",
        });
        return;
      }
      const chat = await ensureChatForBot(bot.id);
      if (abandoned()) return;
      if (!chat) {
        setReply({
          requestId: command.requestId,
          botId: bot.id,
          chatId: null,
          messageId: null,
          status: "error",
          text: "",
          activity: null,
          pendingKind: null,
          error: "Unable to open this Bot's conversation.",
        });
        return;
      }

      const prior = reply();
      if (
        prior &&
        prior.status === "done" &&
        prior.botId === bot.id &&
        prior.requestId &&
        prior.text.trim() !== ""
      ) {
        const archived: CompanionHistoryTurn = {
          requestId: prior.requestId,
          botId: bot.id,
          prompt: lastPromptSummary,
          replyText: prior.text,
        };
        setHistory((prev) => {
          const sameBot = prev.filter(
            (item) => item.botId === bot.id && item.requestId !== archived.requestId,
          );
          return [...sameBot, archived].slice(-MAX_COMPANION_HISTORY);
        });
      } else if (prior && prior.botId !== bot.id) {
        setHistory([]);
      }

      const chipSummary =
        (command.contexts?.length ?? 0) > 0
          ? command.contexts?.[0]?.label || command.contexts?.[0]?.appName || "Screen selection"
          : "";
      lastPromptSummary = command.text.trim() || chipSummary;

      trackedChatId = chat.id;
      trackedBotId = bot.id;
      trackedRunId = null;
      awaitingRunId = true;
      pendingRunEvents = [];
      setReply({
        requestId: command.requestId,
        botId: bot.id,
        chatId: chat.id,
        messageId: null,
        status: "sending",
        text: "",
        activity: null,
        pendingKind: null,
        error: null,
      });

      try {
        const uploadedIds: string[] = [];
        for (const chip of command.contexts ?? []) {
          if (!chip.image) continue;
          const file = decodeBase64File(chip.image);
          if (!file) continue;
          const uploaded = await api.uploadFile(chat.id, file, file.name, file.type);
          if (abandoned()) return;
          uploadedIds.push(uploaded.id);
        }
        if (command.attachment) {
          const file = decodeBase64File(command.attachment);
          if (file) {
            const uploaded = await api.uploadFile(chat.id, file, file.name, file.type);
            if (abandoned()) return;
            uploadedIds.push(uploaded.id);
          }
        }
        if (abandoned()) return;
        const text = formatCompanionContextsPrompt(command.text, command.contexts);
        const result = await deps.commands.command("message_send", {
          chat: chat.id,
          text,
          ...(uploadedIds.length > 0 ? { file: uploadedIds[0], files: uploadedIds } : {}),
          in_flight_mode: deps.inFlightMode(),
          locale: locale(),
        });
        if (sendSession !== sessionToken) return;
        const run = result.targets[0]?.run;
        // A late receipt still owns its stop, even when a newer send owns the bar.
        if (send.stopped) {
          if (run) void deps.commands.command("run_stop", { run }).catch(() => {});
          return;
        }
        if (activeSend !== send) return;
        if (run) trackedRunId = run;
        setReply((current) => {
          if (!current || current.requestId !== command.requestId) return current;
          return {
            ...current,
            status: current.text ? "streaming" : "working",
            messageId: result.message ?? current.messageId,
          };
        });
        const buffered = pendingRunEvents;
        pendingRunEvents = [];
        awaitingRunId = false;
        for (const queued of buffered) {
          applyRecordEvent(queued);
        }
      } catch (reason) {
        if (activeSend !== send || send.stopped) return;
        setReply({
          requestId: command.requestId,
          botId: bot.id,
          chatId: chat.id,
          messageId: null,
          status: "error",
          text: "",
          activity: null,
          pendingKind: null,
          error: reason instanceof Error ? reason.message : "Could not send message.",
        });
      } finally {
        if (activeSend === send) {
          // Stop can arrive before the pending "sending" reply becomes visible.
          if (send.stopped) {
            setReply((current) => (current?.requestId === command.requestId ? null : current));
          }
          awaitingRunId = false;
          pendingRunEvents = [];
        }
      }
    } finally {
      if (inFlightSends.get(command.requestId) === send) {
        inFlightSends.delete(command.requestId);
      }
    }
  }

  function handleStopRun(command: Extract<CompanionCommand, { type: "stopRun" }>): void {
    const current = reply();
    const requestId = command.requestId ?? null;
    if (requestId) {
      const targetSend = inFlightSends.get(requestId);
      if (targetSend) targetSend.stopped = true;
      if (current?.requestId !== requestId) {
        return;
      }
    } else {
      for (const send of inFlightSends.values()) {
        send.stopped = true;
      }
    }
    const run = trackedRunId;
    if (run) {
      const runRequestId = current ? current.requestId : requestId;
      void deps.commands.command("run_stop", { run }).catch((reason) => {
        if (trackedRunId !== run) return;
        setReply((latest) => {
          if (
            !latest ||
            latest.requestId !== runRequestId ||
            latest.status === "done" ||
            latest.status === "error"
          ) {
            return latest;
          }
          return {
            ...latest,
            status: "error",
            activity: null,
            pendingKind: null,
            error: reason instanceof Error ? reason.message : "Could not stop request.",
          };
        });
      });
      return;
    }
    if (
      current &&
      (current.status === "sending" ||
        current.status === "working" ||
        current.status === "streaming")
    ) {
      setReply(
        current.text.trim() === ""
          ? null
          : { ...current, status: "done", activity: null, pendingKind: null },
      );
    }
  }

  function abortActiveDictation(requestId?: string): void {
    const current = untrack(() => dictation());
    if (requestId && current?.requestId && current.requestId !== requestId) return;
    dictationSeq += 1;
    const controller = dictationAbortController;
    dictationAbortController = null;
    controller?.abort();
    setDictation(null);
  }

  async function handleTranscribeDictation(
    command: Extract<CompanionCommand, { type: "transcribeDictation" }>,
  ): Promise<void> {
    const priorController = dictationAbortController;
    dictationAbortController = null;
    priorController?.abort();
    const seq = ++dictationSeq;
    const controller = new AbortController();
    dictationAbortController = controller;
    setDictation({
      requestId: command.requestId,
      status: "transcribing",
      text: "",
      error: null,
      errorKind: null,
      retryable: false,
    });

    try {
      const blob = decodeBase64Blob(command.audioBase64, command.mimeType);
      if (!blob || blob.size === 0) {
        if (seq === dictationSeq) {
          setDictation({
            requestId: command.requestId,
            status: "error",
            text: "",
            error: "Could not read recorded audio.",
            errorKind: "recording",
            retryable: false,
          });
        }
        return;
      }

      let config: Awaited<ReturnType<typeof api.voiceConfig>>;
      try {
        config = await api.voiceConfig();
      } catch (reason) {
        if (seq !== dictationSeq || controller.signal.aborted) return;
        const retryable = !(
          reason instanceof ApiError &&
          (reason.status === 401 || reason.status === 403)
        );
        setDictation({
          requestId: command.requestId,
          status: "error",
          text: "",
          error: reason instanceof Error ? reason.message : "Could not transcribe voice input.",
          errorKind: retryable ? "network" : "rejected",
          retryable,
        });
        return;
      }
      if (seq !== dictationSeq || controller.signal.aborted) return;

      // Companion Bar dictation posts recorded blobs to `/api/voice/transcribe`,
      // which rejects streaming-only Models (such as Deepgram Nova/Flux).
      const httpModels = config.available
        ? config.models.filter((model) => !model.streaming_only)
        : [];
      let choice: VoiceModelOption | null = null;
      if (httpModels.length > 0) {
        const saved = dictationVoiceChoice();
        if (saved) {
          choice =
            httpModels.find(
              (model) => model.provider_id === saved.providerId && model.model_id === saved.modelId,
            ) ?? null;
          // Only clear a saved preference if it is no longer present at all;
          // keep a valid streaming-only preference intact for the Space composer.
          if (
            !choice &&
            !config.models.some(
              (model) => model.provider_id === saved.providerId && model.model_id === saved.modelId,
            )
          ) {
            setDictationVoiceChoice(null);
          }
        }
        if (!choice && config.auto && !config.auto.streaming_only) {
          choice = config.auto;
        }
        if (!choice) choice = httpModels[0] ?? null;
      }
      if (httpModels.length === 0 || choice === null) {
        setDictation({
          requestId: command.requestId,
          status: "error",
          text: "",
          error: null,
          errorKind: "no-model",
          retryable: false,
        });
        return;
      }

      const chat = command.botId ? findChatForBot(command.botId)?.id : undefined;
      try {
        const result = await api.transcribeAudio(blob, {
          polish: dictationPolishEnabled(),
          durationMs: command.durationMs,
          provider: choice.provider_id,
          model: choice.model_id,
          ...(chat ? { chat } : {}),
          signal: controller.signal,
        });
        if (seq !== dictationSeq || controller.signal.aborted) return;
        const text = typeof result?.text === "string" ? result.text.trim() : "";
        if (text === "") {
          setDictation({
            requestId: command.requestId,
            status: "error",
            text: "",
            error: null,
            errorKind: "empty",
            retryable: true,
          });
          return;
        }
        setDictation({
          requestId: command.requestId,
          status: "done",
          text,
          error: null,
          errorKind: null,
          retryable: false,
        });
      } catch (reason) {
        if (seq !== dictationSeq || controller.signal.aborted) return;
        const isAuthFailure =
          reason instanceof ApiError && (reason.status === 401 || reason.status === 403);
        setDictation({
          requestId: command.requestId,
          status: "error",
          text: "",
          error: reason instanceof Error ? reason.message : "Could not transcribe voice input.",
          errorKind: isAuthFailure ? "rejected" : "upstream",
          retryable: !isAuthFailure,
        });
      }
    } finally {
      if (dictationAbortController === controller) {
        dictationAbortController = null;
      }
    }
  }

  function handleCommand(command: CompanionCommand): void {
    if (command.type === "send") {
      void handleSend(command);
      return;
    }
    if (command.type === "stopRun") {
      handleStopRun(command);
      return;
    }
    if (command.type === "transcribeDictation") {
      void handleTranscribeDictation(command);
      return;
    }
    if (command.type === "cancelDictation") {
      abortActiveDictation(command.requestId);
      return;
    }
    if (command.type === "clearHistory") {
      setHistory([]);
      clearVoiceCallFailure();
      const current = reply();
      if (!current || current.status === "done" || current.status === "error") {
        lastPromptSummary = "";
        if (current) setReply(null);
      }
      return;
    }
    if (command.type === "openSettings") {
      deps.openCompanionSettings();
      return;
    }
    if (command.type === "openChat") {
      const targetChat =
        (command.chatId ? deps.chatState.chats.find((chat) => chat.id === command.chatId) : null) ??
        findChatForBot(command.botId) ??
        (trackedChatId ? deps.chatState.chats.find((chat) => chat.id === trackedChatId) : null);
      if (targetChat) deps.openChat(targetChat, command.messageId ?? null);
      return;
    }
    if (command.type === "startVoice" || command.type === "startDictation") {
      const isVoice = command.type === "startVoice";
      const eventName = isVoice ? COMPANION_START_VOICE_EVENT : COMPANION_START_DICTATION_EVENT;
      if (isVoice) cancelPendingVoiceStarts();
      const startSeq = isVoice ? voiceStartSeq : 0;
      void (async () => {
        const chat = await ensureChatForBot(command.botId);
        if (isVoice && startSeq !== voiceStartSeq) return;
        if (chat) await deps.openChat(chat, null);
        if (isVoice && startSeq !== voiceStartSeq) return;
        if (deps.shellState.account === null) return;
        dispatchCompanionStart(eventName, command.botId);
      })();
      return;
    }
    if (command.type === "setVoiceMuted") {
      // The live session publishes its mute state to the voice summary, so the
      // snapshot effect updates the Bar without the shell reaching the Composer.
      currentVoiceSession()?.setMuted(command.muted);
      return;
    }
    if (command.type === "stopVoice") {
      // Stopping the call leaves the Bot's Run and any waiting Card alone;
      // the Composer closes the Dock through the session's normal onClose.
      cancelPendingVoiceStarts();
      cancelVoicePreflight();
      stopVoiceSession();
    }
  }

  // Clear companion reply state immediately on sign-out so private replies
  // never linger in the floating bar after the session ends.
  createEffect(
    () => deps.shellState.account === null,
    (signedOut) => {
      if (!signedOut) return;
      sessionToken = {};
      cancelPendingVoiceStarts();
      activeSend = null;
      inFlightSends.clear();
      trackedRunId = null;
      trackedChatId = null;
      trackedBotId = null;
      awaitingRunId = false;
      pendingRunEvents = [];
      lastPromptSummary = "";
      for (const cancel of pendingCompanionStarts) cancel();
      pendingCompanionStarts.clear();
      abortActiveDictation();
      cancelVoicePreflight();
      stopVoiceSession();
      clearVoiceCallFailure();
      setReply(null);
      setHistory([]);
    },
  );

  // Subscribe to commands relayed from the desktop companion windows.
  createEffect(
    () => spacePageBridge()?.onCompanionCommand,
    (subscribe) => {
      if (subscribe === undefined) return;
      return subscribe((command) => handleCommand(command));
    },
  );

  // Let a Space page ask the shell to settle call ownership before it opens
  // the microphone: the shell stops the previous Space's call first. A newer
  // start (or a shell stopVoice) cancels an older pending grant.
  let pendingVoicePreflight: { resolve: (allowed: boolean) => void } | null = null;
  let voicePreflightGranted = false;
  const settleVoicePreflight = (allowed: boolean) => {
    const pending = pendingVoicePreflight;
    pendingVoicePreflight = null;
    if (allowed) voicePreflightGranted = true;
    pending?.resolve(allowed);
  };
  const reportInactiveVoice = () => {
    if (lastCompanionSnapshot === null || voiceCallSummary().active) return;
    const bridge = spacePageBridge();
    const report = bridge?.reportCompanionSnapshot;
    if (typeof report !== "function") return;
    const snapshot = cloneForIpc({
      ...lastCompanionSnapshot,
      voice: {
        active: false,
        botId: null,
        phase: "idle",
        muted: false,
        canVoice: lastCompanionSnapshot.voice?.canVoice ?? true,
        canDictate: lastCompanionSnapshot.voice?.canDictate ?? true,
      },
    });
    try {
      void Promise.resolve(report.call(bridge, snapshot)).catch(() => {});
    } catch {
      // A synchronous bridge failure must not break a reactive cleanup.
    }
  };
  const cancelVoicePreflight = (reportInactive = true) => {
    const hadReservation = pendingVoicePreflight !== null || voicePreflightGranted;
    settleVoicePreflight(false);
    voicePreflightGranted = false;
    if (reportInactive && hadReservation) reportInactiveVoice();
  };
  const releaseVoicePreflight = () => {
    cancelVoicePreflight(false);
    voicePreflightGranted = false;
    reportInactiveVoice();
  };
  setDesktopVoicePreflight((botId) => {
    const bridge = spacePageBridge();
    const report = bridge?.reportCompanionSnapshot;
    if (typeof report !== "function") return null;
    if (lastCompanionSnapshot === null) return null;
    cancelVoicePreflight(false);
    const base = lastCompanionSnapshot;
    const snapshot = cloneForIpc({
      ...base,
      voiceStart: true,
      voice: {
        active: true,
        botId: botId || base.voice?.botId || null,
        phase: "starting",
        muted: false,
        canVoice: base.voice?.canVoice ?? true,
        canDictate: base.voice?.canDictate ?? true,
      },
    });
    return new Promise<boolean>((resolve) => {
      const pending = { resolve };
      pendingVoicePreflight = pending;
      const settle = (allowed: boolean) => {
        if (pendingVoicePreflight !== pending) return;
        settleVoicePreflight(allowed);
      };
      try {
        Promise.resolve(report.call(bridge, snapshot)).then(
          () => settle(true),
          () => {
            settle(false);
            reportInactiveVoice();
          },
        );
      } catch {
        settle(false);
        reportInactiveVoice();
      }
    });
  }, releaseVoicePreflight);
  onCleanup(() => {
    cancelVoicePreflight();
    setDesktopVoicePreflight(null);
  });

  // Push live Bot roster, waiting indicators, voice capabilities, and active
  // companion reply updates to the desktop shell whenever Space state changes.
  createEffect(
    () => {
      const signedIn = deps.shellState.account !== null;
      const bots: CompanionBot[] = signedIn
        ? deps.chatState.bots.map((bot) => {
            const chat = deps.chatState.chats.find((candidate) => candidate.bot === bot.id) ?? null;
            const chatId = chat?.id ?? bot.chat ?? null;
            const { state, waiting } = botStateFor(deps.chatState, chatId);
            return {
              id: bot.id,
              name: bot.name,
              picture: bot.picture ?? null,
              state,
              waiting,
              primary: bot.primary === true,
              chatId,
            };
          })
        : [];
      const currentReply = signedIn ? reply() : null;
      const currentHistory = signedIn ? history() : [];
      const currentDictation = signedIn ? dictation() : null;
      // Track WS connection revision so voice capabilities refresh once hello lands.
      if (typeof deps.commands.connectionRevision === "function") {
        deps.commands.connectionRevision();
      }
      const canDictate =
        typeof deps.commands.supportsVoiceInput === "function" &&
        deps.commands.supportsVoiceInput();
      const canVoice =
        typeof deps.commands.supportsVoiceSession === "function" &&
        deps.commands.supportsVoiceSession() &&
        isFeatureEnabled(deps.shellState.featureFlags, "voice_realtime");
      const liveVoice = voiceCallSummary();
      const voiceFailed = signedIn && liveVoice.phase === "failed";
      const voiceActive =
        liveVoice.active && liveVoice.phase !== "failed" && liveVoice.phase !== "closed";
      const voiceChat =
        voiceActive && liveVoice.chatId !== null
          ? (deps.chatState.chats.find((chat) => chat.id === liveVoice.chatId) ?? null)
          : null;
      const voiceBotId = voiceActive
        ? voiceChat?.bot ||
          deps.chatState.activeChat?.bot ||
          deps.chatState.activeBot?.id ||
          trackedBotId
        : trackedBotId;
      const snapshot: CompanionSnapshotPayload = {
        signedIn,
        bots,
        reply: currentReply,
        history: currentHistory,
        dictation: currentDictation,
        voice: {
          active: voiceActive,
          botId: voiceBotId,
          phase: voiceActive ? liveVoice.phase : voiceFailed ? "failed" : "idle",
          muted: voiceActive ? liveVoice.muted : false,
          canVoice,
          canDictate,
        },
      };
      return cloneForIpc(snapshot);
    },
    (snapshot) => {
      lastCompanionSnapshot = snapshot;
      voicePreflightGranted = false;
      const bridge = spacePageBridge();
      const report = bridge?.reportCompanionSnapshot;
      if (typeof report !== "function") return;
      try {
        void Promise.resolve(untrack(() => report.call(bridge, snapshot))).catch(() => {});
      } catch {
        // Never allow a synchronous desktop bridge / structuredClone error to
        // escape createEffect and halt Solid's reactive graph.
      }
    },
  );

  return { onRecordEvent: handleRecordEvent };
}
