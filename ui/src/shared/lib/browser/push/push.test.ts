import { afterEach, describe, expect, it, vi } from "vitest";
import { api } from "@/shared/http";

import type { PushEnvironment } from "./push";
import {
  createPushSyncCoordinator,
  isAndroidInAppBrowser,
  isAndroidWebView,
  isIos,
  isStandalone,
  pushCapability,
  urlBase64ToUint8Array,
} from "./push";

function environment(overrides: Partial<PushEnvironment> = {}): PushEnvironment {
  return {
    userAgent: "Mozilla/5.0 (Linux; Android 14)",
    platform: "Linux armv8l",
    maxTouchPoints: 5,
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

const iphone = {
  userAgent: "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X)",
  platform: "iPhone",
  maxTouchPoints: 5,
};

describe("push capability", () => {
  it("asks an iPhone to install before checking for push APIs", () => {
    expect(
      pushCapability(
        environment({
          ...iphone,
          registration: false,
          notification: false,
          pushManager: false,
          serviceWorker: false,
        }),
      ),
    ).toBe("ios-install");
    expect(pushCapability(environment({ ...iphone, standalone: true }))).toBe("ready");
  });

  it("recognizes an iPad that reports a Mac platform", () => {
    expect(
      isIos({ userAgent: "Mozilla/5.0 (Macintosh)", platform: "MacIntel", maxTouchPoints: 5 }),
    ).toBe(true);
    expect(
      isIos({ userAgent: "Mozilla/5.0 (Macintosh)", platform: "MacIntel", maxTouchPoints: 0 }),
    ).toBe(false);
  });

  it("names the browser that cannot receive notifications", () => {
    expect(pushCapability(environment({ registration: false }))).toBe("browser-unsupported");
    expect(pushCapability(environment({ notification: false }))).toBe("browser-unsupported");
    expect(pushCapability(environment({ pushManager: false }))).toBe("browser-unsupported");
    expect(pushCapability(environment({ ...iphone, standalone: true, notification: false }))).toBe(
      "browser-unsupported",
    );
  });

  it("names the desktop shell rather than offering a refused Web Push switch", () => {
    expect(pushCapability(environment({ desktopShell: true }))).toBe("desktop-shell");
  });

  it("asks for a public HTTPS origin even on a loopback hostname", () => {
    expect(pushCapability(environment({ https: false }))).toBe("insecure-origin");
  });

  it("names the Android WebView instead of asking it for Web Push", () => {
    const userAgent = "Mozilla/5.0 (Linux; Android 14; Pixel 8; wv) AppleWebKit/537.36";
    expect(isAndroidWebView(userAgent)).toBe(true);
    expect(isAndroidWebView("Mozilla/5.0 (Linux; Android 14; Pixel 8) Chrome/140")).toBe(false);
    expect(pushCapability(environment({ userAgent, androidWebView: true }))).toBe(
      "android-webview",
    );
  });

  it("classifies Android third-party in-app browsers separately from the Neha APK WebView", () => {
    const wechatWithWv =
      "Mozilla/5.0 (Linux; Android 14; Pixel 8 Build/UQ1A; wv) AppleWebKit/537.36 MicroMessenger/8.0.49";
    const feishuNoWv =
      "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 Chrome/126.0.0.0 Mobile Safari/537.36 Lark/7.30.0 ChannelName/Feishu";
    const nehaApk =
      "Mozilla/5.0 (Linux; Android 14; Pixel 8 Build/UQ1A; wv) AppleWebKit/537.36 NehaAndroid/2026.12.1";
    const iosWechat =
      "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) Mobile/15E148 MicroMessenger/8.0.49";

    expect(isAndroidInAppBrowser(wechatWithWv)).toBe(true);
    expect(isAndroidInAppBrowser(feishuNoWv)).toBe(true);
    expect(isAndroidInAppBrowser(nehaApk)).toBe(false);
    expect(isAndroidInAppBrowser(iosWechat)).toBe(false);

    // Even when an Android in-app WebView also carries `; wv)`, in-app wins
    // over the Neha APK UnifiedPush branch.
    expect(
      pushCapability(
        environment({
          userAgent: wechatWithWv,
          androidInAppBrowser: true,
          androidWebView: true,
        }),
      ),
    ).toBe("android-inapp");
  });

  it("recognizes installed display modes without mistaking fullscreen browser tabs for a PWA", () => {
    const stubMode = (matching: string | null) =>
      vi.stubGlobal("matchMedia", (query: string) => ({
        matches: query === matching,
        media: query,
        onchange: null,
        addEventListener: () => {},
        removeEventListener: () => {},
        dispatchEvent: () => false,
      }));
    try {
      for (const mode of [
        "(display-mode: standalone)",
        "(display-mode: minimal-ui)",
        "(display-mode: window-controls-overlay)",
      ]) {
        stubMode(mode);
        expect(isStandalone(), mode).toBe(true);
      }
      stubMode("(display-mode: fullscreen)");
      expect(isStandalone()).toBe(false);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("decodes the VAPID key", () => {
    const bytes = urlBase64ToUint8Array("AQID");
    expect([...bytes]).toEqual([1, 2, 3]);
  });
});

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

describe("push sync coordinator", () => {
  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    Object.defineProperty(navigator, "serviceWorker", { configurable: true, value: undefined });
  });

  function stubBrowser(endpoint = "https://push.example.com/device") {
    const subscription = {
      endpoint,
      toJSON: () => ({ endpoint, keys: { p256dh: "p256dh", auth: "auth" } }),
      unsubscribe: vi.fn(async () => true),
    } as unknown as PushSubscription;
    const registration = {
      pushManager: { getSubscription: vi.fn(async () => subscription) },
    } as unknown as ServiceWorkerRegistration;
    Object.defineProperty(navigator, "serviceWorker", {
      configurable: true,
      value: { ready: Promise.resolve(registration) },
    });
    vi.stubGlobal("Notification", { permission: "granted", requestPermission: vi.fn() });
    return { subscription };
  }

  it("skips a duplicate subscribe POST on Settings open and re-posts on forced retry", async () => {
    stubBrowser();
    vi.spyOn(api, "pushStatus").mockResolvedValue({ key: "BOr", muted: false });
    const subscribe = vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });
    const coordinator = createPushSyncCoordinator();

    await coordinator.syncExisting(environment());
    expect(subscribe).toHaveBeenCalledTimes(1);

    await expect(coordinator.repostExisting()).resolves.toBe(true);
    expect(subscribe).toHaveBeenCalledTimes(1);

    await expect(coordinator.repostExisting({ force: true })).resolves.toBe(true);
    expect(subscribe).toHaveBeenCalledTimes(2);

    const change = coordinator.beginChange();
    coordinator.markSynced(change, "https://push.example.com/device");
    await expect(coordinator.repostExisting()).resolves.toBe(true);
    expect(subscribe).toHaveBeenCalledTimes(2);

    coordinator.reset();
    coordinator.markSynced(change, "https://push.example.com/device");
    await expect(coordinator.repostExisting()).resolves.toBe(true);
    expect(subscribe).toHaveBeenCalledTimes(3);
  });

  it("aborts an in-flight startup sync when the user changes the push setting", async () => {
    stubBrowser();
    const status = deferred<{ key: string; muted: boolean }>();
    vi.spyOn(api, "pushStatus").mockReturnValueOnce(status.promise);
    const subscribe = vi.spyOn(api, "subscribePush").mockResolvedValue({ subscribed: true });
    const coordinator = createPushSyncCoordinator();

    const startupSync = coordinator.syncExisting(environment());
    coordinator.beginChange();
    status.resolve({ key: "BOr", muted: false });
    await startupSync;

    expect(subscribe).not.toHaveBeenCalled();
  });
});
