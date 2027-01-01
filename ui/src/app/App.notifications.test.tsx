import { fireEvent, screen, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Group, Message, VaultRequest } from "@/shared/api";
import { api } from "@/shared/http";
import { AUTOMATIONS_PUSH_HINT_DISMISS_KEY, PWA_PUSH_HINT_DISMISS_KEY } from "@/shared/lib/browser";
import { automationsOf, space } from "@/test/fakeSpace";
import {
  drain,
  element,
  openBotPanel,
  openChat,
  openPlugins,
  openSettingsSurface,
  panelText,
  record,
  renderApp,
  rosterRow,
  settingsSection,
  useView,
} from "@/test/view";

const pushEnvOverride = vi.hoisted(() => ({
  current: null as Record<string, unknown> | null,
}));

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

vi.mock("@/shared/lib/browser", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/shared/lib/browser")>();
  return {
    ...actual,
    currentPushEnvironment: () =>
      (pushEnvOverride.current as ReturnType<typeof actual.currentPushEnvironment> | null) ??
      actual.currentPushEnvironment(),
  };
});

vi.mock("@/shared/lib/browser/push/push", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/shared/lib/browser/push/push")>();
  return {
    ...actual,
    currentPushEnvironment: () =>
      (pushEnvOverride.current as ReturnType<typeof actual.currentPushEnvironment> | null) ??
      actual.currentPushEnvironment(),
  };
});

useView();

function groupFixture(): Group {
  return {
    id: "g1",
    owner: "u1",
    name: "Launch",
    created: "2026-01-01T00:00:00.000Z",
    members: [
      { member: { kind: "user", id: "u1" } },
      { member: { kind: "bot", id: "b1" }, added_by: "u1" },
      { member: { kind: "bot", id: "b2" }, added_by: "u1" },
    ],
    status: "idle",
    active_runs: [],
  };
}

async function openGroup(): Promise<ReturnType<typeof renderApp>> {
  space.groups = [groupFixture()];
  space.extraBots = [space.otherBot];
  const view = await openChat();
  flush(() => fireEvent.click(rosterRow(view, "Launch")));
  await waitFor(() => expect(element(view, ".chat__name--group").textContent).toContain("Launch"));
  return view;
}

