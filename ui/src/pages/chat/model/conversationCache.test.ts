import { describe, expect, it } from "vitest";
import type { Approval, Chat, FileSummary, Message, RunActivity, VaultRequest } from "@/shared/api";
import {
  type ConversationSnapshotDraft,
  createConversationCache,
  MAX_CACHED_CONVERSATIONS,
  MAX_CACHED_FILES,
  MAX_CACHED_MESSAGES,
} from "./conversationCache";

function chat(id = "h1", bot = "b1"): Chat {
  return {
    id,
    owner: "u1",
    bot,
    status: "idle",
    active_run: null,
    plan: null,
  } as unknown as Chat;
}

function message(seq: number, chatId = "h1", id = `m${seq}`): Message {
  return {
    id,
    chat: chatId,
    author: { kind: "user", id: "u1" },
    acting: "u1",
    text: `text ${seq}`,
    at: "2026-01-01T00:00:00.000Z",
    seq: String(seq),
    run: null,
    file: null,
  };
}

function file(id: string, chatId = "h1"): FileSummary {
  return { id, chat: chatId, name: `${id}.txt` } as unknown as FileSummary;
}

function draft(
  id = "h1",
  overrides: Partial<ConversationSnapshotDraft> = {},
): ConversationSnapshotDraft {
  return {
    kind: "chat",
    conversation: chat(id),
    messages: [],
    hasEarlierMessages: false,
    olderCursor: null,
    files: {},
    approvals: [],
    credentials: [],
    bot: null,
    computer: null,
    computerGeneration: 0,
    activity: null,
    stoppedActivity: null,
    ...overrides,
  };
}

