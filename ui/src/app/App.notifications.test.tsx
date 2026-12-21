import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { api, type Group, type Message, type VaultRequest } from "@/shared/api";
import { space } from "@/test/fakeSpace";
import {
  element,
  openBotPanel,
  openChat,
  openPlugins,
  openSettingsSection,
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
    await openSettingsSection(view, "Notifications");
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "notification_list").length).toBeGreaterThan(
        listed,
      ),
    );
    const toggle = element<HTMLInputElement>(view, '[name="space_notifications"]');
    await waitFor(() => expect(toggle.checked).toBe(false));
    expect(panelText(view, "Notifications")).toContain(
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
    await openSettingsSection(view, "Notifications");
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
    expect(view.container.querySelector(".settings-notifications__device")).toBeNull();

    flush(() => fireEvent.click(settingsSection(view, "Notifications")));
    await waitFor(() => expect(element(view, ".settings-notifications__device")).toBeTruthy());
    const device = element(view, ".settings-notifications__device");
    expect(device.textContent).toContain("Push on this device");
    // The test browser serves an http origin, so the panel names the public
    // HTTPS address notifications need instead of offering an enable control.
    expect(device.textContent).toContain("Notifications need the Space's public HTTPS address.");
    expect(device.querySelector('[role="dialog"]')).toBeNull();
    expect(element(view, '[name="space_notifications"]')).toBeTruthy();

    const notifications = panelText(view, "Notifications");
    // The two switches and the device reason are the whole section; no help
    // prose repeats them.
    expect(notifications).not.toContain("Not receiving notifications?");
    expect(notifications).not.toContain("Use the Notifications control in the roster");
  });

  it("lists a muted Group in Settings and unmutes it through the shared store", async () => {
    space.groups = [groupFixture()];
    space.storedNotificationMutes = [{ scope: { kind: "group", group: "g1" }, muted: true }];
    const view = await openChat();
    await openSettingsSection(view, "Notifications");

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
    flush(() => fireEvent.click(element(view, "[data-plugins-close]")));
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
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", space_muted: false });
    const subscribe = vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });

    const view = renderApp();

    await waitFor(() =>
      expect(subscribe).toHaveBeenCalledWith({
        endpoint: existing.endpoint,
        keys: { p256dh: "p256dh", auth: "auth" },
      }),
    );
    expect(view.container.querySelector(".settings")).toBeNull();

    // Opening Settings -> Notifications reuses the confirmed startup sync
    // instead of sending a duplicate subscribe POST for the same subscription.
    await openSettingsSection(view, "Notifications");
    await waitFor(() => {
      const toggle = view.baseElement.querySelector<HTMLInputElement>(
        '.settings-notifications__device input[role="switch"]',
      );
      expect(toggle?.checked).toBe(true);
    });
    expect(subscribe).toHaveBeenCalledTimes(1);
  });
});
