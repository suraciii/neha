import { describe, expect, it, vi } from "vitest";
import type { Bot, Chat, Commands, Conversation, Group, RecordEvent } from "@/shared/api";
import { createRecordFeed } from "./record";

function event(seq: string): RecordEvent {
  return {
    seq,
    kind: "neha.notification.muted",
    version: 1,
    at: "2026-01-01T00:00:00.000Z",
    author: { kind: "user", id: "u1" },
    data: {},
  } as unknown as RecordEvent;
}

function feedWith(overrides: {
  calibrate: () => Promise<void>;
  apply: () => void;
  markAllGapped?: () => void;
}) {
  return createRecordFeed({
    commands: { subscribe: vi.fn(), supportsAutomations: () => false } as unknown as Commands,
    updateShell: vi.fn(),
    updateChat: vi.fn(),
    applyRecordEvent: overrides.apply,
    applyMutedEvent: vi.fn(),
    calibrate: overrides.calibrate,
    markAllGapped: overrides.markAllGapped,
    refreshAfterResume: vi.fn(async () => {}),
    loadMutes: vi.fn(async () => {}),
    startPresence: vi.fn(),
    setAutomationsSupported: vi.fn(),
    markMutesLoaded: vi.fn(),
    orderBots: (bots) => bots,
    seedChats: vi.fn(),
    seedGroups: vi.fn(),
    activeConversation: () => null,
    activeId: () => null,
    isMobile: () => false,
    remember: vi.fn(),
    selectConversation: vi.fn(async () => {}),
  });
}

describe("the record feed", () => {
  it("never replays a calibration's buffered events into the next session", async () => {
    let resolveCalibrate!: () => void;
    const calibrate = vi.fn(
      () =>
        new Promise<void>((resolve) => {
          resolveCalibrate = resolve;
        }),
    );
    const apply = vi.fn();
    const feed = feedWith({ calibrate, apply });

    feed.queueCalibrate();
    expect(calibrate).toHaveBeenCalledTimes(1);
    // An event that lands while the page reads is applied once and buffered for
    // the replay that normally follows the answer.
    feed.handleRecordEvent(event("9"));
    expect(apply).toHaveBeenCalledTimes(1);

    // The session ends before the read answers: its buffered event belongs to
    // the workspace that is gone.
    feed.resetSession();
    resolveCalibrate();
    await Promise.resolve();
    await Promise.resolve();
    expect(apply).toHaveBeenCalledTimes(1);

    // The next session still calibrates.
    feed.queueCalibrate();
    expect(calibrate).toHaveBeenCalledTimes(2);
  });

  it("marks cached Conversations gapped only on non-resumed snapshots, not ordinary calibrations", async () => {
    const markAllGapped = vi.fn();
    let handlers: { onSnapshot?: (events: unknown[], cursor: string, resumed: boolean) => void } =
      {};
    const subscribe = vi.fn(async (next: typeof handlers) => {
      handlers = next;
    });
    const feed = createRecordFeed({
      commands: { subscribe, supportsAutomations: () => false } as unknown as Commands,
      updateShell: vi.fn(),
      updateChat: vi.fn(),
      applyRecordEvent: vi.fn(),
      applyMutedEvent: vi.fn(),
      calibrate: vi.fn(async () => {}),
      markAllGapped,
      refreshAfterResume: vi.fn(async () => {}),
      loadMutes: vi.fn(async () => {}),
      startPresence: vi.fn(),
      setAutomationsSupported: vi.fn(),
      markMutesLoaded: vi.fn(),
      orderBots: (bots) => bots,
      seedChats: vi.fn(),
      seedGroups: vi.fn(),
      activeConversation: () => null,
      activeId: () => null,
      isMobile: () => false,
      remember: vi.fn(),
      selectConversation: vi.fn(async () => {}),
    });
    feed.queueCalibrate();
    expect(markAllGapped).not.toHaveBeenCalled();

    await feed.startFollowing();
    handlers.onSnapshot?.([], "s1", true);
    expect(markAllGapped).not.toHaveBeenCalled();
    handlers.onSnapshot?.([], "s1", false);
    expect(markAllGapped).toHaveBeenCalledTimes(1);
  });
});

const primaryBot = { id: "b1", primary: true, viewer_chat: "h1" } as unknown as Bot;
const primaryChat = { id: "h1", bot: "b1", owner: "u1" } as unknown as Chat;

