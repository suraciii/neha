// Finding a Library row's real origin in the open single Chat. A File or Page
// is located only through an exact identity already recorded on the loaded,
// readable Messages: the File id `messageFiles(message)` names, or the Page a
// well-formed Page Card references. A matching name, time, Bot, or Run proves
// nothing, and a File that is only stored or waiting in the composer has no
// Message here. This reads no history beyond what the Chat loaded.

import type { Message } from "@/shared/api";
import { messageFiles } from "@/shared/lib/chat";
import { pageCardReference } from "@/shared/ui/PageViewer";
import type { LibraryItem } from "./library";

export type LibraryOrigin =
  | {
      kind: "file";
      chatId: string;
      messageId: string;
      fileId: string;
      name: string;
    }
  | {
      kind: "page";
      chatId: string;
      messageId: string;
      pageId: string;
      name: string;
    };

// What the Library hands the mounted Chat when the reader asks to go to an
// item's original Message. `request` is monotonic: the Chat and page compare
// it with the Chat on screen so a late answer never acts on another
// Conversation.
export interface ChatLocateRequest {
  request: number;
  chatId: string;
  kind: "file" | "page";
  messageId: string;
  fileId?: string;
  pageId?: string;
}

// Only a Message in this single Chat's stream can carry a Library origin. A
// reply kept inside a Thread is not a row of the Chat.
function inChatStream(message: Message, chatId: string): boolean {
  return message.chat === chatId && (!message.thread_id || message.thread_id === message.id);
}

export function resolveLibraryOrigin(
  item: LibraryItem,
  chatId: string | null | undefined,
  messages: readonly Message[],
): LibraryOrigin | null {
  if (!chatId) return null;
  if (item.kind === "file") {
    const file = item.file;
    if (file.chat !== chatId) return null;
    const matches = messages.filter(
      (message) => inChatStream(message, chatId) && messageFiles(message).includes(file.id),
    );
    if (matches.length !== 1) return null;
    return {
      kind: "file",
      chatId,
      messageId: matches[0]!.id,
      fileId: file.id,
      name: file.name,
    };
  }
  const page = item.page;
  if (page.chat !== chatId) return null;
  const matches = messages.filter(
    (message) =>
      inChatStream(message, chatId) &&
      (message.card ? pageCardReference(message.card)?.page === page.id : false),
  );
  if (matches.length !== 1) return null;
  return {
    kind: "page",
    chatId,
    messageId: matches[0]!.id,
    pageId: page.id,
    name: page.title,
  };
}

// Whether a currently loaded Message still carries the exact origin named by
// a locate request. A Message refresh that removed the File or Page leaves the
// request with no target instead of jumping to a look-alike row.
export function messageHasLocateTarget(
  message: Message,
  request: Pick<ChatLocateRequest, "kind" | "messageId" | "fileId" | "pageId">,
): boolean {
  if (message.id !== request.messageId) return false;
  if (request.kind === "file") {
    return request.fileId !== undefined && messageFiles(message).includes(request.fileId);
  }
  const card = message.card ? pageCardReference(message.card) : null;
  return request.pageId !== undefined && card?.page === request.pageId;
}
