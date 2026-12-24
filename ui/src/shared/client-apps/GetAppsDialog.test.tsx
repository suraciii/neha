import { cleanup, fireEvent, render, screen } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  clientEnvironmentFrom,
  installPromptCapture,
  resetInstallPrompt,
} from "@/shared/lib/browser";
import GetAppsDialog, { type GetAppsDialogProps } from "./GetAppsDialog";

const ANDROID_UA =
  "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/128.0.6613.127 Mobile Safari/537.36";
const APK = "https://neha.example.com/downloads/Neha-2026.12.1-release.apk";
const HTTPS = {
  origin: "https://neha.example.com",
  protocol: "https:",
  hostname: "neha.example.com",
};

function androidEnv() {
  return clientEnvironmentFrom({
    userAgent: ANDROID_UA,
    navigatorPlatform: "Linux armv8l",
    maxTouchPoints: 5,
    standalone: false,
    desktopShell: false,
  });
}

function props(overrides: Partial<GetAppsDialogProps> = {}): GetAppsDialogProps {
  return {
    deployment: {
      deployment_mode: "standalone",
      address_mode: "single_origin",
      root_origin: "https://neha.example.com",
      connect_enabled: true,
    },
    downloads: { downloads: { source: "hosted", android_apk: APK }, disabled: false },
    location: HTTPS,
    env: androidEnv(),
    macArchitecture: null,
    onClose: () => {},
    ...overrides,
  };
}

function desktopShellEnv() {
  return clientEnvironmentFrom({
    userAgent:
      "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Neha/2026.12.1 Chrome/126.0.0.0 Electron/31.0.0 Safari/537.36",
    navigatorPlatform: "MacIntel",
    maxTouchPoints: 0,
    standalone: false,
    desktopShell: true,
  });
}

function renderDialog(overrides: Partial<GetAppsDialogProps> = {}) {
  return render(() => <GetAppsDialog {...props(overrides)} />);
}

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

afterEach(() => {
  resetInstallPrompt();
  cleanup();
});

