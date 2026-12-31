import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { api } from "@/shared/http";
import { createDevicePushSetting } from "./controller";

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

vi.mock("./push", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./push")>();
  return {
    ...actual,
    currentPushEnvironment: () => environment.current,
  };
});

function fakeSubscription(endpoint = "https://push.example.com/device") {
  return {
    endpoint,
    toJSON: () => ({ endpoint, keys: { p256dh: "p256dh", auth: "auth" } }),
    unsubscribe: vi.fn(async () => true),
  } as unknown as PushSubscription;
}

function registrationFor(options: {
  existing?: PushSubscription | null;
  created?: PushSubscription | null;
}) {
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
  Object.defineProperty(navigator, "serviceWorker", {
    configurable: true,
    value: { ready: Promise.resolve(registration) },
  });
  return registration;
}

function installNotification(
  permission: NotificationPermission,
  requestPermission = vi.fn(async () => permission),
) {
  const stub = { permission, requestPermission };
  vi.stubGlobal("Notification", stub);
  return { stub, requestPermission };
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

describe("device push controller", () => {
  it("rechecks capability and permission without ever prompting", async () => {
    const status = vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted: false });
    const { stub, requestPermission } = installNotification("denied");
    const controller = createDevicePushSetting();

    await controller.initialise();
    expect(controller.state()).toBe("denied");
    const initialReads = status.mock.calls.length;

    stub.permission = "default";
    expect(await controller.recheck()).toBe("off");
    expect(status.mock.calls.length).toBeGreaterThan(initialReads);
    expect(requestPermission).not.toHaveBeenCalled();

    environment.current = { ...environment.current, https: false };
    expect(await controller.recheck()).toBe("insecure-origin");
    expect(requestPermission).not.toHaveBeenCalled();
  });

  it("returns to off when granted has no subscription and on when one exists", async () => {
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted: false });
    const subscribe = vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });
    const { stub, requestPermission } = installNotification("denied");
    const registration = registrationFor({ existing: null });
    const controller = createDevicePushSetting();

    await controller.initialise();
    expect(controller.state()).toBe("denied");

    stub.permission = "granted";
    expect(await controller.recheck()).toBe("off");
    expect(subscribe).not.toHaveBeenCalled();

    const existing = fakeSubscription();
    (registration.pushManager.getSubscription as ReturnType<typeof vi.fn>).mockResolvedValue(
      existing,
    );
    expect(await controller.recheck()).toBe("on");
    expect(subscribe).toHaveBeenCalledWith({
      endpoint: existing.endpoint,
      keys: { p256dh: "p256dh", auth: "auth" },
    });
    expect(requestPermission).not.toHaveBeenCalled();
  });

  it("skips the push probe when reopening an already confirmed device", async () => {
    const status = vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted: false });
    installNotification("granted");
    const registration = registrationFor({ existing: fakeSubscription() });
    const subscribe = vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });
    const controller = createDevicePushSetting();

    await controller.initialise();
    expect(controller.state()).toBe("on");
    expect(status).toHaveBeenCalledTimes(1);
    expect(subscribe).toHaveBeenCalledTimes(1);
    status.mockClear();

    await controller.initialise();
    expect(controller.state()).toBe("on");
    expect(status).not.toHaveBeenCalled();
    expect(subscribe).toHaveBeenCalledTimes(1);

    // A forced read still probes and notices the browser subscription is gone.
    (registration.pushManager.getSubscription as ReturnType<typeof vi.fn>).mockResolvedValue(null);
    expect(await controller.recheck()).toBe("off");
    expect(status).toHaveBeenCalledTimes(1);
  });

  it("lets one enable win and ignores a concurrent press", async () => {
    let resolvePermission!: (value: NotificationPermission) => void;
    const pending = new Promise<NotificationPermission>((resolve) => {
      resolvePermission = resolve;
    });
    const { requestPermission } = installNotification(
      "default",
      vi.fn(() => pending),
    );
    const status = vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted: false });
    const registration = registrationFor({ existing: null, created: fakeSubscription() });
    const subscribe = vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });
    const controller = createDevicePushSetting();

    await controller.initialise();
    status.mockClear();

    const first = controller.enable();
    const second = controller.enable();
    resolvePermission("granted");
    await Promise.all([first, second]);

    expect(requestPermission).toHaveBeenCalledTimes(1);
    expect(status).toHaveBeenCalledTimes(1);
    expect(registration.pushManager.subscribe).toHaveBeenCalledTimes(1);
    expect(subscribe).toHaveBeenCalledTimes(1);
    expect(controller.state()).toBe("on");
    expect(controller.busy()).toBe(false);
  });

  it("cancels an in-flight enable when the workspace resets", async () => {
    let resolvePermission!: (value: NotificationPermission) => void;
    const pending = new Promise<NotificationPermission>((resolve) => {
      resolvePermission = resolve;
    });
    const { requestPermission } = installNotification(
      "default",
      vi.fn(() => pending),
    );
    const status = vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted: false });
    const subscribe = vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });
    registrationFor({ existing: null, created: fakeSubscription() });
    const controller = createDevicePushSetting();

    await controller.initialise();
    status.mockClear();

    const enabling = controller.enable();
    controller.reset();
    flush();
    expect(controller.state()).toBe("loading");
    expect(controller.busy()).toBe(false);
    resolvePermission("granted");
    await enabling;
    flush();

    expect(requestPermission).toHaveBeenCalledTimes(1);
    expect(status).not.toHaveBeenCalled();
    expect(subscribe).not.toHaveBeenCalled();
    expect(controller.state()).toBe("loading");
  });

  it("ignores initialise during an in-flight turnOff without re-subscribing or overwriting off", async () => {
    const existing = fakeSubscription();
    installNotification("granted");
    registrationFor({ existing });
    const status = vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted: false });
    const subscribe = vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });
    let resolveUnsubscribe!: (value: { subscribed: boolean }) => void;
    const unsubscribe = vi.spyOn(api, "unsubscribePush").mockImplementation(
      () =>
        new Promise((resolve) => {
          resolveUnsubscribe = resolve;
        }),
    );
    const controller = createDevicePushSetting();

    await controller.initialise();
    expect(controller.state()).toBe("on");
    status.mockClear();
    subscribe.mockClear();

    const turningOff = controller.turnOff();
    await vi.waitFor(() => expect(unsubscribe).toHaveBeenCalledTimes(1));

    await controller.initialise();
    expect(status).not.toHaveBeenCalled();
    expect(subscribe).not.toHaveBeenCalled();

    resolveUnsubscribe({ subscribed: false });
    await turningOff;

    expect(controller.state()).toBe("off");
    expect(controller.busy()).toBe(false);
    expect(subscribe).not.toHaveBeenCalled();
  });

  it("ignores initialise during an in-flight enable so on is not overwritten", async () => {
    let resolvePermission!: (value: NotificationPermission) => void;
    const pending = new Promise<NotificationPermission>((resolve) => {
      resolvePermission = resolve;
    });
    const { stub } = installNotification(
      "default",
      vi.fn(() => pending),
    );
    const status = vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted: false });
    const subscribe = vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });
    registrationFor({ existing: null, created: fakeSubscription() });
    const controller = createDevicePushSetting();

    await controller.initialise();
    expect(controller.state()).toBe("off");
    status.mockClear();

    const enabling = controller.enable();
    await controller.initialise();
    expect(status).not.toHaveBeenCalled();

    stub.permission = "granted";
    resolvePermission("granted");
    await enabling;

    expect(controller.state()).toBe("on");
    expect(controller.busy()).toBe(false);
    expect(subscribe).toHaveBeenCalledTimes(1);
  });

  it("drops an older initialise that settles after a newer recheck completed", async () => {
    const { stub } = installNotification("denied");
    registrationFor({ existing: fakeSubscription() });
    let resolveFirstStatus!: (value: { key: string; muted: boolean }) => void;
    let calls = 0;
    vi.spyOn(api, "pushStatus").mockImplementation(() => {
      calls += 1;
      if (calls === 1) {
        return new Promise((resolve) => {
          resolveFirstStatus = resolve;
        });
      }
      return Promise.resolve({ key: "BOr", muted: false });
    });
    vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });
    const controller = createDevicePushSetting();

    const firstInit = controller.initialise();
    stub.permission = "granted";
    expect(await controller.recheck()).toBe("on");

    // Even if permission later changes or firstInit rejects/resolves, the stale
    // initialise must not overwrite the newer recheck result.
    stub.permission = "denied";
    resolveFirstStatus({ key: "BOr", muted: false });
    await firstInit;

    expect(controller.state()).toBe("on");
  });

  it("reads null permission when Notification is unavailable", () => {
    vi.stubGlobal("Notification", undefined);
    const controller = createDevicePushSetting();
    expect(controller.permission()).toBeNull();
  });
});
