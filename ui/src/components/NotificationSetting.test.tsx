import { fireEvent, render, waitFor } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";

import { api } from "@/shared/api/client";
import { isMuted } from "@/shared/lib/push";
import { closeShortcutLayer, shortcutFor } from "@/shared/lib/shortcuts";
import NotificationSetting from "./NotificationSetting";

const environment = vi.hoisted(() => ({
  current: {
    userAgent: "Mozilla/5.0",
    platform: "Linux",
    maxTouchPoints: 0,
    standalone: false,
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

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  Object.defineProperty(navigator, "serviceWorker", { configurable: true, value: undefined });
  environment.current = {
    userAgent: "Mozilla/5.0",
    platform: "Linux",
    maxTouchPoints: 0,
    standalone: false,
    registration: true,
    notification: true,
    pushManager: true,
    serviceWorker: true,
  };
});

describe("notification settings", () => {
  it("closes the panel on Escape through the client's keyboard layer", async () => {
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted_until: null });
    browser({ permission: "default", subscription: null });
    const view = render(() => <NotificationSetting />);
    await waitFor(() => expect(view.container.querySelector(".notify__button")).toBeTruthy());
    fireEvent.click(view.container.querySelector(".notify__button")!);
    await waitFor(() => expect(view.container.querySelector(".notify__panel")).toBeTruthy());

    // The shell asks the registry what a press means and closes the top layer;
    // the panel only closes because it registered itself as that layer.
    const onKeydown = (event: KeyboardEvent) => {
      const press = shortcutFor(event);
      if (press?.id === "escape") closeShortcutLayer();
    };
    document.addEventListener("keydown", onKeydown);
    try {
      fireEvent.keyDown(document, { key: "Escape" });
    } finally {
      document.removeEventListener("keydown", onKeydown);
    }
    await waitFor(() => expect(view.container.querySelector(".notify__panel")).toBeNull());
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
    const view = render(() => <NotificationSetting />);

    fireEvent.click(view.container.querySelector(".notify__button")!);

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
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted_until: null });
    const subscribe = vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });
    const view = render(() => <NotificationSetting />);

    await waitFor(() => expect(view.container.querySelector(".notify__button")).toBeTruthy());
    fireEvent.click(view.container.querySelector(".notify__button")!);
    await waitFor(() => expect(view.container.textContent).toContain("Get a notification"));
    fireEvent.click(view.container.querySelector(".notify__action")!);

    await waitFor(() => expect(subscribe).toHaveBeenCalled());
    expect(requestPermission).toHaveBeenCalled();
    expect(subscribe).toHaveBeenCalledWith({
      endpoint: subscription.endpoint,
      keys: { p256dh: "p256dh", auth: "auth" },
    });
    await waitFor(() => expect(view.container.textContent).toContain("Notifications are on."));
  });

  it("subscribes the browser for the first time", async () => {
    const created = fakeSubscription();
    const { registration } = browser({ permission: "granted", created });
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted_until: null });
    const stored = vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });
    const view = render(() => <NotificationSetting />);

    await waitFor(() => expect(view.container.querySelector(".notify__button")).toBeTruthy());
    fireEvent.click(view.container.querySelector(".notify__button")!);
    await waitFor(() => expect(view.container.textContent).toContain("Get a notification"));
    fireEvent.click(view.container.querySelector(".notify__action")!);

    await waitFor(() => expect(stored).toHaveBeenCalled());
    expect(registration.pushManager.subscribe).toHaveBeenCalledWith(
      expect.objectContaining({ userVisibleOnly: true }),
    );
    expect(stored).toHaveBeenCalledWith({
      endpoint: created.endpoint,
      keys: { p256dh: "p256dh", auth: "auth" },
    });
    await waitFor(() => expect(view.container.textContent).toContain("Notifications are on."));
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
    const status = vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted_until: null });
    const view = render(() => <NotificationSetting />);

    await waitFor(() => expect(view.container.querySelector(".notify__button")).toBeTruthy());
    fireEvent.click(view.container.querySelector(".notify__button")!);
    await waitFor(() =>
      expect(view.container.textContent).toContain("Notifications are not available"),
    );
    await waitFor(() => expect(view.container.textContent).toContain("Try again"));

    const before = status.mock.calls.length;
    fireEvent.click(view.container.querySelector(".notify__quiet")!);

    await waitFor(() => expect(status.mock.calls.length).toBeGreaterThan(before));
    await waitFor(() =>
      expect(view.container.textContent).toContain("Notifications are not available"),
    );
  });

  it("refreshes an expired mute when the panel opens", async () => {
    const until = Math.floor(Date.now() / 1000) + 3600;
    const subscription = fakeSubscription();
    browser({ permission: "granted", subscription });
    const status = vi
      .spyOn(api, "pushStatus")
      .mockResolvedValueOnce({ key: "BOr", muted_until: until })
      .mockResolvedValueOnce({ key: "BOr", muted_until: null });
    vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });
    const view = render(() => <NotificationSetting />);

    await waitFor(() => expect(view.container.querySelector(".notify__button")).toBeTruthy());
    fireEvent.click(view.container.querySelector(".notify__button")!);
    // The first open can land while the initial check is still running; it
    // must not refresh on top of it.
    await waitFor(() => expect(view.container.textContent).toContain("Muted until"));
    fireEvent.click(view.container.querySelector(".notify__button")!);
    await waitFor(() => expect(view.container.querySelector(".notify__panel")).toBeNull());
    fireEvent.click(view.container.querySelector(".notify__button")!);

    await waitFor(() => expect(status).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(view.container.textContent).toContain("Notifications are on."));
  });

  it("keeps the device when the Space cannot forget it", async () => {
    const subscription = fakeSubscription();
    browser({ permission: "granted", subscription });
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted_until: null });
    vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });
    vi.spyOn(api, "unsubscribePush").mockRejectedValue(new Error("offline"));
    const view = render(() => <NotificationSetting />);

    await waitFor(() => expect(view.container.querySelector(".notify__button")).toBeTruthy());
    fireEvent.click(view.container.querySelector(".notify__button")!);
    await waitFor(() => expect(view.container.textContent).toContain("Notifications are on."));
    fireEvent.click(view.container.querySelector(".notify__quiet")!);

    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "The notification setting could not be changed.",
      ),
    );
    expect(subscription.unsubscribe).not.toHaveBeenCalled();
    expect(view.container.textContent).toContain("Notifications are on.");
  });

  it("reports a browser that cannot forget the device", async () => {
    const subscription = fakeSubscription();
    (subscription.unsubscribe as unknown as ReturnType<typeof vi.fn>).mockRejectedValue(
      new Error("the browser is busy"),
    );
    browser({ permission: "granted", subscription });
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted_until: null });
    vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });
    const forget = vi.spyOn(api, "unsubscribePush").mockResolvedValue({ subscribed: false });
    const view = render(() => <NotificationSetting />);

    await waitFor(() => expect(view.container.querySelector(".notify__button")).toBeTruthy());
    fireEvent.click(view.container.querySelector(".notify__button")!);
    await waitFor(() => expect(view.container.textContent).toContain("Notifications are on."));
    fireEvent.click(view.container.querySelector(".notify__quiet")!);

    await waitFor(() => expect(forget).toHaveBeenCalled());
    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "The notification setting could not be changed.",
      ),
    );
    expect(view.container.textContent).toContain("Notifications are on.");
  });

  it("shows a stored mute and unmutes the Space", async () => {
    const until = Math.floor(Date.now() / 1000) + 3600;
    const subscription = fakeSubscription();
    browser({ permission: "granted", subscription });
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted_until: until });
    vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });
    const unmute = vi.spyOn(api, "unmutePush").mockResolvedValue({ muted_until: null });
    const view = render(() => <NotificationSetting />);

    await waitFor(() => expect(view.container.querySelector(".notify__button")).toBeTruthy());
    fireEvent.click(view.container.querySelector(".notify__button")!);
    await waitFor(() => expect(view.container.textContent).toContain("Muted until"));
    expect(isMuted(until)).toBe(true);
    expect(view.container.textContent).toContain("Unmute");

    fireEvent.click(view.container.querySelector(".notify__action")!);

    await waitFor(() => expect(unmute).toHaveBeenCalled());
    await waitFor(() => expect(view.container.textContent).toContain("Notifications are on."));
  });

  it("turns off notifications on this device", async () => {
    const subscription = fakeSubscription();
    browser({ permission: "granted", subscription });
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted_until: null });
    vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });
    const unsubscribe = vi.spyOn(api, "unsubscribePush").mockResolvedValue({ subscribed: false });
    const view = render(() => <NotificationSetting />);

    await waitFor(() => expect(view.container.querySelector(".notify__button")).toBeTruthy());
    fireEvent.click(view.container.querySelector(".notify__button")!);
    await waitFor(() => expect(view.container.textContent).toContain("Notifications are on."));
    fireEvent.click(view.container.querySelector(".notify__quiet")!);

    await waitFor(() => expect(unsubscribe).toHaveBeenCalledWith(subscription.endpoint));
    expect(subscription.unsubscribe).toHaveBeenCalled();
    await waitFor(() => expect(view.container.textContent).toContain("Get a notification"));
  });

  it("reports a blocked permission and an unavailable Space", async () => {
    browser({ permission: "denied" });
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted_until: null });
    const view = render(() => <NotificationSetting />);

    await waitFor(() => expect(view.container.querySelector(".notify__button")).toBeTruthy());
    fireEvent.click(view.container.querySelector(".notify__button")!);
    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "Notifications are blocked in your browser settings.",
      ),
    );
  });

  it("stays quiet when the Space has no notification route", async () => {
    browser({});
    vi.spyOn(api, "pushStatus").mockRejectedValue(new Error("not configured"));
    const view = render(() => <NotificationSetting />);

    await waitFor(() => expect(view.container.querySelector(".notify__button")).toBeTruthy());
    fireEvent.click(view.container.querySelector(".notify__button")!);
    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "Notifications are not available in this browser.",
      ),
    );
  });
});
