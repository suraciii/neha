import { describe, expect, it, vi } from "vitest";
import type { Commands, Message } from "@/shared/api";
import type { TriageItem } from "./triageQueue";
import {
  createTriageSliceReader,
  TRIAGE_EARLIER_LIMIT,
  TRIAGE_TAIL_LIMIT,
  type TriageSliceRef,
  triageRefOfItem,
} from "./useTriageSlice";

function message(id: string, seq: string, text: string, extra: Partial<Message> = {}): Message {
  return {
    id,
    chat: "h1",
    author: { kind: "bot", id: "b1" },
    acting: null,
    text,
    file: null,
    files: [],
    card: null,
    at: "2026-01-01T09:00:00.000Z",
    seq,
    run: null,
    runs: [],
    mentions: [],
    all_bots: false,
    ...extra,
  } as Message;
}

function commandsWith(handler: (name: string, args: unknown) => Promise<unknown>): {
  commands: Commands;
  calls: Array<{ name: string; args: unknown }>;
} {
  const calls: Array<{ name: string; args: unknown }> = [];
  const commands = {
    command: vi.fn(async (name: string, args: unknown) => {
      calls.push({ name, args });
      return handler(name, args);
    }),
  } as unknown as Commands;
  return { commands, calls };
}

describe("the triage slice reader", () => {
  it("reads a chat tail and earlier page without touching read cursors or presence", async () => {
    const { commands, calls } = commandsWith(async (name, args) => {
      if (name !== "chat_read") return [];
      const asked = args as { before_seq?: string; limit?: number };
      if (asked.before_seq === "s2") {
        return {
          messages: [message("m1", "s1", "earlier")],
          has_more: false,
        };
      }
      return {
        messages: [message("m2", "s2", "latest"), message("m3", "s3", "newest")],
        has_more: true,
        older_cursor: "s2",
      };
    });
    await (async () => {
      const reader = createTriageSliceReader({ commands });
      const ref: TriageSliceRef = {
        conversationId: "h1",
        conversationKind: "chat",
        threadId: null,
      };
      reader.ensure(ref);
      await vi.waitFor(() => expect(reader.peek(ref)?.loaded).toBe(true));
      expect(calls[0]).toEqual({
        name: "chat_read",
        args: { chat: "h1", limit: TRIAGE_TAIL_LIMIT },
      });
      expect(reader.peek(ref)?.messages.map((known) => known.id)).toEqual(["m2", "m3"]);
      expect(reader.peek(ref)?.hasEarlier).toBe(true);
      expect(await reader.loadEarlier(ref)).toBe(true);
      expect(calls[1]).toEqual({
        name: "chat_read",
        args: { chat: "h1", limit: TRIAGE_EARLIER_LIMIT, before_seq: "s2" },
      });
      expect(reader.peek(ref)?.messages.map((known) => known.id)).toEqual(["m1", "m2", "m3"]);
      expect(reader.peek(ref)?.hasEarlier).toBe(false);
      expect(calls.some((call) => call.name === "read_mark")).toBe(false);
      expect(calls.some((call) => call.name === "presence_report")).toBe(false);
      expect(calls.some((call) => call.name === "markConversationRead")).toBe(false);
    })();
  });

  it("chooses the conversation_read shape for Groups and Boards", async () => {
    const { commands, calls } = commandsWith(async () => ({
      messages: [message("m1", "s1", "hello")],
      has_more: false,
    }));
    await (async () => {
      const reader = createTriageSliceReader({
        commands,
        groups: () => [{ id: "g1", name: "Launch" } as never],
      });
      const group: TriageSliceRef = {
        conversationId: "g1",
        conversationKind: "group",
        threadId: null,
      };
      const thread: TriageSliceRef = {
        conversationId: "g1",
        conversationKind: "group",
        threadId: "th1",
      };
      const board: TriageSliceRef = {
        conversationId: "bd1",
        conversationKind: "board",
        threadId: null,
      };
      reader.ensure(group);
      await vi.waitFor(() => expect(reader.peek(group)?.loaded).toBe(true));
      reader.ensure(thread);
      await vi.waitFor(() => expect(reader.peek(thread)?.loaded).toBe(true));
      reader.ensure(board);
      await vi.waitFor(() => expect(reader.peek(board)?.loaded).toBe(true));
      expect(calls).toEqual([
        {
          name: "conversation_read",
          args: { conversation: "g1", roots_only: true, limit: TRIAGE_TAIL_LIMIT },
        },
        {
          name: "conversation_read",
          args: { conversation: "g1", thread: "th1", limit: TRIAGE_TAIL_LIMIT },
        },
        {
          name: "conversation_read",
          args: { conversation: "bd1", limit: TRIAGE_TAIL_LIMIT },
        },
      ]);
    })();
  });

  it("adds the focused Message when the tail does not contain it and resolves files", async () => {
    const { commands, calls } = commandsWith(async (name, args) => {
      if (name === "file_list") {
        return [{ id: "f1", name: "notes.txt", size: 12, mime: "text/plain" }];
      }
      const asked = args as { message?: string };
      if (asked.message === "m-focus") {
        return {
          messages: [
            message("m-focus", "s4", "the question", {
              file: "f1",
              files: ["f1"],
            }),
          ],
          has_more: false,
        };
      }
      return {
        messages: [message("m5", "s5", "newest")],
        has_more: false,
      };
    });
    await (async () => {
      const reader = createTriageSliceReader({ commands });
      const ref: TriageSliceRef = {
        conversationId: "h1",
        conversationKind: "chat",
        threadId: null,
        focusMessageId: "m-focus",
      };
      reader.ensure(ref);
      await vi.waitFor(() => expect(reader.peek(ref)?.loaded).toBe(true));
      expect(reader.peek(ref)?.messages.map((known) => known.id)).toEqual(["m-focus", "m5"]);
      expect(reader.peek(ref)?.files.f1?.name).toBe("notes.txt");
      expect(calls.filter((call) => call.name === "file_list")).toHaveLength(1);
      expect(calls.some((call) => call.name === "presence_report")).toBe(false);
    })();
  });

  it("seeds from the shared caches and refreshes read-only without writing them", async () => {
    const cached = message("m-old", "s1", "cached");
    const fresh = message("m-new", "s2", "fresh");
    const snapshot = {
      id: "h1",
      kind: "chat",
      conversation: { id: "h1", bot: "b1" },
      messages: [cached],
      hasEarlierMessages: false,
      olderCursor: null,
      files: {},
      approvals: [{ approval: "a1" }],
      credentials: [],
      bot: null,
      computer: null,
      computerGeneration: 0,
      activity: null,
      stoppedActivity: null,
      revalidatedAt: 0,
      dirty: false,
      gapped: false,
      fetchSeq: 1,
    };
    const save = vi.fn((_id: string, draft: unknown) => draft as never);
    const conversationCache = {
      get: vi.fn((id: string) => (id === "h1" ? snapshot : undefined)),
      save,
    };
    const threadCache = {
      getThread: vi.fn((_conversation: string, thread: string) =>
        thread === "th1"
          ? {
              conversationId: "g1",
              threadId: "th1",
              messages: [cached],
              hasEarlierMessages: false,
              olderCursor: null,
              approvals: [],
              questions: [],
              wait: null,
              runBot: null,
              revalidatedAt: 0,
              dirty: false,
              gapped: false,
              fetchSeq: 1,
            }
          : undefined,
      ),
      saveThread: vi.fn((_conversation: string, _thread: string, draft: unknown) => draft as never),
    };
    let release!: () => void;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    const { commands } = commandsWith(async (name) => {
      await gate;
      if (name === "conversation_read") {
        return { messages: [cached, fresh], has_more: false };
      }
      return { messages: [fresh], has_more: false };
    });
    await (async () => {
      const reader = createTriageSliceReader({
        commands,
        conversationCache: conversationCache as never,
        threadCache: threadCache as never,
        chats: () => [{ id: "h1", bot: "b1" } as never],
      });
      const ref: TriageSliceRef = {
        conversationId: "h1",
        conversationKind: "chat",
        threadId: null,
      };
      reader.ensure(ref);
      // The cached tail paints while the background read is still held.
      await vi.waitFor(() => expect(reader.peek(ref)?.loaded).toBe(true));
      expect(reader.peek(ref)?.messages.map((known) => known.id)).toEqual(["m-old"]);
      release();
      await vi.waitFor(() =>
        expect(reader.peek(ref)?.messages.map((known) => known.id)).toEqual(["m-old", "m-new"]),
      );
      expect(save).not.toHaveBeenCalled();
      const threadRef: TriageSliceRef = {
        conversationId: "g1",
        conversationKind: "group",
        threadId: "th1",
      };
      reader.ensure(threadRef);
      await vi.waitFor(() =>
        expect(reader.peek(threadRef)?.messages.map((known) => known.id)).toContain("m-old"),
      );
      expect(threadCache.saveThread).not.toHaveBeenCalled();
    })();
  });

  it("prefetches silently and retries a failed read on force", async () => {
    let fail = true;
    const { commands, calls } = commandsWith(async (name) => {
      if (fail) throw new Error("offline");
      if (name === "chat_read") return { messages: [message("m1", "s1", "hi")], has_more: false };
      return { messages: [], has_more: false };
    });
    await (async () => {
      const reader = createTriageSliceReader({ commands });
      const first: TriageSliceRef = {
        conversationId: "h1",
        conversationKind: "chat",
        threadId: null,
      };
      reader.ensure(first);
      await vi.waitFor(() => expect(reader.peek(first)?.error).toBeTruthy());
      fail = false;
      reader.ensure(first, { force: true });
      await vi.waitFor(() => expect(reader.peek(first)?.loaded).toBe(true));
      expect(reader.peek(first)?.error).toBeNull();
      const items = [
        {
          key: "a",
          conversationId: "h2",
          conversationKind: "chat",
          threadId: null,
          focusMessageId: null,
        } as TriageItem,
        {
          key: "b",
          conversationId: "g1",
          conversationKind: "group",
          threadId: "th1",
          focusMessageId: null,
        } as TriageItem,
      ];
      reader.prefetch(items);
      await vi.waitFor(() =>
        expect(calls.filter((call) => call.name === "chat_read").length).toBeGreaterThanOrEqual(2),
      );
      expect(triageRefOfItem(items[1]!).conversationId).toBe("g1");
    })();
  });
  it("keeps a detached focus message local and never writes the shared caches", async () => {
    const save = vi.fn();
    const saveThread = vi.fn();
    const conversationCache = {
      get: () => undefined,
      save,
    };
    const threadCache = { getThread: () => undefined, saveThread };
    const { commands, calls } = commandsWith(async (name, args) => {
      if (name !== "chat_read") return [];
      const asked = args as { message?: string; before_seq?: string };
      if (asked.message === "m-old") {
        return { messages: [message("m-old", "s1", "old focus")], has_more: false };
      }
      if (asked.before_seq !== undefined) {
        return { messages: [message("m-mid", "s2", "middle")], has_more: false };
      }
      return {
        messages: [message("m-new", "s3", "newest")],
        has_more: true,
        older_cursor: "s2",
      };
    });
    const reader = createTriageSliceReader({
      commands,
      conversationCache: conversationCache as never,
      threadCache: threadCache as never,
    });
    const ref: TriageSliceRef = {
      conversationId: "h1",
      conversationKind: "chat",
      threadId: null,
      focusMessageId: "m-old",
    };
    reader.ensure(ref);
    await vi.waitFor(() => expect(reader.peek(ref)?.loaded).toBe(true));
    expect(reader.peek(ref)?.messages.map((known) => known.id)).toEqual(["m-old", "m-new"]);
    expect(reader.peek(ref)?.olderCursor).toBe("s2");
    expect(save).not.toHaveBeenCalled();
    expect(saveThread).not.toHaveBeenCalled();
    expect(await reader.loadEarlier(ref)).toBe(true);
    expect(reader.peek(ref)?.messages.map((known) => known.id)).toEqual([
      "m-old",
      "m-mid",
      "m-new",
    ]);
    expect(calls.some((call) => call.name === "read_mark")).toBe(false);
    expect(calls.some((call) => call.name === "presence_report")).toBe(false);
    reader.dispose();
    await vi.waitFor(() => expect(reader.peek(ref)).toBeUndefined());
  });
  it("drops an in-flight earlier page after dispose", async () => {
    let releaseEarlier!: () => void;
    const gate = new Promise<void>((resolve) => {
      releaseEarlier = resolve;
    });
    const { commands } = commandsWith(async (name, args) => {
      if (name !== "chat_read") return [];
      const asked = args as { before_seq?: string };
      if (asked.before_seq !== undefined) {
        await gate;
        return { messages: [message("m-old", "s1", "old")], has_more: false };
      }
      return {
        messages: [message("m-new", "s3", "new")],
        has_more: true,
        older_cursor: "s2",
      };
    });
    const reader = createTriageSliceReader({ commands });
    const ref: TriageSliceRef = {
      conversationId: "h1",
      conversationKind: "chat",
      threadId: null,
    };
    reader.ensure(ref);
    await vi.waitFor(() => expect(reader.peek(ref)?.loaded).toBe(true));
    const earlier = reader.loadEarlier(ref);
    reader.dispose();
    releaseEarlier();
    await expect(earlier).resolves.toBe(false);
    await vi.waitFor(() => expect(reader.peek(ref)).toBeUndefined());
  });
});
