import { createRoot, createSignal, createStore, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createRecordFeed } from "@/app/model/record";
import type {
  Account,
  AttentionItem,
  BoardTaskOutcome,
  BoardView,
  Chat,
  Commands,
  DigestSnapshotResult,
  SubscriptionHandlers,
} from "@/shared/api";
import { createChatRuntime } from "./runtime";
import { type DigestCardState, emptyChatState } from "./store";

const account: Account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" };
const chat = { id: "c1", bot: "b1", bot_usable: true, status: "idle", active_run: null } as Chat;

const disposers: (() => void)[] = [];

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  for (const dispose of disposers.splice(0)) dispose();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

async function settle(check: () => void): Promise<void> {
  for (let step = 0; step < 40; step += 1) {
    await Promise.resolve();
    flush();
    try {
      check();
      return;
    } catch (error) {
      if (step === 39) throw error;
      await vi.advanceTimersByTimeAsync(step < 4 ? 0 : 25);
      flush();
    }
  }
}

function board(role: "manage" | "read" = "manage"): BoardView {
  return {
    board: "bd1",
    owner: "u2",
    name: "Launch Board",
    claimants: ["b1"],
    tags: [],
    created: "2026-01-01T00:00:00.000Z",
    standalone: true,
    members: [{ member: { kind: "user", id: "u1" }, role }],
    archived: false,
  } as BoardView;
}

function outcome(overrides: Partial<BoardTaskOutcome> = {}): BoardTaskOutcome {
  return {
    board: "bd1",
    board_name: "Launch Board",
    task: "t1",
    thread: "th1",
    title: "Deploy",
    state: "completed",
    result_hint: "Done",
    files: [],
    pages: [],
    at: "2026-01-01T09:00:00.000Z",
    seq: "1",
    ...overrides,
  };
}

function snapshot(overrides: Partial<DigestSnapshotResult> = {}): DigestSnapshotResult {
  return {
    waiting: 0,
    unread_outcomes: 2,
    backlog: 2,
    summary: "Two updates.",
    summary_source: "fallback",
    fingerprint: "fp-open",
    computer_updates: [],
    ...overrides,
  };
}

function openCard(overrides: Partial<DigestCardState> = {}): DigestCardState {
  return {
    fingerprint: "fp-open",
    summary: "Open card.",
    source: "fallback",
    waiting: 0,
    unreadOutcomes: 2,
    backlog: 2,
    collapsed: false,
    trigger: "away",
    computerUpdates: [],
    ...overrides,
  };
}

function runtimeWith(
  command: ReturnType<typeof vi.fn>,
  options: { boards?: () => BoardView[] } = {},
) {
  let handlers = {} as SubscriptionHandlers;
  const commands = {
    command,
    subscribe: vi.fn(async (value: SubscriptionHandlers) => {
      handlers = value;
    }),
    supportsAutomations: () => true,
  } as unknown as Commands;
  const [chatState, setChatState] = createStore(emptyChatState());
  let value!: ReturnType<typeof createChatRuntime>;
  let record!: ReturnType<typeof createRecordFeed>;
  const dispose = createRoot((end) => {
    value = createChatRuntime({
      account: () => account,
      adoptVaultEntries: vi.fn(),
      chatState,
      commands,
      errorText: () => null,
      isMobile: () => false,
      providers: () => [],
      readComputers: async () => [],
      remember: vi.fn(),
      screenOf: () => ({ chat: null }),
      setChatState,
      setLibraryEvents: vi.fn(),
      setPeopleEvents: vi.fn(),
      setProviderEvents: vi.fn(),
      setComputerEvents: vi.fn(),
      setTaskEvents: vi.fn(),
      setBoardEvents: vi.fn(),
      setBoardContentEvents: vi.fn(),
      isBoardConversation: () => false,
      boards: options.boards ?? (() => [board()]),
      setView: vi.fn(),
      settingsOpen: () => false,
      searchOpen: () => false,
      updateChat: (patch) => {
        setChatState((draft) => {
          Object.assign(draft, patch);
        });
      },
      updateSettings: vi.fn(),
      updateShell: vi.fn(),
      view: () => "chats",
      record: () => record,
    });
    record = createRecordFeed(value.recordHooks);
    return () => {
      value.dispose();
      end();
    };
  });
  disposers.push(dispose);
  return { value, chatState, setChatState, handlers: () => handlers };
}