describe("notification mutes", () => {
  it("restores a stored Bot mute after the App renders again", async () => {
    space.storedNotificationMutes = [{ scope: { kind: "bot", bot: "b1" }, muted: true }];
    const first = await openChat();
    await waitFor(() => expect(space.asked).toContain("notification_list"));
    flush(() => fireEvent.contextMenu(rosterRow(first, "Scout"), { button: 2 }));
    await waitFor(() =>
      expect(element(first, "[data-mute-action]").textContent).toContain("Unmute notifications"),
    );
    first.unmount();

    const restored = renderApp();
    await waitFor(() => expect(element(restored, ".chat__name-text").textContent).toBe("Scout"));
    await waitFor(() => expect(space.asked).toContain("notification_list"));
    flush(() => fireEvent.contextMenu(rosterRow(restored, "Scout"), { button: 2 }));
    await waitFor(() =>
      expect(element(restored, "[data-mute-action]").textContent).toContain("Unmute notifications"),
    );
  });

  it("shows Bot notifications as receiving and mutes them from the details panel", async () => {
    const view = await openChat();
    await openBotPanel(view);
    const toggle = element<HTMLInputElement>(view, '[name="bot_notifications"]');
    expect(toggle.getAttribute("role")).toBe("switch");
    expect(toggle.checked).toBe(true);
    expect(toggle.getAttribute("aria-checked")).toBe("true");
    expect(toggle.getAttribute("aria-label")).toBe("Notifications for Scout");

    flush(() => fireEvent.click(toggle));
    await waitFor(() =>
      expect(space.notificationMutes).toContainEqual({
        scope: { kind: "bot", bot: "b1" },
        muted: true,
      }),
    );
    await waitFor(() => expect(toggle.checked).toBe(false));
    expect(toggle.getAttribute("aria-checked")).toBe("false");

    record("neha.notification.muted", {
      user: "u1",
      scope: { kind: "bot", bot: "b1" },
      muted: false,
    });
    await waitFor(() => expect(toggle.checked).toBe(true));
  });

  it("shares one scope's busy state and keeps the confirmed value after two refusals", async () => {
    space.refuse.notification_mute = new Error("the Space said no");
    const releaseFirst = space.holdCommand("notification_mute");
    const releaseSecond = space.holdCommand("notification_mute");
    const view = await openChat();
    await openBotPanel(view);
    const toggle = element<HTMLInputElement>(view, '[name="bot_notifications"]');
    expect(toggle.checked).toBe(true);

    flush(() => fireEvent.click(toggle));
    await waitFor(() => expect(toggle.disabled).toBe(true));
    flush(() => fireEvent.contextMenu(rosterRow(view, "Scout"), { button: 2 }));
    const item = element<HTMLButtonElement>(view, "[data-mute-action]");
    expect(item.disabled).toBe(false);
    expect(item.getAttribute("aria-disabled")).toBe("true");

    releaseFirst();
    await waitFor(() => expect(toggle.disabled).toBe(false));
    await waitFor(() => expect(item.getAttribute("aria-disabled")).toBeNull());
    expect(toggle.checked).toBe(true);

    flush(() => fireEvent.click(item));
    await waitFor(() => expect(item.getAttribute("aria-disabled")).toBe("true"));
    releaseSecond();
    await waitFor(() => expect(item.getAttribute("aria-disabled")).toBeNull());
    expect(toggle.disabled).toBe(false);
    expect(toggle.checked).toBe(true);
    expect(space.notificationMutes).toEqual([]);
  });

  it("mutes one Bot from its roster row menu and follows external events", async () => {
    const view = await openChat();
    const row = rosterRow(view, "Scout");
    flush(() => fireEvent.contextMenu(row, { button: 2 }));
    const item = element<HTMLButtonElement>(view, "[data-mute-action]");
    expect(element(view, "[data-mute-action]").textContent).toContain("Mute notifications");

    flush(() => fireEvent.click(item));
    await waitFor(() =>
      expect(space.notificationMutes).toContainEqual({
        scope: { kind: "bot", bot: "b1" },
        muted: true,
      }),
    );
    await waitFor(() => expect(view.baseElement.querySelector("[data-bot-menu-panel]")).toBeNull());

    record("neha.notification.muted", {
      user: "u1",
      scope: { kind: "bot", bot: "b1" },
      muted: false,
    });
    flush(() => fireEvent.contextMenu(row, { button: 2 }));
    expect(element(view, "[data-mute-action]").textContent).toContain("Mute notifications");
  });

  it("rolls back a refused roster mute and reports the failure", async () => {
    space.refuse.notification_mute = new Error("the Space said no");
    const view = await openChat();
    flush(() => fireEvent.contextMenu(rosterRow(view, "Scout"), { button: 2 }));
    // Let the panel's own open focus land before the reader moves to Mute.
    await Promise.resolve();
    await Promise.resolve();
    const muteItem = element<HTMLButtonElement>(view, "[data-mute-action]");
    flush(() => muteItem.focus());
    flush(() => fireEvent.click(muteItem));

    await waitFor(() => expect(element(view, "[data-bot-menu-panel] [role='alert']")).toBeTruthy());
    expect(element(view, "[data-bot-menu-panel]").textContent).toContain("Mute notifications");
    expect(space.notificationMutes).toEqual([]);
    // The busy item never turns a native disabled button, so the keyboard
    // stays in the still-open menu through the refusal.
    expect(document.activeElement).toBe(muteItem);
    expect(muteItem.hasAttribute("disabled")).toBe(false);
    expect(muteItem.getAttribute("aria-disabled")).toBeNull();
  });

  it("mutes one Group from its header and follows external events", async () => {
    const view = await openGroup();
    const openMenu = () => {
      flush(() => fireEvent.click(element(view, ".chat__group-more")));
    };
    openMenu();
    const control = element<HTMLButtonElement>(view, '[data-group-action="mute"]');
    expect(control.textContent).toBe("Mute notifications");
    flush(() => fireEvent.click(control));
    await waitFor(() =>
      expect(space.notificationMutes).toContainEqual({
        scope: { kind: "group", group: "g1" },
        muted: true,
      }),
    );
    openMenu();
    await waitFor(() =>
      expect(element(view, '[data-group-action="mute"]').textContent).toBe("Unmute notifications"),
    );
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));

    record("neha.notification.muted", {
      user: "u1",
      scope: { kind: "group", group: "g1" },
      muted: false,
    });
    openMenu();
    await waitFor(() =>
      expect(element(view, '[data-group-action="mute"]').textContent).toBe("Mute notifications"),
    );
  });

  it("shows a stored Space mute as unchecked and changes it through the command", async () => {
    const view = await openChat();
    space.storedNotificationMutes = [{ scope: { kind: "space" }, muted: true }];
    const listed = space.asked.filter((name) => name === "notification_list").length;
    // Notifications live in the Preferences page, the one Settings opens on.
    await openSettingsSurface(view);
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "notification_list").length).toBeGreaterThan(
        listed,
      ),
    );
    const toggle = element<HTMLInputElement>(view, '[name="space_notifications"]');
    await waitFor(() => expect(toggle.checked).toBe(false));
    expect(element(view, '[data-preferences-anchor="notifications"]').textContent).toContain(
      "All Bots, Groups, and Boards in this Space, on every device.",
    );

    record("neha.notification.muted", {
      user: "u1",
      scope: { kind: "space" },
      muted: false,
    });
    await waitFor(() => expect(toggle.checked).toBe(true));

    flush(() => fireEvent.click(toggle));
    await waitFor(() =>
      expect(space.notificationMutes).toContainEqual({
        scope: { kind: "space" },
        muted: true,
      }),
    );
    await waitFor(() => expect(toggle.checked).toBe(false));

    record("neha.notification.muted", {
      user: "u1",
      scope: { kind: "space" },
      muted: false,
    });
    await waitFor(() => expect(toggle.checked).toBe(true));
  });

  it("rolls back a refused Space unmute and reports the failure", async () => {
    space.storedNotificationMutes = [{ scope: { kind: "space" }, muted: true }];
    space.refuse.notification_mute = new Error("the Space said no");
    const release = space.holdCommand("notification_mute");
    const view = await openChat();
    await openSettingsSurface(view);
    const toggle = element<HTMLInputElement>(view, '[name="space_notifications"]');
    await waitFor(() => expect(toggle.checked).toBe(false));

    flush(() => fireEvent.click(toggle));
    await waitFor(() => expect(toggle.disabled).toBe(true));
    expect(toggle.checked).toBe(true);

    release();
    await waitFor(() => expect(toggle.disabled).toBe(false));
    expect(toggle.checked).toBe(false);
    expect(space.frames).toContainEqual({
      name: "notification_mute",
      args: { scope: { kind: "space" }, muted: false },
    });
    expect(element(view, ".settings-section [role='alert']").textContent).toContain(
      "The notification setting could not be changed.",
    );
  });

  it("shows the device push state inline and offers no refused enable control", async () => {
    const view = await openChat();
    await openSettingsSurface(view);
    await waitFor(() => expect(element(view, ".settings-notifications__device")).toBeTruthy());
    const device = element(view, ".settings-notifications__device");
    expect(device.textContent).toContain("Push on this device");
    // The test browser serves an http origin, so the panel names the public
    // HTTPS address notifications need instead of offering an enable control.
    expect(device.textContent).toContain("Notifications need the Space's public HTTPS address.");
    expect(device.querySelector('[role="dialog"]')).toBeNull();
    expect(element(view, '[name="space_notifications"]')).toBeTruthy();

    const preferences = panelText(view, "Preferences");
    // The two switches and the device reason are the whole section; no help
    // prose repeats them.
    expect(preferences).not.toContain("Not receiving notifications?");
    expect(preferences).not.toContain("Use the Notifications control in the roster");
  });

  it("lists a muted Group in Settings and unmutes it through the shared store", async () => {
    space.groups = [groupFixture()];
    space.storedNotificationMutes = [{ scope: { kind: "group", group: "g1" }, muted: true }];
    const view = await openChat();
    await openSettingsSurface(view);

    const row = await waitFor(() => {
      const found = Array.from(
        view.baseElement.querySelectorAll<HTMLElement>(".settings-section .row"),
      ).find((known) => known.querySelector(".row__name")?.textContent === "Launch");
      expect(found).toBeTruthy();
      return found as HTMLElement;
    });
    expect(row.querySelector(".row__meta")?.textContent).toContain("Group");

    flush(() =>
      fireEvent.click(
        Array.from(row.querySelectorAll<HTMLButtonElement>("button")).find(
          (known) => known.textContent?.trim() === "Unmute",
        ) as HTMLButtonElement,
      ),
    );
    await waitFor(() =>
      expect(space.notificationMutes).toContainEqual({
        scope: { kind: "group", group: "g1" },
        muted: false,
      }),
    );
  });
});

