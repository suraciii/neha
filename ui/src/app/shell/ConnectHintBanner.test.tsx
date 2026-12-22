import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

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
  return { ...actual, currentPushEnvironment: () => environment.current };
});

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
