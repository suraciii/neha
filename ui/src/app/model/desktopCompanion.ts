// Bridges the active Space page to the Neha Desktop companion (floating orb
// and unified Quick Ask bar). Keeps one authoritative Record: every message
// sent from the companion enters the Bot's real Chat via `message_send`, and
// its live reply stream is projected back to the companion bar.

import { createEffect, createSignal, untrack } from "solid-js";

import type { ChatState } from "@/pages/chat";
import { api, type Chat, type Commands, type InFlightMode, type RecordEvent } from "@/shared/api";
import {
  COMPANION_START_DICTATION_EVENT,
  COMPANION_START_VOICE_EVENT,
  type CompanionAttachment,
  type CompanionBot,
  type CompanionBotState,
  type CompanionCommand,
  type CompanionPendingKind,
  type CompanionReply,
  spacePageBridge,
} from "@/shared/desktop";
import { locale } from "@/shared/i18n";
import { isFeatureEnabled } from "@/shared/lib/flags";
import type { ShellState } from "./store";

export interface DesktopCompanionDeps {
  commands: Commands;
  chatState: ChatState;
  shellState: ShellState;
  inFlightMode: () => InFlightMode;
  openChat: (chat: Chat, messageId?: string | null) => Promise<void> | void;
  openCompanionSettings: () => void;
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
  let trackedRunId: string | null = null;
  let trackedChatId: string | null = null;
  let trackedBotId: string | null = null;

  function findChatForBot(botId: string): Chat | null {
    return deps.chatState.chats.find((chat) => chat.bot === botId) ?? null;
  }

  function updateTrackedReply(
    updater: (current: CompanionReply | null) => CompanionReply | null,
  ): void {
    setReply((current) => updater(current));
  }

  function handleRecordEvent(event: RecordEvent): void {
    if (!trackedChatId) return;
    const data = (event.data ?? {}) as Record<string, unknown>;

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
        };
      });
      return;
    }

    if (event.kind === "neha.run.finished") {
      if (!trackedRunId || data.run !== trackedRunId) return;
      const status = typeof data.status === "string" ? data.status : "";
      const failed = status === "failed" || status === "cancelled";
      updateTrackedReply((current) => {
        if (!current) return current;
        return {
          ...current,
          status: failed ? "error" : "done",
          activity: null,
          error:
            failed && typeof data.error === "string" && data.error.trim() !== ""
              ? data.error.trim()
              : current.error,
        };
      });
      return;
    }

    if (
      event.kind === "neha.run.waiting" &&
      trackedRunId !== null &&
      data.run === trackedRunId &&
      data.reason === "takeover"
    ) {
      updateTrackedReply((current) => {
        if (!current) return current;
        return {
          ...current,
          status: "waiting",
          pendingKind: "takeover",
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
    if (pendingKind && data.chat === trackedChatId) {
      updateTrackedReply((current) => {
        if (!current) return current;
        return {
          ...current,
          status: "waiting",
          pendingKind,
        };
      });
    }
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

    trackedChatId = chat.id;
    trackedBotId = bot.id;
    trackedRunId = null;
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
      let fileId: string | null = null;
      if (command.attachment) {
        const file = decodeBase64File(command.attachment);
        if (file) {
          const uploaded = await api.uploadFile(chat.id, file, file.name, file.type);
          fileId = uploaded.id;
        }
      }
      const result = await deps.commands.command("message_send", {
        chat: chat.id,
        text: command.text,
        ...(fileId ? { file: fileId, files: [fileId] } : {}),
        in_flight_mode: deps.inFlightMode(),
        locale: locale(),
      });
      const firstTarget = result.targets[0];
      if (firstTarget?.run) trackedRunId = firstTarget.run;
      setReply((current) => {
        if (!current || current.requestId !== command.requestId) return current;
        return {
          ...current,
          status: current.text ? "streaming" : "working",
          messageId: result.message ?? current.messageId,
        };
      });
    } catch (reason) {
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
    }
  }

  function handleCommand(command: CompanionCommand): void {
    if (command.type === "send") {
      void handleSend(command);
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
      const eventName =
        command.type === "startVoice"
          ? COMPANION_START_VOICE_EVENT
          : COMPANION_START_DICTATION_EVENT;
      void (async () => {
        const chat = await ensureChatForBot(command.botId);
        if (chat) await deps.openChat(chat, null);
        // Let Solid mount the newly selected Chat's Composer before firing.
        await Promise.resolve();
        window.dispatchEvent(new CustomEvent(eventName, { detail: { botId: command.botId } }));
      })();
    }
  }

  // Clear companion reply state immediately on sign-out so private replies
  // never linger in the floating bar after the session ends.
  createEffect(
    () => deps.shellState.account === null,
    (signedOut) => {
      if (!signedOut) return;
      trackedRunId = null;
      trackedChatId = null;
      trackedBotId = null;
      setReply(null);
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
      const canDictate =
        typeof deps.commands.supportsVoiceInput === "function" &&
        deps.commands.supportsVoiceInput();
      const canVoice =
        typeof deps.commands.supportsVoiceSession === "function" &&
        deps.commands.supportsVoiceSession() &&
        isFeatureEnabled(deps.shellState.featureFlags, "voice_realtime");
      return {
        signedIn,
        bots,
        reply: currentReply,
        voice: {
          active: false,
          botId: trackedBotId,
          phase: "idle",
          muted: false,
          canVoice,
          canDictate,
        },
      };
    },
    (snapshot) => {
      const bridge = spacePageBridge();
      const report = bridge?.reportCompanionSnapshot;
      if (typeof report !== "function") return;
      void untrack(() => report.call(bridge, snapshot)).catch(() => {});
    },
  );

  return { onRecordEvent: handleRecordEvent };
}