function baseCommands(name: string) {
  if (name === "notification_list") return { mutes: [] };
  if (name === "presence_report") return {};
  if (name === "digest_snapshot") return snapshot();
  if (name === "digest_ack") return { seen_at: "2026-01-01T00:00:00.000Z" };
  return undefined;
}

describe("digest runtime effect", () => {
  it("keeps a shown card for the last retryable item until permission is revoked", async () => {
    const [boards, setBoards] = createSignal([board("manage")]);
    const command = vi.fn(async (name: string) => {
      const base = baseCommands(name);
      if (base !== undefined) return base;
      throw new Error(`unexpected command ${name}`);
    });
    const world = runtimeWith(command, { boards });
    const failed = outcome({ task: "t1", state: "failed", seq: "10" });
    const done = outcome({ task: "t2", state: "completed", seq: "11" });
    world.setChatState((draft) => {
      draft.attentionLoaded = true;
      draft.recentOutcomes = [failed, done];
    });
    await world.value.digestRefresh("asked");
    await settle(() => expect(world.chatState.digest?.fingerprint).toBe("fp-open"));
    world.value.digestReportShown("fp-open");
    expect(command).toHaveBeenCalledWith(
      "digest_snapshot",
      expect.anything(),
      undefined,
      undefined,
      expect.anything(),
    );

    // One actionable retryable failure remains: keep the open card.
    world.setChatState((draft) => {
      draft.recentOutcomes = [failed];
    });
    await settle(() => expect(world.chatState.digest).not.toBeNull());

    // Losing Post/Manage authority turns the same task:seq into read-only
    // progress. The signature does not change its task id, but retryable and
    // keepLast do, so the card clears instead of keeping non-actionable data.
    setBoards([board("read")]);
    await settle(() => expect(world.chatState.digest).toBeNull());
  });

  it("clears a card when a count-only mute removes its last waiting request", async () => {
    const command = vi.fn(async (name: string) => baseCommands(name));
    const world = runtimeWith(command);
    world.setChatState((draft) => {
      draft.attentionLoaded = true;
      draft.attentionWaitingRequests = 1;
      draft.recentOutcomes = [outcome({ task: "t1", seq: "10" })];
      draft.digest = openCard({ waiting: 1, unreadOutcomes: 1, backlog: 2 });
    });
    await settle(() => expect(world.chatState.digest).not.toBeNull());

    // The Space now reports the waiting request muted; entries and outcomes
    // keep their identities, so only the count changed.
    world.setChatState((draft) => {
      draft.attentionWaitingRequests = 0;
    });
    await settle(() => expect(world.chatState.digest).toBeNull());
  });

  it("re-reads when raw attention items hydrate without changing counts", async () => {
    const command = vi.fn(async (name: string) => baseCommands(name));
    const world = runtimeWith(command);
    world.setChatState((draft) => {
      draft.attentionLoaded = true;
      draft.attentionWaitingRequests = 1;
      draft.recentOutcomes = [outcome({ task: "t1", seq: "10" })];
      draft.digest = openCard({ waiting: 1, unreadOutcomes: 1, backlog: 2 });
    });
    await settle(() => expect(world.chatState.digest).not.toBeNull());
    const before = command.mock.calls.filter(([name]) => name === "digest_snapshot").length;

    world.setChatState((draft) => {
      draft.attentionItems = [
        {
          kind: "question",
          conversation: "c1",
          conversation_kind: "chat",
          bot: "b1",
          run: "r1",
          id: "q1",
          created_at: "2026-01-01T09:00:00.000Z",
          waiting_on: "u1",
          summary: "Which environment?",
        } as AttentionItem,
      ];
    });
    await settle(() =>
      expect(command.mock.calls.filter(([name]) => name === "digest_snapshot").length).toBe(
        before + 1,
      ),
    );
  });

  it("keeps a card from two waiting requests through one and clears at zero", async () => {
    const command = vi.fn(async (name: string) => baseCommands(name));
    const world = runtimeWith(command);
    world.setChatState((draft) => {
      draft.attentionLoaded = true;
      draft.attentionWaitingRequests = 2;
      draft.digest = openCard({ waiting: 2, unreadOutcomes: 0, backlog: 2 });
    });
    await settle(() => expect(world.chatState.digest).not.toBeNull());
    world.value.digestReportShown("fp-open");

    world.setChatState((draft) => {
      draft.attentionWaitingRequests = 1;
    });
    await settle(() => expect(world.chatState.digest?.fingerprint).toBe("fp-open"));

    world.setChatState((draft) => {
      draft.attentionWaitingRequests = 0;
    });
    await settle(() => expect(world.chatState.digest).toBeNull());
  });

  it("defers an away trigger until attention hydration and never opens below the threshold", async () => {
    const command = vi.fn(async (name) => baseCommands(name));
    const world = runtimeWith(command);
    // A cold-start away trigger must not read a snapshot with no bound
    // projection members; it parks until the first attention projection.
    await world.value.digestRefresh("away");
    expect(world.chatState.attentionLoaded).toBe(false);
    expect(world.chatState.digest).toBeNull();
    expect(command.mock.calls.filter(([name]) => name === "digest_snapshot")).toHaveLength(0);

    // Hydration arrives with one unmuted wait (backlog 1): the parked trigger
    // is judged against the first projection and never opens.
    world.setChatState((draft) => {
      draft.attentionLoaded = true;
      draft.attentionWaitingRequests = 1;
      draft.recentOutcomes = [];
    });
    await settle(() => expect(world.chatState.attentionLoaded).toBe(true));
    await settle(() => expect(world.chatState.digest).toBeNull());
    expect(command.mock.calls.filter(([name]) => name === "digest_snapshot")).toHaveLength(0);
  });

  it("keeps the last waiting item only after the view reports the card shown", async () => {
    const unshown = runtimeWith(vi.fn(async (name: string) => baseCommands(name)));
    unshown.setChatState((draft) => {
      draft.attentionLoaded = true;
      draft.attentionWaitingRequests = 2;
      draft.digest = openCard({ waiting: 2, unreadOutcomes: 0, backlog: 2 });
    });
    await settle(() => expect(unshown.chatState.digest).not.toBeNull());
    unshown.setChatState((draft) => {
      draft.attentionWaitingRequests = 1;
    });
    await settle(() => expect(unshown.chatState.digest).toBeNull());

    const shown = runtimeWith(vi.fn(async (name: string) => baseCommands(name)));
    shown.setChatState((draft) => {
      draft.attentionLoaded = true;
      draft.attentionWaitingRequests = 2;
      draft.digest = openCard({ waiting: 2, unreadOutcomes: 0, backlog: 2 });
    });
    await settle(() => expect(shown.chatState.digest).not.toBeNull());
    shown.value.digestReportShown("fp-open");
    shown.setChatState((draft) => {
      draft.attentionWaitingRequests = 1;
    });
    await settle(() => expect(shown.chatState.digest?.fingerprint).toBe("fp-open"));
  });

  it("retires an in-flight background refresh when the card auto-withdraws", async () => {
    let release!: (value: DigestSnapshotResult) => void;
    let started!: () => void;
    const waiting = new Promise<void>((resolve) => {
      started = resolve;
    });
    let calls = 0;
    const command = vi.fn(async (name: string) => {
      if (name === "digest_snapshot") {
        calls += 1;
        if (calls === 1) {
          const delayed = new Promise<DigestSnapshotResult>((resolve) => {
            release = resolve;
          });
          started();
          return delayed;
        }
        return snapshot({
          waiting: 2,
          unread_outcomes: 0,
          backlog: 2,
          fingerprint: "fp-new",
        });
      }
      const base = baseCommands(name);
      if (base !== undefined) return base;
      throw new Error(`unexpected command ${name}`);
    });
    const world = runtimeWith(command);
    world.setChatState((draft) => {
      draft.attentionLoaded = true;
      draft.attentionWaitingRequests = 2;
      draft.digest = openCard({ waiting: 2, unreadOutcomes: 0, backlog: 2 });
    });
    await settle(() => expect(world.chatState.digest).not.toBeNull());
    world.value.digestReportShown("fp-open");

    // 2→3 starts the background refresh and holds its answer.
    world.setChatState((draft) => {
      draft.attentionWaitingRequests = 3;
    });
    await waiting;
    await settle(() => expect(calls).toBe(1));

    // 3→0 auto-withdraws the card and retires the in-flight batch read.
    world.setChatState((draft) => {
      draft.attentionWaitingRequests = 0;
    });
    await settle(() => expect(world.chatState.digest).toBeNull());
    // Returning to two while the stale read is still held must not reopen the
    // withdrawn batch.
    world.setChatState((draft) => {
      draft.attentionWaitingRequests = 2;
    });
    await settle(() => expect(world.chatState.digest).toBeNull());
    release(
      snapshot({
        waiting: 3,
        unread_outcomes: 0,
        backlog: 3,
        fingerprint: "fp-stale",
      }),
    );
    // Let the released answer's continuation run before asserting: an early
    // assertion would pass even if the retired read were accepted.
    await vi.advanceTimersByTimeAsync(0);
    flush();
    await settle(() => expect(world.chatState.digest).toBeNull());
    expect(calls).toBe(1);
    expect(command).not.toHaveBeenCalledWith(
      "digest_ack",
      expect.anything(),
      expect.anything(),
      expect.anything(),
      expect.anything(),
    );

    // A later independent trigger still opens a fresh card.
    world.setChatState((draft) => {
      draft.attentionWaitingRequests = 2;
    });
    await world.value.digestRefresh("asked");
    await settle(() => expect(world.chatState.digest?.fingerprint).toBe("fp-new"));
  });

  it("ignores a late failed background refresh after auto-withdraw", async () => {
    let reject!: (reason: Error) => void;
    let started!: () => void;
    const waiting = new Promise<void>((resolve) => {
      started = resolve;
    });
    let calls = 0;
    const command = vi.fn(async (name: string) => {
      if (name === "digest_snapshot") {
        calls += 1;
        if (calls === 1) {
          const delayed = new Promise<DigestSnapshotResult>((_resolve, fail) => {
            reject = fail;
          });
          started();
          return delayed;
        }
        return snapshot({
          waiting: 2,
          unread_outcomes: 0,
          backlog: 2,
          fingerprint: "fp-new",
        });
      }
      const base = baseCommands(name);
      if (base !== undefined) return base;
      throw new Error(`unexpected command ${name}`);
    });
    const world = runtimeWith(command);
    world.setChatState((draft) => {
      draft.attentionLoaded = true;
      draft.attentionWaitingRequests = 2;
      draft.digest = openCard({ waiting: 2, unreadOutcomes: 0, backlog: 2 });
    });
    await settle(() => expect(world.chatState.digest).not.toBeNull());
    world.value.digestReportShown("fp-open");
    world.setChatState((draft) => {
      draft.attentionWaitingRequests = 3;
    });
    await waiting;
    world.setChatState((draft) => {
      draft.attentionWaitingRequests = 0;
    });
    await settle(() => expect(world.chatState.digest).toBeNull());
    reject(new Error("offline"));
    await settle(() => expect(world.chatState.digest).toBeNull());

    world.setChatState((draft) => {
      draft.attentionWaitingRequests = 2;
    });
    await world.value.digestRefresh("asked");
    await settle(() => expect(world.chatState.digest?.fingerprint).toBe("fp-new"));
  });

  it("retires an in-flight read when the session resets", async () => {
    let release!: (value: DigestSnapshotResult) => void;
    let started!: () => void;
    const waiting = new Promise<void>((resolve) => {
      started = resolve;
    });
    const command = vi.fn(async (name: string) => {
      if (name === "digest_snapshot") {
        const delayed = new Promise<DigestSnapshotResult>((resolve) => {
          release = resolve;
        });
        started();
        return delayed;
      }
      const base = baseCommands(name);
      if (base !== undefined) return base;
      return undefined;
    });
    const world = runtimeWith(command);
    world.setChatState((draft) => {
      draft.attentionLoaded = true;
      draft.attentionWaitingRequests = 2;
      draft.digest = openCard({ waiting: 2, unreadOutcomes: 0, backlog: 2 });
    });
    await settle(() => expect(world.chatState.digest).not.toBeNull());
    world.value.digestReportShown("fp-open");
    const pending = world.value.digestRefresh("asked");
    await waiting;
    world.value.resetSession();
    await settle(() => expect(world.chatState.digest).toBeNull());
    // Keep the post-reset state able to open a card if the stale answer were
    // accepted, so this isolates the session-reset retire rather than a guard.
    world.setChatState((draft) => {
      draft.attentionLoaded = true;
      draft.attentionWaitingRequests = 3;
    });
    release(
      snapshot({
        waiting: 3,
        unread_outcomes: 0,
        backlog: 3,
        fingerprint: "fp-stale",
      }),
    );
    await pending;
    await settle(() => expect(world.chatState.digest).toBeNull());
    expect(command.mock.calls.filter(([name]) => name === "digest_snapshot")).toHaveLength(1);
  });
});
