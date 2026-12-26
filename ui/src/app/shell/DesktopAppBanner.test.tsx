import { cleanup, fireEvent, render, screen } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { DeploymentConfig } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import {
  type ClientEnvironment,
  clientEnvironmentFrom,
  installPromptCapture,
  resetInstallPrompt,
} from "@/shared/lib/browser";
import DesktopAppBanner, {
  DESKTOP_APP_HINT_DISMISS_KEY,
  type DesktopAppBannerProps,
} from "./DesktopAppBanner";

const HTTPS_LOCATION = {
  origin: "https://neha.example.test",
  protocol: "https:",
  hostname: "neha.example.test",
  href: "https://neha.example.test/c/h1",
};

const HTTP_LOCATION = {
  origin: "http://neha.lan",
  protocol: "http:",
  hostname: "neha.lan",
  href: "http://neha.lan/",
};

const HOSTED_FULL: DeploymentConfig = {
  root_origin: "https://neha.example.test",
  deployment_mode: "standalone",
  address_mode: "single_origin",
  connect_enabled: true,
  client_downloads: {
    source: "hosted",
    version: "2026.12.1",
    releases_url: "https://neha.example.test/downloads/",
    macos_arm64: "https://neha.example.test/downloads/Neha-2026.12.1-mac-arm64.dmg",
    windows_x64: "https://neha.example.test/downloads/Neha-Setup-2026.12.1.exe",
    android_apk: "https://neha.example.test/downloads/Neha-2026.12.1-release.apk",
  },
} as DeploymentConfig;

const LOCAL_DEPLOYMENT: DeploymentConfig = {
  root_origin: "http://127.0.0.1:7337",
  deployment_mode: "local",
  address_mode: "single_origin",
  external_origin: "https://home.example.test",
  client_downloads: HOSTED_FULL.client_downloads,
} as DeploymentConfig;

const ENV = {
  windows: clientEnvironmentFrom({
    userAgent:
      "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/128.0.0.0 Safari/537.36",
    navigatorPlatform: "Win32",
    maxTouchPoints: 0,
    standalone: false,
    desktopShell: false,
  }),
  macos: clientEnvironmentFrom({
    userAgent:
      "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/128.0.0.0 Safari/537.36",
    navigatorPlatform: "MacIntel",
    maxTouchPoints: 0,
    standalone: false,
    desktopShell: false,
  }),
  linux: clientEnvironmentFrom({
    userAgent:
      "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/128.0.0.0 Safari/537.36",
    navigatorPlatform: "Linux x86_64",
    maxTouchPoints: 0,
    standalone: false,
    desktopShell: false,
  }),
  desktopShell: clientEnvironmentFrom({
    userAgent:
      "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Neha/2026.12.1 Chrome/126.0.0.0 Electron/31.0.0 Safari/537.36",
    navigatorPlatform: "MacIntel",
    maxTouchPoints: 0,
    standalone: false,
    desktopShell: true,
  }),
  standalonePwa: clientEnvironmentFrom({
    userAgent:
      "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/128.0.0.0 Safari/537.36",
    navigatorPlatform: "Win32",
    maxTouchPoints: 0,
    standalone: true,
    desktopShell: false,
  }),
  android: clientEnvironmentFrom({
    userAgent:
      "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/128.0.0.0 Mobile Safari/537.36",
    navigatorPlatform: "Linux armv8l",
    maxTouchPoints: 5,
    standalone: false,
    desktopShell: false,
  }),
  androidShell: clientEnvironmentFrom({
    userAgent:
      "Mozilla/5.0 (Linux; Android 14; Pixel 8; wv) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/128.0.0.0 Mobile Safari/537.36 NehaAndroid/2026.12.1",
    navigatorPlatform: "Linux armv8l",
    maxTouchPoints: 5,
    standalone: false,
    desktopShell: false,
  }),
} satisfies Record<string, ClientEnvironment>;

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

function renderBanner(overrides: Partial<DesktopAppBannerProps> = {}) {
  return render(() => (
    <DesktopAppBanner
      workspaceReady
      accountId="u1"
      deployment={HOSTED_FULL}
      location={HTTPS_LOCATION}
      env={ENV.windows}
      {...overrides}
    />
  ));
}

afterEach(() => {
  cleanup();
  resetInstallPrompt();
  window.localStorage.removeItem(DESKTOP_APP_HINT_DISMISS_KEY);
  flush(() => setLocale("en-US"));
});

