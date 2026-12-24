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

  it("offers Remote Access settings for a Local Space on this computer", () => {
    const onOpenRemoteAccess = vi.fn();
    const env = clientEnvironmentFrom({
      userAgent:
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/128.0.0.0 Safari/537.36",
      navigatorPlatform: "MacIntel",
      maxTouchPoints: 0,
      standalone: false,
      desktopShell: false,
    });
    renderDialog({
      env,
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
  });

  it("keeps the Remote Access jump out when the shell cannot open it", () => {
    const env = clientEnvironmentFrom({
      userAgent:
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/128.0.0.0 Safari/537.36",
      navigatorPlatform: "MacIntel",
      maxTouchPoints: 0,
      standalone: false,
      desktopShell: false,
    });
    renderDialog({
      env,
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
        "This Space runs on this computer only. The desktop app can run a Local Space itself; to reach this one from another device, turn on remote access or LAN direct access first.",
      ),
    ).toBeTruthy();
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