function workspaceFeed(options: {
  command: (name: string, args?: unknown) => Promise<unknown>;
  subscribe?: Commands["subscribe"];
  updateShell?: (patch: Record<string, unknown>) => void;
  supportsFeatureFlags?: () => boolean;
  supportsLabs?: () => boolean;
  updateChat?: (patch: Record<string, unknown>) => void;
  seedGroups?: (groups: Group[]) => void;
  updateFlags?: (patch: unknown) => void;
  applyLabFlag?: (lab: unknown) => void;
  activeConversation?: () => Conversation | null;
  selectConversation?: (
    conversation: Conversation,
    focus?: string | null,
    message?: string | null,
    thread?: string | null,
  ) => Promise<void>;
  conversationLoadState?: () => "idle" | "loading" | "ready" | "failed";
  conversationAuxDegraded?: () => boolean;
  conversationRefreshFailed?: () => boolean;
  conversationGeneration?: () => number;
  retryConversationRefresh?: (reconnect?: boolean) => Promise<void>;
  connectionRevision?: () => number;
  onCommands?: (commands: Commands & { emitConnection: (connected: boolean) => void }) => void;
  calibrate?: () => Promise<void>;
  hasActiveRuns?: () => boolean;
  connectionUncertain?: () => boolean;
  snapshotActiveRuns?: () => Record<string, ReadonlySet<string>>;
  reconcileRunsFromLists?: (
    chats: readonly Chat[],
    groups: readonly Group[],
    groupsRead: boolean,
    knownBeforeRead: Record<string, ReadonlySet<string>>,
  ) => void;
}) {
  const listeners = new Set<(connected: boolean) => void>();
  const commands = {
    command: options.command,
    subscribe: options.subscribe ?? vi.fn(),
    supportsAutomations: () => false,
    supportsFeatureFlags: options.supportsFeatureFlags ?? (() => false),
    supportsLabs: options.supportsLabs ?? (() => false),
    connectionRevision: options.connectionRevision ?? (() => 1),
    addConnectionListener: (listener: (connected: boolean) => void) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    emitConnection: (connected: boolean) => {
      for (const listener of [...listeners]) listener(connected);
    },
  } as unknown as Commands & { emitConnection: (connected: boolean) => void };
  options.onCommands?.(commands);
  return createRecordFeed({
    commands,
    updateShell: options.updateShell ?? vi.fn(),
    updateFlags: options.updateFlags,
    applyLabFlag: options.applyLabFlag as never,
    updateChat: options.updateChat ?? vi.fn(),
    applyRecordEvent: vi.fn(),
    applyMutedEvent: vi.fn(),
    calibrate: options.calibrate ?? vi.fn(async () => {}),
    snapshotActiveRuns: options.snapshotActiveRuns,
    reconcileRunsFromLists: options.reconcileRunsFromLists,
    hasActiveRuns: options.hasActiveRuns,
    connectionUncertain: options.connectionUncertain,
    refreshAfterResume: vi.fn(async () => {}),
    loadMutes: vi.fn(async () => {}),
    startPresence: vi.fn(),
    setAutomationsSupported: vi.fn(),
    markMutesLoaded: vi.fn(),
    orderBots: (bots) => bots,
    seedChats: vi.fn(),
    seedGroups: options.seedGroups ?? vi.fn(),
    activeConversation: options.activeConversation ?? (() => null),
    conversationLoadState: options.conversationLoadState,
    conversationAuxDegraded: options.conversationAuxDegraded,
    conversationRefreshFailed: options.conversationRefreshFailed,
    conversationGeneration: options.conversationGeneration,
    activeId: () => null,
    isMobile: () => false,
    remember: vi.fn(),
    selectConversation: options.selectConversation ?? vi.fn(async () => {}),
    retryConversationRefresh: options.retryConversationRefresh,
  });
}

