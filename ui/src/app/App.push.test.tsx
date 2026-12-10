import { waitFor } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";

import { api } from "@/shared/api";
import { renderApp, useView } from "@/test/view";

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

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

vi.mock("@/shared/lib/push", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/shared/lib/push")>();
  return { ...actual, currentPushEnvironment: () => environment.current };
});

function subscription() {
  const endpoint = "https://push.example.com/device";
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
});

describe("the signed-in page's push lifecycle", () => {
  useView();

  it("re-posts an existing subscription before the User opens Settings", async () => {
    const existing = subscription();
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
  });
});