describe("Group notification links", () => {
  it("opens and focuses the Group Message a notification names", async () => {
    const message: Message = {
      id: "gm-target",
      chat: "g1",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      text: "The Group result.",
      at: "2026-01-01T00:00:00.000Z",
      seq: "1",
      run: null,
      runs: [],
      mentions: [],
      all_bots: false,
      file: null,
    };
    space.groups = [groupFixture()];
    space.extraBots = [space.otherBot];
    space.groupMessages = [message];
    history.replaceState(null, "", "/?chat=g1&message=gm-target");
    const scrolled: string[] = [];
    const hadScroll = Element.prototype.scrollIntoView;
    Element.prototype.scrollIntoView = function scrollIntoView() {
      scrolled.push(this.getAttribute("data-message") ?? "");
    };
    try {
      const view = renderApp();
      await waitFor(() =>
        expect(element(view, ".chat__name--group").textContent).toContain("Launch"),
      );
      await waitFor(() => expect(scrolled).toContain("gm-target"));
      await waitFor(() =>
        expect(document.activeElement?.getAttribute("data-message")).toBe("gm-target"),
      );
      expect(location.search).toBe("");
    } finally {
      Element.prototype.scrollIntoView = hadScroll;
      history.replaceState(null, "", "/");
    }
  });

  it("focuses a Group Approval named by a notification", async () => {
    space.groups = [{ ...groupFixture(), status: "waiting" }];
    space.groupApprovals = [
      {
        approval: "a-group",
        conversation: "g1",
        bot: "b1",
        tool: "shell",
        cautions: [],
        waiting_on: "u2",
        decided: null,
        can_answer: false,
      },
    ];
    history.replaceState(null, "", "/?chat=g1&approval=a-group");
    try {
      const view = renderApp();
      await waitFor(() => expect(element(view, '[data-approval="a-group"]')).toBeTruthy());
      await waitFor(() =>
        expect(document.activeElement?.getAttribute("data-approval")).toBe("a-group"),
      );
      expect(location.search).toBe("");
    } finally {
      history.replaceState(null, "", "/");
    }
  });

  it("focuses a Group Credential request named by a notification", async () => {
    const request: VaultRequest = {
      request: "v-group",
      run: "r-group",
      chat: "g1",
      bot: "b1",
      kind: "secret",
      name: "group-key",
      label: "Group key",
      purpose: "Use the Group key.",
      replace: null,
      saved: false,
      declined: false,
    };
    space.groups = [groupFixture()];
    space.vaultRequests = [request];
    history.replaceState(null, "", "/?chat=g1&credential=v-group");
    try {
      const view = renderApp();
      await waitFor(() => expect(element(view, '[data-request="v-group"]')).toBeTruthy());
      await waitFor(() =>
        expect(document.activeElement?.getAttribute("data-request")).toBe("v-group"),
      );
      expect(location.search).toBe("");
    } finally {
      history.replaceState(null, "", "/");
    }
  });
});

