// The live Messages and Cards a read may still be missing. The record's event
// can arrive before the read that would carry it, so the page keeps a bounded
// copy until a read that already names it lands. Only the open Chat's Messages
// are kept: no read of another Chat is on its way, and a Message the page can
// never show again must not hold memory.
import type { Card, Message } from "@/shared/api";
import { compareSeq } from "@/shared/lib/primitives";
import { LIVE_CARD_LIMIT, LIVE_CHAT_LIMIT, LIVE_MESSAGE_LIMIT, liveRetained } from "./reads";

const NUMERIC_SEQ = /^\d+$/;

export interface LiveRetention {
  /** Counts what the live maps still keep, for the test hook. */
  note(): void;
  /** Keeps the maps within their bounds; the oldest event goes first. */
  trim(): void;
  keepMessage(message: Message): void;
  keepCard(id: string, chat: string, card: Card): void;
  /** The reader left a Chat: no read of it is on its way. */
  forgetChat(chat: string): void;
  /** Attaches known Cards without appending retained newest live Messages. */
  attachCards(messages: Message[]): Message[];
  /** Attaches the Cards the record named and appends the live Messages a read predates. */
  withCards(chat: string, messages: Message[]): Message[];
}

export function createLiveRetention(): LiveRetention {
  const cards = new Map<string, { chat: string; card: Card }>();
  const messages = new Map<string, Message>();

  function attachCards(shown: Message[]): Message[] {
    if (cards.size === 0) return shown;
    return shown.map((message) => {
      if (message.card) return message;
      const kept = cards.get(message.id);
      return kept ? { ...message, card: kept.card } : message;
    });
  }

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
    attachCards,
    withCards: (chat, listed) => {
      const rows = new Map(listed.map((message) => [message.id, message]));
      let maxNumericSeq: string | undefined;
      for (const message of listed) {
        if (
          NUMERIC_SEQ.test(message.seq) &&
          (maxNumericSeq === undefined || compareSeq(message.seq, maxNumericSeq) > 0)
        ) {
          maxNumericSeq = message.seq;
        }
      }
      const live: Message[] = [];
      for (const [id, message] of [...messages.entries()]) {
        if (message.chat !== chat) continue;
        if (rows.has(id)) {
          messages.delete(id);
          continue;
        }
        // Once an authoritative read reaches or passes a retained event's seq,
        // the read supersedes it (preventing filtered-out messages from leaking).
        if (
          maxNumericSeq !== undefined &&
          NUMERIC_SEQ.test(message.seq) &&
          compareSeq(message.seq, maxNumericSeq) <= 0
        ) {
          messages.delete(id);
          continue;
        }
        live.push(message);
      }
      for (const [id, message] of rows) {
        // A read that already names the Card no longer needs the event's copy.
        if (message.card) cards.delete(id);
      }
      note();
      const shown = live.length === 0 ? listed : [...listed, ...live];
      return attachCards(shown);
    },
  };
}
