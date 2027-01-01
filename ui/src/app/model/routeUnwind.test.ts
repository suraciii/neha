import { waitFor } from "@solidjs/testing-library";
import { createRoot, createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { emptyChatState } from "@/pages/chat";
import type { Chat } from "@/shared/api";
import { resolveHistoryOrigin } from "@/shared/lib/navigation";
import { stubMatchMedia } from "@/test/browserEnv";
import { createRoute, type RouteChat } from "./route";

function stubChat(): RouteChat {
  const [pageBotId, setPageBotId] = createSignal<string | null>(null);
  return {
    openBotChat: vi.fn(async () => {}),
    selectChat: vi.fn(async () => {}),
    selectGroup: vi.fn(async () => {}),
    selectPageBot: vi.fn(async () => {}),
    closeBotPage: vi.fn(),
    invalidateBotReads: vi.fn(),
    refreshComputers: vi.fn(async () => {}),
    backToList: vi.fn(),
    waitingBots: () => 0,
    pageBotId,
    setPageBotId,
  };
}

afterEach(() => {
  history.replaceState(null, "", "/");
});

describe("feature-flag route unwind", () => {
  it("unwinds a gated view back to chats via history.replaceState when its flag turns off", () => {
    const [flags, setFlags] = createSignal<Record<string, boolean>>({
      exp_tasks: true,
    });
    const { route, dispose } = createRoot((stop) => ({
      dispose: stop,
      route: createRoute({
        chat: stubChat,
        chatState: emptyChatState(),
        boards: () => [],
        hostedSpaceName: () => null,
        shell: { account: { is_admin: true }, providers: [], models: [] },
        allowPersonalProviders: () => true,
        soloLocal: () => false,
        ready: () => true,
        featureFlags: flags,
        viewFeatureFlags: { "all-tasks": "exp_tasks" },
      }),
    }));

    try {
      flush(() => route.selectView("all-tasks"));
      expect(route.view()).toBe("all-tasks");
      const lengthBefore = history.length;

      // Turning the flag off unwinds in place with replaceState (no extra history step).
      flush(() => setFlags({ exp_tasks: false }));
      expect(route.view()).toBe("chats");
      expect(history.length).toBe(lengthBefore);
      expect(history.state?.view).toBe("chats");
      expect(history.state?.board).toBeNull();
    } finally {
      dispose();
    }
  });

  it("unwinds /settings/labs and /settings/space-labs to /settings/preferences when no Labs remain", () => {
    const [hasLabs, setHasLabs] = createSignal(true);
    const { route, dispose } = createRoot((stop) => ({
      dispose: stop,
      route: createRoute({
        chat: stubChat,
        chatState: emptyChatState(),
        boards: () => [],
        hostedSpaceName: () => null,
        shell: { account: { is_admin: true }, providers: [], models: [] },
        allowPersonalProviders: () => true,
        soloLocal: () => false,
        ready: () => true,
        hasLabsSection: hasLabs,
      }),
    }));

    try {
      flush(() => route.openSettingsLink("labs"));
      expect(route.settingsSection()).toBe("labs");
      expect(location.pathname).toBe("/settings/labs");
      const lengthBefore = history.length;

      flush(() => setHasLabs(false));
      expect(route.settingsSection()).toBe("preferences");
      expect(location.pathname).toBe("/settings/preferences");
      expect(history.length).toBe(lengthBefore);
      expect(history.state?.section).toBe("preferences");

      // The legacy address resolves to the same Labs page and unwinds in place.
      flush(() => setHasLabs(true));
      flush(() => route.openSettingsLink("space-labs"));
      expect(route.settingsSection()).toBe("space-labs");
      expect(location.pathname).toBe("/settings/space-labs");
      const legacyLength = history.length;

      flush(() => setHasLabs(false));
      expect(route.settingsSection()).toBe("preferences");
      expect(location.pathname).toBe("/settings/preferences");
      expect(history.length).toBe(legacyLength);
      expect(history.state?.section).toBe("preferences");
    } finally {
      dispose();
    }
  });

  it("keeps /settings/<section> intact when a background gated view unwinds while Settings is open", async () => {
    const [flags, setFlags] = createSignal<Record<string, boolean>>({
      exp_tasks: true,
    });
    const { route, dispose } = createRoot((stop) => ({
      dispose: stop,
      route: createRoute({
        chat: stubChat,
        chatState: emptyChatState(),
        boards: () => [],
        hostedSpaceName: () => null,
        shell: { account: { is_admin: true }, providers: [], models: [] },
        allowPersonalProviders: () => true,
        soloLocal: () => false,
        ready: () => true,
        featureFlags: flags,
        viewFeatureFlags: { "all-tasks": "exp_tasks" },
      }),
    }));

    try {
      flush(() => route.openSettingsLink("preferences"));
      flush(() => route.setView("all-tasks"));
      expect(location.pathname).toBe("/settings/preferences");

      // Turning off the background view's flag unwinds the underlying view
      // without clobbering the open Settings URL, so closing Settings restores `/`.
      flush(() => setFlags({ exp_tasks: false }));
      expect(route.view()).toBe("chats");
      expect(route.settingsOpen()).toBe(true);
      expect(location.pathname).toBe("/settings/preferences");

      flush(() => route.closeSettings());
      await waitFor(() => expect(route.settingsOpen()).toBe(false));
      expect(location.pathname).toBe("/");
      expect(history.state?.settings).toBe(false);
      expect(history.state?.chat).toBeNull();
    } finally {
      dispose();
    }
  });

  it("waits until flags finish loading before unwinding deep-linked views or /settings/labs", () => {
    const [loaded, setLoaded] = createSignal(false);
    const [flags] = createSignal<Record<string, boolean>>({});
    const [hasLabs] = createSignal(false);
    const { route, dispose } = createRoot((stop) => ({
      dispose: stop,
      route: createRoute({
        chat: stubChat,
        chatState: emptyChatState(),
        boards: () => [],
        hostedSpaceName: () => null,
        shell: { account: { is_admin: true }, providers: [], models: [] },
        allowPersonalProviders: () => true,
        soloLocal: () => false,
        ready: () => true,
        featureFlags: flags,
        viewFeatureFlags: { "all-tasks": "exp_tasks" },
        flagsLoaded: loaded,
        hasLabsSection: hasLabs,
      }),
    }));

    try {
      flush(() => route.openSettingsLink("labs"));
      flush(() => route.setView("all-tasks"));
      // Before `feature_flags` resolves, neither the section nor the view unwinds.
      expect(route.settingsSection()).toBe("labs");
      expect(location.pathname).toBe("/settings/labs");
      expect(route.view()).toBe("all-tasks");

      // Once loaded with empty/disabled flags, both unwind cleanly in place.
      flush(() => setLoaded(true));
      expect(route.settingsSection()).toBe("preferences");
      expect(location.pathname).toBe("/settings/preferences");
      expect(route.view()).toBe("chats");
    } finally {
      dispose();
    }
  });

  it("keeps the legacy /settings/space-labs address while any Labs remain", () => {
    const { route, dispose } = createRoot((stop) => ({
      dispose: stop,
      route: createRoute({
        chat: stubChat,
        chatState: emptyChatState(),
        boards: () => [],
        hostedSpaceName: () => null,
        shell: { account: { is_admin: true }, providers: [], models: [] },
        allowPersonalProviders: () => true,
        soloLocal: () => false,
        ready: () => true,
        hasLabsSection: () => true,
      }),
    }));

    try {
      flush(() => route.openSettingsLink("space-labs"));
      expect(route.settingsSection()).toBe("space-labs");
      expect(location.pathname).toBe("/settings/space-labs");
    } finally {
      dispose();
    }
  });
});

describe("route bounded back and history origin", () => {
  it("cancels a pending close fallback when a newer navigation starts", async () => {
    vi.useFakeTimers();
    const board = {
      board: "board1",
      owner: "u1",
      name: "Launch Board",
      claimants: [],
      tags: [],
      created: "2026-01-01T00:00:00.000Z",
      standalone: true,
      members: [],
      archived: false,
    };
    const { route, dispose } = createRoot((stop) => ({
      dispose: stop,
      route: createRoute({
        chat: stubChat,
        chatState: emptyChatState(),
        boards: () => [board],
        hostedSpaceName: () => null,
        shell: { account: { is_admin: true }, providers: [], models: [] },
        allowPersonalProviders: () => true,
        soloLocal: () => false,
        ready: () => true,
      }),
    }));
    const back = vi.spyOn(window.history, "back").mockImplementation(() => {});
    try {
      flush(() => route.openBoard("board1"));
      flush(() => route.closeBoard());
      expect(back).toHaveBeenCalledTimes(1);

      // A newer navigation cancels the Board close's bounded fallback, so the
      // late timeout cannot clear the Board the reader moved onto Settings over.
      flush(() => route.openSettings());
      await vi.advanceTimersByTimeAsync(300);
      expect(route.view()).toBe("board");
      expect(route.board()).toBe("board1");
      expect(route.settingsOpen()).toBe(true);

      flush(() => route.selectView("chats"));
      flush(() => route.openSettingsLink("preferences"));
      flush(() => route.closeSettings());
      expect(back).toHaveBeenCalledTimes(2);
      flush(() => route.selectView("all-tasks"));
      await vi.advanceTimersByTimeAsync(300);
      expect(route.settingsOpen()).toBe(true);
      expect(route.view()).toBe("all-tasks");
    } finally {
      back.mockRestore();
      dispose();
      vi.useRealTimers();
    }
  });

  it("closes the Bot overview, Bot panel, and Search through the bounded fallback at history index 0", async () => {
    vi.useFakeTimers();
    stubMatchMedia({ width: 390, theme: "light" });
    const back = vi.spyOn(window.history, "back").mockImplementation(() => {});
    const chat = stubChat();
    const chatState = { ...emptyChatState(), activeChat: { id: "h1" } as Chat };
    const { route, dispose } = createRoot((stop) => {
      const route = createRoute({
        chat: () => chat,
        chatState,
        boards: () => [],
        hostedSpaceName: () => null,
        shell: { account: { is_admin: true }, providers: [], models: [] },
        allowPersonalProviders: () => true,
        soloLocal: () => false,
        ready: () => true,
      });
      route.start();
      return { route, dispose: stop };
    });
    try {
      flush();
      history.replaceState(
        {
          chat: "h1",
          view: "bot-overview",
          settings: false,
          search: false,
          section: null,
          bot: null,
          board: null,
        },
        "",
      );
      flush(() => route.setView("bot-overview"));
      route.closeBotOverview();
      expect(back).toHaveBeenCalledTimes(1);
      await vi.advanceTimersByTimeAsync(299);
      expect(route.view()).toBe("bot-overview");
      await vi.advanceTimersByTimeAsync(1);
      expect(route.view()).toBe("chats");
      expect(history.state).toMatchObject({ chat: "h1", view: "chats", bot: null });

      chat.setPageBotId("b1");
      history.replaceState(
        {
          chat: "h1",
          view: "bots",
          settings: false,
          search: false,
          section: null,
          bot: "b1",
          board: null,
        },
        "",
      );
      flush(() => route.setView("bots"));
      route.closeBotPanel();
      expect(back).toHaveBeenCalledTimes(2);
      expect(chat.invalidateBotReads).toHaveBeenCalledTimes(1);
      await vi.advanceTimersByTimeAsync(300);
      expect(route.view()).toBe("chats");
      expect(chat.closeBotPage).toHaveBeenCalledTimes(1);
      expect(history.state).toMatchObject({ chat: "h1", view: "chats", bot: null });

      history.replaceState(
        {
          chat: "h1",
          view: "chats",
          settings: false,
          search: true,
          section: null,
          bot: null,
          board: null,
        },
        "",
      );
      flush(() => route.openSearch());
      expect(route.searchOpen()).toBe(true);
      route.closeSearch();
      expect(back).toHaveBeenCalledTimes(3);
      await vi.advanceTimersByTimeAsync(300);
      expect(route.searchOpen()).toBe(false);
      expect(history.state).toMatchObject({ chat: "h1", view: "chats", search: false });
    } finally {
      back.mockRestore();
      dispose();
      vi.useRealTimers();
    }
  });

  it("resolves the same origin for Boards, All Tasks, Threads, Pages, and Chats", () => {
    const source = (
      current: { chat: string | null; view: string; board?: string | null },
      overlay: { kind: "thread"; thread: string } | { kind: "page"; page: string } | null = null,
    ) =>
      resolveHistoryOrigin({
        current,
        boardName: (id) => (id === "board1" ? "Launch Board" : undefined),
        overlay: () => overlay,
        groupName: (id) => (id === "g1" ? "Launch" : null),
        chatName: (id) => (id === "h1" ? "Scout" : null),
      });

    expect(source({ chat: "h1", view: "board", board: "board1" })).toEqual({
      kind: "board",
      label: "Launch Board",
    });
    expect(source({ chat: "h1", view: "all-tasks" })).toEqual({ kind: "all-tasks" });
    expect(source({ chat: "g1", view: "chats" }, { kind: "thread", thread: "t1" })).toEqual({
      kind: "thread",
    });
    expect(source({ chat: "g1", view: "chats" }, { kind: "page", page: "p1" })).toEqual({
      kind: "page",
    });
    expect(source({ chat: "g1", view: "chats" })).toEqual({ kind: "group", label: "Launch" });
    expect(source({ chat: "h1", view: "chats" })).toEqual({ kind: "chat", label: "Scout" });
    expect(source({ chat: null, view: "chats" })).toEqual({ kind: "roster" });
  });
});
