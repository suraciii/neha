// The Primary Bot digest card's local decisions: which messages ask about
// progress, when a return counts as away, when a refresh or acknowledgement
// runs, and how an offline away return flushes after reconnect.
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Commands, Conversation, DigestSnapshotResult } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import {
  createDigestRuntime,
  DIGEST_AWAY_MS,
  DIGEST_LAST_ACTIVE_KEY,
  type DigestRuntime,
  digestLastActiveKey,
  looksLikeProgressAsk,
} from "./digest";
import type { ChatState } from "./store";

const runtimes: DigestRuntime[] = [];

afterEach(() => {
  for (const runtime of runtimes.splice(0)) runtime.stop();
  vi.useRealTimers();
  vi.restoreAllMocks();
  localStorage.clear();
  flush(() => setLocale("en-US"));
  Reflect.deleteProperty(document, "visibilityState");
});

function state(overrides: Partial<ChatState> = {}): ChatState {
  return {
    digest: null,
    recentOutcomes: [],
    attentionLoaded: false,
    bots: [],
    chats: [],
    ...overrides,
  } as unknown as ChatState;
}

function snapshot(overrides: Partial<DigestSnapshotResult> = {}): DigestSnapshotResult {
  return {
    waiting: 0,
    unread_outcomes: 2,
    backlog: 2,
    summary: "Two updates are waiting.",
    summary_source: "model",
    fingerprint: "fp-1",
    ...overrides,
  };
}

function setup(options: {
  chat?: ChatState;
  accountId?: string | null;
  waitingCount?: () => number;
  retryableCount?: () => number;
  activeConversation?: () => Conversation | null;
  connected?: boolean;
  reply?: (name: string, args?: unknown) => Promise<unknown> | unknown;
}) {
  const chat = options.chat ?? state();
  let connected = options.connected ?? true;
  const command = vi.fn(async (name: string, args?: unknown) => {
    if (options.reply) return options.reply(name, args);
    if (name === "digest_snapshot") return snapshot();
    if (name === "digest_ack") return { seen_at: "2026-01-01T00:00:00.000Z" };
    return undefined;
  });
  const refreshAttention = vi.fn();
  const commands = {
    command,
    isConnected: () => connected,
  } as unknown as Commands;
  const runtime = createDigestRuntime({
    commands,
    chat,
    updateChat: (patch) => {
      Object.assign(chat, patch);
    },
    accountId: () => (options.accountId === undefined ? "u1" : options.accountId),
    waitingCount: options.waitingCount ?? (() => 0),
    retryableCount: options.retryableCount ?? (() => 0),
    activeConversation: options.activeConversation ?? (() => null),
    refreshAttention,
  });
  runtimes.push(runtime);
  return {
    chat,
    command,
    refreshAttention,
    runtime,
    setConnected: (next: boolean) => {
      connected = next;
    },
  };
}

async function settle(): Promise<void> {
  for (let turn = 0; turn < 8; turn += 1) await Promise.resolve();
}

function setVisibility(value: "visible" | "hidden"): void {
  Object.defineProperty(document, "visibilityState", { configurable: true, get: () => value });
  document.dispatchEvent(new Event("visibilitychange"));
}

describe("looksLikeProgressAsk", () => {
  it("matches real progress questions in both languages", () => {
    for (const text of [
      "有什么需要我审批",
      "还有待办吗",
      "进度怎么样",
      "show me progress",
      "anything waiting",
      "any updates",
      "what's left?",
      "catch me up",
      "what happened",
    ]) {
      expect(looksLikeProgressAsk(text), text).toBe(true);
    }
  });

  it("rejects code, tooling, and writing contexts", () => {
    for (const text of [
      "Fix HTTP status 500",
      "check git status",
      "progress bar",
      "帮我写周报汇报",
      "CSS",
      "summarize this file",
      "总结这个文件",
      "a long ordinary instruction that happens to mention progress later on",
    ]) {
      expect(looksLikeProgressAsk(text), text).toBe(false);
    }
  });
});

