import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  clearStoredDrafts,
  loadStoredDrafts,
  MAX_STORED_DRAFT_BYTES,
  MAX_STORED_DRAFTS,
  persistDraft,
} from "./sessionDrafts";

beforeEach(() => {
  sessionStorage.clear();
  clearStoredDrafts();
});

afterEach(() => {
  vi.restoreAllMocks();
  sessionStorage.clear();
  clearStoredDrafts();
});

describe("session drafts", () => {
  it("isolates drafts by account, conversation, and draft kind", () => {
    persistDraft("u1", "draft", "h1", "first chat");
    persistDraft("u1", "draft", "h2", "second chat");
    persistDraft("u1", "thread", "g1/t1", "thread reply");
    persistDraft("u2", "draft", "h1", "other account");

    expect(loadStoredDrafts("u1")).toEqual({
      drafts: { h1: "first chat", h2: "second chat" },
      threadDrafts: { "g1/t1": "thread reply" },
    });
    expect(loadStoredDrafts("u2")).toEqual({
      drafts: { h1: "other account" },
      threadDrafts: {},
    });
    expect(loadStoredDrafts(null)).toEqual({ drafts: {}, threadDrafts: {} });

    persistDraft("u1", "draft", "h1", "   ");
    expect(loadStoredDrafts("u1").drafts).toEqual({ h2: "second chat" });
  });

  it("rejects a draft over 16 KiB and keeps at most 20 entries", () => {
    const limitText = "a".repeat(MAX_STORED_DRAFT_BYTES);
    persistDraft("u1", "draft", "limit", limitText);
    expect(loadStoredDrafts("u1").drafts.limit).toBe(limitText);

    persistDraft("u1", "draft", "limit", `${limitText}a`);
    expect(loadStoredDrafts("u1").drafts.limit).toBeUndefined();

    for (let index = 0; index < MAX_STORED_DRAFTS + 5; index += 1) {
      persistDraft("u1", "draft", `h${index}`, `text ${index}`);
    }
    const stored = loadStoredDrafts("u1").drafts;
    expect(Object.keys(stored)).toHaveLength(MAX_STORED_DRAFTS);
    expect(stored.h0).toBeUndefined();
    expect(stored.h4).toBeUndefined();
    expect(stored.h5).toBe("text 5");
    expect(stored[`h${MAX_STORED_DRAFTS + 4}`]).toBe(`text ${MAX_STORED_DRAFTS + 4}`);
  });

  it("clears every stored draft on sign-out and falls back to memory when storage is unavailable", () => {
    persistDraft("u1", "draft", "h1", "kept");
    clearStoredDrafts();
    expect(loadStoredDrafts("u1")).toEqual({ drafts: {}, threadDrafts: {} });

    const original = Object.getOwnPropertyDescriptor(window, "sessionStorage");
    Object.defineProperty(window, "sessionStorage", {
      configurable: true,
      get() {
        throw new Error("storage blocked");
      },
    });
    try {
      persistDraft("u1", "draft", "h1", "memory draft");
      expect(loadStoredDrafts("u1").drafts).toEqual({ h1: "memory draft" });
      clearStoredDrafts();
      expect(loadStoredDrafts("u1").drafts).toEqual({});
    } finally {
      if (original) Object.defineProperty(window, "sessionStorage", original);
      else Reflect.deleteProperty(window, "sessionStorage");
    }
  });
});
