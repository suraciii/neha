import { fireEvent, render, waitFor } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { DeploymentConfig } from "@/generated/host";
import { api } from "@/shared/http";

import { createPushSyncCoordinator } from "@/shared/lib/browser";
import DevicePushSetting, { createDevicePushSetting } from "./DevicePushSetting";

const environment = vi.hoisted(() => ({
  current: {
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
  },
}));

vi.mock("@/shared/lib/browser", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/shared/lib/browser")>();
  return {
    ...actual,
    currentPushEnvironment: () => environment.current,
    currentClientEnvironment: () =>
      actual.clientEnvironmentFrom({
        userAgent: environment.current.userAgent,
        navigatorPlatform: environment.current.platform,
        maxTouchPoints: environment.current.maxTouchPoints,
        standalone: false,
        desktopShell: false,
      }),
  };
});

vi.mock("@/shared/lib/browser/push/push", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/shared/lib/browser/push/push")>();
  return {
    ...actual,
    currentPushEnvironment: () => environment.current,
  };
});

const HOSTED: DeploymentConfig = {
  initialized: true,
  ux_mode: "single",
  address_mode: "single_origin",
  require_email: true,
  email_delivery: false,
  email_otp_enabled: false,
  registration_mode: "invite_only",
  default_space_quota: 0,
  passkey_enabled: false,
  default_space_id: "s1",
  root_origin: "https://neha.test",
  domain: "neha.test",
  password_login: true,
  external_providers: [],
  account: null,
};

function browser(options: {
  permission?: NotificationPermission;
  subscription?: PushSubscription | null;
  created?: PushSubscription | null;
  ready?: Promise<ServiceWorkerRegistration>;
}) {
  const subscription = options.subscription ?? null;
  const created = options.created ?? subscription;
  const registration = {
    pushManager: {
      getSubscription: vi.fn(async () => subscription),
      subscribe: vi.fn(async () => created),
    },
  } as unknown as ServiceWorkerRegistration;
  const requestPermission = vi.fn(async () => options.permission ?? "granted");
  const notification = {
    permission: options.permission ?? "default",
    requestPermission,
  };
  vi.stubGlobal("Notification", notification);
  Object.defineProperty(navigator, "serviceWorker", {
    configurable: true,
    value: { ready: options.ready ?? Promise.resolve(registration) },
  });
  return { registration, requestPermission, notification };
}

function fakeSubscription(endpoint = "https://push.example.com/device") {
  return {
    endpoint,
    toJSON: () => ({ endpoint, keys: { p256dh: "p256dh", auth: "auth" } }),
    unsubscribe: vi.fn(async () => true),
  } as unknown as PushSubscription;
}

function deviceSwitch(view: ReturnType<typeof render>): HTMLInputElement {
  const found = view.container.querySelector<HTMLInputElement>(
    '.settings-notifications__device input[role="switch"]',
  );
  if (!found) throw new Error("no device push switch in the view");
  return found;
}

async function waitForSwitch(view: ReturnType<typeof render>, checked: boolean) {
  await waitFor(() => expect(deviceSwitch(view).checked).toBe(checked));
}

function deviceButton(view: ReturnType<typeof render>): HTMLButtonElement {
  const found = view.container.querySelector<HTMLButtonElement>(
    ".settings-notifications__device .btn",
  );
  if (!found) throw new Error("no device push action in the view");
  return found;
}

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  Object.defineProperty(navigator, "serviceWorker", { configurable: true, value: undefined });
  environment.current = {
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
});

