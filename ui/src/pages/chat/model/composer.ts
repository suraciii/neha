// Sending one Message from the composer: the optimistic row, the File upload,
// the command, and the Runs its receipt names. A refused Message takes the text
// back; a lost acknowledgement is not a refusal, so the draft stays.
import type { StoreSetter } from "solid-js";
import type {
  Commands,
  Conversation,
  FileSummary,
  InFlightMode,
  Message,
  MessageRoute,
  SendOutcome,
} from "@/shared/api";
import {
  ApiError,
  api,
  isGroup,
  MAX_FILE_BYTES,
  MAX_FILE_LABEL,
  mediaTypeFor,
  ProtocolError,
} from "@/shared/api";
import { appContextFor, appContextKey } from "./appContext";
import { previewOf } from "./messages";
import type { ChatState } from "./store";
import { seedRun } from "./store";
import { uploadFailure } from "./uploads";

export interface ComposerDeps {
  commands: Commands;
  epochs: { run(): number };
  chat: ChatState;
  setChatState: StoreSetter<ChatState>;
  updateChat(patch: Partial<ChatState>): void;
  updateShell(patch: { error?: unknown; busy?: boolean }): void;
  activeConversation(): Conversation | null;
  isCurrentChat(chat: Conversation, generation: number): boolean;
  accountId(): string | null;
  noteRun(run: string, chat: string, bot?: string | null): void;
  setThread(run: string, thread: string): void;
  isFollowing(run: string): boolean;
  advanceRun(run: string, step: "queued", position?: number): void;
  followRun(run: string, step: "queued" | "running" | "waiting", position?: number): void;
  isSettled(run: string): boolean;
  followed(): { run: string; step: string } | null;
  queueRefresh(): void;
  refreshActive(chat: Conversation, generation: number): Promise<void>;
}

export interface Composer {
  sendMessage(
    text: string,
    file: File | null,
    route?: MessageRoute,
    inFlightMode?: InFlightMode,
    onSent?: (message: string) => void,
  ): Promise<SendOutcome>;
}