describe("away detection", () => {
  it("isolates the remembered instant by account", () => {
    expect(digestLastActiveKey("u1")).toBe(`${DIGEST_LAST_ACTIVE_KEY}:u1`);
    expect(digestLastActiveKey(null)).toBeNull();
  });

  it("treats a visible window blurred past the threshold as away on focus", async () => {
    vi.useFakeTimers();
    const start = new Date("2026-01-01T09:00:00Z").getTime();
    vi.setSystemTime(start);
    const { runtime, chat, command } = setup({});
    runtime.start();
    flush(() => window.dispatchEvent(new Event("blur")));
    vi.setSystemTime(start + DIGEST_AWAY_MS + 60_000);
    flush(() => window.dispatchEvent(new Event("focus")));
    await settle();
    expect(command).toHaveBeenCalledWith(
      "digest_snapshot",
      expect.objectContaining({ locale: "en-US" }),
      undefined,
      undefined,
      expect.anything(),
    );
    expect(chat.digest?.fingerprint).toBe("fp-1");
  });

  it("does not treat a returning tab as away when another tab stayed active", async () => {
    vi.useFakeTimers();
    const start = new Date("2026-01-01T09:00:00Z").getTime();
    vi.setSystemTime(start);
    const { runtime, command } = setup({});
    runtime.start();
    setVisibility("hidden");
    vi.setSystemTime(start + 10 * 60_000);
    // Another tab of the same account wrote a newer active instant.
    localStorage.setItem(digestLastActiveKey("u1") as string, String(start + 10 * 60_000));
    vi.setSystemTime(start + 16 * 60_000);
    setVisibility("visible");
    await settle();
    expect(command).not.toHaveBeenCalled();
  });

  it("short-circuits an away refresh when loaded attention has fewer than two items", async () => {
    const chat = state({ attentionLoaded: true });
    const { runtime, command } = setup({ chat });
    await runtime.refresh("away");
    expect(command).not.toHaveBeenCalled();
  });

  it("keeps an away refresh across a disconnected read and flushes it on reconnect", async () => {
    vi.useFakeTimers();
    const start = new Date("2026-01-01T09:00:00Z").getTime();
    vi.setSystemTime(start);
    localStorage.setItem(
      digestLastActiveKey("u1") as string,
      String(start - DIGEST_AWAY_MS - 60_000),
    );
    let attempts = 0;
    const { runtime, chat, command, setConnected } = setup({
      connected: false,
      reply: (name) => {
        if (name !== "digest_snapshot") return undefined;
        attempts += 1;
        return snapshot();
      },
    });
    runtime.start();
    await settle();
    expect(command).not.toHaveBeenCalled();
    setConnected(true);
    runtime.connectionChanged(true);
    await settle();
    expect(attempts).toBe(1);
    expect(chat.digest?.fingerprint).toBe("fp-1");
  });

  it("retries an away read that failed while connected on the next reconnect", async () => {
    vi.useFakeTimers();
    const start = new Date("2026-01-01T09:00:00Z").getTime();
    vi.setSystemTime(start);
    localStorage.setItem(
      digestLastActiveKey("u1") as string,
      String(start - DIGEST_AWAY_MS - 60_000),
    );
    let attempts = 0;
    const { runtime, chat, command } = setup({
      reply: (name) => {
        if (name !== "digest_snapshot") return undefined;
        attempts += 1;
        if (attempts === 1) throw new Error("closed");
        return snapshot();
      },
    });
    runtime.start();
    await settle();
    expect(attempts).toBe(1);
    expect(chat.digest).toBeNull();
    runtime.connectionChanged(true);
    await settle();
    expect(attempts).toBe(2);
    expect(chat.digest?.fingerprint).toBe("fp-1");
    expect(command).toHaveBeenCalledTimes(2);
  });
});