describe("the Active lease in the client", () => {
  it("reports the Conversation on screen and reports a switch immediately", async () => {
    vi.spyOn(document, "hasFocus").mockReturnValue(true);
    space.chats = [space.chat, space.otherChat];
    const view = await openChat();
    await waitFor(() =>
      expect(space.presenceReports).toContainEqual({ active: true, conversation: "h1" }),
    );

    flush(() => fireEvent.click(rosterRow(view, "Quill")));
    await waitFor(() =>
      expect(space.presenceReports).toContainEqual({ active: true, conversation: "h2" }),
    );
  });

  it("names no Conversation while Settings or a library covers the Chat", async () => {
    vi.spyOn(document, "hasFocus").mockReturnValue(true);
    const view = await openChat();
    await waitFor(() =>
      expect(space.presenceReports).toContainEqual({ active: true, conversation: "h1" }),
    );

    let reported = space.presenceReports.length;
    await openSettingsSurface(view);
    await waitFor(() =>
      expect(space.presenceReports.slice(reported)).toContainEqual({
        active: true,
        conversation: null,
      }),
    );
    flush(() => fireEvent.click(element(view, ".dialog__close")));
    await waitFor(() =>
      expect(space.presenceReports).toContainEqual({ active: true, conversation: "h1" }),
    );

    reported = space.presenceReports.length;
    await openPlugins(view);
    await waitFor(() =>
      expect(space.presenceReports.slice(reported)).toContainEqual({
        active: true,
        conversation: null,
      }),
    );
    flush(() => fireEvent.click(element(view, 'button[aria-label="Close Settings"]')));
    await waitFor(() =>
      expect(space.presenceReports).toContainEqual({ active: true, conversation: "h1" }),
    );
  });
});