describe("the workspace read", () => {
  it("opens the Primary Bot's Chat when a queued read is the wide window's first success", async () => {
    let releaseProviderRead!: () => void;
    const providerRead = new Promise<void>((resolve) => {
      releaseProviderRead = resolve;
    });
    let providerReads = 0;
    const command = vi.fn(async (name: string) => {
      if (name === "provider_list") {
        providerReads += 1;
        if (providerReads === 1) {
          await providerRead;
          throw new Error("the entry read failed");
        }
        return [];
      }
      if (name === "bot_list") return [primaryBot];
      if (name === "chat_list") return [primaryChat];
      return [];
    });
    const selectConversation = vi.fn(async () => {});
    const feed = workspaceFeed({ command, selectConversation });

    const entryRead = feed.loadWorkspace();
    expect(command).toHaveBeenCalledWith("provider_list");
    // While the entry read still waits, an event queues a background read that
    // asks for no selection; the entry read then fails, so the queued read is
    // the window's first successful snapshot.
    const queuedRead = feed.loadWorkspace(false);
    releaseProviderRead();
    await Promise.all([entryRead, queuedRead]);

    expect(selectConversation).toHaveBeenCalledWith(primaryChat, null, null, null);
  });

  it("does not select another Chat over a Conversation that is already open", async () => {
    const command = vi.fn(async (name: string) =>
      name === "bot_list" ? [primaryBot] : name === "chat_list" ? [primaryChat] : [],
    );
    const selectConversation = vi.fn(async () => {});
    const feed = workspaceFeed({
      command,
      activeConversation: () => primaryChat,
      selectConversation,
    });

    await feed.loadWorkspace(false);

    expect(selectConversation).not.toHaveBeenCalled();
  });

  it("cold-opens an archived Group Thread link through group_show without losing the thread", async () => {
    history.replaceState(null, "", "/?chat=g-archived&thread=t-archived");
    const archivedGroup = {
      id: "g-archived",
      name: "Old project",
      archived: true,
    } as unknown as Group;
    const command = vi.fn(async (name: string) => {
      if (name === "group_list") return [];
      if (name === "group_show") return archivedGroup;
      if (name === "bot_list") return [primaryBot];
      if (name === "chat_list") return [primaryChat];
      return [];
    });
    const updateChat = vi.fn();
    const seedGroups = vi.fn();
    const selectConversation = vi.fn(async () => {});
    const feed = workspaceFeed({ command, updateChat, seedGroups, selectConversation });
    try {
      await feed.loadWorkspace(true);
      expect(command).toHaveBeenCalledWith("group_show", { group: "g-archived" });
      expect(updateChat).toHaveBeenCalledWith({ groups: [archivedGroup] });
      expect(seedGroups).toHaveBeenCalledWith([archivedGroup]);
      expect(selectConversation).toHaveBeenCalledWith(archivedGroup, null, null, "t-archived", {
        overlayHistoryMode: "push",
      });
    } finally {
      history.replaceState(null, "", "/");
    }
  });

  it("never sends feature_flags to an older Space that omits the capability", async () => {
    const command = vi.fn(async (name: string) =>
      name === "bot_list" ? [primaryBot] : name === "chat_list" ? [primaryChat] : [],
    );
    const updateFlags = vi.fn();
    const feed = workspaceFeed({
      command,
      supportsFeatureFlags: () => false,
      updateFlags,
    });

    await feed.loadWorkspace(false);

    expect(command).not.toHaveBeenCalledWith("feature_flags");
    expect(updateFlags).toHaveBeenCalledWith({
      featureFlags: {},
      labs: [],
      flagsStatus: "ready",
    });
  });

  it("loads feature flags when supported and preserves prior flags on transient failure", async () => {
    let failFlags = false;
    const command = vi.fn(async (name: string) => {
      if (name === "feature_flags") {
        if (failFlags) throw new Error("transient error");
        return {
          revision: 1,
          flags: { channel_weixin: true },
          labs: [],
          details: [],
        };
      }
      if (name === "bot_list") return [primaryBot];
      if (name === "chat_list") return [primaryChat];
      return [];
    });
    const updateFlags = vi.fn();
    const feed = workspaceFeed({
      command,
      supportsFeatureFlags: () => true,
      updateFlags,
    });

    await feed.loadWorkspace(false);
    await Promise.resolve();
    await Promise.resolve();
    expect(updateFlags).toHaveBeenLastCalledWith({
      featureFlags: { channel_weixin: true },
      labs: [],
      flagsStatus: "ready",
    });

    failFlags = true;
    await feed.loadFeatureFlags();
    expect(updateFlags).toHaveBeenLastCalledWith({ flagsStatus: "error" });
  });

  it("discards stale and post-reset feature_flags answers", async () => {
    let resolveFirst!: (value: unknown) => void;
    let resolveSecond!: (value: unknown) => void;
    let calls = 0;
    const command = vi.fn((name: string) => {
      if (name === "feature_flags") {
        calls += 1;
        return new Promise((resolve) => {
          if (calls === 1) resolveFirst = resolve;
          else resolveSecond = resolve;
        });
      }
      return Promise.resolve([]);
    });
    const updateFlags = vi.fn();
    const feed = workspaceFeed({
      command,
      supportsFeatureFlags: () => true,
      updateFlags,
    });

    const first = feed.loadFeatureFlags();
    const second = feed.loadFeatureFlags();
    // Resolve second first, then stale first: stale answer must be ignored.
    resolveSecond({ revision: 2, flags: { channel_weixin: false }, labs: [], details: [] });
    await second;
    resolveFirst({ revision: 1, flags: { channel_weixin: true }, labs: [], details: [] });
    await first;
    expect(updateFlags).toHaveBeenCalledTimes(1);
    expect(updateFlags).toHaveBeenLastCalledWith({
      featureFlags: { channel_weixin: false },
      labs: [],
      flagsStatus: "ready",
    });

    // An in-flight read across resetSession() must also be discarded.
    let resolveThird!: (value: unknown) => void;
    command.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveThird = resolve;
        }),
    );
    const third = feed.loadFeatureFlags();
    feed.resetSession();
    resolveThird({ revision: 3, flags: { channel_weixin: true }, labs: [], details: [] });
    await third;
    expect(updateFlags).toHaveBeenCalledTimes(1);
  });

  it("arbitrates labs_set against older reads and coalesces live refreshes while a save is in flight", async () => {
    let resolveSnapshot!: (value: unknown) => void;
    let resolveLabSet!: (value: unknown) => void;
    let flagReadCount = 0;
    const command = vi.fn((name: string, args?: unknown) => {
      if (name === "feature_flags") {
        flagReadCount += 1;
        if (flagReadCount === 1) {
          return new Promise((resolve) => {
            resolveSnapshot = resolve;
          });
        }
        return Promise.resolve({
          revision: 3,
          flags: { test_user_lab: true },
          labs: [],
          details: [],
        });
      }
      if (name === "labs_set") {
        expect(args).toEqual({ key: "test_user_lab", enabled: true });
        return new Promise((resolve) => {
          resolveLabSet = resolve;
        });
      }
      return Promise.resolve([]);
    });
    const updateFlags = vi.fn();
    const applyLabFlag = vi.fn();
    const feed = workspaceFeed({
      command,
      supportsFeatureFlags: () => true,
      supportsLabs: () => true,
      updateFlags,
      applyLabFlag,
    });

    // 1. Start a snapshot read, then start a local save before the read finishes.
    const oldRead = feed.loadFeatureFlags();
    const save = feed.setLabFlag("test_user_lab", true);

    // 2. While the save is in flight, a live `neha.labs.set` echo triggers refreshFeatureFlags().
    //    It must defer instead of racing the in-flight save.
    feed.refreshFeatureFlags();
    expect(flagReadCount).toBe(1);

    // 3. The stale pre-save snapshot returns: must be ignored.
    resolveSnapshot({
      revision: 1,
      flags: { test_user_lab: false },
      labs: [],
      details: [],
    });
    await oldRead;
    expect(updateFlags).not.toHaveBeenCalled();

    // 4. The save settles: applies its authoritative lab, then fires the queued coalesced refresh.
    const savedLab = {
      key: "test_user_lab",
      scope: "user",
      enabled: true,
      base_enabled: false,
      override_enabled: true,
      locked_off: false,
      can_edit: true,
    };
    resolveLabSet({ revision: 2, lab: savedLab });
    expect(await save).toBe(true);
    expect(applyLabFlag).toHaveBeenCalledWith(savedLab);
    await Promise.resolve();
    await Promise.resolve();
    expect(flagReadCount).toBe(2);
    expect(updateFlags).toHaveBeenCalledWith({
      featureFlags: { test_user_lab: true },
      labs: [],
      flagsStatus: "ready",
    });
  });

  it("refuses labs_set without sending a frame when the Space does not advertise labs", async () => {
    const command = vi.fn(async () => ({}));
    const applyLabFlag = vi.fn();
    const feed = workspaceFeed({
      command,
      supportsFeatureFlags: () => true,
      supportsLabs: () => false,
      applyLabFlag,
    });

    expect(await feed.setLabFlag("test_user_lab", true)).toBe(false);
    expect(command).not.toHaveBeenCalled();
    expect(applyLabFlag).not.toHaveBeenCalled();
  });

  it("defers direct loadFeatureFlags calls while setLabFlag is in flight so pre-commit reads cannot clobber the save", async () => {
    let resolveLabSet!: (value: unknown) => void;
    let flagReadCount = 0;
    const command = vi.fn((name: string) => {
      if (name === "labs_set") {
        return new Promise((resolve) => {
          resolveLabSet = resolve;
        });
      }
      if (name === "feature_flags") {
        flagReadCount += 1;
        return Promise.resolve({
          revision: 2,
          flags: { test_user_lab: true },
          labs: [],
          details: [],
        });
      }
      return Promise.resolve([]);
    });
    const updateFlags = vi.fn();
    const applyLabFlag = vi.fn();
    const feed = workspaceFeed({
      command,
      supportsFeatureFlags: () => true,
      supportsLabs: () => true,
      updateFlags,
      applyLabFlag,
    });

    const save = feed.setLabFlag("test_user_lab", true);
    // Calling loadFeatureFlags directly (e.g., from workspace reload or reconnect)
    // while setLabFlag is in flight must NOT dispatch a competing pre-commit read.
    await feed.loadFeatureFlags();
    expect(flagReadCount).toBe(0);

    const savedLab = {
      key: "test_user_lab",
      scope: "user",
      enabled: true,
      base_enabled: false,
      override_enabled: true,
      locked_off: false,
      can_edit: true,
      reason: "labs_opt_in",
    };
    resolveLabSet({ revision: 2, lab: savedLab });
    expect(await save).toBe(true);
    expect(applyLabFlag).toHaveBeenCalledWith(savedLab);
    await Promise.resolve();
    await Promise.resolve();
    expect(flagReadCount).toBe(1);
    expect(updateFlags).toHaveBeenLastCalledWith({
      featureFlags: { test_user_lab: true },
      labs: [],
      flagsStatus: "ready",
    });
  });

  it("re-reads model_list only when refreshQuotaStatus crosses a credit-gate boundary and drops stale reads", async () => {
    const quotaOf = (overrides: {
      exhausted?: boolean;
      global_paused?: boolean;
      suspended?: boolean;
    }) => ({
      member: {
        month_key: "2026-12",
        spent_micro_usd: 0,
        limit_micro_usd: null,
        mode: "default",
        resets_at: "2027-01-01T00:00:00Z",
        low_quota: false,
        exhausted: false,
      },
      allow_personal_providers: true,
      deployment_credit: {
        granted_micro_usd: 0,
        spent_micro_usd: 0,
        compute_spent_micro_usd: 0,
        model_spent_micro_usd: 0,
        remaining_micro_usd: 0,
        low_credit: false,
        exhausted: overrides.exhausted ?? false,
        suspended: overrides.suspended ?? false,
        global_paused: overrides.global_paused ?? false,
      },
    });
    let currentQuota = quotaOf({ exhausted: true });
    let currentModels = [{ id: "m-free", is_default: true }];
    const command = vi.fn(async (name: string) => {
      if (name === "quota_status") return currentQuota;
      if (name === "model_list") return currentModels;
      if (name === "bot_list") return [primaryBot];
      if (name === "chat_list") return [primaryChat];
      return [];
    });
    const updateShell = vi.fn();
    const feed = workspaceFeed({ command, updateShell });

    await feed.loadWorkspace(false);
    const initialModelReads = command.mock.calls.filter(([name]) => name === "model_list").length;
    expect(initialModelReads).toBe(1);

    // Same credit-gate signature -> quotaStatus updates without re-reading model_list.
    updateShell.mockClear();
    await feed.refreshQuotaStatus();
    expect(command.mock.calls.filter(([name]) => name === "model_list")).toHaveLength(1);
    expect(updateShell).toHaveBeenCalledWith({ quotaStatus: currentQuota });

    // Flipping exhausted -> re-reads model_list and commits { quotaStatus, models } together.
    currentQuota = quotaOf({ exhausted: false });
    currentModels = [{ id: "m-paid", is_default: true }];
    updateShell.mockClear();
    await feed.refreshQuotaStatus();
    expect(command.mock.calls.filter(([name]) => name === "model_list")).toHaveLength(2);
    expect(updateShell).toHaveBeenCalledWith({
      quotaStatus: currentQuota,
      models: currentModels,
    });

    // If model_list fails during a gate flip, the old consistent pair stays
    // published (no new quota beside stale Models) and the next refresh retries.
    currentQuota = quotaOf({ global_paused: true, exhausted: true });
    currentModels = [{ id: "m-paid", is_default: false }];
    command.mockImplementationOnce(async () => currentQuota);
    command.mockRejectedValueOnce(new Error("transient model_list failure"));
    updateShell.mockClear();
    await feed.refreshQuotaStatus();
    expect(command.mock.calls.filter(([name]) => name === "model_list")).toHaveLength(3);
    expect(updateShell).not.toHaveBeenCalled();

    updateShell.mockClear();
    await feed.refreshQuotaStatus();
    expect(command.mock.calls.filter(([name]) => name === "model_list")).toHaveLength(4);
    expect(updateShell).toHaveBeenCalledWith({
      quotaStatus: currentQuota,
      models: currentModels,
    });

    // Flipping suspended while model_list is in flight, then resetting the session -> stale response dropped.
    currentQuota = quotaOf({ suspended: true, exhausted: true });
    currentModels = [{ id: "stale", is_default: false }];
    let releaseStale!: () => void;
    command.mockImplementationOnce(async (name: string) => {
      if (name === "quota_status") return currentQuota;
      return [];
    });
    command.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          releaseStale = () => resolve(currentModels);
        }),
    );
    updateShell.mockClear();
    const staleRefresh = feed.refreshQuotaStatus();
    await Promise.resolve();
    await Promise.resolve();
    feed.resetSession();
    releaseStale();
    await staleRefresh;
    expect(updateShell).not.toHaveBeenCalled();
  });

  it("refreshes quotaStatus and models on a mid-session resumed snapshot", async () => {
    let onSnapshot!: (events: RecordEvent[], cursor: string, resumed: boolean) => void;
    const subscribe = vi.fn(async (handlers: Parameters<Commands["subscribe"]>[0]) => {
      if (handlers.onSnapshot) onSnapshot = handlers.onSnapshot;
    });
    let paused = false;
    const command = vi.fn(async (name: string) => {
      if (name === "quota_status") {
        return {
          member: {
            month_key: "2026-12",
            spent_micro_usd: 0,
            limit_micro_usd: null,
            mode: "default",
            resets_at: "2027-01-01T00:00:00Z",
            low_quota: false,
            exhausted: false,
          },
          allow_personal_providers: true,
          deployment_credit: {
            granted_micro_usd: 5_000_000,
            spent_micro_usd: 0,
            compute_spent_micro_usd: 0,
            model_spent_micro_usd: 0,
            remaining_micro_usd: 5_000_000,
            low_credit: false,
            exhausted: paused,
            suspended: false,
            global_paused: paused,
          },
        };
      }
      if (name === "model_list") return [{ id: "dm", is_default: !paused }];
      if (name === "bot_list") return [primaryBot];
      if (name === "chat_list") return [primaryChat];
      return [];
    });
    const updateShell = vi.fn();
    const feed = workspaceFeed({ command, subscribe, updateShell });

    await feed.loadWorkspace(false);
    await feed.startFollowing();
    // Initial snapshot does not trigger an extra quota_status read.
    onSnapshot([], "1", true);
    await Promise.resolve();
    expect(command.mock.calls.filter(([name]) => name === "quota_status")).toHaveLength(1);

    // Mid-session resumed snapshot after Operator paused Deployment Models re-reads quota and models.
    paused = true;
    updateShell.mockClear();
    onSnapshot([], "2", true);
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
    expect(command.mock.calls.filter(([name]) => name === "quota_status")).toHaveLength(2);
    expect(command.mock.calls.filter(([name]) => name === "model_list")).toHaveLength(2);
    expect(updateShell).toHaveBeenCalledWith(
      expect.objectContaining({
        models: [{ id: "dm", is_default: false }],
      }),
    );
  });
});