describe("acknowledging and language", () => {
  it("sends the newest shown outcome cursor and skips the call when none was shown", async () => {
    const chat = state({
      recentOutcomes: [
        { task: "t1", seq: "8" },
        { task: "t2", seq: "12" },
      ] as ChatState["recentOutcomes"],
    });
    const { runtime, command, refreshAttention } = setup({ chat });
    await runtime.ack();
    expect(command).toHaveBeenCalledWith(
      "digest_ack",
      { up_to_seq: "12" },
      undefined,
      undefined,
      expect.anything(),
    );
    expect(chat.recentOutcomes).toEqual([]);
    expect(refreshAttention).toHaveBeenCalledTimes(1);

    command.mockClear();
    await runtime.ack();
    expect(command).not.toHaveBeenCalled();
    expect(refreshAttention).toHaveBeenCalledTimes(1);
  });

  it("passes the current UI locale with the snapshot request", async () => {
    const { runtime, command } = setup({});
    await runtime.refresh("asked");
    expect(command).toHaveBeenLastCalledWith(
      "digest_snapshot",
      { locale: "en-US" },
      undefined,
      undefined,
      expect.anything(),
    );
    flush(() => setLocale("zh-CN"));
    await runtime.refresh("asked");
    expect(command).toHaveBeenLastCalledWith(
      "digest_snapshot",
      { locale: "zh-CN" },
      undefined,
      undefined,
      expect.anything(),
    );
  });
});

describe("keeping the last actionable item", () => {
  const openCard = {
    fingerprint: "fp-open",
    summary: "Open card.",
    source: "fallback" as const,
    waiting: 1,
    unreadOutcomes: 0,
    backlog: 1,
    collapsed: false,
    trigger: "away" as const,
    computerUpdates: [],
  };

  it("keeps an open card for one waiting request without requesting a snapshot", async () => {
    const chat = state({ digest: { ...openCard }, attentionLoaded: true });
    const { runtime, command } = setup({ chat, waitingCount: () => 1 });
    await runtime.refresh("refresh");
    expect(command).not.toHaveBeenCalled();
    expect(chat.digest?.fingerprint).toBe("fp-open");
  });

  it("keeps an open card for one retryable failure without requesting a snapshot", async () => {
    const chat = state({ digest: { ...openCard }, attentionLoaded: true });
    const { runtime, command } = setup({
      chat,
      retryableCount: () => 1,
    });
    await runtime.refresh("refresh");
    expect(command).not.toHaveBeenCalled();
    expect(chat.digest?.fingerprint).toBe("fp-open");
  });

  it("clears an open card when only one completed outcome remains", async () => {
    const chat = state({
      digest: { ...openCard, waiting: 0, unreadOutcomes: 1 },
      recentOutcomes: [{ task: "t1", seq: "1" }] as ChatState["recentOutcomes"],
      attentionLoaded: true,
    });
    const { runtime, command } = setup({ chat });
    await runtime.refresh("refresh");
    expect(command).not.toHaveBeenCalled();
    expect(chat.digest).toBeNull();
  });

  it("keeps the open card when the Space answers a below-threshold snapshot", async () => {
    const chat = state({
      digest: { ...openCard },
      recentOutcomes: [{ task: "t1", seq: "1" }] as ChatState["recentOutcomes"],
      attentionLoaded: true,
    });
    const { runtime, command } = setup({
      chat,
      waitingCount: () => 1,
      reply: (name) =>
        name === "digest_snapshot"
          ? snapshot({ backlog: 1, summary: "Below threshold.", fingerprint: "fp-low" })
          : undefined,
    });
    await runtime.refresh("refresh");
    expect(command).toHaveBeenCalledTimes(1);
    expect(chat.digest?.fingerprint).toBe("fp-open");
    expect(chat.digest?.summary).toBe("Open card.");
  });

  it("does not open a card for a below-threshold initial snapshot", async () => {
    const { runtime, chat, command } = setup({
      reply: (name) =>
        name === "digest_snapshot"
          ? snapshot({ backlog: 1, summary: null, fingerprint: null })
          : undefined,
    });
    await runtime.refresh("away");
    expect(command).toHaveBeenCalledTimes(1);
    expect(chat.digest).toBeNull();
  });
});
