// The live Messages and Cards a read may still be missing. The record's event
// can arrive before the read that would carry it, so the page keeps a bounded
// copy until a read that already names it lands. Only the open Chat's Messages
// are kept: no read of another Chat is on its way, and a Message the page can
// never show again must not hold memory.
import type { Card, Message } from "@/shared/api";
import { LIVE_CARD_LIMIT, LIVE_CHAT_LIMIT, LIVE_MESSAGE_LIMIT, liveRetained } from "./reads";

export interface LiveRetention {
  /** Counts what the live maps still keep, for the test hook. */
  note(): void;
  /** Keeps the maps within their bounds; the oldest event goes first. */
  trim(): void;
  keepMessage(message: Message): void;
  keepCard(id: string, chat: string, card: Card): void;
  /** The reader left a Chat: no read of it is on its way. */
  forgetChat(chat: string): void;
  /** Attaches the Cards the record named and appends the live Messages a read predates. */
  withCards(chat: string, messages: Message[]): Message[];
}

export function createLiveRetention(): LiveRetention {
  const cards = new Map<string, { chat: string; card: Card }>();
  const messages = new Map<string, Message>();

  function note(): void {
    liveRetained.messages = messages.size;
    liveRetained.chats = new Set([...messages.values()].map((message) => message.chat)).size;
  }

  function trim(): void {
    while (messages.size > LIVE_MESSAGE_LIMIT) {
      const oldest = messages.keys().next().value as string | undefined;
      if (oldest === undefined) break;
      messages.delete(oldest);
      cards.delete(oldest);
    }
    while (cards.size > LIVE_CARD_LIMIT) {
      const oldest = cards.keys().next().value as string | undefined;
      if (oldest === undefined) break;
      cards.delete(oldest);
    }
    const chats = new Set([...messages.values()].map((message) => message.chat));
    if (chats.size > LIVE_CHAT_LIMIT) {
      const [oldestChat] = chats;
      for (const [id, message] of messages) {
        if (message.chat === oldestChat) messages.delete(id);
      }
      for (const [id, entry] of cards) {
        if (entry.chat === oldestChat) cards.delete(id);
      }
    }
    note();
  }

  return {
    note,
    trim,
    keepMessage: (message) => {
      messages.set(message.id, message);
      trim();
    },
    keepCard: (id, chat, card) => {
      cards.set(id, { chat, card });
      trim();
    },
    forgetChat: (chat) => {
      for (const [id, message] of messages) {
        if (message.chat === chat) messages.delete(id);
      }
      for (const [id, entry] of cards) {
        if (entry.chat === chat) cards.delete(id);
      }
      note();
    },
    withCards: (chat, listed) => {
      const rows = new Map(listed.map((message) => [message.id, message]));
      const live = [...messages.values()].filter(
        (message) => message.chat === chat && !rows.has(message.id),
      );
      const shown = live.length === 0 ? listed : [...listed, ...live];
      for (const id of rows.keys()) {
        messages.delete(id);
        // A read that already names the Card no longer needs the event's copy.
        if (rows.get(id)?.card) cards.delete(id);
      }
      note();
      if (cards.size === 0) return shown;
      return shown.map((message) => {
        if (message.card) return message;
        const kept = cards.get(message.id);
        return kept ? { ...message, card: kept.card } : message;
      });
    },
  };
}