describe("failed Conversation recovery and workspace waiters", () => {
  const chat = { id: "h1", bot: "b1", owner: "u1" } as unknown as Conversation;

  it("auto-reloads a failed current Conversation once after the online edge", async () => {
    vi.useFakeTimers();
    try {
      let state: "failed" | "loading" = "failed";
      const selectConversation = vi.fn(async () => {
        state = "loading";
      });
      const feed = workspaceFeed({
        command: async () => [],
        activeConversation: () => chat,
        conversationLoadState: () => state,
        conversationGeneration: () => 1,
        selectConversation,
      });
      await feed.startFollowing();
      window.dispatchEvent(new Event("offline"));
      window.dispatchEvent(new Event("online"));
      await vi.advanceTimersByTimeAsync(299);
      expect(selectConversation).not.toHaveBeenCalled();
      await vi.advanceTimersByTimeAsync(1);
      expect(selectConversation).toHaveBeenCalledTimes(1);
      expect(selectConversation).toHaveBeenCalledWith(chat);
      // A duplicate edge or still-loading state cannot start a loop.
      window.dispatchEvent(new Event("offline"));
      window.dispatchEvent(new Event("online"));
      await vi.advanceTimersByTimeAsync(1_000);
      expect(selectConversation).toHaveBeenCalledTimes(1);
      feed.resetSession();
    } finally {
      vi.useRealTimers();
    }
  });

  it("auto-reloads a failed Conversation after a WS reconnect, not the initial connect", async () => {
    vi.useFakeTimers();
    try {
      let state: "failed" | "ready" = "failed";
      let revision = 1;
      let commands: (Commands & { emitConnection: (connected: boolean) => void }) | undefined;
      const selectConversation = vi.fn(async () => {});
      const feed = workspaceFeed({
        command: async () => [],
        activeConversation: () => chat,
        conversationLoadState: () => state,
        conversationGeneration: () => 1,
        connectionRevision: () => revision,
        selectConversation,
        onCommands: (value) => {
          commands = value;
        },
      });
      await feed.startFollowing();
      commands?.emitConnection(true);
      await vi.advanceTimersByTimeAsync(300);
      expect(selectConversation).not.toHaveBeenCalled();

      revision = 2;
      commands?.emitConnection(true);
      await vi.advanceTimersByTimeAsync(300);
      expect(selectConversation).toHaveBeenCalledTimes(1);

      state = "ready";
      commands?.emitConnection(false);
      commands?.emitConnection(true);
      await vi.advanceTimersByTimeAsync(300);
      expect(selectConversation).toHaveBeenCalledTimes(1);
      feed.resetSession();
    } finally {
      vi.useRealTimers();
    }
  });

  it("silently re-reads a ready Conversation whose auxiliary first read degraded after reconnect", async () => {
    vi.useFakeTimers();
    try {
      let degraded = true;
      let revision = 1;
      let commands: (Commands & { emitConnection: (connected: boolean) => void }) | undefined;
      const retryConversationRefresh = vi.fn(async () => {});
      const feed = workspaceFeed({
        command: async () => [],
        activeConversation: () => chat,
        conversationLoadState: () => "ready",
        conversationAuxDegraded: () => degraded,
        conversationGeneration: () => 1,
        connectionRevision: () => revision,
        retryConversationRefresh,
        onCommands: (value) => {
          commands = value;
        },
      });
      await feed.startFollowing();
      commands?.emitConnection(true);
      await vi.advanceTimersByTimeAsync(300);
      expect(retryConversationRefresh).not.toHaveBeenCalled();

      revision = 2;
      commands?.emitConnection(true);
      await vi.advanceTimersByTimeAsync(300);
      expect(retryConversationRefresh).toHaveBeenCalledTimes(1);
      expect(retryConversationRefresh).toHaveBeenCalledWith(false);

      degraded = false;
      commands?.emitConnection(false);
      commands?.emitConnection(true);
      await vi.advanceTimersByTimeAsync(300);
      expect(retryConversationRefresh).toHaveBeenCalledTimes(1);
      feed.resetSession();
    } finally {
      vi.useRealTimers();
    }
  });

  it("silently re-reads a ready Conversation whose background refresh failed on reconnect", async () => {
    vi.useFakeTimers();
    try {
      let revision = 1;
      let commands: (Commands & { emitConnection: (connected: boolean) => void }) | undefined;
      const retryConversationRefresh = vi.fn(async () => {});
      const feed = workspaceFeed({
        command: async () => [],
        activeConversation: () => chat,
        conversationLoadState: () => "ready",
        conversationRefreshFailed: () => true,
        conversationGeneration: () => 1,
        connectionRevision: () => revision,
        retryConversationRefresh,
        onCommands: (value) => {
          commands = value;
        },
      });
      await feed.startFollowing();
      revision = 2;
      commands?.emitConnection(true);
      await vi.advanceTimersByTimeAsync(300);
      expect(retryConversationRefresh).toHaveBeenCalledTimes(1);
      expect(retryConversationRefresh).toHaveBeenCalledWith(false);
      feed.resetSession();
    } finally {
      vi.useRealTimers();
    }
  });

  it("auto-recovers the current Conversation after returning to the tab from a long absence", async () => {
    vi.useFakeTimers();
    let visibility: DocumentVisibilityState = "visible";
    const visibilitySpy = vi
      .spyOn(document, "visibilityState", "get")
      .mockImplementation(() => visibility);
    try {
      let state: "failed" | "loading" = "failed";
      const selectConversation = vi.fn(async () => {
        state = "loading";
      });
      const feed = workspaceFeed({
        command: async () => [],
        activeConversation: () => chat,
        conversationLoadState: () => state,
        conversationGeneration: () => 1,
        selectConversation,
      });
      await feed.startFollowing();
      visibility = "hidden";
      document.dispatchEvent(new Event("visibilitychange"));
      await vi.advanceTimersByTimeAsync(4_999);
      visibility = "visible";
      document.dispatchEvent(new Event("visibilitychange"));
      await vi.advanceTimersByTimeAsync(300);
      expect(selectConversation).not.toHaveBeenCalled();

      visibility = "hidden";
      document.dispatchEvent(new Event("visibilitychange"));
      await vi.advanceTimersByTimeAsync(5_001);
      visibility = "visible";
      document.dispatchEvent(new Event("visibilitychange"));
      await vi.advanceTimersByTimeAsync(299);
      expect(selectConversation).not.toHaveBeenCalled();
      await vi.advanceTimersByTimeAsync(1);
      expect(selectConversation).toHaveBeenCalledTimes(1);
      feed.resetSession();
    } finally {
      visibilitySpy.mockRestore();
      vi.useRealTimers();
    }
  });

  it("drops the debounced auto-reload when the generation or Conversation changed", async () => {
    vi.useFakeTimers();
    try {
      let generation = 1;
      let active: Conversation = chat;
      const selectConversation = vi.fn(async () => {});
      const feed = workspaceFeed({
        command: async () => [],
        activeConversation: () => active,
        conversationLoadState: () => "failed",
        conversationGeneration: () => generation,
        selectConversation,
      });
      await feed.startFollowing();
      window.dispatchEvent(new Event("offline"));
      window.dispatchEvent(new Event("online"));
      await vi.advanceTimersByTimeAsync(100);
      generation = 2;
      await vi.advanceTimersByTimeAsync(300);
      expect(selectConversation).not.toHaveBeenCalled();

      window.dispatchEvent(new Event("offline"));
      window.dispatchEvent(new Event("online"));
      await vi.advanceTimersByTimeAsync(100);
      active = { ...chat, id: "h2" } as Conversation;
      await vi.advanceTimersByTimeAsync(300);
      expect(selectConversation).not.toHaveBeenCalled();
      feed.resetSession();
    } finally {
      vi.useRealTimers();
    }
  });

  it("resolves callers waiting on coalesced reads even when another reread keeps queuing", async () => {
    const releases: Array<() => void> = [];
    let providerReads = 0;
    const command = vi.fn((name: string) => {
      if (name === "provider_list") {
        providerReads += 1;
        return new Promise<unknown>((resolve) => {
          releases.push(() => resolve([]));
        });
      }
      if (name === "bot_list" || name === "chat_list") return Promise.resolve([]);
      return Promise.resolve([]);
    });
    const feed = workspaceFeed({ command });
    const first = feed.loadWorkspace(false);
    const second = feed.loadWorkspace(false);
    let secondResolved = false;
    void second.then(() => {
      secondResolved = true;
    });
    expect(providerReads).toBe(1);
    releases.shift()?.();
    await first;
    // The queued reread is now in flight; a third caller queues another one.
    await vi.waitFor(() => expect(providerReads).toBe(2));
    const third = feed.loadWorkspace(false);
    releases.shift()?.();
    await second;
    expect(secondResolved).toBe(true);
    // The third read is still pending, yet the second caller already resolved.
    expect(providerReads).toBe(3);
    releases.shift()?.();
    await third;
  });
});

