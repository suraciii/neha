import { fireEvent, render, waitFor } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";

import { api } from "@/shared/api";
import DevicePushSetting from "./DevicePushSetting";

const environment = vi.hoisted(() => ({
  current: {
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
  },
}));

vi.mock("@/shared/lib/push", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/shared/lib/push")>();
  return { ...actual, currentPushEnvironment: () => environment.current };
});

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
  vi.stubGlobal("Notification", {
    permission: options.permission ?? "default",
    requestPermission,
  });
  Object.defineProperty(navigator, "serviceWorker", {
    configurable: true,
    value: { ready: options.ready ?? Promise.resolve(registration) },
  });
  return { registration, requestPermission };
}

function fakeSubscription(endpoint = "https://push.example.com/device") {
  return {
    endpoint,
    toJSON: () => ({ endpoint, keys: { p256dh: "p256dh", auth: "auth" } }),
    unsubscribe: vi.fn(async () => true),
  } as unknown as PushSubscription;
}

function action(view: ReturnType<typeof render>): HTMLButtonElement {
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
    expect(view.container.textContent).toContain("This device");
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
        "Add Neha to your Home Screen to get notifications.",
      ),
    );
    expect(status).not.toHaveBeenCalled();
  });

  it("enables notifications and stores the browser subscription", async () => {
    const subscription = fakeSubscription();
    const { requestPermission } = browser({ subscription });
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", space_muted: false });
    const subscribe = vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });
    const view = render(() => <DevicePushSetting />);

    await waitFor(() => expect(view.container.textContent).toContain("Get a notification"));
    fireEvent.click(action(view));

    await waitFor(() => expect(subscribe).toHaveBeenCalled());
    expect(requestPermission).toHaveBeenCalled();
    expect(subscribe).toHaveBeenCalledWith({
      endpoint: subscription.endpoint,
      keys: { p256dh: "p256dh", auth: "auth" },
    });
    await waitFor(() =>
      expect(view.container.textContent).toContain("Notifications are on for this device."),
    );
  });

  it("subscribes the browser for the first time", async () => {
    const created = fakeSubscription();
    const { registration } = browser({ permission: "granted", created });
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", space_muted: false });
    const stored = vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });
    const view = render(() => <DevicePushSetting />);

    await waitFor(() => expect(view.container.textContent).toContain("Get a notification"));
    fireEvent.click(action(view));

    await waitFor(() => expect(stored).toHaveBeenCalled());
    expect(registration.pushManager.subscribe).toHaveBeenCalledWith(
      expect.objectContaining({ userVisibleOnly: true }),
    );
    expect(stored).toHaveBeenCalledWith({
      endpoint: created.endpoint,
      keys: { p256dh: "p256dh", auth: "auth" },
    });
    await waitFor(() =>
      expect(view.container.textContent).toContain("Notifications are on for this device."),
    );
  });

  it("re-posts an existing subscription when the section initialises", async () => {
    const subscription = fakeSubscription();
    browser({ permission: "granted", subscription });
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", space_muted: false });
    const subscribe = vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });
    const view = render(() => <DevicePushSetting />);

    await waitFor(() =>
      expect(view.container.textContent).toContain("Notifications are on for this device."),
    );
    expect(subscribe).toHaveBeenCalledWith({
      endpoint: subscription.endpoint,
      keys: { p256dh: "p256dh", auth: "auth" },
    });
  });

  it("keeps notifications off when the permission prompt is dismissed", async () => {
    const subscription = fakeSubscription();
    const { requestPermission } = browser({ permission: "default", subscription });
    requestPermission.mockResolvedValue("default");
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", space_muted: false });
    const subscribe = vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });
    const view = render(() => <DevicePushSetting />);

    await waitFor(() => expect(view.container.textContent).toContain("Get a notification"));
    fireEvent.click(action(view));

    await waitFor(() => expect(requestPermission).toHaveBeenCalled());
    expect(subscribe).not.toHaveBeenCalled();
    expect(view.container.textContent).toContain("Get a notification");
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
    const status = vi
      .spyOn(api, "pushStatus")
      .mockResolvedValue({ key: "BOr", space_muted: false });
    const view = render(() => <DevicePushSetting />);

    await waitFor(() =>
      expect(view.container.textContent).toContain("Notifications are not available"),
    );
    await waitFor(() => expect(view.container.textContent).toContain("Try again"));

    const before = status.mock.calls.length;
    fireEvent.click(action(view));

    await waitFor(() => expect(status.mock.calls.length).toBeGreaterThan(before));
    await waitFor(() =>
      expect(view.container.textContent).toContain("Notifications are not available"),
    );
  });

  it("keeps the device when the Space cannot forget it", async () => {
    const subscription = fakeSubscription();
    browser({ permission: "granted", subscription });
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", space_muted: false });
    vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });
    vi.spyOn(api, "unsubscribePush").mockRejectedValue(new Error("offline"));
    const view = render(() => <DevicePushSetting />);

    await waitFor(() =>
      expect(view.container.textContent).toContain("Notifications are on for this device."),
    );
    fireEvent.click(action(view));

    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "The notification setting could not be changed.",
      ),
    );
    expect(subscription.unsubscribe).not.toHaveBeenCalled();
    expect(view.container.textContent).toContain("Notifications are on for this device.");
  });

  it("reports a browser that cannot forget the device", async () => {
    const subscription = fakeSubscription();
    (subscription.unsubscribe as unknown as ReturnType<typeof vi.fn>).mockRejectedValue(
      new Error("the browser is busy"),
    );
    browser({ permission: "granted", subscription });
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", space_muted: false });
    vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });
    const forget = vi.spyOn(api, "unsubscribePush").mockResolvedValue({ subscribed: false });
    const view = render(() => <DevicePushSetting />);

    await waitFor(() =>
      expect(view.container.textContent).toContain("Notifications are on for this device."),
    );
    fireEvent.click(action(view));

    await waitFor(() => expect(forget).toHaveBeenCalled());
    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "The notification setting could not be changed.",
      ),
    );
    expect(view.container.textContent).toContain("Notifications are on for this device.");
  });

  it("keeps the device switch separate from the Space mute", async () => {
    const subscription = fakeSubscription();
    browser({ permission: "granted", subscription });
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", space_muted: true });
    vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });
    const view = render(() => <DevicePushSetting />);

    await waitFor(() =>
      expect(view.container.textContent).toContain("Notifications are on for this device."),
    );
    expect(view.container.textContent).toContain("This controls this device only.");
    expect(action(view).textContent).toContain("Turn off on this device");
  });

  it("turns off notifications on this device", async () => {
    const subscription = fakeSubscription();
    browser({ permission: "granted", subscription });
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", space_muted: false });
    vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });
    const unsubscribe = vi.spyOn(api, "unsubscribePush").mockResolvedValue({ subscribed: false });
    const view = render(() => <DevicePushSetting />);

    await waitFor(() =>
      expect(view.container.textContent).toContain("Notifications are on for this device."),
    );
    fireEvent.click(action(view));

    await waitFor(() => expect(unsubscribe).toHaveBeenCalledWith(subscription.endpoint));
    expect(subscription.unsubscribe).toHaveBeenCalled();
    await waitFor(() => expect(view.container.textContent).toContain("Get a notification"));
  });

  it("reports a blocked permission", async () => {
    browser({ permission: "denied" });
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", space_muted: false });
    const view = render(() => <DevicePushSetting />);

    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "Notifications are blocked in your browser settings.",
      ),
    );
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
    expect(action(view).textContent).toContain("Try again");
  });
});
