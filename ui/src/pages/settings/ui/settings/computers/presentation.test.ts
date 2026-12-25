import { describe, expect, it } from "vitest";

import type { AppDownloadState, ClientDownloadsView } from "@/shared/client-apps";
import { type ClientEnvironment, clientEnvironmentFrom } from "@/shared/lib/browser";
import { desktopInstallOffer, downloadLabel, releasesPageHref } from "./presentation";

const FULL: ClientDownloadsView = {
  source: "hosted",
  version: "2026.12.1",
  releases_url: "https://neha.example.com/downloads/releases",
  macos_arm64: "https://neha.example.com/downloads/Neha-2026.12.1-mac-arm64.dmg",
  macos_x64: "https://neha.example.com/downloads/Neha-2026.12.1-mac-x64.dmg",
  windows_x64: "https://neha.example.com/downloads/Neha-Setup-2026.12.1.exe",
  android_apk: "https://neha.example.com/downloads/Neha-2026.12.1-release.apk",
};

const PAGE_ONLY: ClientDownloadsView = {
  source: "official",
  releases_url: "https://github.com/suraciii/neha/releases",
};

const downloads = (view: ClientDownloadsView | null, disabled = false): AppDownloadState => ({
  downloads: view,
  disabled,
});

function browser(userAgent: string, options: { desktopShell?: boolean } = {}): ClientEnvironment {
  return clientEnvironmentFrom({
    userAgent,
    navigatorPlatform: /Macintosh/.test(userAgent)
      ? "MacIntel"
      : /Windows/.test(userAgent)
        ? "Win32"
        : "Linux x86_64",
    maxTouchPoints: 0,
    standalone: false,
    desktopShell: options.desktopShell ?? false,
  });
}

const MAC =
  "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Safari/605.1.15";
const WINDOWS =
  "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36";
const LINUX = "Mozilla/5.0 (X11; Linux x86_64; rv:128.0) Gecko/20100101 Firefox/128.0";
const SHELL =
  "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Neha/2026.12.1 Chrome/126.0.0.0 Electron/31.0.0 Safari/537.36";

describe("the desktop installer the Add Computer page offers", () => {
  it("hands a Mac the package for its architecture with the other one beside it", () => {
    expect(
      desktopInstallOffer({ env: browser(MAC), downloads: downloads(FULL), macArchitecture: null }),
    ).toEqual({
      package: {
        platform: "macos",
        primary: { label: "apple-silicon", href: FULL.macos_arm64 },
        secondary: { label: "intel", href: FULL.macos_x64 },
      },
      releases: FULL.releases_url,
    });
    expect(
      desktopInstallOffer({ env: browser(MAC), downloads: downloads(FULL), macArchitecture: "x64" })
        .package,
    ).toMatchObject({ primary: { label: "intel" }, secondary: { label: "apple-silicon" } });
    // Safari names no architecture and publishes one package: it is the primary.
    const armOnly = { ...FULL, macos_x64: undefined };
    expect(
      desktopInstallOffer({
        env: browser(MAC),
        downloads: downloads(armOnly),
        macArchitecture: "x64",
      }).package,
    ).toEqual({
      platform: "macos",
      primary: { label: "apple-silicon", href: FULL.macos_arm64 },
      secondary: null,
    });
  });

  it("hands a PC the Windows installer, and no platform a package it cannot run", () => {
    expect(
      desktopInstallOffer({
        env: browser(WINDOWS),
        downloads: downloads(FULL),
        macArchitecture: null,
      }).package,
    ).toEqual({
      platform: "windows",
      primary: { label: "windows", href: FULL.windows_x64 },
      secondary: null,
    });
    expect(
      desktopInstallOffer({
        env: browser(LINUX),
        downloads: downloads(FULL),
        macArchitecture: null,
      }).package,
    ).toBeNull();
  });

  it("never offers the Desktop app its own installer, even from a Console view without the bridge", () => {
    const offer = desktopInstallOffer({
      env: browser(SHELL),
      downloads: downloads(FULL),
      macArchitecture: null,
    });
    expect(offer.package).toBeNull();
    // Nor a releases page that would only repeat the app the reader is in.
    expect(offer.releases).toBeNull();
  });

  it("falls back to the releases page, and to nothing at all once downloads are off", () => {
    const linux = browser(LINUX);
    expect(
      desktopInstallOffer({ env: linux, downloads: downloads(PAGE_ONLY), macArchitecture: null }),
    ).toEqual({
      package: null,
      releases: PAGE_ONLY.releases_url,
    });
    // An N-1 server sends nothing: the official page remains.
    expect(
      desktopInstallOffer({ env: linux, downloads: downloads(null), macArchitecture: null })
        .releases,
    ).toBe("https://github.com/suraciii/neha/releases");
    const off = downloads(FULL, true);
    expect(desktopInstallOffer({ env: linux, downloads: off, macArchitecture: null })).toEqual({
      package: null,
      releases: null,
    });
    expect(
      desktopInstallOffer({ env: browser(MAC), downloads: off, macArchitecture: null }),
    ).toEqual({
      package: null,
      releases: null,
    });
  });

  it("names the command line's releases page, and nothing once downloads are off", () => {
    expect(releasesPageHref(downloads(FULL))).toBe(FULL.releases_url);
    expect(releasesPageHref(downloads(null))).toBe("https://github.com/suraciii/neha/releases");
    expect(releasesPageHref(downloads(FULL, true))).toBeNull();
  });

  it("labels each installer link in the reader's words", () => {
    expect(downloadLabel({ label: "apple-silicon", href: "" })).toBe("clientApps.macos.silicon");
    expect(downloadLabel({ label: "intel", href: "" })).toBe("clientApps.macos.intel");
    expect(downloadLabel({ label: "windows", href: "" })).toBe("clientApps.windows.download");
    expect(downloadLabel({ label: "releases", href: "" })).toBe("clientApps.releases");
  });
});
