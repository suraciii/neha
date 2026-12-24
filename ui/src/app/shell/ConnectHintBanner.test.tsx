import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { DeploymentConfig } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import ConnectHintBanner from "./ConnectHintBanner";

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
const IPAD_MAC_PLATFORM =
  "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15";
const ANDROID =
  "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/128.0.6613.127 Mobile Safari/537.36";
const LINUX_DESKTOP = "Mozilla/5.0 (X11; Linux x86_64; rv:130.0) Gecko/20100101 Firefox/130.0";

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
  ])(
    "names the Share steps on $device and says several Spaces share one folder",
    ({ userAgent, platform, maxTouchPoints }) => {
      setEnvironment(userAgent, platform, maxTouchPoints);
      const view = renderBanner();

      expect(view.container.querySelector(".connect-hint")?.getAttribute("role")).toBe("status");
      const hint = hintText(view.container);
      expect(hint).toBe(
        "On iPhone or iPad, tap Share, then Add to Home Screen. If you use more than one Space, add each Space to the Home Screen separately. You can put them in the same folder.",
      );
      expect(hint).not.toContain("browser menu");
    },
  );

  it.each([
    { device: "Android", userAgent: ANDROID, platform: "Linux armv8l", maxTouchPoints: 5 },
    {
      device: "Linux desktop",
      userAgent: LINUX_DESKTOP,
      platform: "Linux x86_64",
      maxTouchPoints: 0,
    },
  ])(
    "names the browser menu on $device and says several Spaces share one folder",
    ({ userAgent, platform, maxTouchPoints }) => {
      setEnvironment(userAgent, platform, maxTouchPoints);
      const view = renderBanner();

      const hint = hintText(view.container);
      expect(hint).toBe(
        "Use your browser menu to add this page to your home screen or install the app. If you use more than one Space, add each Space to the Home Screen separately. You can put them in the same folder.",
      );
      expect(hint).not.toContain("tap Share");
    },
  );

  it("shows the Chinese steps for each platform", () => {
    flush(() => setLocale("zh-CN"));
    setEnvironment(IPHONE, "iPhone", 5);
    const ios = renderBanner();
    expect(ios.container.querySelector(".connect-hint__text")?.textContent).toBe(
      "把 Neha 添加到主屏幕，全屏使用并接收通知。",
    );
    expect(hintText(ios.container)).toBe(
      "在 iOS 上点“分享”，再点“添加到主屏幕”。如果用多个 Space，需要把每个 Space 分别添加到主屏幕，可以放进同一个文件夹。",
    );
    cleanup();

    setEnvironment(ANDROID, "Linux armv8l", 5);
    const other = renderBanner();
    expect(hintText(other.container)).toBe(
      "在浏览器菜单里选择“添加到主屏幕”或“安装应用”。如果用多个 Space，需要把每个 Space 分别添加到主屏幕，可以放进同一个文件夹。",
    );
  });

  it("dismisses through the supplied action", () => {
    const onDismiss = vi.fn();
    const view = renderBanner(onDismiss);
    flush(() => fireEvent.click(view.getByRole("button", { name: "Dismiss" })));
    expect(onDismiss).toHaveBeenCalledOnce();
  });
});

describe("the hint's installer and step links", () => {
  it("adds the Android installer the Deployment serves to the end of the hint", () => {
    setEnvironment(ANDROID, "Linux armv8l", 5);
    const view = render(() => (
      <ConnectHintBanner
        deployment={LOCAL_WITH_APK}
        downloads={apkDownloads}
        onDismiss={() => {}}
      />
    ));

    const link = view.getByRole("link", { name: "Download the Android app" });
    expect(link.getAttribute("href")).toBe(APK);
    // An installer is a plain link, and it closes the sentence it hangs from.
    expect(link.getAttribute("target")).toBeNull();
    expect(link.closest(".connect-hint__hint")).toBeTruthy();
    // The Android banner names the browser menu; it opens no dialog.
    expect(view.queryByRole("button", { name: "Add to Home Screen" })).toBeNull();
  });

  it("keeps the hint to its words once downloads are off, or when the page knows no Deployment", () => {
    setEnvironment(ANDROID, "Linux armv8l", 5);
    const off = render(() => (
      <ConnectHintBanner
        deployment={LOCAL_WITH_APK}
        downloads={{ downloads: apkDownloads.downloads, disabled: true }}
        onDismiss={() => {}}
      />
    ));
    expect(off.queryByRole("link", { name: "Download the Android app" })).toBeNull();
    cleanup();

    const bare = renderBanner();
    expect(bare.queryByRole("link", { name: "Download the Android app" })).toBeNull();
    expect(bare.queryByRole("button", { name: "Add to Home Screen" })).toBeNull();
  });

  it("opens the Home Screen steps on an iPhone once the page knows its Deployment", () => {
    setEnvironment(IPHONE, "iPhone", 5);
    const view = render(() => (
      <ConnectHintBanner
        deployment={LOCAL_WITH_APK}
        downloads={apkDownloads}
        onDismiss={() => {}}
      />
    ));

    const steps = view.getByRole("button", { name: "Add to Home Screen" });
    expect(view.baseElement.querySelector('[role="dialog"]')).toBeNull();
    flush(() => fireEvent.click(steps));
    const dialog = view.baseElement.querySelector('[role="dialog"]');
    expect(dialog?.textContent).toContain("Tap the Share button at the bottom of the browser.");
    const close = document.body.querySelector<HTMLButtonElement>(".dialog__close");
    if (!close) throw new Error("no dialog close");
    flush(() => fireEvent.click(close));
    expect(view.baseElement.querySelector('[role="dialog"]')).toBeNull();
  });
});