describe("the workspace read's active Run reconciliation", () => {
  it("snapshots active Runs before reading the lists and reconciles them with the snapshot", async () => {
    const order: string[] = [];
    const snapshot = { h1: new Set(["r1"]) };
    const reconcileRunsFromLists = vi.fn();
    const command = vi.fn(async (name: string) => {
      if (name === "chat_list") {
        order.push("chat_list");
        return [primaryChat];
      }
      if (name === "bot_list") return [primaryBot];
      return [];
    });
    const feed = workspaceFeed({
      command,
      snapshotActiveRuns: () => {
        order.push("snapshot");
        return snapshot;
      },
      reconcileRunsFromLists,
    });

    await feed.loadWorkspace(false);

    expect(order).toEqual(["snapshot", "chat_list"]);
    expect(reconcileRunsFromLists).toHaveBeenCalledWith([primaryChat], [], true, snapshot);
  });
});

describe("the foreground calibration after a long absence", () => {
  it("calibrates once after thirty seconds away only while active Runs exist", async () => {
    vi.useFakeTimers();
    let visibility: DocumentVisibilityState = "visible";
    const visibilitySpy = vi
      .spyOn(document, "visibilityState", "get")
      .mockImplementation(() => visibility);
    try {
      let active = true;
      const calibrate = vi.fn(async () => {});
      const feed = workspaceFeed({
        command: async () => [],
        calibrate,
        hasActiveRuns: () => active,
      });
      await feed.startFollowing();

      visibility = "hidden";
      document.dispatchEvent(new Event("visibilitychange"));
      await vi.advanceTimersByTimeAsync(29_999);
      visibility = "visible";
      document.dispatchEvent(new Event("visibilitychange"));
      await vi.advanceTimersByTimeAsync(0);
      expect(calibrate).not.toHaveBeenCalled();

      active = false;
      visibility = "hidden";
      document.dispatchEvent(new Event("visibilitychange"));
      await vi.advanceTimersByTimeAsync(30_000);
      visibility = "visible";
      document.dispatchEvent(new Event("visibilitychange"));
      await vi.advanceTimersByTimeAsync(0);
      expect(calibrate).not.toHaveBeenCalled();

      active = true;
      visibility = "hidden";
      document.dispatchEvent(new Event("visibilitychange"));
      await vi.advanceTimersByTimeAsync(30_000);
      visibility = "visible";
      document.dispatchEvent(new Event("visibilitychange"));
      await vi.advanceTimersByTimeAsync(0);
      expect(calibrate).toHaveBeenCalledTimes(1);
      feed.resetSession();
    } finally {
      visibilitySpy.mockRestore();
      vi.useRealTimers();
    }
  });

  it("does not add a second calibration when a reconnect already answered while hidden", async () => {
    vi.useFakeTimers();
    let visibility: DocumentVisibilityState = "visible";
    const visibilitySpy = vi
      .spyOn(document, "visibilityState", "get")
      .mockImplementation(() => visibility);
    try {
      let handlers: { onSnapshot?: (events: unknown[], cursor: string, resumed: boolean) => void } =
        {};
      const calibrate = vi.fn(async () => {});
      const feed = workspaceFeed({
        command: async () => [],
        calibrate,
        hasActiveRuns: () => true,
        subscribe: vi.fn(async (value: typeof handlers) => {
          handlers = value;
        }) as unknown as Commands["subscribe"],
      });
      await feed.startFollowing();
      visibility = "hidden";
      document.dispatchEvent(new Event("visibilitychange"));
      await vi.advanceTimersByTimeAsync(1_000);
      handlers.onSnapshot?.([], "5", true);
      await vi.advanceTimersByTimeAsync(0);
      expect(calibrate).toHaveBeenCalledTimes(1);
      await vi.advanceTimersByTimeAsync(30_000);
      visibility = "visible";
      document.dispatchEvent(new Event("visibilitychange"));
      await vi.advanceTimersByTimeAsync(0);
      expect(calibrate).toHaveBeenCalledTimes(1);
      feed.resetSession();
    } finally {
      visibilitySpy.mockRestore();
      vi.useRealTimers();
    }
  });
});