describe("the signed-in page's push lifecycle", () => {
  afterEach(() => {
    pushEnvOverride.current = null;
    vi.unstubAllGlobals();
    Object.defineProperty(navigator, "serviceWorker", { configurable: true, value: undefined });
  });

  it("re-posts an existing subscription before the User opens Settings", async () => {
    pushEnvOverride.current = {
      userAgent: "Mozilla/5.0",
      platform: "Linux",
      maxTouchPoints: 0,
      standalone: false,
      https: true,
      desktopShell: false,
      androidInAppBrowser: false,
      androidWebView: false,
      registration: true,
      notification: true,
      pushManager: true,
      serviceWorker: true,
    };
    const endpoint = "https://push.example.com/device";
    const existing = {
      endpoint,
      toJSON: () => ({ endpoint, keys: { p256dh: "p256dh", auth: "auth" } }),
      unsubscribe: vi.fn(async () => true),
    } as unknown as PushSubscription;
    const registration = {
      pushManager: { getSubscription: vi.fn(async () => existing) },
    } as unknown as ServiceWorkerRegistration;
    Object.defineProperty(navigator, "serviceWorker", {
      configurable: true,
      value: { ready: Promise.resolve(registration) },
    });
    vi.stubGlobal("Notification", { permission: "granted", requestPermission: vi.fn() });
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted: false });
    const subscribe = vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });

    const view = renderApp();

    await waitFor(() =>
      expect(subscribe).toHaveBeenCalledWith({
        endpoint: existing.endpoint,
        keys: { p256dh: "p256dh", auth: "auth" },
      }),
    );
    expect(view.container.querySelector(".settings")).toBeNull();

    // Opening Settings lands on Preferences, where the Notifications group
    // reuses the confirmed startup sync instead of sending a duplicate
    // subscribe POST for the same subscription.
    await openSettingsSurface(view);
    await waitFor(() => {
      const toggle = view.baseElement.querySelector<HTMLInputElement>(
        '.settings-notifications__device input[role="switch"]',
      );
      expect(toggle?.checked).toBe(true);
    });
    expect(subscribe).toHaveBeenCalledTimes(1);
  });
});

function pushEnvironment(overrides: Record<string, unknown> = {}) {
  return {
    userAgent: "Mozilla/5.0",
    platform: "Linux",
    maxTouchPoints: 0,
    standalone: false,
    https: true,
    desktopShell: false,
    androidInAppBrowser: false,
    androidWebView: false,
    registration: true,
    notification: true,
    pushManager: true,
    serviceWorker: true,
    ...overrides,
  };
}

function setStandalone(value: boolean) {
  Object.defineProperty(navigator, "standalone", { configurable: true, value });
}

function fakePushSubscription(endpoint = "https://push.example.com/device") {
  return {
    endpoint,
    toJSON: () => ({ endpoint, keys: { p256dh: "p256dh", auth: "auth" } }),
    unsubscribe: vi.fn(async () => true),
  } as unknown as PushSubscription;
}

