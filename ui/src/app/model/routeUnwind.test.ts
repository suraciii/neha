import { createRoot, createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { emptyChatState } from "@/pages/chat";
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
      exp_automations: true,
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
        viewFeatureFlags: { automations: "exp_automations" },
      }),
    }));

    try {
      flush(() => route.selectView("automations"));
      expect(route.view()).toBe("automations");
      const lengthBefore = history.length;

      // Turning the flag off unwinds in place with replaceState (no extra history step).
      flush(() => setFlags({ exp_automations: false }));
      expect(route.view()).toBe("chats");
      expect(history.length).toBe(lengthBefore);
      expect(history.state?.view).toBe("chats");
      expect(history.state?.board).toBeNull();
    } finally {
      dispose();
    }
  });

  it("unwinds /settings/space-labs to /settings/preferences when Space Labs disappear", () => {
    const [hasSpaceLabs, setHasSpaceLabs] = createSignal(true);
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
        hasVisibleSpaceLabs: hasSpaceLabs,
      }),
    }));

    try {
      flush(() => route.openSettingsLink("space-labs"));
      expect(route.settingsSection()).toBe("space-labs");
      expect(location.pathname).toBe("/settings/space-labs");
      const lengthBefore = history.length;

      flush(() => setHasSpaceLabs(false));
      expect(route.settingsSection()).toBe("preferences");
      expect(location.pathname).toBe("/settings/preferences");
      expect(history.length).toBe(lengthBefore);
      expect(history.state?.section).toBe("preferences");
    } finally {
      dispose();
    }
  });

  it("keeps /settings/<section> intact when a background gated view unwinds while Settings is open", () => {
    const [flags, setFlags] = createSignal<Record<string, boolean>>({
      exp_automations: true,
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
        viewFeatureFlags: { automations: "exp_automations" },
      }),
    }));

    try {
      flush(() => route.openSettingsLink("preferences"));
      flush(() => route.setView("automations"));
      expect(location.pathname).toBe("/settings/preferences");

      // Turning off the background view's flag unwinds the underlying view
      // without clobbering the open Settings URL, so closing Settings restores `/`.
      flush(() => setFlags({ exp_automations: false }));
      expect(route.view()).toBe("chats");
      expect(route.settingsOpen()).toBe(true);
      expect(location.pathname).toBe("/settings/preferences");

      flush(() => route.closeSettings());
      expect(route.settingsOpen()).toBe(false);
      expect(location.pathname).toBe("/");
      expect(history.state).toBeNull();
    } finally {
      dispose();
    }
  });

  it("waits until flags finish loading before unwinding deep-linked views or /settings/space-labs", () => {
    const [loaded, setLoaded] = createSignal(false);
    const [flags] = createSignal<Record<string, boolean>>({});
    const [hasSpaceLabs] = createSignal(false);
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
        viewFeatureFlags: { automations: "exp_automations" },
        flagsLoaded: loaded,
        hasVisibleSpaceLabs: hasSpaceLabs,
      }),
    }));

    try {
      flush(() => route.openSettingsLink("space-labs"));
      flush(() => route.setView("automations"));
      // Before `feature_flags` resolves, neither the section nor the view unwinds.
      expect(route.settingsSection()).toBe("space-labs");
      expect(location.pathname).toBe("/settings/space-labs");
      expect(route.view()).toBe("automations");

      // Once loaded with empty/disabled flags, both unwind cleanly in place.
      flush(() => setLoaded(true));
      expect(route.settingsSection()).toBe("preferences");
      expect(location.pathname).toBe("/settings/preferences");
      expect(route.view()).toBe("chats");
    } finally {
      dispose();
    }
  });
});
