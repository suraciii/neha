// Sending one Message from the composer: the optimistic row, the File upload,
// the command, and the Runs its receipt names. A refused Message takes the text
// back; a lost acknowledgement is not a refusal, so the draft stays.

import type { StoreSetter } from "solid-js";
import type {
  CommandArgs,
  Commands,
  Conversation,
  FileSummary,
  InFlightMode,
  Message,
  MessageRoute,
  SendOptions,
  SendOutcome,
} from "@/shared/api";
import {
  classifyPayloadTooLarge,
  formatBytes,
  formatOversizedBytes,
  isGroup,
  MAX_FILE_BYTES,
  MAX_FILE_LABEL,
  mediaTypeFor,
  ProtocolError,
} from "@/shared/api";
import { ApiError, api } from "@/shared/http";
import { locale } from "@/shared/i18n";
import { appContextFor, appContextKey } from "./appContext";
import { previewOf } from "./messages";
import type { ChatState } from "./store";
import { seedRun, setPreview } from "./store";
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
  noteRootRun?(run: string): void;
  isFollowing(run: string): boolean;
  advanceRun(
    run: string,
    step: "queued",
    position?: number,
    at?: string | null,
    busyElsewhere?: boolean,
  ): void;
  followRun(
    run: string,
    step: "queued" | "running" | "waiting",
    position?: number,
    at?: string | null,
    busyElsewhere?: boolean,
  ): void;
  isSettled(run: string): boolean;
  followed(): { run: string; step: string } | null;
  queueRefresh(): void;
  refreshActive(chat: Conversation, generation: number): Promise<void>;
  // Marks a Conversation's cached snapshot stale after a send settles while
  // the reader is looking at another Conversation.
  markDirty?(chat: string): void;
}

export interface Composer {
  sendMessage(
    text: string,
    files: File[],
    route?: MessageRoute,
    inFlightMode?: InFlightMode,
    onSent?: (message: string) => void,
    options?: SendOptions,
  ): Promise<SendOutcome>;
}

