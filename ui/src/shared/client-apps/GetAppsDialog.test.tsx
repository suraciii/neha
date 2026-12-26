import { cleanup, fireEvent, render, screen, within } from "@solidjs/testing-library";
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

const MAC_UA =
  "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/128.0.0.0 Safari/537.36";

function macEnv() {
  return clientEnvironmentFrom({
    userAgent: MAC_UA,
    navigatorPlatform: "MacIntel",
    maxTouchPoints: 0,
    standalone: false,
    desktopShell: false,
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

  it("offers one-tap Open in Android app on HTTPS system browser, never in-app or when disabled", () => {
    renderDialog({
      location: {
        ...HTTPS,
        href: "https://neha.example.com/c/h1",
      },
    });
    expect(screen.getByRole("link", { name: "Open in Android app" }).getAttribute("href")).toBe(
      `neha://open?url=${encodeURIComponent("https://neha.example.com/c/h1")}`,
    );
    cleanup();

    renderDialog({
      env: clientEnvironmentFrom({
        userAgent: `${ANDROID_UA} MicroMessenger/8.0.50`,
        navigatorPlatform: "Linux armv8l",
        maxTouchPoints: 5,
        standalone: false,
        desktopShell: false,
      }),
    });
    expect(screen.queryByRole("link", { name: "Open in Android app" })).toBeNull();
    cleanup();

    renderDialog({
      downloads: { downloads: null, disabled: true },
    });
    expect(screen.queryByRole("link", { name: "Open in Android app" })).toBeNull();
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

describe("a desktop browser with no desktop installer", () => {
  it("shows the browser install block instead of an empty desktop card", () => {
    renderDialog({
      env: macEnv(),
      downloads: { downloads: null, disabled: true },
    });

    // No empty Desktop app card, and no "this computer only" claim about a
    // Hosted deployment with downloads turned off.
    expect(screen.queryByText("Desktop app")).toBeNull();
    expect(screen.queryByText(/This Space runs on this computer only/)).toBeNull();
    expect(screen.getByText("Install this page as an app")).toBeTruthy();
  });

  it("keeps the Android download when a Hosted directory serves only the APK", () => {
    renderDialog({
      env: macEnv(),
      downloads: { downloads: { source: "hosted", android_apk: APK }, disabled: false },
    });

    expect(screen.queryByText("Desktop app")).toBeNull();
    expect(screen.getAllByRole("link", { name: "Download the Android app" }).length).toBe(1);
  });

  it("links the releases page as the primary button when that is all there is", () => {
    const releases = "https://github.com/suraciii/neha/releases";
    renderDialog({
      env: macEnv(),
      downloads: { downloads: { source: "official", releases_url: releases }, disabled: false },
    });

    // The primary section's own action, not the quiet footer link that exists
    // on every dialog: with no installer the section would otherwise offer
    // nothing at all.
    const section = screen.getByRole("region", { name: "Desktop app" });
    const links = within(section).getAllByRole("link", { name: "All downloads and versions" });
    expect(links.length).toBe(1);
    const link = links[0];
    if (!link) throw new Error("no releases link in the primary section");
    expect(link.getAttribute("href")).toBe(releases);
    expect(link.getAttribute("target")).toBe("_blank");
    expect(link.getAttribute("rel")).toBe("noopener noreferrer");
    // The footer would repeat the same control on one screen, so the releases
    // page appears exactly once in the whole dialog.
    expect(screen.getAllByRole("link", { name: "All downloads and versions" }).length).toBe(1);
  });

  it("does not repeat the releases link in the footer when only the other desktop platform has an installer", () => {
    const releases = "https://github.com/suraciii/neha/releases";
    const windows =
      "https://github.com/suraciii/neha/releases/download/v2026.12.1/Neha-Setup-2026.12.1.exe";
    renderDialog({
      env: macEnv(),
      downloads: {
        downloads: { source: "official", windows_x64: windows, releases_url: releases },
        disabled: false,
      },
    });

    const section = screen.getByRole("region", { name: "Desktop app" });
    expect(
      within(section).getAllByRole("link", { name: "All downloads and versions" }).length,
    ).toBe(1);
    expect(screen.getAllByRole("link", { name: "All downloads and versions" }).length).toBe(1);
  });
});

describe("the other-devices block is drawn once", () => {
  it("does not repeat the block under a browser primary", () => {
    renderDialog({
      env: macEnv(),
      downloads: { downloads: null, disabled: true },
    });

    expect(screen.getAllByText("Other devices").length).toBe(1);
    expect(document.querySelectorAll("#get-apps-other-title").length).toBeLessThanOrEqual(1);
  });

  it("keeps one Android download in the desktop shell and keeps its code there", () => {
    renderDialog({
      env: desktopShellEnv(),
      downloads: {
        downloads: {
          source: "hosted",
          android_apk: APK,
          android_qr_url: "https://neha.example.com/downloads/android",
        },
        disabled: false,
      },
    });

    expect(screen.getAllByRole("link", { name: "Download the Android app" }).length).toBe(1);
    expect(screen.getByRole("img", { name: "Scan to download the Android app" })).toBeTruthy();
  });
});

describe("the Android pairing step", () => {
  it("never draws a scan code on the phone's own screen", () => {
    renderDialog({
      env: androidEnv(),
      deployment: {
        deployment_mode: "cluster",
        address_mode: "subdomain",
        root_origin: "https://neha.example.com",
        connect_enabled: false,
      },
      location: HTTPS,
      downloads: { downloads: { source: "hosted", android_apk: APK }, disabled: false },
    });

    expect(
      screen.getByText(
        "After installing, scan this deployment address to add every Space at once.",
      ),
    ).toBeTruthy();
    expect(screen.queryByRole("img", { name: "Scan to open this deployment" })).toBeNull();
    // The address is still copyable.
    expect(screen.getAllByText("https://neha.example.com").length).toBeGreaterThan(0);
  });

  it("gives a computer reader both the Android download code and the pairing step", () => {
    renderDialog({
      env: macEnv(),
      deployment: {
        deployment_mode: "cluster",
        address_mode: "subdomain",
        root_origin: "https://neha.example.com",
        connect_enabled: false,
      },
      location: HTTPS,
      downloads: {
        downloads: {
          source: "hosted",
          android_apk: APK,
          android_qr_url: "https://neha.example.com/downloads/android",
        },
        disabled: false,
      },
    });

    // The download code for the phone, and the deployment address code it
    // scans after installing.
    expect(screen.getByRole("img", { name: "Scan to download the Android app" })).toBeTruthy();
    expect(screen.getByRole("img", { name: "Scan to open this deployment" })).toBeTruthy();
    expect(screen.getAllByText("https://neha.example.com").length).toBeGreaterThan(0);
  });
});

describe("the other-device links", () => {
  it("offers the Apple Silicon Mac installer to a Windows reader on an intranet deployment", () => {
    renderDialog({
      env: clientEnvironmentFrom({
        userAgent:
          "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/128.0.0.0 Safari/537.36",
        navigatorPlatform: "Win32",
        maxTouchPoints: 0,
        standalone: false,
        desktopShell: false,
      }),
      downloads: {
        downloads: {
          source: "hosted",
          macos_arm64: "https://neha.example.com/downloads/Neha-2026.12.1-mac-arm64.dmg",
          windows_x64: "https://neha.example.com/downloads/Neha-Setup-2026.12.1.exe",
        },
        disabled: false,
      },
    });

    expect(screen.getByRole("link", { name: "Apple Silicon version" })).toBeTruthy();
  });
});

describe("desktop and installed-PWA browser guidance", () => {
  it("wires one-tap install on desktop Chrome and switches to installed state on appinstalled", async () => {
    installPromptCapture(window);
    const event = offerInstall();
    renderDialog({
      env: macEnv(),
      downloads: { downloads: null, disabled: true },
    });

    const install = screen.getByRole("button", { name: "Install as app" });
    fireEvent.click(install);
    expect(event.prompt).toHaveBeenCalledOnce();

    window.dispatchEvent(new Event("appinstalled"));
    await vi.waitFor(() =>
      expect(screen.getByText("This Space is already installed as an app.")).toBeTruthy(),
    );
    expect(screen.queryByRole("button", { name: "Install as app" })).toBeNull();
  });

  it("never prompts to install again when already running as a standalone PWA", () => {
    renderDialog({
      env: clientEnvironmentFrom({
        userAgent: MAC_UA,
        navigatorPlatform: "MacIntel",
        maxTouchPoints: 0,
        standalone: true,
        desktopShell: false,
      }),
      downloads: { downloads: null, disabled: true },
    });

    expect(screen.getByText("Installed as an app")).toBeTruthy();
    expect(screen.getByText("This Space is already installed as an app.")).toBeTruthy();
    expect(screen.queryByText("Install this page as an app")).toBeNull();
  });

  it("hides Android APK pairing instructions when no APK is offered, and notes standalone state", () => {
    renderDialog({
      env: clientEnvironmentFrom({
        userAgent: ANDROID_UA,
        navigatorPlatform: "Linux armv8l",
        maxTouchPoints: 5,
        standalone: true,
        desktopShell: false,
      }),
      downloads: { downloads: null, disabled: true },
    });

    expect(screen.getByText("This Space is already installed as an app.")).toBeTruthy();
    expect(screen.queryByText(/After installing, pair/)).toBeNull();
  });

  it("explains the HTTPS requirement on plain-HTTP Android when no APK is offered", () => {
    renderDialog({
      env: androidEnv(),
      location: { origin: "http://192.168.1.10:7337", protocol: "http:", hostname: "192.168.1.10" },
      downloads: { downloads: null, disabled: true },
    });

    expect(screen.getByText("Installing as an app needs an HTTPS connection.")).toBeTruthy();
    expect(screen.queryByText(/After installing, pair/)).toBeNull();
  });
  it("renders desktop-friendly iOS and Android cards when initialPlatform is chosen from a computer", () => {
    const first = renderDialog({
      env: macEnv(),
      initialPlatform: "ios",
      downloads: { downloads: { source: "hosted", android_apk: APK }, disabled: false },
    });
    expect(screen.getByRole("img", { name: "Scan to open on your phone" })).toBeTruthy();
    expect(screen.queryByText("Tap the Share button at the bottom of the browser.")).toBeNull();
    first.unmount();

    renderDialog({
      env: macEnv(),
      initialPlatform: "android",
      downloads: {
        downloads: {
          source: "hosted",
          android_apk: APK,
          android_qr_url: "https://neha.example.com/downloads/android",
        },
        disabled: false,
      },
    });
    expect(screen.getByRole("link", { name: "Download the Android app" })).toBeTruthy();
    expect(screen.getByRole("img", { name: "Scan to download the Android app" })).toBeTruthy();
    expect(screen.queryByText("In the browser menu, choose Add to Home Screen.")).toBeNull();
  });

  it("preserves the full invitation URL including its fragment when copying from an in-app browser", () => {
    const inviteHref = "https://neha.example/space-invite#space-secret";
    renderDialog({
      env: clientEnvironmentFrom({
        userAgent: `${ANDROID_UA} MicroMessenger/8.0.50`,
        navigatorPlatform: "Linux armv8l",
        maxTouchPoints: 5,
        standalone: false,
        desktopShell: false,
      }),
      location: {
        origin: "https://neha.example",
        protocol: "https:",
        hostname: "neha.example",
        href: inviteHref,
      },
      downloads: { downloads: null, disabled: false },
    });

    expect(screen.getByText(inviteHref)).toBeTruthy();
  });
});

describe("multi-Space Console root browser URLs", () => {
  const subdomainDeployment: GetAppsDialogProps["deployment"] = {
    deployment_mode: "cluster",
    address_mode: "subdomain",
    root_origin: "https://neha.example.com/",
    connect_enabled: false,
  };

  it("appends /console to browser copyable URLs on the Console root across iOS, Android in-app, and OtherDevices", () => {
    // 1. iOS non-Safari primary block (IosOtherGuide)
    renderDialog({
      deployment: subdomainDeployment,
      env: clientEnvironmentFrom({
        userAgent:
          "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) CriOS/128.0.6613.98 Mobile/15E148 Safari/604.1",
        navigatorPlatform: "iPhone",
        maxTouchPoints: 5,
        standalone: false,
        desktopShell: false,
      }),
    });
    expect(screen.getByText("https://neha.example.com/console")).toBeTruthy();
    cleanup();

    // 2. Android in-app browser fallback (AndroidGuide)
    renderDialog({
      deployment: subdomainDeployment,
      env: clientEnvironmentFrom({
        userAgent:
          "Mozilla/5.0 (Linux; Android 14; Pixel 8 Build/UQ1A; wv) AppleWebKit/537.36 (KHTML, like Gecko) Version/4.0 Chrome/126.0.0.0 Mobile Safari/537.36 MicroMessenger/8.0.49",
        navigatorPlatform: "Linux armv8l",
        maxTouchPoints: 5,
        standalone: false,
        desktopShell: false,
      }),
    });
    expect(screen.getByText("https://neha.example.com/console")).toBeTruthy();
    cleanup();

    // 3. Desktop OtherDevices iOS copy URL gets /console while Android pairing keeps bare root origin
    renderDialog({
      deployment: subdomainDeployment,
      env: macEnv(),
      downloads: { downloads: { source: "hosted", android_apk: APK }, disabled: false },
    });
    expect(screen.getByText("https://neha.example.com/console")).toBeTruthy();
    expect(screen.getByText("https://neha.example.com")).toBeTruthy();
    cleanup();

    // 4. Space subdomain does NOT append /console
    renderDialog({
      deployment: subdomainDeployment,
      location: {
        origin: "https://alice.neha.example.com",
        protocol: "https:",
        hostname: "alice.neha.example.com",
      },
      env: clientEnvironmentFrom({
        userAgent:
          "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) CriOS/128.0.6613.98 Mobile/15E148 Safari/604.1",
        navigatorPlatform: "iPhone",
        maxTouchPoints: 5,
        standalone: false,
        desktopShell: false,
      }),
    });
    expect(screen.getByText("https://alice.neha.example.com")).toBeTruthy();
    expect(screen.queryByText("https://alice.neha.example.com/console")).toBeNull();
  });
});