function installPushBrowser(
  options: {
    permission?: NotificationPermission;
    existing?: PushSubscription | null;
    created?: PushSubscription | null;
    requestPermission?: () => Promise<NotificationPermission>;
  } = {},
) {
  const permission = options.permission ?? "default";
  let current = options.existing ?? null;
  const registration = {
    pushManager: {
      getSubscription: vi.fn(async () => current),
      subscribe: vi.fn(async () => {
        current = options.created ?? current;
        return current;
      }),
    },
  } as unknown as ServiceWorkerRegistration;
  const requestPermission = vi.fn(options.requestPermission ?? (async () => permission));
  const notification = { permission, requestPermission };
  vi.stubGlobal("Notification", notification);
  Object.defineProperty(navigator, "serviceWorker", {
    configurable: true,
    value: { ready: Promise.resolve(registration) },
  });
  return { registration, requestPermission, notification };
}

const PWA_PROMPT_TITLE = "Turn on notifications on this device";
const PWA_PROMPT_HINT =
  "Get a notice when a Bot finishes work or waits for your approval. Notices never include conversation content.";
const AUTOMATIONS_PROMPT_TITLE = "Get notified when Automations finish";

describe("the PWA notification prompt", () => {
  afterEach(() => {
    pushEnvOverride.current = null;
    vi.unstubAllGlobals();
    Reflect.deleteProperty(navigator, "standalone");
    Object.defineProperty(navigator, "serviceWorker", { configurable: true, value: undefined });
    localStorage.removeItem(PWA_PUSH_HINT_DISMISS_KEY);
    localStorage.removeItem(AUTOMATIONS_PUSH_HINT_DISMISS_KEY);
  });

  it("shows the PWA prompt once and enables from it across surfaces", async () => {
    space.automation = [automationsOf()];
    pushEnvOverride.current = pushEnvironment({ standalone: true });
    setStandalone(true);
    const { notification, requestPermission } = installPushBrowser({
      permission: "default",
      created: fakePushSubscription(),
    });
    requestPermission.mockImplementation(async () => {
      notification.permission = "granted";
      return "granted";
    });
    const status = vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted: false });
    const subscribe = vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });

    const view = renderApp();
    await waitFor(() => expect(view.getByText(PWA_PROMPT_TITLE)).toBeTruthy());
    expect(view.getByText(PWA_PROMPT_HINT)).toBeTruthy();
    expect(status).toHaveBeenCalledTimes(1);
    expect(
      view.queryByText("Add Neha to your home screen for full-screen use and notifications."),
    ).toBeNull();

    fireEvent.click(view.getByRole("button", { name: "Enable notifications" }));
    await waitFor(() => expect(subscribe).toHaveBeenCalledTimes(1));
    expect(requestPermission).toHaveBeenCalledTimes(1);
    expect(subscribe).toHaveBeenCalledWith({
      endpoint: "https://push.example.com/device",
      keys: { p256dh: "p256dh", auth: "auth" },
    });
    await waitFor(() => expect(view.queryByText(PWA_PROMPT_TITLE)).toBeNull());
    expect(view.queryByRole("alert")).toBeNull();

    await openSettingsSurface(view);
    await waitFor(() =>
      expect(
        (
          screen.getByRole("switch", {
            name: "Push notifications on this device",
          }) as HTMLInputElement
        ).checked,
      ).toBe(true),
    );
    expect(
      screen.getByText("Notifications are on for this device. Only this browser."),
    ).toBeTruthy();
    // The confirmed device skips a second GET /api/push when Settings opens.
    expect(status).toHaveBeenCalledTimes(2);
    fireEvent.click(screen.getByRole("button", { name: "Close Settings" }));
    await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeNull());
    await openSettingsSurface(view);
    flush(() => fireEvent.click(settingsSection(view, "Automations", "automations")));
    await waitFor(() => expect(screen.getByText("Weekly report")).toBeTruthy());
    expect(screen.queryByText(AUTOMATIONS_PROMPT_TITLE)).toBeNull();
    expect(subscribe).toHaveBeenCalledTimes(1);
  });

  it("keeps normal browsers free of push probes and prompts on cold start", async () => {
    pushEnvOverride.current = pushEnvironment();
    installPushBrowser({ permission: "default" });
    const status = vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted: false });

    const view = await openChat();
    await drain();
    expect(view.queryByText(PWA_PROMPT_TITLE)).toBeNull();
    expect(status).not.toHaveBeenCalled();
  });

  it.each([
    { label: "the desktop shell", env: { desktopShell: true } },
    { label: "an insecure origin", env: { https: false } },
    {
      label: "an Android WebView",
      env: {
        androidWebView: true,
        userAgent:
          "Mozilla/5.0 (Linux; Android 14; Pixel 8; wv) AppleWebKit/537.36 (KHTML, like Gecko) Version/4.0 Chrome/126.0.0.0 Mobile Safari/537.36",
      },
    },
  ])("does not probe or show the prompt in $label", async ({ env }) => {
    pushEnvOverride.current = pushEnvironment({ standalone: true, ...env });
    setStandalone(true);
    installPushBrowser({ permission: "default" });
    const status = vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted: false });

    const view = renderApp();
    await waitFor(() => expect(space.asked).toContain("bot_list"));
    await drain();
    expect(view.queryByText(PWA_PROMPT_TITLE)).toBeNull();
    expect(status).not.toHaveBeenCalled();
  });

  it("stays hidden when the Space cannot answer GET /api/push", async () => {
    pushEnvOverride.current = pushEnvironment({ standalone: true });
    setStandalone(true);
    installPushBrowser({ permission: "default" });
    const status = vi.spyOn(api, "pushStatus").mockRejectedValue(new Error("503"));

    const view = renderApp();
    await waitFor(() => expect(status).toHaveBeenCalled());
    await drain();
    expect(view.queryByText(PWA_PROMPT_TITLE)).toBeNull();
  });

  it("never probes or shows the prompt once the device dismissed it", async () => {
    localStorage.setItem(PWA_PUSH_HINT_DISMISS_KEY, "1");
    pushEnvOverride.current = pushEnvironment({ standalone: true });
    setStandalone(true);
    installPushBrowser({ permission: "default" });
    const status = vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted: false });

    const view = renderApp();
    await waitFor(() => expect(space.asked).toContain("bot_list"));
    await drain();
    expect(view.queryByText(PWA_PROMPT_TITLE)).toBeNull();
    expect(status).not.toHaveBeenCalled();
  });

  it("waits for loaded mutes before showing the prompt", async () => {
    pushEnvOverride.current = pushEnvironment({ standalone: true });
    setStandalone(true);
    installPushBrowser({ permission: "default" });
    const status = vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted: false });
    const releaseMutes = space.holdCommand("notification_list");

    const view = renderApp();
    await waitFor(() => expect(status).toHaveBeenCalled());
    await drain();
    expect(view.queryByText(PWA_PROMPT_TITLE)).toBeNull();

    releaseMutes();
    await waitFor(() => expect(view.getByText(PWA_PROMPT_TITLE)).toBeTruthy());
  });

  it("keeps the prompt hidden when the Space is muted", async () => {
    space.storedNotificationMutes = [{ scope: { kind: "space" }, muted: true }];
    pushEnvOverride.current = pushEnvironment({ standalone: true });
    setStandalone(true);
    installPushBrowser({ permission: "default" });
    const status = vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted: false });

    const view = renderApp();
    await waitFor(() => expect(space.asked).toContain("notification_list"));
    await waitFor(() => expect(status).toHaveBeenCalled());
    await drain();
    expect(view.queryByText(PWA_PROMPT_TITLE)).toBeNull();
  });

  it("dismisses for the device and follows another tab's dismissal", async () => {
    pushEnvOverride.current = pushEnvironment({ standalone: true });
    setStandalone(true);
    installPushBrowser({ permission: "default" });
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted: false });

    const view = renderApp();
    await waitFor(() => expect(view.getByText(PWA_PROMPT_TITLE)).toBeTruthy());
    fireEvent.click(view.getByRole("button", { name: "Dismiss" }));
    expect(localStorage.getItem(PWA_PUSH_HINT_DISMISS_KEY)).toBe("1");
    await waitFor(() => expect(view.queryByText(PWA_PROMPT_TITLE)).toBeNull());
    view.unmount();

    localStorage.removeItem(PWA_PUSH_HINT_DISMISS_KEY);
    const second = renderApp();
    await waitFor(() => expect(second.getByText(PWA_PROMPT_TITLE)).toBeTruthy());
    window.dispatchEvent(
      new StorageEvent("storage", {
        key: PWA_PUSH_HINT_DISMISS_KEY,
        newValue: "1",
      }),
    );
    await waitFor(() => expect(second.queryByText(PWA_PROMPT_TITLE)).toBeNull());
  });

  it("keeps P0 and P1 exclusive, then lets the Automations prompt appear after P0 is closed", async () => {
    space.automation = [automationsOf()];
    pushEnvOverride.current = pushEnvironment({ standalone: true });
    setStandalone(true);
    installPushBrowser({ permission: "default" });
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted: false });

    const view = renderApp();
    await waitFor(() => expect(view.getByText(PWA_PROMPT_TITLE)).toBeTruthy());
    await openSettingsSurface(view);
    flush(() => fireEvent.click(settingsSection(view, "Automations", "automations")));
    await waitFor(() => expect(screen.getByText("Weekly report")).toBeTruthy());
    expect(screen.queryByText(AUTOMATIONS_PROMPT_TITLE)).toBeNull();

    fireEvent.click(view.getByRole("button", { name: "Dismiss" }));
    await waitFor(() => expect(view.queryByText(PWA_PROMPT_TITLE)).toBeNull());
    await waitFor(() => expect(screen.getByText(AUTOMATIONS_PROMPT_TITLE)).toBeTruthy());
  });

  it("silently hides the prompt when the browser permission is denied", async () => {
    pushEnvOverride.current = pushEnvironment({ standalone: true });
    setStandalone(true);
    const { requestPermission } = installPushBrowser({
      permission: "default",
      requestPermission: async () => "denied",
    });
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted: false });
    vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });

    const view = renderApp();
    await waitFor(() => expect(view.getByText(PWA_PROMPT_TITLE)).toBeTruthy());
    fireEvent.click(view.getByRole("button", { name: "Enable notifications" }));

    await waitFor(() => expect(view.queryByText(PWA_PROMPT_TITLE)).toBeNull());
    expect(requestPermission).toHaveBeenCalledTimes(1);
    expect(view.queryByRole("alert")).toBeNull();
  });

  it("keeps the prompt visible with a persistent inline error when subscribing fails", async () => {
    pushEnvOverride.current = pushEnvironment({ standalone: true });
    setStandalone(true);
    const { notification, requestPermission } = installPushBrowser({
      permission: "default",
      created: fakePushSubscription(),
    });
    requestPermission.mockImplementation(async () => {
      notification.permission = "granted";
      return "granted";
    });
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted: false });
    vi.spyOn(api, "subscribePush").mockRejectedValue(new Error("offline"));

    const view = renderApp();
    await waitFor(() => expect(view.getByText(PWA_PROMPT_TITLE)).toBeTruthy());
    fireEvent.click(view.getByRole("button", { name: "Enable notifications" }));

    const alert = await waitFor(() => view.getByRole("alert"));
    expect(alert.textContent).toBe("The notification setting could not be changed.");
    expect(alert.classList.contains("field__error")).toBe(true);
    expect(view.getByText(PWA_PROMPT_TITLE)).toBeTruthy();
    expect(view.getByRole("button", { name: "Enable notifications" })).toBeTruthy();
  });

  it("does not raise the PWA prompt when enabling from Settings fails after permission was granted", async () => {
    pushEnvOverride.current = pushEnvironment({ standalone: true });
    setStandalone(true);
    installPushBrowser({
      permission: "granted",
      existing: null,
      created: fakePushSubscription(),
    });
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted: false });
    vi.spyOn(api, "subscribePush").mockRejectedValue(new Error("offline"));

    const view = renderApp();
    await waitFor(() => expect(space.asked).toContain("bot_list"));
    await drain();
    expect(view.queryByText(PWA_PROMPT_TITLE)).toBeNull();

    await openSettingsSurface(view);
    const toggle = await waitFor(() => {
      const control = screen.getByRole("switch", {
        name: "Push notifications on this device",
      }) as HTMLInputElement;
      expect(control.checked).toBe(false);
      return control;
    });

    fireEvent.click(toggle);
    await waitFor(() =>
      expect(screen.getByRole("alert").textContent).toContain(
        "The notification setting could not be changed.",
      ),
    );
    await drain();
    expect(view.queryByText(PWA_PROMPT_TITLE)).toBeNull();
  });
});