export function createComposer(deps: ComposerDeps): Composer {
  async function sendMessage(
    text: string,
    files: File[],
    route?: MessageRoute,
    inFlightMode?: InFlightMode,
    onSent?: (message: string) => void,
    options?: SendOptions,
  ): Promise<SendOutcome> {
    const chat = deps.activeConversation();
    if (!chat || deps.chat.submitting) return "failed";
    if (!isGroup(chat) && !deps.chat.activeBot) return "failed";
    if (!text && files.length === 0) return "failed";
    if (files.length > 1 && !(deps.commands.supportsMessageFiles?.() ?? true)) {
      deps.updateShell({ error: { key: "error.multipleFilesUnsupported" } });
      return "failed";
    }
    const generation = deps.epochs.run();
    const replyTo = route?.replyTo ?? null;
    const replied = replyTo ? deps.chat.messages.find((message) => message.id === replyTo) : null;
    const threadId = isGroup(chat)
      ? (route?.thread ?? replied?.thread_id ?? replied?.id ?? replyTo)
      : null;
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
    const uploaded = await uploadAll(chat, files, generation, options);
    if (uploaded === null) {
      if (deps.isCurrentChat(chat, generation)) deps.updateChat({ submitting: false });
      else deps.markDirty?.(chat.id);
      return "failed";
    }
    const ids = uploaded.map((file) => file.id);
    const first = ids[0] ?? null;
    // The reader moved on before the Message left: the Files the Space took
    // belong to no Message, and nothing was sent, so the composer of the
    // Chat the reader left takes its text back.
    if (!deps.isCurrentChat(chat, generation)) {
      deps.markDirty?.(chat.id);
      return "failed";
    }

    const optimistic = {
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
      file: first,
      files: ids,
    } as Message & { files?: string[] | null };
    deps.setChatState((draft) => {
      draft.messages.push(optimistic);
    });
    setPreview(deps.setChatState, chat.id, previewOf(optimistic));
    try {
      const args: CommandArgs<"message_send"> & { files?: string[] } = {
        chat: chat.id,
        text,
        ...(first !== null ? { file: first, files: ids } : {}),
        ...(route?.mentions && route.mentions.length > 0 ? { mentions: route.mentions } : {}),
        ...(route?.allBots ? { all_bots: true } : {}),
        ...(route?.replyTo ? { reply_to: route.replyTo } : {}),
        ...(inFlightMode ? { in_flight_mode: inFlightMode } : {}),
        ...(appContext.length > 0 ? { app_context: appContext } : {}),
        locale: locale(),
      };
      const result = await deps.commands.command("message_send", args);
      // The Space accepted the Message and named every Run it queued or
      // resumed. A queued target carries its place; a resumed Run continues.
      if (!deps.isCurrentChat(chat, generation)) return "sent";
      onSent?.(result.message);
      for (const target of result.targets) {
        // A receipt can arrive after the Run's end. That Run must not come back
        // into the active projection, and a projected step must not regress.
        if (deps.isSettled(target.run)) continue;
        deps.noteRun(target.run, chat.id, target.bot);
        if (isGroup(chat)) {
          if (threadId !== null) {
            deps.setThread(target.run, threadId);
          } else {
            deps.setThread(target.run, result.message);
            deps.noteRootRun?.(target.run);
          }
        }
        // A steered Message joined a Run that was already working; it starts
        // no Run, so the follow state the Run already has stays as it is.
        if (target.kind !== "queued") continue;
        const position = target.position;
        const busyElsewhere = target.busy_elsewhere === true;
        seedRun(deps.setChatState, chat.id, target.run, "queued");
        if (deps.isFollowing(target.run)) {
          deps.advanceRun(target.run, "queued", position, undefined, busyElsewhere);
        } else if (!deps.followed() || (!isGroup(chat) && result.targets.length === 1)) {
          const projected = deps.chat.runs[chat.id]?.active[target.run];
          deps.followRun(target.run, projected ?? "queued", position, undefined, busyElsewhere);
        }
      }
      deps.queueRefresh();
    } catch (reason) {
      // The Space refused the Message, so nothing was sent and the composer
      // takes its text back — in the Chat the reader is in, or the one they left
      // for, whose draft the page still holds.
      const unknown = lostAcknowledgement(reason);
      if (deps.isCurrentChat(chat, generation)) {
        // A single Chat reports a lost receipt through the composer's own
        // notice, never as the top Banner's definite failure; a Group keeps
        // the shared Banner path.
        if (isGroup(chat) || !unknown) deps.updateShell({ error: reason });
        await deps.refreshActive(chat, generation);
      }
      return unknown ? "unknown" : "failed";
    } finally {
      if (deps.isCurrentChat(chat, generation)) deps.updateChat({ submitting: false });
      else deps.markDirty?.(chat.id);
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

  function isAbortError(reason: unknown): boolean {
    return (
      (reason instanceof DOMException || reason instanceof Error) && reason.name === "AbortError"
    );
  }

  // Uploads the batch in order, or shows why it failed and resolves null.
  async function uploadAll(
    chat: Conversation,
    files: File[],
    generation: number,
    options?: SendOptions,
  ): Promise<FileSummary[] | null> {
    if (!deps.isCurrentChat(chat, generation)) return null;
    const tooLarge = (file: File) => ({
      key: "error.fileTooLarge",
      params: { name: file.name, size: formatOversizedBytes(file.size), limit: MAX_FILE_LABEL },
    });
    // Validate the whole batch before the first upload: a later oversized
    // File must not leave earlier Files orphaned in the Space.
    const oversized = files.find((file) => file.size > MAX_FILE_BYTES);
    if (oversized) {
      deps.updateShell({ error: tooLarge(oversized) });
      return null;
    }
    const totalBytes = files.reduce((sum, file) => sum + Math.max(1, file.size), 0);
    let completedBytes = 0;
    const uploaded: FileSummary[] = [];
    try {
      for (const [index, file] of files.entries()) {
        if (!deps.isCurrentChat(chat, generation) || options?.signal?.aborted) return null;
        const fileWeight = Math.max(1, file.size);
        const report = (loadedInFile: number) => {
          if (!options?.onUploadProgress || !deps.isCurrentChat(chat, generation)) return;
          const clamped = Math.min(fileWeight, Math.max(0, loadedInFile));
          const percent = Math.min(
            100,
            Math.round(((completedBytes + clamped) / totalBytes) * 100),
          );
          options.onUploadProgress({
            index: index + 1,
            total: files.length,
            name: file.name,
            percent,
          });
        };
        report(0);
        const saved = await upload(
          chat,
          file,
          generation,
          options?.onUploadProgress || options?.signal
            ? {
                ...(options.signal === undefined ? {} : { signal: options.signal }),
                ...(options.onUploadProgress === undefined
                  ? {}
                  : {
                      onProgress: ({ loaded, total }) => {
                        const fraction = total > 0 ? loaded / total : 0;
                        report(fraction * fileWeight);
                      },
                    }),
              }
            : undefined,
        );
        // A switch during the request makes both the File and the next upload
        // belong to the Chat the reader left. Never write either into live state.
        if (!deps.isCurrentChat(chat, generation)) return null;
        if (saved === null) return null;
        completedBytes += fileWeight;
        report(fileWeight);
        uploaded.push(saved);
        deps.setChatState((draft) => {
          draft.files[saved.id] = saved;
        });
      }
      return uploaded;
    } finally {
      options?.onUploadProgress?.(null);
    }
  }

  // Uploads one File, or shows why that failed and resolves null.
  async function upload(
    chat: Conversation,
    file: File,
    generation: number,
    uploadOptions?: Parameters<typeof api.uploadFile>[4],
  ): Promise<FileSummary | null> {
    const tooLarge = () => ({
      key: "error.fileTooLarge",
      params: { name: file.name, size: formatOversizedBytes(file.size), limit: MAX_FILE_LABEL },
    });
    const proxyTooLarge = () => ({
      key: "error.fileRejectedByProxy",
      params: { name: file.name, size: formatBytes(file.size) },
    });
    try {
      const mediaType = await mediaTypeFor(file);
      return uploadOptions === undefined
        ? await api.uploadFile(chat.id, file, file.name, mediaType)
        : await api.uploadFile(chat.id, file, file.name, mediaType, uploadOptions);
    } catch (reason) {
      if (!deps.isCurrentChat(chat, generation)) return null;
      if (uploadOptions?.signal?.aborted || isAbortError(reason)) return null;
      deps.updateShell({
        error:
          reason instanceof ApiError && reason.status === 413
            ? classifyPayloadTooLarge(file.size, reason.code) === "space_limit"
              ? tooLarge()
              : proxyTooLarge()
            : uploadFailure(reason),
      });
      return null;
    }
  }

  return { sendMessage };
}
