// The roster's last-Message preview for each Conversation. A read may overlap
// another one, and a live event may write a newer preview while a read runs, so
// only the newest read publishes and only over a preview it started from.
import type { StoreSetter } from "solid-js";
import type { Commands, Conversation, Preview } from "@/shared/api";
import { isGroup } from "@/shared/api";
import { previewOf } from "./messages";
import type { ChatState } from "./store";

export interface PreviewLoaderDeps {
  commands: Commands;
  chat: ChatState;
  updateChat(patch: Partial<ChatState>): void;
  setChatState: StoreSetter<ChatState>;
}

export interface PreviewLoader {
  loadPreviews(conversations: Conversation[]): Promise<void>;
}

export function createPreviewLoader(deps: PreviewLoaderDeps): PreviewLoader {
  let previewLoad = 0;

  async function loadPreviews(conversations: Conversation[]): Promise<void> {
    const generation = ++previewLoad;
    if (conversations.length === 0) {
      if (generation === previewLoad) deps.updateChat({ previews: {} });
      return;
    }
    const before = new Map(
      conversations.map((conversation) => [conversation.id, deps.chat.previews[conversation.id]]),
    );
    const previews: Record<string, Preview> = {};
    for (const chat of conversations) {
      try {
        const messages = isGroup(chat)
          ? await deps.commands.command("conversation_read", { conversation: chat.id })
          : await deps.commands.command("chat_read", { chat: chat.id });
        const last = messages.at(-1);
        previews[chat.id] = last ? previewOf(last) : null;
      } catch {
        previews[chat.id] = { error: true };
      }
    }
    if (generation !== previewLoad) return;
    deps.setChatState((draft) => {
      for (const chat of conversations) {
        // A live event may have written a newer preview while this read ran.
        const next = previews[chat.id];
        if (next !== undefined && draft.previews[chat.id] === before.get(chat.id)) {
          draft.previews[chat.id] = next;
        }
      }
    });
  }

  return { loadPreviews };
}