describe("DesktopAppBanner Branch A (native desktop installer)", () => {
  it("offers Windows download and one-click Open in the desktop app, transitioning after download click", () => {
    renderBanner({ env: ENV.windows });

    expect(screen.getByRole("status")).toBeTruthy();
    expect(screen.getByText("Use Neha for Windows")).toBeTruthy();
    expect(
      screen.getByText("Run in its own window and connect this computer to your Space."),
    ).toBeTruthy();

    const download = screen.getByRole("link", { name: "Download the Windows version" });
    expect(download.getAttribute("href")).toBe(HOSTED_FULL.client_downloads?.windows_x64);

    const open = screen.getByRole("link", { name: "Open in the desktop app" });
    expect(open.getAttribute("href")).toBe(
      `neha://open?origin=${encodeURIComponent("https://neha.example.test")}`,
    );

    download.addEventListener("click", (event) => event.preventDefault(), { once: true });
    flush(() => fireEvent.click(download));
    expect(
      screen.getByText("Download started. Open this Space in Neha once installed."),
    ).toBeTruthy();
  });

  it("labels macOS downloads honestly as Apple Silicon version", () => {
    renderBanner({ env: ENV.macos });

    expect(screen.getByText("Use Neha for macOS")).toBeTruthy();
    const download = screen.getByRole("link", { name: "Apple Silicon version" });
    expect(download.getAttribute("href")).toBe(HOSTED_FULL.client_downloads?.macos_arm64);
    expect(screen.getByRole("link", { name: "Open in the desktop app" })).toBeTruthy();
  });

  it("renders calm Chinese copy for macOS and Windows", () => {
    flush(() => setLocale("zh-CN"));
    renderBanner({ env: ENV.macos });

    expect(screen.getByText("使用 macOS 版 Neha")).toBeTruthy();
    expect(screen.getByRole("link", { name: "Apple 处理器版" })).toBeTruthy();
    expect(screen.getByRole("link", { name: "在桌面端打开" })).toBeTruthy();
  });

  it("stays hidden on a plain-HTTP Hosted Space because the Desktop app cannot connect to it", () => {
    renderBanner({ env: ENV.windows, location: HTTP_LOCATION });
    expect(screen.queryByRole("status")).toBeNull();
  });
});

describe("DesktopAppBanner Branch B (Chromium PWA install fallback)", () => {
  it("shows one-click PWA install on Linux when beforeinstallprompt fires, and auto-dismisses on appinstalled", () => {
    installPromptCapture(window);
    renderBanner({ env: ENV.linux });
    // Silent until the browser actually offers an install prompt.
    expect(screen.queryByRole("status")).toBeNull();

    let event!: ReturnType<typeof offerInstall>;
    flush(() => {
      event = offerInstall();
    });
    expect(screen.getByText("Install this Space as an app")).toBeTruthy();
    expect(screen.queryByRole("link", { name: "Open in the desktop app" })).toBeNull();

    flush(() => fireEvent.click(screen.getByRole("button", { name: "Install as app" })));
    expect(event.prompt).toHaveBeenCalledOnce();

    flush(() => {
      window.dispatchEvent(new Event("appinstalled"));
    });
    expect(screen.queryByRole("status")).toBeNull();
    expect(window.localStorage.getItem(DESKTOP_APP_HINT_DISMISS_KEY)).toBe("1");
  });

  it("falls back to PWA install on macOS when no macOS installer is served and keeps Open in desktop when downloads are enabled", () => {
    installPromptCapture(window);
    offerInstall();
    const apkOnly: DeploymentConfig = {
      ...HOSTED_FULL,
      client_downloads: {
        source: "hosted",
        android_apk: HOSTED_FULL.client_downloads?.android_apk,
      },
    };
    renderBanner({ env: ENV.macos, deployment: apkOnly });

    expect(screen.getByText("Install this Space as an app")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Install as app" })).toBeTruthy();
    expect(screen.getByRole("link", { name: "Open in the desktop app" })).toBeTruthy();
    cleanup();

    // When native downloads are disabled by the Operator, keep only browser install.
    renderBanner({
      env: ENV.macos,
      deployment: { ...HOSTED_FULL, client_downloads_disabled: true },
    });
    expect(screen.getByRole("button", { name: "Install as app" })).toBeTruthy();
    expect(screen.queryByRole("link", { name: "Open in the desktop app" })).toBeNull();
  });
});

describe("DesktopAppBanner suppression and dismissal gates", () => {
  it.each([
    { label: "Local Space", overrides: { deployment: LOCAL_DEPLOYMENT } },
    { label: "Neha Desktop shell", overrides: { env: ENV.desktopShell } },
    { label: "standalone PWA", overrides: { env: ENV.standalonePwa } },
    { label: "mobile browser", overrides: { env: ENV.android } },
    { label: "Neha Android shell", overrides: { env: ENV.androidShell } },
    { label: "suppressed by connect hint", overrides: { suppressed: true } },
    { label: "workspace not ready", overrides: { workspaceReady: false } },
    { label: "signed out", overrides: { accountId: null } },
  ])("stays hidden on $label", ({ overrides }) => {
    installPromptCapture(window);
    offerInstall();
    renderBanner(overrides);
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("persists dismissal in localStorage across renders", () => {
    renderBanner({ env: ENV.windows });
    expect(screen.getByRole("status")).toBeTruthy();

    flush(() => fireEvent.click(screen.getByRole("button", { name: "Dismiss" })));
    expect(screen.queryByRole("status")).toBeNull();
    expect(window.localStorage.getItem(DESKTOP_APP_HINT_DISMISS_KEY)).toBe("1");
    cleanup();

    renderBanner({ env: ENV.windows });
    expect(screen.queryByRole("status")).toBeNull();
  });
});