describe("the conversation cache", () => {
  it("keeps the most recently used Conversations within the LRU bound", () => {
    const cache = createConversationCache({ maxConversations: 2 });
    cache.save("h1", draft("h1", { messages: [message(1, "h1")] }));
    cache.save("h2", draft("h2", { messages: [message(2, "h2")] }));
    expect(cache.get("h1")?.messages[0]?.id).toBe("m1");
    cache.save("h3", draft("h3", { messages: [message(3, "h3")] }));
    expect(cache.get("h2")).toBeUndefined();
    expect(cache.get("h1")?.messages[0]?.id).toBe("m1");
    expect(cache.get("h3")?.messages[0]?.id).toBe("m3");
    expect(cache.size()).toBe(2);
  });

  it("bounds the default cache at twenty Conversations", () => {
    const cache = createConversationCache();
    for (let index = 1; index <= MAX_CACHED_CONVERSATIONS + 1; index += 1) {
      cache.save(`h${index}`, draft(`h${index}`));
    }
    expect(cache.size()).toBe(MAX_CACHED_CONVERSATIONS);
    expect(cache.get("h1")).toBeUndefined();
    expect(cache.get(`h${MAX_CACHED_CONVERSATIONS + 1}`)).toBeDefined();
  });

  it("truncates a long Conversation and aligns olderCursor to the kept head", () => {
    const cache = createConversationCache();
    const messages = Array.from({ length: 150 }, (_, index) => message(index + 1));
    const optimistic = { ...message(151), seq: "optimistic", id: "optimistic-1" };
    cache.save("h1", draft("h1", { messages: [...messages, optimistic] }));
    const saved = cache.get("h1");
    expect(saved?.messages).toHaveLength(MAX_CACHED_MESSAGES);
    expect(saved?.messages[0]?.seq).toBe("51");
    expect(saved?.olderCursor).toBe("51");
    expect(saved?.hasEarlierMessages).toBe(true);
    expect(saved?.messages.some((entry) => entry.seq === "optimistic")).toBe(false);
  });

  it("strips optimistic and detached Messages without touching an unclipped cursor", () => {
    const cache = createConversationCache();
    const optimistic = { ...message(9), seq: "optimistic", id: "optimistic-1" };
    cache.save(
      "h1",
      draft("h1", {
        messages: [message(1), message(2), message(3), optimistic],
        detachedMessageIds: ["m2"],
        hasEarlierMessages: true,
        olderCursor: "0",
      }),
    );
    const saved = cache.get("h1");
    expect(saved?.messages.map((entry) => entry.id)).toEqual(["m1", "m3"]);
    expect(saved?.hasEarlierMessages).toBe(true);
    expect(saved?.olderCursor).toBe("0");
  });

  it("keeps the Files referenced by cached Messages when pruning metadata", () => {
    const cache = createConversationCache({ maxFiles: 2 });
    cache.save(
      "h1",
      draft("h1", {
        messages: [message(1)],
        files: { f1: file("f1"), f2: file("f2"), f3: file("f3") },
      }),
    );
    const kept = cache.get("h1");
    expect(Object.keys(kept?.files ?? {}).sort()).toEqual(["f1", "f2"]);

    cache.save(
      "h1",
      draft("h1", {
        messages: [{ ...message(1), file: "f3", files: ["f3"] }],
        files: { f1: file("f1"), f2: file("f2"), f3: file("f3") },
      }),
    );
    expect(Object.keys(cache.get("h1")?.files ?? {}).sort()).toEqual(["f1", "f3"]);
    expect(MAX_CACHED_FILES).toBe(300);
  });

  it("appends live Messages once, trims the head, and stops when gapped", () => {
    const cache = createConversationCache();
    const messages = Array.from({ length: MAX_CACHED_MESSAGES }, (_, index) => message(index + 1));
    cache.save("h1", draft("h1", { messages }));
    expect(cache.appendLiveMessage("h1", message(101))).toBe(true);
    const appended = cache.get("h1");
    expect(appended?.messages).toHaveLength(MAX_CACHED_MESSAGES);
    expect(appended?.messages[0]?.seq).toBe("2");
    expect(appended?.messages.at(-1)?.seq).toBe("101");
    expect(appended?.olderCursor).toBe("2");
    expect(appended?.hasEarlierMessages).toBe(true);
    expect(appended?.dirty).toBe(true);

    expect(cache.appendLiveMessage("h1", message(101))).toBe(false);
    expect(cache.appendLiveMessage("h1", { ...message(102), seq: "optimistic" })).toBe(false);
    expect(cache.get("h1")?.messages).toHaveLength(MAX_CACHED_MESSAGES);

    cache.markAllGapped();
    expect(cache.appendLiveMessage("h1", message(102))).toBe(false);
    expect(cache.get("h1")?.messages.at(-1)?.seq).toBe("101");
    expect(cache.get("h1")?.gapped).toBe(true);
    expect(cache.get("h1")?.dirty).toBe(true);
  });

  it("blocks a late commit after eviction with the monotonic invalidation version", () => {
    const cache = createConversationCache();
    const token = cache.beginFetch("h1");
    expect(cache.invalidationVersion("h1")).toBe(0);
    cache.evict("h1");
    expect(cache.invalidationVersion("h1")).toBe(1);
    expect(cache.commit("h1", token, draft("h1", { messages: [message(1)] }))).toBe(false);
    expect(cache.get("h1")).toBeUndefined();

    const fresh = cache.beginFetch("h1");
    expect(fresh.invalidationVersion).toBe(1);
    expect(cache.commit("h1", fresh, draft("h1", { messages: [message(2)] }))).toBe(true);
    expect(cache.get("h1")?.messages[0]?.id).toBe("m2");
  });

  it("rejects a slower older fetch when a newer fetch has started", () => {
    const cache = createConversationCache();
    const older = cache.beginFetch("h1");
    const newer = cache.beginFetch("h1");
    expect(cache.commit("h1", newer, draft("h1", { messages: [message(2)] }))).toBe(true);
    expect(cache.commit("h1", older, draft("h1", { messages: [message(1)] }))).toBe(false);
    expect(cache.get("h1")?.messages[0]?.id).toBe("m2");
    expect(cache.get("h1")?.fetchSeq).toBe(newer.fetchSeq);
    expect(cache.fetchSeq("h1")).toBe(newer.fetchSeq);
  });

  it("clears every Conversation and invalidates old tokens on reset", () => {
    const cache = createConversationCache();
    cache.save("h1", draft("h1", { messages: [message(1)] }));
    const token = cache.beginFetch("h1");
    cache.reset();
    expect(cache.size()).toBe(0);
    expect(cache.get("h1")).toBeUndefined();
    expect(cache.commit("h1", token, draft("h1", { messages: [message(2)] }))).toBe(false);
    const fresh = cache.beginFetch("h1");
    expect(fresh.epoch).not.toBe(token.epoch);
    expect(cache.commit("h1", fresh, draft("h1", { messages: [message(3)] }))).toBe(true);
  });

  it("patches cached cards, Files, activity, and bot-linked Conversations", () => {
    const cache = createConversationCache();
    const approval = { approval: "a1", chat: "h1", run: "r1" } as unknown as Approval;
    const request = { request: "v1", chat: "h1", run: "r1" } as unknown as VaultRequest;
    const activity = {
      run: "r1",
      step: 1,
      actions: [],
      plan: [],
      files: [],
    } as unknown as RunActivity;
    cache.save(
      "h1",
      draft("h1", {
        conversation: chat("h1", "b1"),
        messages: [message(1)],
        files: { f1: file("f1") },
        approvals: [approval],
        credentials: [request],
        computer: { id: "p1" } as ConversationSnapshotDraft["computer"],
        activity,
        stoppedActivity: activity,
      }),
    );
    expect(cache.patchApproval("h1", "a1", { expired: true })).toBe(true);
    expect(cache.get("h1")?.approvals[0]?.expired).toBe(true);
    expect(cache.patchCredential("h1", "v1", { declined: true })).toBe(true);
    expect(cache.get("h1")?.credentials[0]?.declined).toBe(true);
    expect(cache.deleteFile("h1", "f1")).toBe(true);
    expect(cache.get("h1")?.files).toEqual({});
    expect(cache.clearFinishedActivity("h1", "r1")).toBe(true);
    expect(cache.get("h1")?.activity).toBeNull();
    expect(cache.get("h1")?.stoppedActivity).toBe(activity);
    expect(cache.get("h1")?.dirty).toBe(true);

    cache.save(
      "h2",
      draft("h2", {
        conversation: chat("h2", "b2"),
        computer: { id: "p2" } as ConversationSnapshotDraft["computer"],
      }),
    );
    cache.markDirtyByBot("b1", { clearComputer: true });
    expect(cache.get("h1")?.dirty).toBe(true);
    expect(cache.get("h1")?.computer).toBeNull();
    expect(cache.get("h2")?.dirty).toBe(false);

    const token = cache.beginFetch("h3");
    cache.evictByBot("b2", ["h3"]);
    expect(cache.get("h2")).toBeUndefined();
    expect(cache.invalidationVersion("h3")).toBeGreaterThan(0);
    expect(cache.commit("h3", token, draft("h3"))).toBe(false);
  });
  it("abandons a silent late read after a live mutation or gap and preserves dirty/gapped on commit", () => {
    const cache = createConversationCache();
    cache.save("h1", draft("h1", { messages: [message(1)] }));
    const live = cache.beginFetch("h1");
    cache.appendLiveMessage("h1", message(2));
    expect(cache.hasNewerMutations(live)).toBe(true);
    expect(cache.isSuperseded(live)).toBe(false);
    expect(cache.isInvalidated(live)).toBe(false);
    expect(cache.commit("h1", live, draft("h1", { messages: [message(1)] }))).toBe(true);
    const afterLive = cache.get("h1");
    expect(afterLive?.messages.map((entry) => entry.id)).toEqual(["m1"]);
    expect(afterLive?.dirty).toBe(true);

    const gapped = cache.beginFetch("h1");
    cache.markAllGapped();
    expect(cache.hasNewerMutations(gapped)).toBe(true);
    expect(cache.commit("h1", gapped, draft("h1", { messages: [message(1), message(2)] }))).toBe(
      true,
    );
    const afterGap = cache.get("h1");
    expect(afterGap?.messages.map((entry) => entry.id)).toEqual(["m1", "m2"]);
    expect(afterGap?.gapped).toBe(true);
    expect(afterGap?.dirty).toBe(true);

    const superseded = cache.beginFetch("h1");
    cache.beginFetch("h1");
    expect(cache.isSuperseded(superseded)).toBe(true);
    expect(cache.isCurrent(superseded)).toBe(false);
    expect(cache.isInvalidated(superseded)).toBe(false);
  });

  it("patches a decided Approval across cached Conversations when the target is unknown", () => {
    const cache = createConversationCache();
    const approval = {
      approval: "a1",
      chat: "h1",
      run: "r1",
      decided: false,
    } as unknown as Approval;
    cache.save("h1", draft("h1", { approvals: [approval] }));
    cache.save("h2", draft("h2"));
    expect(cache.patchApprovalAcross("a1", { decided: true })).toBe(true);
    expect(cache.get("h1")?.approvals[0]?.decided).toBe(true);
    expect(cache.get("h1")?.dirty).toBe(true);
    expect(cache.patchApprovalAcross("missing", { decided: true })).toBe(false);
  });

  it("evicts missing Conversations and in-flight fetches strictly within their kind", () => {
    const cache = createConversationCache();
    cache.save("h1", draft("h1", { kind: "chat" }));
    cache.save("h2", draft("h2", { kind: "chat" }));
    cache.save("g1", draft("g1", { kind: "group" }));
    const inFlightChat = cache.beginFetch("h3", "chat");
    const inFlightGroup = cache.beginFetch("g2", "group");

    cache.evictMissing("chat", ["h1"]);
    expect(cache.get("h1")).toBeDefined();
    expect(cache.get("h2")).toBeUndefined();
    expect(cache.isInvalidated(inFlightChat)).toBe(true);
    expect(cache.commit("h3", inFlightChat, draft("h3", { kind: "chat" }))).toBe(false);
    // Groups stay completely untouched by a Chat roster eviction.
    expect(cache.get("g1")).toBeDefined();
    expect(cache.isInvalidated(inFlightGroup)).toBe(false);

    cache.evictMissing("group", []);
    expect(cache.get("g1")).toBeUndefined();
    expect(cache.isInvalidated(inFlightGroup)).toBe(true);
    expect(cache.commit("g2", inFlightGroup, draft("g2", { kind: "group" }))).toBe(false);
    expect(cache.get("h1")).toBeDefined();
  });
});