export function createComposer(deps: ComposerDeps): Composer {
  async function sendMessage(
    text: string,
    file: File | null,
    route?: MessageRoute,
    inFlightMode?: InFlightMode,
    onSent?: (message: string) => void,
  ): Promise<SendOutcome> {
    const chat = deps.activeConversation();
    if (!chat || deps.chat.submitting) return "failed";
    if (!isGroup(chat) && !deps.chat.activeBot) return "failed";
    if (!text && !file) return "failed";
    const generation = deps.epochs.run();
    const replyTo = route?.replyTo ?? null;
    const replied = replyTo ? deps.chat.messages.find((message) => message.id === replyTo) : null;
    const threadId =
      route?.thread ?? replied?.thread_id ?? replied?.id ?? (isGroup(chat) ? replyTo : null);
    // The open apps' latest state at the moment the reader sends. It is read
    // before the optimistic Message re-renders the stream, which may retire a
    // Card: its state belongs to this send, which the reader already made.
    const appContext = isGroup(chat)
      ? threadId
        ? appContextFor(appContextKey(chat.id, threadId))
        : []
      : appContextFor(appContextKey(chat.id));

    deps.updateChat({ submitting: true });
    deps.updateShell({ error: null });
    let uploaded: FileSummary | null = null;
    if (file) {
      uploaded = await upload(chat, file, generation);
      // The reader moved on before the Message left: the File the Space took
      // belongs to no Message, and nothing was sent, so the composer of the
      // Chat the reader left takes its text back.
      if (!deps.isCurrentChat(chat, generation)) return "failed";
      if (!uploaded) {
        deps.updateChat({ submitting: false });
        return "failed";
      }
      const saved = uploaded;
      deps.setChatState((draft) => {
        draft.files[saved.id] = saved;
      });
    }

    const optimistic: Message = {
      id: `optimistic-${Date.now()}`,
      chat: chat.id,
      author: { kind: "user", id: deps.accountId() ?? "" },
      acting: null,
      text,
      at: new Date().toISOString(),
      seq: "optimistic",
      run: null,
      runs: [],
      mentions: route?.mentions ?? [],
      all_bots: route?.allBots === true,
      reply_to: replyTo,
      ...(threadId ? { thread_id: threadId } : {}),
      file: uploaded?.id ?? null,
    };
    deps.setChatState((draft) => {
      draft.messages.push(optimistic);
    });
    deps.setChatState((draft) => {
      draft.previews[chat.id] = previewOf(optimistic);
    });
    try {
      const result = await deps.commands.command("message_send", {
        chat: chat.id,
        text,
        ...(uploaded ? { file: uploaded.id } : {}),
        ...(route?.mentions && route.mentions.length > 0 ? { mentions: route.mentions } : {}),
        ...(route?.allBots ? { all_bots: true } : {}),
        ...(route?.replyTo ? { reply_to: route.replyTo } : {}),
        ...(inFlightMode ? { in_flight_mode: inFlightMode } : {}),
        ...(appContext.length > 0 ? { app_context: appContext } : {}),
      });
      // The Space accepted the Message and named every Run it queued or
      // resumed. A queued target carries its place; a resumed Run continues.
      if (!deps.isCurrentChat(chat, generation)) return "sent";
      onSent?.(result.message);
      for (const target of result.targets) {
        // A receipt can arrive after the Run's end. That Run must not come back
        // into the active projection, and a projected step must not regress.
        if (deps.isSettled(target.run)) continue;
        deps.noteRun(target.run, chat.id, target.bot);
        if (isGroup(chat)) deps.setThread(target.run, threadId ?? result.message);
        // A steered Message joined a Run that was already working; it starts
        // no Run, so the follow state the Run already has stays as it is.
        if (target.kind !== "queued") continue;
        const position = target.position;
        seedRun(deps.setChatState, chat.id, target.run, "queued");
        if (deps.isFollowing(target.run)) {
          deps.advanceRun(target.run, "queued", position);
        } else if (!deps.followed() || (!isGroup(chat) && result.targets.length === 1)) {
          const projected = deps.chat.runs[chat.id]?.active[target.run];
          deps.followRun(target.run, projected ?? "queued", position);
        }
      }
      deps.queueRefresh();
    } catch (reason) {
      // The Space refused the Message, so nothing was sent and the composer
      // takes its text back — in the Chat the reader is in, or the one they left
      // for, whose draft the page still holds.
      if (deps.isCurrentChat(chat, generation)) {
        deps.updateShell({ error: reason });
        await deps.refreshActive(chat, generation);
      }
      return lostAcknowledgement(reason) ? "unknown" : "failed";
    } finally {
      if (deps.isCurrentChat(chat, generation)) deps.updateChat({ submitting: false });
    }

    return "sent";
  }

  // Whether a command's acknowledgement was lost rather than answered. The
  // transport states whether it knows the outcome: a command that never left the
  // client or that the Space refused is certain, while a command that was sent
  // and never answered may have been recorded all the same.
  function lostAcknowledgement(reason: unknown): boolean {
    return reason instanceof ProtocolError && !reason.certain;
  }

  // Uploads one File, or shows why that failed and resolves null.
  async function upload(
    chat: Conversation,
    file: File,
    generation: number,
  ): Promise<FileSummary | null> {
    const tooLarge = () => ({
      key: "error.fileTooLarge",
      params: { name: file.name, limit: MAX_FILE_LABEL },
    });
    if (file.size > MAX_FILE_BYTES) {
      deps.updateShell({ error: tooLarge() });
      return null;
    }
    try {
      return await api.uploadFile(chat.id, file, file.name, mediaTypeFor(file));
    } catch (reason) {
      if (!deps.isCurrentChat(chat, generation)) return null;
      deps.updateShell({
        error:
          reason instanceof ApiError && reason.status === 413 ? tooLarge() : uploadFailure(reason),
      });
      return null;
    }
  }

  return { sendMessage };
}
