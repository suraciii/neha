// The Primary Bot digest card's local decisions: which messages ask about
// progress, when a return counts as away, when a refresh or acknowledgement
// runs, and how an offline away return flushes after reconnect.
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { BoardTaskOutcome, Commands, Conversation, DigestSnapshotResult } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import {
  createDigestRuntime,
  DIGEST_AWAY_MS,
  DIGEST_LAST_ACTIVE_KEY,
  type DigestRuntime,
  digestBatchReplaced,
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

function outcome(task: string, seq: string): BoardTaskOutcome {
  return {
    board: "bd1",
    board_name: "Launch Board",
    task,
    thread: `th-${task}`,
    title: task,
    state: "completed",
    result_hint: "",
    files: [],
    pages: [],
    at: "2026-01-01T00:00:00.000Z",
    seq,
  };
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

function openDigest(overrides: Partial<NonNullable<ChatState["digest"]>> = {}) {
  return {
    fingerprint: "fp-open",
    summary: "Open card.",
    source: "fallback" as const,
    waiting: 2,
    unreadOutcomes: 0,
    backlog: 2,
    collapsed: false,
    trigger: "away" as const,
    computerUpdates: [],
    members: ["q1", "q2"],
    ...overrides,
  };
}

function setup(options: {
  chat?: ChatState;
  accountId?: string | null;
  waitingCount?: () => number;
  retryableCount?: () => number;
  unknownWaitingCount?: () => number;
  batchMembers?: () => readonly string[];
  attentionGeneration?: () => number;
  activeConversation?: () => Conversation | null;
  connected?: boolean;
  backgroundRefreshKey?: () => string;
  contentKey?: () => string;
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
  const patches: Array<Partial<ChatState>> = [];
  const commands = {
    command,
    isConnected: () => connected,
  } as unknown as Commands;
  const runtime = createDigestRuntime({
    commands,
    chat,
    updateChat: (patch) => {
      patches.push(patch);
      Object.assign(chat, patch);
    },
    accountId: () => (options.accountId === undefined ? "u1" : options.accountId),
    waitingCount: options.waitingCount ?? (() => 0),
    retryableCount: options.retryableCount ?? (() => 0),
    unknownWaitingCount: options.unknownWaitingCount ?? (() => 0),
    batchMembers: options.batchMembers ?? (() => []),
    attentionGeneration: options.attentionGeneration ?? (() => 0),
    backgroundRefreshKey: options.backgroundRefreshKey,
    contentKey: options.contentKey,
    activeConversation: options.activeConversation ?? (() => null),
    refreshAttention,
  });
  runtimes.push(runtime);
  return {
    chat,
    command,
    patches,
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
    const chat = state({ attentionLoaded: true });
    const {
      runtime,
      chat: current,
      command,
    } = setup({
      chat,
      waitingCount: () => 2,
    });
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
    expect(current.digest?.fingerprint).toBe("fp-1");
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
      waitingCount: () => 2,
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
    // The first projection binds the batch identity before the read leaves.
    expect(command).not.toHaveBeenCalled();
    chat.attentionLoaded = true;
    runtime.recheckQualification();
    await settle();
    expect(attempts).toBe(1);
    expect(chat.digest?.fingerprint).toBe("fp-1");
  });

  it("keeps an away return until the projection for the reconnect lands", async () => {
    vi.useFakeTimers();
    const start = new Date("2026-01-01T09:00:00Z").getTime();
    vi.setSystemTime(start);
    const [waiting, setWaiting] = createSignal(2);
    const [members, setMembers] = createSignal<readonly string[]>(["q1", "q2"]);
    const [generation, setGeneration] = createSignal(0);
    const chat = state({ attentionLoaded: true });
    const { runtime, command, setConnected } = setup({
      chat,
      waitingCount: () => waiting(),
      batchMembers: () => members(),
      attentionGeneration: () => generation(),
    });
    runtime.start();
    flush(() => window.dispatchEvent(new Event("blur")));
    vi.setSystemTime(start + DIGEST_AWAY_MS + 60_000);
    runtime.connectionChanged(false);
    setConnected(false);
    flush(() => window.dispatchEvent(new Event("focus")));
    await settle();
    // The pre-disconnect cache must not consume the return: no snapshot yet.
    expect(command).not.toHaveBeenCalled();

    // The connection returns before the recovery page; the trigger still
    // waits for the new projection instead of opening the old batch.
    setConnected(true);
    runtime.connectionChanged(true);
    await settle();
    expect(command).not.toHaveBeenCalled();

    setWaiting(2);
    setMembers(["x1", "x2"]);
    setGeneration(1);
    flush();
    runtime.recheckQualification();
    await settle();
    expect(command).toHaveBeenCalledTimes(1);
    expect(chat.digest?.fingerprint).toBe("fp-1");
    expect(chat.digest?.members).toEqual(["x1", "x2"]);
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
      chat: state({ attentionLoaded: true }),
      waitingCount: () => 2,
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

  it("revokes a failed away retry when its original batch was fully replaced", async () => {
    let members = ["q1", "q2"];
    let generation = 0;
    let reject!: (reason: Error) => void;
    let attempts = 0;
    const chat = state({ attentionLoaded: true });
    const { runtime } = setup({
      chat,
      waitingCount: () => 2,
      batchMembers: () => members,
      attentionGeneration: () => generation,
      reply: (name) => {
        if (name !== "digest_snapshot") return undefined;
        attempts += 1;
        return new Promise<DigestSnapshotResult>((_resolve, rejectFirst) => {
          reject = rejectFirst;
        });
      },
    });
    const first = runtime.refresh("away");
    await Promise.resolve();
    // A complete replacement lands while the read is on the wire; the
    // revoked qualification must not arm a retry for the new batch.
    members = ["x1", "x2"];
    generation = 1;
    runtime.recheckQualification();
    reject(new Error("closed"));
    await first;
    runtime.connectionChanged(true);
    await settle();
    expect(attempts).toBe(1);
    expect(chat.digest).toBeNull();
  });

  it("revokes a failed away retry when a later projection replaces the batch", async () => {
    let members = ["q1", "q2"];
    let generation = 0;
    let attempts = 0;
    const chat = state({ attentionLoaded: true });
    const { runtime } = setup({
      chat,
      waitingCount: () => 2,
      batchMembers: () => members,
      attentionGeneration: () => generation,
      reply: (name) => {
        if (name !== "digest_snapshot") return undefined;
        attempts += 1;
        return Promise.reject(new Error("closed"));
      },
    });
    await runtime.refresh("away");
    expect(attempts).toBe(1);
    // The failed retry is parked with its original members; the replacement
    // revokes it before the reconnect tries again.
    members = ["x1", "x2"];
    generation = 1;
    runtime.recheckQualification();
    runtime.connectionChanged(true);
    await settle();
    expect(attempts).toBe(1);
    expect(chat.digest).toBeNull();
  });

  it("retries a failed away read when the batch is unchanged", async () => {
    let attempts = 0;
    const chat = state({ attentionLoaded: true });
    const { runtime } = setup({
      chat,
      waitingCount: () => 2,
      batchMembers: () => ["q1", "q2"],
      reply: (name) => {
        if (name !== "digest_snapshot") return undefined;
        attempts += 1;
        if (attempts === 1) throw new Error("closed");
        return snapshot({ waiting: 2, unread_outcomes: 0, backlog: 2, fingerprint: "fp-retry" });
      },
    });
    await runtime.refresh("away");
    expect(attempts).toBe(1);
    runtime.connectionChanged(true);
    await settle();
    expect(attempts).toBe(2);
    expect(chat.digest?.fingerprint).toBe("fp-retry");
  });

  it("parks a same-batch answer across an unconfirmed generation and re-reads after confirmation", async () => {
    const members = ["q1", "q2"];
    let generation = 0;
    let waiting = 2;
    let unknown = 0;
    let release!: (value: DigestSnapshotResult) => void;
    let attempts = 0;
    const chat = state({ attentionLoaded: true });
    const { runtime } = setup({
      chat,
      waitingCount: () => waiting,
      unknownWaitingCount: () => unknown,
      batchMembers: () => members,
      attentionGeneration: () => generation,
      reply: (name) => {
        if (name !== "digest_snapshot") return undefined;
        attempts += 1;
        if (attempts === 1) {
          return new Promise<DigestSnapshotResult>((resolve) => {
            release = resolve;
          });
        }
        return snapshot({ waiting: 2, unread_outcomes: 0, backlog: 2, fingerprint: "fp-b" });
      },
    });
    const first = runtime.refresh("away");
    await Promise.resolve();
    // A new generation with the same members and an unconfirmed table: the
    // stale answer is dropped, but the original trigger stays parked.
    generation = 1;
    waiting = 0;
    unknown = 2;
    release(snapshot({ waiting: 2, unread_outcomes: 0, backlog: 2, fingerprint: "fp-a" }));
    await first;
    await settle();
    expect(attempts).toBe(1);
    expect(chat.digest).toBeNull();
    // The table confirms the same batch: the parked trigger reads once more.
    generation = 2;
    waiting = 2;
    unknown = 0;
    runtime.recheckQualification();
    await settle();
    expect(attempts).toBe(2);
    expect(chat.digest?.fingerprint).toBe("fp-b");
    expect(chat.digest?.members).toEqual(["q1", "q2"]);
  });

  it("parks a queued trigger across an unconfirmed generation and re-reads after confirmation", async () => {
    const members = ["q1", "q2"];
    let generation = 0;
    let waiting = 2;
    let unknown = 0;
    let release!: (value: DigestSnapshotResult) => void;
    let attempts = 0;
    const chat = state({ attentionLoaded: true });
    const { runtime } = setup({
      chat,
      waitingCount: () => waiting,
      unknownWaitingCount: () => unknown,
      batchMembers: () => members,
      attentionGeneration: () => generation,
      reply: (name) => {
        if (name !== "digest_snapshot") return undefined;
        attempts += 1;
        if (attempts === 1) {
          return new Promise<DigestSnapshotResult>((resolve) => {
            release = resolve;
          });
        }
        return snapshot({ waiting: 2, unread_outcomes: 0, backlog: 2, fingerprint: "fp-q" });
      },
    });
    const first = runtime.refresh("asked");
    await Promise.resolve();
    void runtime.refresh("asked");
    generation = 1;
    waiting = 0;
    unknown = 2;
    release(snapshot({ waiting: 2, unread_outcomes: 0, backlog: 2, fingerprint: "fp-a" }));
    await first;
    await settle();
    expect(attempts).toBe(1);
    expect(chat.digest).toBeNull();
    generation = 2;
    waiting = 2;
    unknown = 0;
    runtime.recheckQualification();
    await settle();
    expect(attempts).toBe(2);
    expect(chat.digest?.fingerprint).toBe("fp-q");
  });

  it("revokes a queued trigger when the batch is replaced even if its members return", async () => {
    let members = ["q1", "q2"];
    let generation = 0;
    let release!: (value: DigestSnapshotResult) => void;
    let attempts = 0;
    const chat = state({ attentionLoaded: true });
    const { runtime } = setup({
      chat,
      waitingCount: () => 2,
      batchMembers: () => members,
      attentionGeneration: () => generation,
      reply: (name) => {
        if (name !== "digest_snapshot") return undefined;
        attempts += 1;
        if (attempts === 1) {
          return new Promise<DigestSnapshotResult>((resolve) => {
            release = resolve;
          });
        }
        return snapshot({ waiting: 2, unread_outcomes: 0, backlog: 2, fingerprint: "fp-n" });
      },
    });
    const first = runtime.refresh("asked");
    await Promise.resolve();
    void runtime.refresh("asked");
    // A full replacement is observed, then the original members return before
    // the first answer lands: the queued trigger stays revoked.
    members = ["x1", "x2"];
    generation = 1;
    runtime.recheckQualification();
    members = ["q1", "q2"];
    generation = 2;
    runtime.recheckQualification();
    release(snapshot({ waiting: 2, unread_outcomes: 0, backlog: 2, fingerprint: "fp-a" }));
    await first;
    await settle();
    expect(attempts).toBe(1);
    expect(chat.digest).toBeNull();
  });
  it("revokes a failed away retry when a shown card's batch is fully replaced", async () => {
    let members = ["q1", "q2"];
    let generation = 0;
    let attempts = 0;
    let fail = true;
    const chat = state({
      digest: openDigest({ waiting: 2, backlog: 2 }),
      attentionLoaded: true,
    });
    const { runtime, command } = setup({
      chat,
      waitingCount: () => 2,
      batchMembers: () => members,
      attentionGeneration: () => generation,
      reply: (name) => {
        if (name !== "digest_snapshot") return undefined;
        attempts += 1;
        if (fail) throw new Error("timeout");
        return snapshot({
          waiting: 2,
          unread_outcomes: 0,
          backlog: 2,
          fingerprint: "fp-x",
        });
      },
    });
    await runtime.refresh("away");
    await settle();
    expect(attempts).toBe(1);
    expect(chat.digest?.fingerprint).toBe("fp-open");

    // A complete replacement retires the shown card and revokes its bound
    // failed retry; an ordinary reconnect must not open the new batch.
    members = ["x1", "x2"];
    generation = 1;
    fail = false;
    runtime.retireCard();
    chat.digest = null;
    runtime.recheckQualification();
    await settle();
    expect(attempts).toBe(1);
    expect(chat.digest).toBeNull();
    runtime.connectionChanged(true);
    await settle();
    expect(attempts).toBe(1);
    expect(chat.digest).toBeNull();
    expect(command).toHaveBeenCalledTimes(1);
  });

  it("keeps a queued ask bound to its own members when only part of its batch leaves", async () => {
    let members = ["q1", "q2"];
    let generation = 0;
    let release!: (value: DigestSnapshotResult) => void;
    let attempts = 0;
    const chat = state({ attentionLoaded: true });
    const { runtime } = setup({
      chat,
      waitingCount: () => members.length,
      batchMembers: () => members,
      attentionGeneration: () => generation,
      reply: (name) => {
        if (name !== "digest_snapshot") return undefined;
        attempts += 1;
        if (attempts === 1) {
          return new Promise<DigestSnapshotResult>((resolve) => {
            release = resolve;
          });
        }
        return snapshot({
          waiting: 2,
          unread_outcomes: 0,
          backlog: 2,
          fingerprint: "fp-asked",
        });
      },
    });
    const first = runtime.refresh("away");
    await Promise.resolve();
    // A complete calibration grows the batch to four members; the queued ask
    // records all four, then only the original two leave.
    members = ["q1", "q2", "x1", "x2"];
    generation = 1;
    runtime.recheckQualification();
    void runtime.refresh("asked");
    expect(attempts).toBe(1);
    members = ["x1", "x2"];
    generation = 2;
    runtime.recheckQualification();
    release(snapshot({ waiting: 2, unread_outcomes: 0, backlog: 2, fingerprint: "fp-a" }));
    await first;
    await settle();
    expect(attempts).toBe(2);
    expect(chat.digest?.fingerprint).toBe("fp-asked");
    expect(chat.digest?.trigger).toBe("asked");
    expect(chat.digest?.members).toEqual(["x1", "x2"]);
  });

  it("revokes a queued ask on its own full replacement even if its members return", async () => {
    let members = ["q1", "q2"];
    let generation = 0;
    let release!: (value: DigestSnapshotResult) => void;
    let attempts = 0;
    const chat = state({ attentionLoaded: true });
    const { runtime } = setup({
      chat,
      waitingCount: () => members.length,
      batchMembers: () => members,
      attentionGeneration: () => generation,
      reply: (name) => {
        if (name !== "digest_snapshot") return undefined;
        attempts += 1;
        if (attempts === 1) {
          return new Promise<DigestSnapshotResult>((resolve) => {
            release = resolve;
          });
        }
        return snapshot({ waiting: 2, unread_outcomes: 0, backlog: 2, fingerprint: "fp-new" });
      },
    });
    const first = runtime.refresh("away");
    await Promise.resolve();
    // The first qualification is revoked by q -> x while its read still holds
    // the transport; the real ask for x is queued independently.
    members = ["x1", "x2"];
    generation = 1;
    runtime.recheckQualification();
    void runtime.refresh("asked");
    // x -> y is a full replacement of the queued ask's own members, so it is
    // revoked permanently even when x returns before the first read lands.
    members = ["y1", "y2"];
    generation = 2;
    runtime.recheckQualification();
    members = ["x1", "x2"];
    generation = 3;
    runtime.recheckQualification();
    release(snapshot({ waiting: 2, unread_outcomes: 0, backlog: 2, fingerprint: "fp-a" }));
    await first;
    await settle();
    expect(attempts).toBe(1);
    expect(chat.digest).toBeNull();
  });

  it("parks a queued ask behind a background refresh across an unconfirmed generation", async () => {
    const members = ["q1", "q2"];
    let generation = 0;
    let waiting = 2;
    let unknown = 0;
    let release!: (value: DigestSnapshotResult) => void;
    let attempts = 0;
    const chat = state({
      digest: openDigest({ waiting: 2, backlog: 2 }),
      attentionLoaded: true,
    });
    const { runtime } = setup({
      chat,
      waitingCount: () => waiting,
      unknownWaitingCount: () => unknown,
      batchMembers: () => members,
      attentionGeneration: () => generation,
      reply: (name) => {
        if (name !== "digest_snapshot") return undefined;
        attempts += 1;
        if (attempts === 1) {
          return new Promise<DigestSnapshotResult>((resolve) => {
            release = resolve;
          });
        }
        return snapshot({ waiting: 2, unread_outcomes: 0, backlog: 2, fingerprint: "fp-q" });
      },
    });
    const first = runtime.refresh("refresh");
    await Promise.resolve();
    void runtime.refresh("asked");
    generation = 1;
    waiting = 0;
    unknown = 2;
    runtime.recheckQualification();
    release(snapshot({ waiting: 2, unread_outcomes: 0, backlog: 2, fingerprint: "fp-old" }));
    await first;
    await settle();
    expect(attempts).toBe(1);
    generation = 2;
    waiting = 2;
    unknown = 0;
    runtime.recheckQualification();
    await settle();
    expect(attempts).toBe(2);
    expect(chat.digest?.fingerprint).toBe("fp-q");
    expect(chat.digest?.trigger).toBe("asked");
  });

  it("keeps the newer explicit ask title over an older parked away trigger", async () => {
    const members = ["q1", "q2"];
    let generation = 0;
    let waiting = 2;
    let unknown = 0;
    let releaseA!: (value: DigestSnapshotResult) => void;
    let releaseB!: (value: DigestSnapshotResult) => void;
    let attempts = 0;
    const chat = state({ attentionLoaded: true });
    const { runtime } = setup({
      chat,
      waitingCount: () => waiting,
      unknownWaitingCount: () => unknown,
      batchMembers: () => members,
      attentionGeneration: () => generation,
      reply: (name) => {
        if (name !== "digest_snapshot") return undefined;
        attempts += 1;
        if (attempts === 1) {
          return new Promise<DigestSnapshotResult>((resolve) => {
            releaseA = resolve;
          });
        }
        if (attempts === 2) {
          return new Promise<DigestSnapshotResult>((resolve) => {
            releaseB = resolve;
          });
        }
        return snapshot({
          waiting: 2,
          unread_outcomes: 0,
          backlog: 2,
          fingerprint: "fp-away-again",
        });
      },
    });
    const first = runtime.refresh("away");
    await Promise.resolve();
    generation = 1;
    waiting = 0;
    unknown = 2;
    releaseA(snapshot({ waiting: 2, unread_outcomes: 0, backlog: 2, fingerprint: "fp-old-away" }));
    await first;
    await settle();
    // The old away answer is parked across the unconfirmed generation.
    expect(attempts).toBe(1);
    expect(chat.digest).toBeNull();

    // A real progress ask for the same batch starts a frozen read; the table
    // confirms while it is on the wire.
    const asked = runtime.refresh("asked");
    await Promise.resolve();
    expect(attempts).toBe(2);
    generation = 2;
    waiting = 2;
    unknown = 0;
    runtime.recheckQualification();
    await settle();
    expect(attempts).toBe(2);
    releaseB(snapshot({ waiting: 2, unread_outcomes: 0, backlog: 2, fingerprint: "fp-asked" }));
    await asked;
    await settle();
    expect(attempts).toBe(2);
    expect(chat.digest?.fingerprint).toBe("fp-asked");
    expect(chat.digest?.trigger).toBe("asked");
    expect(chat.digest?.members).toEqual(["q1", "q2"]);
  });

  for (const deliverBefore of [true, false]) {
    it(`keeps a new-batch ask across the old hidden card (${deliverBefore ? "answer-first" : "table-first"})`, async () => {
      let members = ["q1", "q2"];
      let generation = 0;
      let waiting = 0;
      let unknown = 2;
      let release!: (value: DigestSnapshotResult) => void;
      let attempts = 0;
      const chat = state({
        digest: openDigest({ waiting: 2, backlog: 2 }),
        attentionLoaded: true,
      });
      const { runtime } = setup({
        chat,
        waitingCount: () => waiting,
        unknownWaitingCount: () => unknown,
        batchMembers: () => members,
        attentionGeneration: () => generation,
        reply: (name) => {
          if (name !== "digest_snapshot") return undefined;
          attempts += 1;
          if (attempts === 1) {
            return new Promise<DigestSnapshotResult>((resolve) => {
              release = resolve;
            });
          }
          return snapshot({ waiting: 2, unread_outcomes: 0, backlog: 2, fingerprint: "fp-x" });
        },
      });
      members = ["x1", "x2"];
      generation = 1;
      const asked = runtime.refresh("asked");
      await Promise.resolve();
      expect(attempts).toBe(1);
      expect(chat.digest).toBeNull();
      if (!deliverBefore) {
        waiting = 2;
        unknown = 0;
        generation = 2;
        runtime.recheckQualification();
        await settle();
      }
      release(snapshot({ waiting: 2, unread_outcomes: 0, backlog: 2, fingerprint: "fp-x" }));
      await asked;
      await settle();
      if (deliverBefore) {
        waiting = 2;
        unknown = 0;
        generation = 2;
        runtime.recheckQualification();
        await settle();
      }
      expect(chat.digest?.fingerprint).toBe("fp-x");
      expect(chat.digest?.trigger).toBe("asked");
      expect(chat.digest?.members).toEqual(["x1", "x2"]);
      expect(attempts).toBe(deliverBefore ? 2 : 1);
    });
  }

  it("keeps a new-batch away return across the old hidden card until the table confirms", async () => {
    let members = ["q1", "q2"];
    let generation = 0;
    let waiting = 0;
    let unknown = 2;
    let attempts = 0;
    const chat = state({
      digest: openDigest({ waiting: 2, backlog: 2 }),
      attentionLoaded: true,
    });
    const { runtime } = setup({
      chat,
      waitingCount: () => waiting,
      unknownWaitingCount: () => unknown,
      batchMembers: () => members,
      attentionGeneration: () => generation,
      reply: (name) => {
        if (name !== "digest_snapshot") return undefined;
        attempts += 1;
        return snapshot({ waiting: 2, unread_outcomes: 0, backlog: 2, fingerprint: "fp-x" });
      },
    });
    members = ["x1", "x2"];
    generation = 1;
    await runtime.refresh("away");
    await settle();
    expect(attempts).toBe(0);
    expect(chat.digest).toBeNull();
    waiting = 2;
    unknown = 0;
    generation = 2;
    runtime.recheckQualification();
    await settle();
    expect(attempts).toBe(1);
    expect(chat.digest?.fingerprint).toBe("fp-x");
    expect(chat.digest?.members).toEqual(["x1", "x2"]);
  });

  it("defers a shown card's background refresh while the projection is stale", async () => {
    let members = ["q1", "q2"];
    let generation = 0;
    let attempts = 0;
    const chat = state({
      digest: openDigest({ waiting: 2, backlog: 2 }),
      attentionLoaded: true,
    });
    const { runtime } = setup({
      chat,
      waitingCount: () => 2,
      batchMembers: () => members,
      attentionGeneration: () => generation,
      reply: (name) => {
        if (name !== "digest_snapshot") return undefined;
        attempts += 1;
        return snapshot({
          waiting: 2,
          unread_outcomes: 0,
          backlog: 2,
          fingerprint: "fp-fresh",
        });
      },
    });
    runtime.connectionChanged(false);
    await runtime.refresh("refresh");
    await settle();
    expect(attempts).toBe(0);
    expect(chat.digest?.fingerprint).toBe("fp-open");

    // A fresh projection of the same batch releases the deferred refresh once.
    generation = 1;
    runtime.recheckQualification();
    await settle();
    expect(attempts).toBe(1);
    expect(chat.digest?.fingerprint).toBe("fp-fresh");

    // A replaced batch clears the deferred refresh instead of reading old q.
    runtime.connectionChanged(false);
    await runtime.refresh("refresh");
    await settle();
    expect(attempts).toBe(1);
    members = ["x1", "x2"];
    generation = 2;
    runtime.recheckQualification();
    await settle();
    expect(attempts).toBe(1);
  });

  it("keeps a queued ask when the shown card retires and opens the new batch once", async () => {
    let members = ["q1", "q2"];
    let generation = 0;
    let attempts = 0;
    let releaseBackground!: (value: DigestSnapshotResult) => void;
    const chat = state({
      digest: openDigest({ waiting: 2, backlog: 2, members: ["q1", "q2"] }),
      attentionLoaded: true,
    });
    const { runtime } = setup({
      chat,
      waitingCount: () => members.length,
      batchMembers: () => members,
      attentionGeneration: () => generation,
      reply: (name) => {
        if (name !== "digest_snapshot") return undefined;
        attempts += 1;
        if (attempts === 1) {
          return new Promise<DigestSnapshotResult>((resolve) => {
            releaseBackground = resolve;
          });
        }
        return snapshot({
          waiting: 2,
          unread_outcomes: 0,
          backlog: 2,
          fingerprint: "fp-asked",
        });
      },
    });
    const background = runtime.refresh("refresh");
    await Promise.resolve();
    members = ["q1", "q2", "x1", "x2"];
    generation = 1;
    runtime.recheckQualification();
    void runtime.refresh("asked");
    members = ["x1", "x2"];
    generation = 2;
    runtime.recheckQualification();
    runtime.retireCard();
    chat.digest = null;
    releaseBackground(
      snapshot({
        waiting: 4,
        unread_outcomes: 0,
        backlog: 4,
        fingerprint: "fp-bg-stale",
      }),
    );
    await background;
    await settle();
    expect(attempts).toBe(2);
    const finalCard = chat.digest as ChatState["digest"];
    expect(finalCard?.fingerprint).toBe("fp-asked");
    expect(finalCard?.trigger).toBe("asked");
    expect(finalCard?.members).toEqual(["x1", "x2"]);
  });

  it("replaces a revoked queued ask with a later real away return", async () => {
    let members = ["q1", "q2"];
    let generation = 0;
    let attempts = 0;
    let releaseFirst!: (value: DigestSnapshotResult) => void;
    const chat = state({ attentionLoaded: true });
    const { runtime } = setup({
      chat,
      waitingCount: () => members.length,
      batchMembers: () => members,
      attentionGeneration: () => generation,
      reply: (name) => {
        if (name !== "digest_snapshot") return undefined;
        attempts += 1;
        if (attempts === 1) {
          return new Promise<DigestSnapshotResult>((resolve) => {
            releaseFirst = resolve;
          });
        }
        return snapshot({
          waiting: 2,
          unread_outcomes: 0,
          backlog: 2,
          fingerprint: "fp-y",
        });
      },
    });
    const first = runtime.refresh("away");
    await Promise.resolve();
    members = ["x1", "x2"];
    generation = 1;
    runtime.recheckQualification();
    void runtime.refresh("asked");
    members = ["y1", "y2"];
    generation = 2;
    runtime.recheckQualification();
    void runtime.refresh("away");
    releaseFirst(snapshot({ waiting: 2, unread_outcomes: 0, backlog: 2, fingerprint: "fp-a" }));
    await first;
    await settle();
    expect(attempts).toBe(2);
    expect(chat.digest?.fingerprint).toBe("fp-y");
    expect(chat.digest?.trigger).toBe("away");
    expect(chat.digest?.members).toEqual(["y1", "y2"]);
  });

  it("merges a same-signature background refresh while one is already in flight", async () => {
    let attempts = 0;
    let release!: (value: DigestSnapshotResult) => void;
    const members = ["q1", "q2"];
    const chat = state({
      digest: openDigest({ waiting: 2, backlog: 2, members: ["q1", "q2"] }),
      attentionLoaded: true,
    });
    const { runtime } = setup({
      chat,
      waitingCount: () => 2,
      batchMembers: () => members,
      reply: (name) => {
        if (name !== "digest_snapshot") return undefined;
        attempts += 1;
        if (attempts === 1) {
          return new Promise<DigestSnapshotResult>((resolve) => {
            release = resolve;
          });
        }
        return snapshot({ fingerprint: "fp-second" });
      },
    });
    const first = runtime.refresh("refresh");
    await Promise.resolve();
    void runtime.refresh("refresh");
    release(snapshot({ waiting: 2, unread_outcomes: 0, backlog: 2, fingerprint: "fp-first" }));
    await first;
    await settle();
    expect(attempts).toBe(1);
    expect(chat.digest?.fingerprint).toBe("fp-first");
  });

  it("follows up once when the projection changes while a background refresh is in flight", async () => {
    let members = ["q1", "x1"];
    let attempts = 0;
    let release!: (value: DigestSnapshotResult) => void;
    const notice = {
      computer_id: "c1",
      name: "Workstation",
      status: "update_required",
    };
    const chat = state({
      digest: openDigest({ waiting: 2, backlog: 2, members: ["q1", "q2"] }),
      attentionLoaded: true,
    });
    const { runtime } = setup({
      chat,
      waitingCount: () => members.length,
      batchMembers: () => members,
      reply: (name) => {
        if (name !== "digest_snapshot") return undefined;
        attempts += 1;
        if (attempts === 1) {
          return new Promise<DigestSnapshotResult>((resolve) => {
            release = resolve;
          });
        }
        return snapshot({
          waiting: 3,
          unread_outcomes: 0,
          backlog: 3,
          fingerprint: "fp-four",
          computer_updates: [notice as never],
        });
      },
    });
    const first = runtime.refresh("refresh");
    await Promise.resolve();
    members = ["q1", "x1", "x2"];
    void runtime.refresh("refresh");
    release(snapshot({ waiting: 2, unread_outcomes: 0, backlog: 2, fingerprint: "fp-three" }));
    await first;
    await settle();
    expect(attempts).toBe(2);
    expect(chat.digest?.fingerprint).toBe("fp-four");
    expect(chat.digest?.members).toEqual(["q1", "x1", "x2"]);
    expect(chat.digest?.computerUpdates).toEqual([notice]);
  });

  it("keeps the newer ask title when an answer lands before the table while the shown card is hidden", async () => {
    const members = ["q1", "q2"];
    let generation = 0;
    let waiting = 0;
    let unknown = 2;
    let attempts = 0;
    let release!: (value: DigestSnapshotResult) => void;
    const chat = state({
      digest: openDigest({ waiting: 2, backlog: 2, members: ["q1", "q2"] }),
      attentionLoaded: true,
    });
    const { runtime } = setup({
      chat,
      waitingCount: () => waiting,
      unknownWaitingCount: () => unknown,
      batchMembers: () => members,
      attentionGeneration: () => generation,
      reply: (name) => {
        if (name !== "digest_snapshot") return undefined;
        attempts += 1;
        if (attempts === 1) {
          return new Promise<DigestSnapshotResult>((resolve) => {
            release = resolve;
          });
        }
        return snapshot({
          waiting: 2,
          unread_outcomes: 0,
          backlog: 2,
          fingerprint: "fp-refresh",
        });
      },
    });
    const ask = runtime.refresh("asked");
    await Promise.resolve();
    release(snapshot({ waiting: 2, unread_outcomes: 0, backlog: 2, fingerprint: "fp-asked" }));
    await ask;
    await settle();
    expect(attempts).toBe(1);
    expect(chat.digest?.fingerprint).toBe("fp-open");
    waiting = 2;
    unknown = 0;
    generation = 1;
    runtime.recheckQualification();
    await runtime.refresh("refresh");
    await settle();
    expect(attempts).toBe(2);
    expect(chat.digest?.fingerprint).toBe("fp-refresh");
    expect(chat.digest?.trigger).toBe("asked");
    expect(chat.digest?.members).toEqual(["q1", "q2"]);
  });

  it("keeps the newer ask title when the table confirms before the held ask answer", async () => {
    const members = ["q1", "q2"];
    let generation = 0;
    let waiting = 0;
    let unknown = 2;
    let attempts = 0;
    let release!: (value: DigestSnapshotResult) => void;
    const chat = state({
      digest: openDigest({ waiting: 2, backlog: 2, members: ["q1", "q2"] }),
      attentionLoaded: true,
    });
    const { runtime } = setup({
      chat,
      waitingCount: () => waiting,
      unknownWaitingCount: () => unknown,
      batchMembers: () => members,
      attentionGeneration: () => generation,
      reply: (name) => {
        if (name !== "digest_snapshot") return undefined;
        attempts += 1;
        if (attempts === 1) {
          return new Promise<DigestSnapshotResult>((resolve) => {
            release = resolve;
          });
        }
        return snapshot({
          waiting: 2,
          unread_outcomes: 0,
          backlog: 2,
          fingerprint: "fp-refresh",
        });
      },
    });
    const ask = runtime.refresh("asked");
    await Promise.resolve();
    waiting = 2;
    unknown = 0;
    generation = 1;
    runtime.recheckQualification();
    void runtime.refresh("refresh");
    release(snapshot({ waiting: 2, unread_outcomes: 0, backlog: 2, fingerprint: "fp-asked" }));
    await ask;
    await settle();
    expect(attempts).toBe(2);
    expect(chat.digest?.fingerprint).toBe("fp-refresh");
    expect(chat.digest?.trigger).toBe("asked");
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
    const { runtime, command } = setup({ chat: state({ attentionLoaded: true }) });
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
      chat: state({ attentionLoaded: true }),
      waitingCount: () => 2,
      reply: (name) =>
        name === "digest_snapshot"
          ? snapshot({
              waiting: 1,
              unread_outcomes: 0,
              backlog: 1,
              summary: "One item waits.",
              fingerprint: "fp-low",
            })
          : undefined,
    });
    await runtime.refresh("away");
    expect(command).toHaveBeenCalledTimes(1);
    expect(chat.digest).toBeNull();
  });

  it("keeps the open card on an away below-threshold answer", async () => {
    const initial = state({
      digest: { ...openCard },
      recentOutcomes: [{ task: "t1", seq: "1" }] as ChatState["recentOutcomes"],
      attentionLoaded: true,
    });
    const { runtime, chat, command } = setup({
      chat: initial,
      waitingCount: () => 1,
      reply: (name) =>
        name === "digest_snapshot"
          ? snapshot({
              waiting: 0,
              unread_outcomes: 1,
              backlog: 1,
              summary: "Below threshold.",
              fingerprint: "fp-low",
            })
          : undefined,
    });
    await runtime.refresh("away");
    expect(command).toHaveBeenCalledTimes(1);
    expect(chat.digest?.fingerprint).toBe("fp-open");
    expect(chat.digest?.summary).toBe("Open card.");
  });

  it("keeps the old card when the snapshot has no summary or fingerprint", async () => {
    const initial = state({
      digest: { ...openCard },
      recentOutcomes: [{ task: "t1", seq: "1" }] as ChatState["recentOutcomes"],
      attentionLoaded: true,
    });
    const { runtime, chat, patches } = setup({
      chat: initial,
      waitingCount: () => 1,
      reply: (name) =>
        name === "digest_snapshot"
          ? snapshot({
              waiting: 1,
              unread_outcomes: 0,
              backlog: 1,
              summary: null,
              fingerprint: null,
            })
          : undefined,
    });
    await runtime.refresh("asked");
    expect(chat.digest?.fingerprint).toBe("fp-open");
    expect(chat.digest?.summary).toBe("Open card.");
    expect(patches).toHaveLength(1);
    expect(chat.digest?.trigger).toBe("asked");
  });

  it("updates an away card's trigger to asked while keeping its summary on a below-threshold answer", async () => {
    for (const reply of [
      snapshot({
        waiting: 1,
        unread_outcomes: 0,
        backlog: 1,
        summary: "Below threshold.",
        fingerprint: "fp-low",
      }),
      snapshot({
        waiting: 1,
        unread_outcomes: 0,
        backlog: 1,
        summary: null,
        fingerprint: null,
      }),
    ]) {
      const chat = state({
        digest: { ...openCard, trigger: "away" },
        attentionLoaded: true,
      });
      const { runtime, chat: current } = setup({
        chat,
        waitingCount: () => 1,
        reply: (name) => (name === "digest_snapshot" ? reply : undefined),
      });
      await runtime.refresh("asked");
      expect(current.digest?.fingerprint).toBe("fp-open");
      expect(current.digest?.summary).toBe("Open card.");
      expect(current.digest?.trigger).toBe("asked");
      expect(current.digest?.collapsed).toBe(false);
      for (const runtimeToStop of runtimes) runtimeToStop.stop();
    }
  });

  it("does not open or flash a card when muted waits leave the local backlog below two", async () => {
    const local = () =>
      state({
        attentionLoaded: true,
        recentOutcomes: [{ task: "t1", seq: "1" }] as ChatState["recentOutcomes"],
      });
    const answer = () =>
      snapshot({
        waiting: 2,
        unread_outcomes: 1,
        backlog: 3,
        summary: "Muted waits plus one result.",
        fingerprint: "fp-muted",
      });

    const awayChat = local();
    const away = setup({
      chat: awayChat,
      waitingCount: () => 0,
      reply: (name) => (name === "digest_snapshot" ? answer() : undefined),
    });
    await away.runtime.refresh("away");
    expect(away.command).not.toHaveBeenCalled();
    expect(awayChat.digest).toBeNull();
    expect(away.patches).toEqual([]);

    const askedChat = local();
    const asked = setup({
      chat: askedChat,
      waitingCount: () => 0,
      reply: (name) => (name === "digest_snapshot" ? answer() : undefined),
    });
    await asked.runtime.refresh("asked");
    expect(asked.command).toHaveBeenCalledTimes(1);
    expect(askedChat.digest).toBeNull();
    expect(asked.patches).toEqual([]);
  });

  it("ignores a late snapshot after dismiss and still opens on a later trigger", async () => {
    let release!: (value: DigestSnapshotResult) => void;
    const delayed = new Promise<DigestSnapshotResult>((resolve) => {
      release = resolve;
    });
    let calls = 0;
    const chat = state({
      digest: { ...openCard, collapsed: true },
      attentionLoaded: true,
    });
    const {
      runtime,
      chat: current,
      command,
    } = setup({
      chat,
      waitingCount: () => 2,
      reply: (name) => {
        if (name !== "digest_snapshot") return undefined;
        calls += 1;
        return calls === 1
          ? delayed
          : snapshot({ waiting: 2, unread_outcomes: 0, backlog: 2, fingerprint: "fp-new" });
      },
    });
    const first = runtime.refresh("refresh");
    await Promise.resolve();
    runtime.dismiss();
    expect(current.digest).toBeNull();
    release(
      snapshot({
        waiting: 2,
        unread_outcomes: 0,
        backlog: 2,
        summary: "Late answer.",
        fingerprint: "fp-late",
      }),
    );
    await first;
    await Promise.resolve();
    expect(current.digest).toBeNull();
    expect(command).toHaveBeenCalledTimes(1);

    await runtime.refresh("asked");
    expect(command).toHaveBeenCalledTimes(2);
    expect(current.digest?.fingerprint).toBe("fp-new");
  });

  it("drops a queued refresh when the batch is dismissed", async () => {
    let release!: (value: DigestSnapshotResult) => void;
    const delayed = new Promise<DigestSnapshotResult>((resolve) => {
      release = resolve;
    });
    const chat = state({
      digest: { ...openCard },
      attentionLoaded: true,
    });
    const {
      runtime,
      chat: current,
      command,
    } = setup({
      chat,
      waitingCount: () => 2,
      reply: (name) => (name === "digest_snapshot" ? delayed : undefined),
    });
    const first = runtime.refresh("refresh");
    await Promise.resolve();
    void runtime.refresh("asked");
    runtime.dismiss();
    release(snapshot({ waiting: 2, unread_outcomes: 0, backlog: 2 }));
    await first;
    await Promise.resolve();
    expect(command).toHaveBeenCalledTimes(1);
    expect(current.digest).toBeNull();
  });

  it("retires an in-flight read and queued refresh without acknowledging, then opens fresh", async () => {
    let release!: (value: DigestSnapshotResult) => void;
    const delayed = new Promise<DigestSnapshotResult>((resolve) => {
      release = resolve;
    });
    let calls = 0;
    const chat = state({
      digest: { ...openCard },
      attentionLoaded: true,
    });
    const {
      runtime,
      chat: current,
      command,
    } = setup({
      chat,
      waitingCount: () => 2,
      reply: (name) => {
        if (name !== "digest_snapshot") return undefined;
        calls += 1;
        return calls === 1
          ? delayed
          : snapshot({ waiting: 2, unread_outcomes: 0, backlog: 2, fingerprint: "fp-new" });
      },
    });
    const first = runtime.refresh("refresh");
    await Promise.resolve();
    void runtime.refresh("asked");
    runtime.retire();
    release(
      snapshot({
        waiting: 2,
        unread_outcomes: 0,
        backlog: 2,
        fingerprint: "fp-stale",
      }),
    );
    await first;
    await Promise.resolve();
    expect(command).toHaveBeenCalledTimes(1);
    expect(command).not.toHaveBeenCalledWith(
      "digest_ack",
      expect.anything(),
      expect.anything(),
      expect.anything(),
      expect.anything(),
    );
    expect(current.digest?.fingerprint).toBe("fp-open");

    await runtime.refresh("asked");
    expect(command).toHaveBeenCalledTimes(2);
    expect(current.digest?.fingerprint).toBe("fp-new");
  });

  it("clears a card on a below-threshold background answer and drops the queued trigger", async () => {
    let release!: (value: DigestSnapshotResult) => void;
    const delayed = new Promise<DigestSnapshotResult>((resolve) => {
      release = resolve;
    });
    let waiting = 2;
    let calls = 0;
    const chat = state({
      digest: { ...openCard },
      attentionLoaded: true,
    });
    const {
      runtime,
      chat: current,
      command,
    } = setup({
      chat,
      waitingCount: () => waiting,
      reply: (name) => {
        if (name !== "digest_snapshot") return undefined;
        calls += 1;
        return calls === 1
          ? delayed
          : snapshot({ waiting: 2, unread_outcomes: 0, backlog: 2, fingerprint: "fp-new" });
      },
    });
    const first = runtime.refresh("refresh");
    await Promise.resolve();
    void runtime.refresh("asked");
    waiting = 0;
    release(
      snapshot({
        waiting: 0,
        unread_outcomes: 1,
        backlog: 1,
        summary: "Below threshold.",
        fingerprint: "fp-low",
      }),
    );
    await first;
    await Promise.resolve();
    expect(command).toHaveBeenCalledTimes(1);
    expect(current.digest).toBeNull();

    waiting = 2;
    await runtime.refresh("asked");
    expect(command).toHaveBeenCalledTimes(2);
    expect(current.digest?.fingerprint).toBe("fp-new");
  });

  it("defers an away trigger while unknown candidates could reach the threshold", async () => {
    let waiting = 0;
    let unknown = 2;
    const chat = state({ attentionLoaded: true });
    const { runtime, command } = setup({
      chat,
      waitingCount: () => waiting,
      unknownWaitingCount: () => unknown,
    });

    await runtime.refresh("away");
    expect(command).not.toHaveBeenCalled();
    expect(chat.digest).toBeNull();
    expect(runtime.isUncertain()).toBe(true);

    // Confirmation reaches the threshold: the original trigger is judged once.
    waiting = 2;
    unknown = 0;
    runtime.recheckQualification();
    await Promise.resolve();
    await Promise.resolve();
    expect(command).toHaveBeenCalledTimes(1);
    expect(chat.digest?.fingerprint).toBe("fp-1");
  });

  it("drops a deferred trigger when confirmation proves fewer than two", async () => {
    let waiting = 0;
    let unknown = 2;
    const chat = state({ attentionLoaded: true });
    const { runtime, command } = setup({
      chat,
      waitingCount: () => waiting,
      unknownWaitingCount: () => unknown,
    });
    await runtime.refresh("away");
    expect(runtime.isUncertain()).toBe(true);

    waiting = 1;
    unknown = 0;
    runtime.recheckQualification();
    await Promise.resolve();
    expect(command).not.toHaveBeenCalled();
    expect(chat.digest).toBeNull();
    expect(runtime.isUncertain()).toBe(false);

    // A later background change does not reopen without a fresh trigger.
    waiting = 2;
    runtime.recheckQualification();
    await Promise.resolve();
    expect(command).not.toHaveBeenCalled();
  });

  it("discards a deferred trigger when the batch is closed", async () => {
    let waiting = 0;
    let unknown = 2;
    const chat = state({ attentionLoaded: true });
    const { runtime, command } = setup({
      chat,
      waitingCount: () => waiting,
      unknownWaitingCount: () => unknown,
    });
    await runtime.refresh("away");
    runtime.dismiss();
    waiting = 2;
    unknown = 0;
    runtime.recheckQualification();
    await Promise.resolve();
    expect(command).not.toHaveBeenCalled();
    expect(chat.digest).toBeNull();
  });

  it("discards a deferred trigger when the runtime retires", async () => {
    let waiting = 0;
    let unknown = 2;
    const chat = state({ attentionLoaded: true });
    const { runtime, command } = setup({
      chat,
      waitingCount: () => waiting,
      unknownWaitingCount: () => unknown,
    });
    await runtime.refresh("away");
    runtime.retire();
    waiting = 2;
    unknown = 0;
    runtime.recheckQualification();
    await settle();
    expect(command).not.toHaveBeenCalled();
    expect(chat.digest).toBeNull();
  });

  it("parks an open batch while unknown candidates could restore it", async () => {
    let waiting = 0;
    let unknown = 2;
    const chat = state({ digest: { ...openCard }, attentionLoaded: true });
    const { runtime, command } = setup({
      chat,
      waitingCount: () => waiting,
      unknownWaitingCount: () => unknown,
    });

    await runtime.refresh("refresh");
    expect(command).not.toHaveBeenCalled();
    expect(chat.digest?.fingerprint).toBe("fp-open");
    expect(runtime.isUncertain()).toBe(true);

    waiting = 2;
    unknown = 0;
    await runtime.refresh("refresh");
    expect(command).toHaveBeenCalledTimes(1);
    expect(chat.digest?.fingerprint).toBe("fp-1");
  });

  it("drops a deferred away trigger when every recorded member was replaced", async () => {
    let waiting = 0;
    let unknown = 2;
    let members = ["q1", "q2"];
    const chat = state({ attentionLoaded: true });
    const { runtime, command } = setup({
      chat,
      waitingCount: () => waiting,
      unknownWaitingCount: () => unknown,
      batchMembers: () => members,
    });
    await runtime.refresh("away");
    expect(runtime.isUncertain()).toBe(true);

    waiting = 2;
    unknown = 0;
    members = ["x1", "x2"];
    runtime.recheckQualification();
    await settle();
    expect(command).not.toHaveBeenCalled();
    expect(chat.digest).toBeNull();
  });

  it("drops a deferred away trigger when its waits are replaced by unrelated outcomes", async () => {
    let unknown = 2;
    let members = ["q1", "q2"];
    const chat = state({ attentionLoaded: true });
    const { runtime, command } = setup({
      chat,
      waitingCount: () => 0,
      unknownWaitingCount: () => unknown,
      batchMembers: () => members,
    });
    await runtime.refresh("away");
    expect(runtime.isUncertain()).toBe(true);

    // The two original waits were answered and two unrelated results landed
    // before the held mute table confirmed: the old trigger is not reused.
    chat.recentOutcomes = [outcome("t-new", "21"), outcome("t-next", "22")];
    unknown = 0;
    members = ["outcome:t-new:21", "outcome:t-next:22"];
    runtime.recheckQualification();
    await settle();
    expect(command).not.toHaveBeenCalled();
    expect(chat.digest).toBeNull();
  });

  it("treats an empty current projection as a replaced batch", () => {
    expect(digestBatchReplaced(["q1", "q2"], [])).toBe(true);
    expect(digestBatchReplaced(["q1", "q2"], ["q1"])).toBe(false);
    expect(digestBatchReplaced(["q1", "q2"], ["x1", "x2"])).toBe(true);
    expect(digestBatchReplaced([], ["q1"])).toBe(false);
  });

  it("opens a deferred trigger when an original member still remains", async () => {
    let waiting = 0;
    let unknown = 2;
    let members = ["q1", "q2"];
    const chat = state({ attentionLoaded: true });
    const { runtime, command } = setup({
      chat,
      waitingCount: () => waiting,
      unknownWaitingCount: () => unknown,
      batchMembers: () => members,
    });
    await runtime.refresh("away");

    waiting = 2;
    unknown = 0;
    members = ["q1", "x1"];
    runtime.recheckQualification();
    await settle();
    expect(command).toHaveBeenCalledTimes(1);
    expect(chat.digest?.fingerprint).toBe("fp-1");
    expect(chat.digest?.members).toEqual(["q1", "x1"]);
  });

  it("revokes an open batch whose members were all replaced, and keeps one that remains", async () => {
    let waiting = 1;
    let unknown = 0;
    let members = ["x1"];
    const chat = state({
      digest: { ...openCard, members: ["q1", "q2"] },
      attentionLoaded: true,
    });
    const { runtime, command } = setup({
      chat,
      waitingCount: () => waiting,
      unknownWaitingCount: () => unknown,
      batchMembers: () => members,
    });
    await runtime.refresh("refresh");
    expect(command).not.toHaveBeenCalled();
    expect(chat.digest).toBeNull();

    // While a candidate is still unconfirmed the old batch only parks.
    chat.digest = { ...openCard, members: ["q1", "q2"] };
    unknown = 1;
    waiting = 0;
    await runtime.refresh("refresh");
    expect(chat.digest?.fingerprint).toBe("fp-open");

    // A remaining original member keeps the card below the threshold.
    unknown = 0;
    waiting = 1;
    members = ["q1"];
    await runtime.refresh("refresh");
    expect(command).not.toHaveBeenCalled();
    expect(chat.digest?.fingerprint).toBe("fp-open");
  });

  it("drops a background answer that lands after a disconnect and follows up after the fresh projection", async () => {
    let generation = 0;
    const members = ["q1", "q2"];
    let attempts = 0;
    let release!: (value: DigestSnapshotResult) => void;
    const chat = state({
      digest: openDigest({ waiting: 2, backlog: 2, members: ["q1", "q2"] }),
      attentionLoaded: true,
    });
    const { runtime, setConnected } = setup({
      chat,
      waitingCount: () => 2,
      batchMembers: () => members,
      attentionGeneration: () => generation,
      reply: (name) => {
        if (name !== "digest_snapshot") return undefined;
        attempts += 1;
        if (attempts === 1) {
          return new Promise<DigestSnapshotResult>((resolve) => {
            release = resolve;
          });
        }
        return snapshot({
          waiting: 2,
          unread_outcomes: 0,
          backlog: 2,
          fingerprint: "fp-fresh",
          computer_updates: [],
        });
      },
    });
    const refresh = runtime.refresh("refresh");
    await Promise.resolve();
    expect(attempts).toBe(1);
    setConnected(false);
    runtime.connectionChanged(false);
    release(
      snapshot({
        waiting: 2,
        unread_outcomes: 0,
        backlog: 2,
        fingerprint: "fp-stale",
        computer_updates: [{ computer_id: "c1", status: "update_required" } as never],
      }),
    );
    await refresh;
    await settle();
    expect(attempts).toBe(1);
    expect(chat.digest?.fingerprint).toBe("fp-open");
    expect(chat.digest?.computerUpdates).toEqual([]);

    // The fresh projection keeps the same batch, so the held intent follows
    // up once against it instead of painting the pre-disconnect answer.
    generation = 1;
    setConnected(true);
    runtime.connectionChanged(true);
    runtime.recheckQualification();
    await settle();
    expect(attempts).toBe(2);
    expect(chat.digest?.fingerprint).toBe("fp-fresh");
    expect(chat.digest?.computerUpdates).toEqual([]);
  });

  it("merges a pending background refresh with a real away return after a same-member reconnect", async () => {
    let generation = 0;
    let attempts = 0;
    let releaseB!: (value: DigestSnapshotResult) => void;
    const members = ["q1", "q2"];
    const chat = state({ attentionLoaded: true });
    const { runtime, setConnected } = setup({
      chat,
      waitingCount: () => 2,
      batchMembers: () => members,
      attentionGeneration: () => generation,
      backgroundRefreshKey: () => "same-members",
      reply: (name) => {
        if (name !== "digest_snapshot") return undefined;
        attempts += 1;
        if (attempts === 2) {
          return new Promise<DigestSnapshotResult>((resolve) => {
            releaseB = resolve;
          });
        }
        return snapshot({
          waiting: 2,
          unread_outcomes: 0,
          backlog: 2,
          fingerprint: `fp-${attempts}`,
          computer_updates: [],
        });
      },
    });
    await runtime.refresh("away");
    await settle();
    expect(attempts).toBe(1);
    expect(chat.digest?.fingerprint).toBe("fp-1");

    const background = runtime.refresh("refresh");
    await Promise.resolve();
    expect(attempts).toBe(2);
    setConnected(false);
    runtime.connectionChanged(false);
    setConnected(true);
    runtime.connectionChanged(true);
    // A real 16-minute return arrives while the reconnect projection has not
    // landed yet: it waits for the fresh projection instead of reading.
    await runtime.refresh("away");
    expect(attempts).toBe(2);
    releaseB(
      snapshot({
        waiting: 2,
        unread_outcomes: 0,
        backlog: 2,
        fingerprint: "fp-stale",
        computer_updates: [],
      }),
    );
    await background;
    await settle();
    expect(attempts).toBe(2);
    expect(chat.digest?.fingerprint).toBe("fp-1");

    // The fresh same-member projection arrives: the real return and the
    // background follow-up merge into one read.
    generation = 1;
    runtime.recheckQualification();
    await settle();
    expect(attempts).toBe(3);
    expect(chat.digest?.fingerprint).toBe("fp-3");
  });

  it("drops a background answer whose projection content changed even without a disconnect", async () => {
    let generation = 0;
    let key = "same";
    let attempts = 0;
    let release!: (value: DigestSnapshotResult) => void;
    const members = ["q1", "q2"];
    const chat = state({
      digest: openDigest({ waiting: 2, backlog: 2, members: ["q1", "q2"] }),
      attentionLoaded: true,
    });
    const { runtime } = setup({
      chat,
      waitingCount: () => 2,
      batchMembers: () => members,
      attentionGeneration: () => generation,
      backgroundRefreshKey: () => key,
      reply: (name) => {
        if (name !== "digest_snapshot") return undefined;
        attempts += 1;
        if (attempts === 1) {
          return new Promise<DigestSnapshotResult>((resolve) => {
            release = resolve;
          });
        }
        return snapshot({
          waiting: 2,
          unread_outcomes: 0,
          backlog: 2,
          fingerprint: "fp-fresh",
          computer_updates: [],
        });
      },
    });
    const refresh = runtime.refresh("refresh");
    await Promise.resolve();
    generation = 1;
    key = "changed";
    release(
      snapshot({
        waiting: 2,
        unread_outcomes: 0,
        backlog: 2,
        fingerprint: "fp-stale",
        computer_updates: [{ computer_id: "c1", status: "update_required" } as never],
      }),
    );
    await refresh;
    await settle();
    expect(attempts).toBe(2);
    expect(chat.digest?.fingerprint).toBe("fp-fresh");
    expect(chat.digest?.computerUpdates).toEqual([]);
  });

  it("accepts a background answer across an identical unrelated calibration without a third read", async () => {
    let generation = 0;
    let attempts = 0;
    let release!: (value: DigestSnapshotResult) => void;
    const members = ["q1", "q2", "x1"];
    const chat = state({
      digest: openDigest({ waiting: 3, backlog: 3, members }),
      attentionLoaded: true,
    });
    const { runtime } = setup({
      chat,
      waitingCount: () => 3,
      batchMembers: () => members,
      attentionGeneration: () => generation,
      backgroundRefreshKey: () => "same-three",
      reply: (name) => {
        if (name !== "digest_snapshot") return undefined;
        attempts += 1;
        if (attempts === 1) {
          return new Promise<DigestSnapshotResult>((resolve) => {
            release = resolve;
          });
        }
        return snapshot({
          waiting: 3,
          unread_outcomes: 0,
          backlog: 3,
          fingerprint: "fp-later",
          computer_updates: [],
        });
      },
    });
    const refresh = runtime.refresh("refresh");
    await Promise.resolve();
    // A complete calibration for the same three-item projection bumps the
    // generation but changes no content signature.
    generation = 1;
    runtime.recheckQualification();
    release(
      snapshot({
        waiting: 3,
        unread_outcomes: 0,
        backlog: 3,
        fingerprint: "fp-same",
        computer_updates: [],
      }),
    );
    await refresh;
    await settle();
    expect(attempts).toBe(1);
    expect(chat.digest?.fingerprint).toBe("fp-same");
  });

  for (const blockedFirst of [false, true]) {
    it(`drops a stale explicit first-open answer when the projection content changed and re-reads once (${blockedFirst ? "blocked-first" : "blocked-last"})`, async () => {
      let members = ["q1", "q2", "x1", "x2"];
      let waiting = 4;
      let generation = 0;
      let attempts = 0;
      let release!: (value: DigestSnapshotResult) => void;
      const notice = {
        computer_id: "c1",
        name: "Workstation",
        status: "update_required",
        target_version: "2099.12.99",
        target_build_id: "build-1",
        missing_capabilities: ["computer_mcp"],
        update_capability: { kind: "manual_only", reason: "legacy_daemon" },
      } as never;
      let computerUpdates: unknown[] = blockedFirst ? [notice] : [];
      const chat = state({ attentionLoaded: true });
      const { runtime } = setup({
        chat,
        waitingCount: () => waiting,
        batchMembers: () => members,
        attentionGeneration: () => generation,
        contentKey: () => `${members.join(",")}|${computerUpdates.length}`,
        reply: (name) => {
          if (name !== "digest_snapshot") return undefined;
          attempts += 1;
          if (attempts === 1) {
            return new Promise<DigestSnapshotResult>((resolve) => {
              release = resolve;
            });
          }
          return snapshot({
            waiting: 2,
            unread_outcomes: 0,
            backlog: 2,
            fingerprint: "fp-new",
            computer_updates: computerUpdates as never,
          });
        },
      });
      const asked = runtime.refresh("asked");
      await Promise.resolve();
      expect(attempts).toBe(1);
      members = ["x1", "x2"];
      waiting = 2;
      generation = 1;
      computerUpdates = blockedFirst ? [] : [notice];
      release(
        snapshot({
          waiting: 4,
          unread_outcomes: 0,
          backlog: 4,
          fingerprint: "fp-old",
          computer_updates: (blockedFirst ? [] : [notice]) as never,
        }),
      );
      await asked;
      await settle();
      expect(attempts).toBe(2);
      expect(chat.digest?.fingerprint).toBe("fp-new");
      expect(chat.digest?.members).toEqual(["x1", "x2"]);
      expect(chat.digest?.trigger).toBe("asked");
      expect(chat.digest?.computerUpdates).toEqual(computerUpdates);
    });
  }

  it("absorbs a same-signature background refresh into an explicit in-flight read and retries it after failure", async () => {
    let attempts = 0;
    let release!: (value: DigestSnapshotResult) => void;
    let reject!: (reason: unknown) => void;
    let failFirst = false;
    const chat = state({
      digest: openDigest({ waiting: 2, members: ["q1", "q2"], trigger: "away" }),
      attentionLoaded: true,
    });
    const { runtime } = setup({
      chat,
      waitingCount: () => 2,
      batchMembers: () => ["q1", "q2"],
      backgroundRefreshKey: () => "same-signature",
      reply: (name) => {
        if (name !== "digest_snapshot") return undefined;
        attempts += 1;
        if (attempts === 1) {
          return new Promise<DigestSnapshotResult>((resolve, rejectFirst) => {
            release = resolve;
            reject = rejectFirst;
          });
        }
        return snapshot({
          waiting: 2,
          unread_outcomes: 0,
          backlog: 2,
          fingerprint: "fp-bg",
        });
      },
    });
    const first = runtime.refresh("asked");
    await Promise.resolve();
    expect(attempts).toBe(1);
    void runtime.refresh("refresh");
    await Promise.resolve();
    release(
      snapshot({
        waiting: 2,
        unread_outcomes: 0,
        backlog: 2,
        fingerprint: "fp-asked",
      }),
    );
    await first;
    await settle();
    expect(attempts).toBe(1);
    expect(chat.digest?.fingerprint).toBe("fp-asked");
    expect(chat.digest?.trigger).toBe("asked");

    // A failed explicit read that had absorbed the same-signature background
    // refresh queues that background retry once.
    attempts = 0;
    failFirst = true;
    const second = runtime.refresh("asked");
    await Promise.resolve();
    expect(attempts).toBe(1);
    void runtime.refresh("refresh");
    await Promise.resolve();
    expect(attempts).toBe(1);
    reject(new Error("snapshot failed"));
    await second;
    await settle();
    expect(attempts).toBe(2);
    expect(chat.digest?.fingerprint).toBe("fp-bg");
    expect(failFirst).toBe(true);
  });

  it("rechecks a parked qualification after the table confirms and renames the last-item card in place (N2)", async () => {
    let waiting = 1;
    let unknown = 1;
    let generation = 0;
    let attempts = 0;
    let release!: (value: DigestSnapshotResult) => void;
    const chat = state({
      digest: openDigest({ waiting: 2, members: ["q1", "q2"], trigger: "away" }),
      attentionLoaded: true,
    });
    const { runtime } = setup({
      chat,
      waitingCount: () => waiting,
      unknownWaitingCount: () => unknown,
      batchMembers: () => ["q1"],
      attentionGeneration: () => generation,
      reply: (name) => {
        if (name !== "digest_snapshot") return undefined;
        attempts += 1;
        return new Promise<DigestSnapshotResult>((resolve) => {
          release = resolve;
        });
      },
    });
    const asked = runtime.refresh("asked");
    await Promise.resolve();
    expect(attempts).toBe(1);
    // The generation changes while the table is unconfirmed: the answer parks
    // the qualification instead of committing or dropping it.
    generation = 1;
    unknown = 1;
    waiting = 1;
    release(
      snapshot({ waiting: 1, unread_outcomes: 0, backlog: 1, summary: null, fingerprint: null }),
    );
    await asked;
    await settle();
    expect(chat.digest?.trigger).toBe("away");
    expect(attempts).toBe(1);
    // The table confirms: the parked ask revalidates, keeps the last item's
    // card, and applies the newer explicit title without another read.
    unknown = 0;
    generation = 2;
    runtime.recheckQualification();
    await settle();
    expect(attempts).toBe(1);
    expect(chat.digest?.trigger).toBe("asked");
    expect(chat.digest?.fingerprint).toBe("fp-open");
  });

  it("includes computerUpdates in the default background refresh key (N3)", async () => {
    let attempts = 0;
    let release!: (value: DigestSnapshotResult) => void;
    const notice = {
      computer_id: "c1",
      name: "Workstation",
      status: "update_required",
      target_version: "2099.12.99",
      target_build_id: "build-n3",
      missing_capabilities: ["computer_mcp"],
      update_capability: { kind: "manual_only", reason: "legacy_daemon" },
    } as never;
    const chat = state({
      digest: openDigest({ waiting: 2, backlog: 2, members: ["q1", "q2"], computerUpdates: [] }),
      attentionLoaded: true,
    });
    const { runtime } = setup({
      chat,
      waitingCount: () => 2,
      batchMembers: () => ["q1", "q2"],
      reply: (name) => {
        if (name !== "digest_snapshot") return undefined;
        attempts += 1;
        if (attempts === 1) {
          return new Promise<DigestSnapshotResult>((resolve) => {
            release = resolve;
          });
        }
        return snapshot({
          waiting: 2,
          unread_outcomes: 0,
          backlog: 2,
          fingerprint: "fp-n3-new",
          computer_updates: [notice],
        });
      },
    });
    const refresh = runtime.refresh("refresh");
    await Promise.resolve();
    expect(attempts).toBe(1);
    chat.computerUpdates = [notice] as never;
    release(
      snapshot({
        waiting: 2,
        unread_outcomes: 0,
        backlog: 2,
        fingerprint: "fp-n3-stale",
        computer_updates: [],
      }),
    );
    await refresh;
    await settle();
    expect(attempts).toBe(2);
    expect(chat.digest?.fingerprint).toBe("fp-n3-new");
    expect(chat.digest?.computerUpdates).toEqual([notice]);
  });

  for (const answerFirst of [true, false]) {
    it(`applies the newer explicit title when keep-last is confirmed for the last item (${answerFirst ? "answer-first" : "table-first"})`, async () => {
      let waiting = 1;
      let unknown = 1;
      const members = ["q1"];
      let generation = 0;
      let attempts = 0;
      let release!: (value: DigestSnapshotResult) => void;
      const chat = state({
        digest: openDigest({ waiting: 2, members: ["q1", "q2"], trigger: "away" }),
        attentionLoaded: true,
      });
      const { runtime } = setup({
        chat,
        waitingCount: () => waiting,
        unknownWaitingCount: () => unknown,
        batchMembers: () => members,
        attentionGeneration: () => generation,
        reply: (name) => {
          if (name !== "digest_snapshot") return undefined;
          attempts += 1;
          return new Promise<DigestSnapshotResult>((resolve) => {
            release = resolve;
          });
        },
      });
      const asked = runtime.refresh("asked");
      await Promise.resolve();
      expect(attempts).toBe(1);
      if (answerFirst) {
        release(
          snapshot({
            waiting: 1,
            unread_outcomes: 0,
            backlog: 1,
            summary: null,
            fingerprint: null,
          }),
        );
        await asked;
        await settle();
        expect(chat.digest?.trigger).toBe("away");
        waiting = 1;
        unknown = 0;
        generation = 1;
        runtime.recheckQualification();
        runtime.confirmKeepLast();
      } else {
        waiting = 1;
        unknown = 0;
        generation = 1;
        runtime.recheckQualification();
        release(
          snapshot({
            waiting: 1,
            unread_outcomes: 0,
            backlog: 1,
            summary: null,
            fingerprint: null,
          }),
        );
        await asked;
        await settle();
      }
      expect(chat.digest?.fingerprint).toBe("fp-open");
      expect(chat.digest?.trigger).toBe("asked");
      expect(attempts).toBe(1);
    });
  }
});