describe("device push settings", () => {
  it("keeps the unsupported state visible without asking the Space", async () => {
    environment.current = {
      ...environment.current,
      registration: false,
      notification: false,
      pushManager: false,
      serviceWorker: false,
    };
    const status = vi.spyOn(api, "pushStatus");
    const view = render(() => <DevicePushSetting />);

    await waitFor(() =>
      expect(view.container.textContent).toContain("This browser cannot receive notifications."),
    );
    expect(view.container.textContent).toContain("Push on this device");
    expect(
      view.container.querySelector('.settings-notifications__device input[role="switch"]'),
    ).toBeNull();
    expect(view.container.querySelector(".settings-notifications__device .btn")).toBeNull();
    expect(status).not.toHaveBeenCalled();
  });

  it("shows the install hint on an iPhone that is not on the Home Screen", async () => {
    environment.current = {
      ...environment.current,
      userAgent: "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X)",
      platform: "iPhone",
      maxTouchPoints: 5,
      // Safari outside the Home Screen has no push APIs at all; the hint is
      // still the useful answer.
      notification: false,
      pushManager: false,
      serviceWorker: false,
      registration: false,
    };
    const status = vi.spyOn(api, "pushStatus");
    const view = render(() => <DevicePushSetting />);

    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "Add the current Space to your Home Screen and open it from there before turning on notifications. If you use more than one Space, add each Space separately and turn on notifications for each.",
      ),
    );
    expect(status).not.toHaveBeenCalled();
  });

  it("explains Android in-app browser limits and opens GetAppsDialog for how to open in the system browser", async () => {
    environment.current = {
      ...environment.current,
      userAgent:
        "Mozilla/5.0 (Linux; Android 14; Pixel 8 Build/UQ1A; wv) AppleWebKit/537.36 (KHTML, like Gecko) Version/4.0 Chrome/126.0.0.0 Mobile Safari/537.36 MicroMessenger/8.0.49",
      platform: "Linux armv8l",
      maxTouchPoints: 5,
      androidInAppBrowser: true,
      androidWebView: true,
    };
    const status = vi.spyOn(api, "pushStatus");
    const view = render(() => <DevicePushSetting deployment={HOSTED} />);

    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "This in-app browser cannot receive notifications.",
      ),
    );
    expect(view.container.textContent).not.toContain("UnifiedPush");
    expect(status).not.toHaveBeenCalled();

    const button = view.getByRole("button", { name: "See how to open" });
    fireEvent.click(button);
    await waitFor(() =>
      expect(view.baseElement.querySelector('[role="dialog"]')?.textContent).toContain(
        "Open this page in your browser first",
      ),
    );
  });

  it("enables notifications and stores the browser subscription", async () => {
    const subscription = fakeSubscription();
    const { requestPermission } = browser({ subscription });
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted: false });
    const subscribe = vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });
    const view = render(() => <DevicePushSetting />);

    await waitForSwitch(view, false);
    fireEvent.click(deviceSwitch(view));

    await waitFor(() => expect(subscribe).toHaveBeenCalled());
    expect(requestPermission).toHaveBeenCalled();
    expect(subscribe).toHaveBeenCalledWith({
      endpoint: subscription.endpoint,
      keys: { p256dh: "p256dh", auth: "auth" },
    });
    await waitForSwitch(view, true);
    expect(view.container.textContent).toContain("Only this browser.");
  });

  it("subscribes the browser for the first time", async () => {
    const created = fakeSubscription();
    const { registration } = browser({ permission: "granted", created });
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted: false });
    const stored = vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });
    const view = render(() => <DevicePushSetting />);

    await waitForSwitch(view, false);
    fireEvent.click(deviceSwitch(view));

    await waitFor(() => expect(stored).toHaveBeenCalled());
    expect(registration.pushManager.subscribe).toHaveBeenCalledWith(
      expect.objectContaining({ userVisibleOnly: true }),
    );
    expect(stored).toHaveBeenCalledWith({
      endpoint: created.endpoint,
      keys: { p256dh: "p256dh", auth: "auth" },
    });
    await waitForSwitch(view, true);
  });

  it("re-posts an existing subscription when the section initialises", async () => {
    const subscription = fakeSubscription();
    browser({ permission: "granted", subscription });
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted: false });
    const subscribe = vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });
    const view = render(() => <DevicePushSetting />);

    await waitForSwitch(view, true);
    expect(subscribe).toHaveBeenCalledWith({
      endpoint: subscription.endpoint,
      keys: { p256dh: "p256dh", auth: "auth" },
    });
  });

  it("keeps notifications off when the permission prompt is dismissed", async () => {
    const subscription = fakeSubscription();
    const { requestPermission } = browser({ permission: "default", subscription });
    requestPermission.mockResolvedValue("default");
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted: false });
    const subscribe = vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });
    const view = render(() => <DevicePushSetting />);

    await waitForSwitch(view, false);
    fireEvent.click(deviceSwitch(view));

    await waitFor(() => expect(requestPermission).toHaveBeenCalled());
    expect(subscribe).not.toHaveBeenCalled();
    await waitForSwitch(view, false);
  });

  it("reports a failed service worker and offers a retry", async () => {
    const subscription = fakeSubscription();
    browser({
      permission: "granted",
      subscription,
      ready: Promise.resolve().then(() => {
        throw new Error("the worker did not register");
      }),
    });
    const status = vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted: false });
    const view = render(() => <DevicePushSetting />);

    await waitFor(() =>
      expect(view.container.textContent).toContain("Notifications are not available"),
    );
    await waitFor(() => expect(view.container.textContent).toContain("Try again"));

    const before = status.mock.calls.length;
    fireEvent.click(deviceButton(view));

    await waitFor(() => expect(status.mock.calls.length).toBeGreaterThan(before));
    await waitFor(() =>
      expect(view.container.textContent).toContain("Notifications are not available"),
    );
  });

  it("keeps the device when the Space cannot forget it", async () => {
    const subscription = fakeSubscription();
    browser({ permission: "granted", subscription });
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted: false });
    vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });
    vi.spyOn(api, "unsubscribePush").mockRejectedValue(new Error("offline"));
    const view = render(() => <DevicePushSetting />);

    await waitForSwitch(view, true);
    fireEvent.click(deviceSwitch(view));

    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "The notification setting could not be changed.",
      ),
    );
    expect(subscription.unsubscribe).not.toHaveBeenCalled();
    expect(deviceSwitch(view).checked).toBe(true);
  });

  it("reports a browser that cannot forget the device", async () => {
    const subscription = fakeSubscription();
    (subscription.unsubscribe as unknown as ReturnType<typeof vi.fn>).mockRejectedValue(
      new Error("the browser is busy"),
    );
    browser({ permission: "granted", subscription });
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted: false });
    vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });
    const forget = vi.spyOn(api, "unsubscribePush").mockResolvedValue({ subscribed: false });
    const view = render(() => <DevicePushSetting />);

    await waitForSwitch(view, true);
    fireEvent.click(deviceSwitch(view));

    await waitFor(() => expect(forget).toHaveBeenCalled());
    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "The notification setting could not be changed.",
      ),
    );
    expect(deviceSwitch(view).checked).toBe(true);
  });

  it("names the Space mute over the device subscription", async () => {
    const subscription = fakeSubscription();
    browser({ permission: "granted", subscription });
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted: true });
    vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });
    const view = render(() => <DevicePushSetting spaceMuted />);

    await waitForSwitch(view, true);
    expect(view.container.textContent).toContain(
      "This Space is muted; nothing arrives until you unmute it.",
    );
  });

  it("turns off notifications on this device", async () => {
    const subscription = fakeSubscription();
    browser({ permission: "granted", subscription });
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted: false });
    vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });
    const unsubscribe = vi.spyOn(api, "unsubscribePush").mockResolvedValue({ subscribed: false });
    const view = render(() => <DevicePushSetting />);

    await waitForSwitch(view, true);
    fireEvent.click(deviceSwitch(view));

    await waitFor(() => expect(unsubscribe).toHaveBeenCalledWith(subscription.endpoint));
    expect(subscription.unsubscribe).toHaveBeenCalled();
    await waitForSwitch(view, false);
    expect(view.container.textContent).toContain("Only this browser.");
  });

  it("reports a blocked permission", async () => {
    browser({ permission: "denied" });
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted: false });
    const view = render(() => <DevicePushSetting />);

    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "Notifications are blocked in your browser settings.",
      ),
    );
  });

  it("names the device scope in both the off and on copy", async () => {
    browser({ permission: "default" });
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted: false });
    const off = render(() => <DevicePushSetting />);

    await waitFor(() =>
      expect(off.container.textContent).toContain(
        "Get a notification on this device when a Bot finishes or waits for you. Only this browser.",
      ),
    );
    off.unmount();

    browser({ permission: "granted", subscription: fakeSubscription() });
    vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });
    const on = render(() => <DevicePushSetting />);

    await waitFor(() =>
      expect(on.container.textContent).toContain(
        "Notifications are on for this device. Only this browser.",
      ),
    );
  });

  it("guides a blocked browser permission through a read-only recheck", async () => {
    const { notification, requestPermission } = browser({ permission: "denied" });
    const status = vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted: false });
    const view = render(() => <DevicePushSetting />);

    await waitFor(() =>
      expect(view.getByText("Notifications are blocked in your browser settings.")).toBeTruthy(),
    );
    const guide = view.getByText(
      "Allow notifications in your browser's site settings from the address bar. This page rechecks when you return.",
    );
    const banner = guide.parentElement;
    expect(banner?.getAttribute("role")).toBe("status");
    expect(banner?.classList.contains("banner--warning")).toBe(true);
    expect(view.queryByRole("switch", { name: "Push notifications on this device" })).toBeNull();

    let resolveRecheck!: (value: { key: string; muted: boolean }) => void;
    const pending = new Promise<{ key: string; muted: boolean }>((resolve) => {
      resolveRecheck = resolve;
    });
    status.mockImplementationOnce(() => pending);
    fireEvent.click(view.getByRole("button", { name: "Recheck" }));

    await waitFor(() => expect(view.getByRole("button", { name: "Checking…" })).toBeTruthy());
    resolveRecheck({ key: "BOr", muted: false });
    await waitFor(() =>
      expect(
        view.getByText(
          "Notifications are still blocked. Allow them in settings, then return here.",
        ),
      ).toBeTruthy(),
    );
    expect(requestPermission).not.toHaveBeenCalled();

    notification.permission = "default";
    fireEvent.click(view.getByRole("button", { name: "Recheck" }));
    await waitFor(() =>
      expect(view.getByRole("switch", { name: "Push notifications on this device" })).toBeTruthy(),
    );
    expect(
      view.queryByText(
        "Notifications are still blocked. Allow them in settings, then return here.",
      ),
    ).toBeNull();
    expect(requestPermission).not.toHaveBeenCalled();
  });

  it("shows the iOS Home Screen guide and rechecks read-only on return", async () => {
    environment.current = {
      ...environment.current,
      userAgent: "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X)",
      platform: "iPhone",
      maxTouchPoints: 5,
      standalone: true,
    };
    const { notification, requestPermission } = browser({ permission: "denied" });
    const status = vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted: false });
    const listeners = new Set<() => void>();
    const addEventListener = vi.fn((type: string, listener: () => void) => {
      if (type === "change") listeners.add(listener);
    });
    const removeEventListener = vi.fn((type: string, listener: () => void) => {
      if (type === "change") listeners.delete(listener);
    });
    const permissionStatus = {
      addEventListener,
      removeEventListener,
    } as unknown as PermissionStatus;
    const query = vi.fn(async () => permissionStatus);
    const originalPermissions = Object.getOwnPropertyDescriptor(navigator, "permissions");
    const originalVisibility = Object.getOwnPropertyDescriptor(document, "visibilityState");
    Object.defineProperty(navigator, "permissions", {
      configurable: true,
      value: { query },
    });
    Object.defineProperty(document, "visibilityState", {
      configurable: true,
      value: "visible",
    });
    try {
      const view = render(() => <DevicePushSetting />);

      await waitFor(() =>
        expect(view.getByText("Notifications are blocked in system settings.")).toBeTruthy(),
      );
      const guide = view.getByText(
        "Open Settings → Notifications on your iPhone or iPad, find this Space, and allow notifications. This page rechecks when you return.",
      );
      const banner = guide.parentElement;
      expect(banner?.getAttribute("role")).toBe("status");
      expect(banner?.classList.contains("banner--warning")).toBe(true);
      expect(view.getByRole("button", { name: "Recheck" })).toBeTruthy();

      await waitFor(() => expect(query).toHaveBeenCalledWith({ name: "notifications" }));
      await waitFor(() => expect(addEventListener).toHaveBeenCalled());
      status.mockClear();
      for (const listener of [...listeners]) listener();
      await waitFor(() => expect(status).toHaveBeenCalledTimes(1));
      expect(requestPermission).not.toHaveBeenCalled();
      await waitFor(() => expect(view.getByRole("button", { name: "Recheck" })).toBeTruthy());

      status.mockClear();
      document.dispatchEvent(new Event("visibilitychange"));
      await waitFor(() => expect(status).toHaveBeenCalledTimes(1));
      expect(requestPermission).not.toHaveBeenCalled();
      await waitFor(() => expect(view.getByRole("button", { name: "Recheck" })).toBeTruthy());

      notification.permission = "default";
      for (const listener of [...listeners]) listener();
      await waitFor(() =>
        expect(
          view.getByRole("switch", { name: "Push notifications on this device" }),
        ).toBeTruthy(),
      );
      expect(requestPermission).not.toHaveBeenCalled();
      view.unmount();
      expect(removeEventListener).toHaveBeenCalled();
    } finally {
      if (originalPermissions) {
        Object.defineProperty(navigator, "permissions", originalPermissions);
      } else {
        Reflect.deleteProperty(navigator, "permissions");
      }
      if (originalVisibility) {
        Object.defineProperty(document, "visibilityState", originalVisibility);
      } else {
        Reflect.deleteProperty(document, "visibilityState");
      }
    }
  });

  it("reports a Space with no notification route as unavailable", async () => {
    browser({});
    vi.spyOn(api, "pushStatus").mockRejectedValue(new Error("not configured"));
    const view = render(() => <DevicePushSetting />);

    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "Notifications are not available in this browser.",
      ),
    );
    expect(deviceButton(view).textContent).toContain("Try again");
  });

  it("aborts an in-flight enable when the session resets during permission prompt", async () => {
    const subscription = fakeSubscription();
    let resolvePermission!: (value: NotificationPermission) => void;
    const permissionPromise = new Promise<NotificationPermission>((resolve) => {
      resolvePermission = resolve;
    });
    const { requestPermission } = browser({ permission: "default", subscription });
    requestPermission.mockReturnValueOnce(permissionPromise);
    const status = vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted: false });
    const subscribe = vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });
    const sync = createPushSyncCoordinator();
    const controller = createDevicePushSetting({ sync });
    await controller.initialise();
    status.mockClear();

    const enabling = controller.enable();
    sync.reset();
    resolvePermission("granted");
    await enabling;

    expect(status).not.toHaveBeenCalled();
    expect(subscribe).not.toHaveBeenCalled();
    expect(controller.state()).toBe("off");
  });
});
