import { cleanup, fireEvent, render, screen, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { DeploymentConfig } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { installPromptCapture, resetInstallPrompt } from "@/shared/lib/browser";
import ConnectHintBanner from "./ConnectHintBanner";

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

// A Local Space with Direct access and an Android installer a phone can reach.
const LOCAL_WITH_APK: DeploymentConfig = {
  root_origin: "http://localhost:3000",
  deployment_mode: "local",
  address_mode: "single_origin",
  external_origin: "https://home.example.test",
  direct_access: true,
} as DeploymentConfig;
const APK = "https://home.example.test/downloads/Neha-2026.12.1-release.apk";
const apkDownloads = {
  downloads: { source: "hosted" as const, android_apk: APK },
  disabled: false,
};

const IPHONE =
  "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1";
const IPHONE_WECHAT =
  "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148 MicroMessenger/8.0.49";
const IPHONE_CHROME =
  "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) CriOS/128.0.6613.98 Mobile/15E148 Safari/604.1";
const IPAD_MAC_PLATFORM =
  "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15";
const ANDROID =
  "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/128.0.6613.127 Mobile Safari/537.36";
const ANDROID_WECHAT =
  "Mozilla/5.0 (Linux; Android 14; Pixel 8 Build/UQ1A; wv) AppleWebKit/537.36 (KHTML, like Gecko) Version/4.0 Chrome/126.0.0.0 Mobile Safari/537.36 MicroMessenger/8.0.49";
const LINUX_DESKTOP = "Mozilla/5.0 (X11; Linux x86_64; rv:130.0) Gecko/20100101 Firefox/130.0";

function offerInstall() {
  const event = new Event("beforeinstallprompt", { cancelable: true }) as Event & {
    prompt: ReturnType<typeof vi.fn>;
    userChoice: Promise<{ outcome: "accepted" }>;
  };
  event.prompt = vi.fn(async () => undefined);
  event.userChoice = Promise.resolve({ outcome: "accepted" as const });
  window.dispatchEvent(event);
  return event;
}

function renderBanner(onDismiss = vi.fn()) {
  return render(() => <ConnectHintBanner onDismiss={onDismiss} />);
}

function setEnvironment(userAgent: string, platform: string, maxTouchPoints: number) {
  environment.current = { ...environment.current, userAgent, platform, maxTouchPoints };
}

function hintText(container: HTMLElement): string {
  return container.querySelector(".connect-hint__hint")?.textContent ?? "";
}

afterEach(() => {
  resetInstallPrompt();
  flush(() => setLocale("en-US"));
  environment.current = {
    ...environment.current,
    userAgent: "Mozilla/5.0",
    platform: "Linux",
    maxTouchPoints: 0,
  };
});

describe("the home-screen hint after a browser connect", () => {
  it.each([
    { device: "an iPhone", userAgent: IPHONE, platform: "iPhone", maxTouchPoints: 5 },
    {
      device: "an iPad reporting a Mac platform",
      userAgent: IPAD_MAC_PLATFORM,
      platform: "MacIntel",
      maxTouchPoints: 5,
    },
  ])("shows concise Share steps on $device", ({ userAgent, platform, maxTouchPoints }) => {
    setEnvironment(userAgent, platform, maxTouchPoints);
    const view = renderBanner();

    expect(view.container.querySelector(".connect-hint")?.getAttribute("role")).toBe("status");
    expect(hintText(view.container)).toBe("Tap Share, then Add to Home Screen.");
  });

  it("guides iOS in-app, standalone iOS non-Safari, and Android in-app browsers with accurate instructions", () => {
    setEnvironment(IPHONE_WECHAT, "iPhone", 5);
    const iosWechat = render(() => (
      <ConnectHintBanner
        deployment={LOCAL_WITH_APK}
        downloads={apkDownloads}
        onDismiss={() => {}}
      />
    ));
    expect(iosWechat.getByText("Open in Safari to add Neha to your Home Screen.")).toBeTruthy();
    expect(
      iosWechat.getByText(
        "Choose Open in Safari in the top-right menu for full-screen use and notifications.",
      ),
    ).toBeTruthy();
    expect(iosWechat.getByRole("button", { name: "View steps" })).toBeTruthy();
    expect(iosWechat.queryByRole("link", { name: "or download the Android app" })).toBeNull();
    cleanup();

    // Standalone iOS Chrome has no top-right "Open in Safari" menu item.
    setEnvironment(IPHONE_CHROME, "iPhone", 5);
    const iosChrome = render(() => (
      <ConnectHintBanner
        deployment={LOCAL_WITH_APK}
        downloads={apkDownloads}
        onDismiss={() => {}}
      />
    ));
    expect(iosChrome.getByText("Open in Safari to add Neha to your Home Screen.")).toBeTruthy();
    expect(
      iosChrome.getByText("Open this address in Safari for full-screen use and notifications."),
    ).toBeTruthy();
    expect(iosChrome.queryByText(/top-right menu/)).toBeNull();
    expect(iosChrome.getByRole("button", { name: "View steps" })).toBeTruthy();
    cleanup();

    flush(() => setLocale("zh-CN"));
    const iosChromeZh = render(() => (
      <ConnectHintBanner
        deployment={LOCAL_WITH_APK}
        downloads={apkDownloads}
        onDismiss={() => {}}
      />
    ));
    expect(
      iosChromeZh.getByText("请在 Safari 中打开此地址，即可全屏使用并开启通知。"),
    ).toBeTruthy();
    expect(iosChromeZh.queryByText(/右上角菜单/)).toBeNull();
    cleanup();
    flush(() => setLocale("en-US"));

    setEnvironment(ANDROID_WECHAT, "Linux armv8l", 5);
    const androidWechat = render(() => (
      <ConnectHintBanner
        deployment={LOCAL_WITH_APK}
        downloads={apkDownloads}
        onDismiss={() => {}}
      />
    ));
    expect(
      androidWechat.getByText(
        "Open this page in your browser for notifications or the Android app.",
      ),
    ).toBeTruthy();
    expect(androidWechat.getByRole("button", { name: "View steps" })).toBeTruthy();
    // WeChat blocks direct APK links, so the banner never puts a dead link there.
    expect(androidWechat.queryByRole("link", { name: "or download the Android app" })).toBeNull();
  });

  it("keeps the non-mobile /connect fallback copy on desktop browsers", () => {
    setEnvironment(LINUX_DESKTOP, "Linux x86_64", 0);
    const view = renderBanner();

    expect(
      view.getByText("Add Neha to your home screen for full-screen use and notifications."),
    ).toBeTruthy();
    expect(hintText(view.container)).toBe(
      "Use your browser menu to add this page to your home screen or install the app. If you use more than one Space, add each Space to the Home Screen separately. You can put them in the same folder.",
    );
  });

  it("shows the Chinese steps for each platform", () => {
    flush(() => setLocale("zh-CN"));
    setEnvironment(IPHONE, "iPhone", 5);
    const ios = renderBanner();
    expect(ios.getByText("把 Neha 添加到主屏幕，全屏使用并接收通知。")).toBeTruthy();
    expect(hintText(ios.container)).toBe("点击下方「分享」，再选择「添加到主屏幕」。");
    cleanup();

    setEnvironment(ANDROID, "Linux armv8l", 5);
    const android = renderBanner();
    expect(hintText(android.container)).toBe("在浏览器菜单中选择「添加到主屏幕」或「安装应用」。");
  });

  it("dismisses through the supplied action", () => {
    const onDismiss = vi.fn();
    const view = renderBanner(onDismiss);
    flush(() => fireEvent.click(view.getByRole("button", { name: "Dismiss" })));
    expect(onDismiss).toHaveBeenCalledOnce();
  });
});

describe("the hint's installer and step links", () => {
  it("places Android's one-tap install and optional APK link inside the dedicated action row", async () => {
    installPromptCapture(window);
    const event = offerInstall();
    setEnvironment(ANDROID, "Linux armv8l", 5);
    const view = render(() => (
      <ConnectHintBanner
        deployment={LOCAL_WITH_APK}
        downloads={apkDownloads}
        onDismiss={() => {}}
      />
    ));

    const install = view.getByRole("button", { name: "Add to Home Screen" });
    const link = view.getByRole("link", { name: "or download the Android app" });
    expect(link.getAttribute("href")).toBe(APK);
    expect(link.getAttribute("target")).toBeNull();
    // Both actions share the dedicated flex action row rather than the dismiss slot.
    expect(install.parentElement).toBe(link.parentElement);

    flush(() => fireEvent.click(install));
    expect(event.prompt).toHaveBeenCalledOnce();
  });

  it("offers Android's one-tap browser install even without a Deployment config", () => {
    installPromptCapture(window);
    offerInstall();
    setEnvironment(ANDROID, "Linux armv8l", 5);
    const view = renderBanner();

    expect(view.getByRole("button", { name: "Add to Home Screen" })).toBeTruthy();
    expect(view.queryByRole("link", { name: "or download the Android app" })).toBeNull();
  });

  it("keeps the hint to its words once downloads are off and no browser prompt was offered", () => {
    setEnvironment(ANDROID, "Linux armv8l", 5);
    const off = render(() => (
      <ConnectHintBanner
        deployment={LOCAL_WITH_APK}
        downloads={{ downloads: apkDownloads.downloads, disabled: true }}
        onDismiss={() => {}}
      />
    ));
    expect(off.queryByRole("link", { name: "or download the Android app" })).toBeNull();
    expect(off.getByRole("button", { name: "View steps" })).toBeTruthy();
    cleanup();

    const bare = renderBanner();
    expect(bare.queryByRole("link", { name: "or download the Android app" })).toBeNull();
    expect(bare.queryByRole("button", { name: "View steps" })).toBeNull();
  });

  it("opens the Home Screen steps on an iPhone once the page knows its Deployment", async () => {
    setEnvironment(IPHONE, "iPhone", 5);
    const view = render(() => (
      <ConnectHintBanner
        deployment={LOCAL_WITH_APK}
        downloads={apkDownloads}
        onDismiss={() => {}}
      />
    ));

    const steps = view.getByRole("button", { name: "View steps" });
    expect(view.baseElement.querySelector('[role="dialog"]')).toBeNull();
    flush(() => fireEvent.click(steps));
    const dialog = await waitFor(() => {
      const found = view.baseElement.querySelector('[role="dialog"]');
      expect(found).not.toBeNull();
      return found;
    });
    expect(dialog?.textContent).toContain("Tap the Share button at the bottom of the browser.");
    const close = screen.getByRole("button", { name: "Close" });
    flush(() => fireEvent.click(close));
    expect(view.baseElement.querySelector('[role="dialog"]')).toBeNull();
  });

  it("offers Open in Android app on HTTPS Android system browser, never in WeChat or when disabled", () => {
    setEnvironment(ANDROID, "Linux armv8l", 5);
    const httpsHosted = {
      root_origin: "https://neha.example.test",
      deployment_mode: "standalone",
      address_mode: "single_origin",
      connect_enabled: true,
    } as DeploymentConfig;
    const httpsLoc = {
      origin: "https://neha.example.test",
      protocol: "https:",
      hostname: "neha.example.test",
      href: "https://neha.example.test/c/h1",
    };

    const android = render(() => (
      <ConnectHintBanner
        deployment={httpsHosted}
        downloads={apkDownloads}
        location={httpsLoc}
        onDismiss={() => {}}
      />
    ));
    expect(android.getByRole("link", { name: "Open in Android app" }).getAttribute("href")).toBe(
      `neha://open?url=${encodeURIComponent("https://neha.example.test/c/h1")}`,
    );
    cleanup();

    const disabled = render(() => (
      <ConnectHintBanner
        deployment={httpsHosted}
        downloads={{ downloads: apkDownloads.downloads, disabled: true }}
        location={httpsLoc}
        onDismiss={() => {}}
      />
    ));
    expect(disabled.queryByRole("link", { name: "Open in Android app" })).toBeNull();
    cleanup();

    setEnvironment(ANDROID_WECHAT, "Linux armv8l", 5);
    const wechat = render(() => (
      <ConnectHintBanner
        deployment={httpsHosted}
        downloads={apkDownloads}
        location={httpsLoc}
        onDismiss={() => {}}
      />
    ));
    expect(wechat.queryByRole("link", { name: "Open in Android app" })).toBeNull();
  });
});