describe("the Android browser block's install path", () => {
  it("shows the browser's one-tap Add to Home Screen once it offered one", async () => {
    installPromptCapture(window);
    const event = offerInstall();
    renderDialog();

    const button = screen.getByRole("button", { name: "Add to Home Screen" });
    expect(screen.queryByText("In the browser menu, choose Add to Home Screen.")).toBeNull();
    fireEvent.click(button);

    expect(event.prompt).toHaveBeenCalledOnce();
    await Promise.resolve();
    // The offer is spent: the reader is left with the menu instruction.
    await vi.waitFor(() =>
      expect(screen.getByText("In the browser menu, choose Add to Home Screen.")).toBeTruthy(),
    );
    expect(screen.queryByRole("button", { name: "Add to Home Screen" })).toBeNull();
  });

  it("falls back to the menu instruction when the browser offered nothing", () => {
    installPromptCapture(window);
    renderDialog();

    expect(screen.getByText("In the browser menu, choose Add to Home Screen.")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Add to Home Screen" })).toBeNull();
  });

  it("gains the one-tap button when the browser offers its prompt after the dialog opens", async () => {
    installPromptCapture(window);
    renderDialog();
    expect(screen.queryByRole("button", { name: "Add to Home Screen" })).toBeNull();

    offerInstall();

    await vi.waitFor(() =>
      expect(screen.getByRole("button", { name: "Add to Home Screen" })).toBeTruthy(),
    );
  });

  it("still offers the APK download that needs no browser install", () => {
    installPromptCapture(window);
    renderDialog();

    expect(
      screen.getByRole("link", { name: "Download the Android app" }).getAttribute("href"),
    ).toBe(APK);
  });
});

describe("the dialog's quick jumps", () => {
  it("opens Connect phone settings from the Android pairing note", () => {
    const onOpenConnect = vi.fn();
    renderDialog({ onOpenConnect });

    fireEvent.click(screen.getByRole("button", { name: "Open Connect phone settings" }));
    expect(onOpenConnect).toHaveBeenCalledOnce();
  });

  it("offers Remote Access settings in the desktop shell for a Local Space on this computer", () => {
    const onOpenRemoteAccess = vi.fn();
    renderDialog({
      env: desktopShellEnv(),
      deployment: {
        deployment_mode: "local",
        address_mode: "single_origin",
        root_origin: "http://localhost:3000",
      },
      location: { origin: "http://localhost:3000", protocol: "http:", hostname: "localhost" },
      downloads: { downloads: null, disabled: false },
      onOpenRemoteAccess,
    });

    fireEvent.click(screen.getByRole("button", { name: "Open Remote Access settings" }));
    expect(onOpenRemoteAccess).toHaveBeenCalledOnce();
    // The shell is on this computer: a plain browser tab has no bridge to open.
    expect(screen.queryByRole("button", { name: "Open in the desktop app" })).toBeNull();
  });

  it("keeps the Remote Access jump out when the shell cannot open it", () => {
    renderDialog({
      env: desktopShellEnv(),
      deployment: {
        deployment_mode: "local",
        address_mode: "single_origin",
        root_origin: "http://localhost:3000",
      },
      location: { origin: "http://localhost:3000", protocol: "http:", hostname: "localhost" },
      downloads: { downloads: null, disabled: false },
    });

    expect(screen.queryByRole("button", { name: "Open Remote Access settings" })).toBeNull();
    expect(
      screen.getByText(
        "This Space runs on this computer only. Turn on remote access or LAN direct access first, then scan from the phone.",
      ),
    ).toBeTruthy();
  });

  it("never shows a phone this computer's loopback address in the iPhone block", () => {
    renderDialog({
      env: desktopShellEnv(),
      deployment: {
        deployment_mode: "local",
        address_mode: "single_origin",
        root_origin: "http://localhost:3000",
      },
      location: { origin: "http://localhost:3000", protocol: "http:", hostname: "localhost" },
      downloads: { downloads: null, disabled: false },
    });

    expect(
      screen.getByText(
        "This Space is reachable only from this computer. Turn on Remote Access to open it on an iPhone or iPad.",
      ),
    ).toBeTruthy();
    expect(screen.queryByText("http://localhost:3000")).toBeNull();
  });

  it("names the external origin for the iPhone when the Local Space has one", () => {
    renderDialog({
      env: desktopShellEnv(),
      deployment: {
        deployment_mode: "local",
        address_mode: "single_origin",
        root_origin: "http://localhost:3000",
        external_origin: "https://home.example.test",
        direct_access: true,
      },
      location: { origin: "http://localhost:3000", protocol: "http:", hostname: "localhost" },
      downloads: { downloads: null, disabled: false },
    });

    expect(screen.getByText("https://home.example.test")).toBeTruthy();
    expect(screen.queryByText("http://localhost:3000")).toBeNull();
  });

  it("keeps the notification link hidden once the app can already notify", () => {
    const original = Object.getOwnPropertyDescriptor(globalThis, "Notification");
    Object.defineProperty(globalThis, "Notification", {
      configurable: true,
      writable: true,
      value: { permission: "granted" },
    });
    try {
      const onOpenNotifications = vi.fn();
      const env = clientEnvironmentFrom({
        userAgent:
          "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1",
        navigatorPlatform: "iPhone",
        maxTouchPoints: 5,
        standalone: true,
        desktopShell: false,
      });
      renderDialog({ env, onOpenNotifications });

      expect(screen.getByText("This Space is already on your Home Screen.")).toBeTruthy();
      expect(screen.queryByRole("button", { name: "Go to notification settings" })).toBeNull();
    } finally {
      if (original) Object.defineProperty(globalThis, "Notification", original);
      else Reflect.deleteProperty(globalThis, "Notification");
    }
  });

  it("offers notification settings on an installed Home Screen app that cannot notify yet", () => {
    const onOpenNotifications = vi.fn();
    const env = clientEnvironmentFrom({
      userAgent:
        "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1",
      navigatorPlatform: "iPhone",
      maxTouchPoints: 5,
      standalone: true,
      desktopShell: false,
    });
    renderDialog({ env, onOpenNotifications });

    fireEvent.click(screen.getByRole("button", { name: "Go to notification settings" }));
    expect(onOpenNotifications).toHaveBeenCalledOnce();
  });
});
