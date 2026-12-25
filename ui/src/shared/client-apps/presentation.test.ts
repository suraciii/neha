import { describe, expect, it } from "vitest";

import { type ClientEnvironment, clientEnvironmentFrom } from "@/shared/lib/browser";
import type { AppDownloadState, ClientDownloadsView } from "./model";
import {
  androidDownloadLink,
  getAppsEntry,
  hasDesktopOffer,
  loginPlatformEntries,
  macDownloadLinks,
  releasesLink,
  resolveAppGuide,
  windowsDownloadLink,
} from "./presentation";

const FULL: ClientDownloadsView = {
  source: "hosted",
  version: "2026.12.1",
  releases_url: "https://neha.example.com/downloads/",
  macos_arm64: "https://neha.example.com/downloads/Neha-2026.12.1-mac-arm64.dmg",
  macos_x64: "https://neha.example.com/downloads/Neha-2026.12.1-mac-x64.dmg",
  windows_x64: "https://neha.example.com/downloads/Neha-Setup-2026.12.1.exe",
  android_apk: "https://neha.example.com/downloads/Neha-2026.12.1-release.apk",
  android_qr_url: "https://neha.example.com/downloads/android",
};

const APK_ONLY: ClientDownloadsView = {
  source: "hosted",
  android_apk: "https://neha.example.com/downloads/Neha-2026.12.1-release.apk",
};

const UA = {
  iosSafari:
    "Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Mobile/15E148 Safari/604.1",
  iosWechat:
    "Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148 MicroMessenger/8.0.49",
  androidChrome:
    "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Mobile Safari/537.36",
  androidWechat:
    "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Mobile Safari/537.36 MicroMessenger/8.0.49",
  nehaAndroid:
    "Mozilla/5.0 (Linux; Android 14; Pixel 8; wv) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Mobile Safari/537.36 NehaAndroid/2026.12.1",
  macChrome:
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36",
  windowsEdge:
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36 Edg/126.0.0.0",
  desktopShell:
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Neha/2026.12.1 Chrome/126.0.0.0 Electron/31.0.0 Safari/537.36",
  linux: "Mozilla/5.0 (X11; Linux x86_64; rv:128.0) Gecko/20100101 Firefox/128.0",
  playstation: "Mozilla/5.0 (PlayStation; PlayStation 5/9.60)",
} as const;

function env(
  userAgent: string,
  options: { standalone?: boolean; desktopShell?: boolean } = {},
): ClientEnvironment {
  const platform = /iPhone/.test(userAgent)
    ? "iPhone"
    : /Macintosh|PlayStation/.test(userAgent)
      ? "MacIntel"
      : "Win32";
  return clientEnvironmentFrom({
    userAgent,
    navigatorPlatform: platform,
    maxTouchPoints: /iPhone/.test(userAgent) ? 5 : 0,
    standalone: options.standalone ?? false,
    desktopShell: options.desktopShell ?? false,
  });
}

const at = (origin: string) => {
  const url = new URL(origin);
  return { origin, protocol: url.protocol, hostname: url.hostname };
};

const HOSTED_SINGLE = {
  deployment_mode: "standalone",
  address_mode: "single_origin",
  root_origin: "https://neha.example.com",
  connect_enabled: true,
} as const;

const downloads = (view: ClientDownloadsView | null, disabled = false): AppDownloadState => ({
  downloads: view,
  disabled,
});

describe("the primary block by device and shell", () => {
  it("is the iOS Home Screen guidance for Safari, the installed state, and the Safari detour", () => {
    const common = {
      deployment: HOSTED_SINGLE,
      downloads: downloads(FULL),
      location: at("https://neha.example.com"),
    };
    expect(resolveAppGuide({ ...common, env: env(UA.iosSafari) }).branch).toBe("ios-safari");
    expect(resolveAppGuide({ ...common, env: env(UA.iosWechat) }).branch).toBe("ios-other");
    expect(
      resolveAppGuide({ ...common, env: env(UA.iosSafari, { standalone: true }) }).branch,
    ).toBe("ios-installed");
  });

  it("is the desktop download on a Mac or a PC, never inside the Desktop app", () => {
    const common = {
      deployment: HOSTED_SINGLE,
      downloads: downloads(FULL),
      location: at("https://neha.example.com"),
    };
    expect(resolveAppGuide({ ...common, env: env(UA.macChrome) }).branch).toBe("macos");
    expect(resolveAppGuide({ ...common, env: env(UA.windowsEdge) }).branch).toBe("windows");
    expect(
      resolveAppGuide({ ...common, env: env(UA.desktopShell, { desktopShell: true }) }).branch,
    ).toBe("desktop-shell");
    // A Console view in the shell has no bridge; Electron in the user agent still counts.
    expect(resolveAppGuide({ ...common, env: env(UA.desktopShell) }).branch).toBe("desktop-shell");
  });

  it("is the Android download in a system browser, the open-in-browser detour in an in-app browser, and no APK inside the Android app", () => {
    const common = {
      deployment: HOSTED_SINGLE,
      downloads: downloads(FULL),
      location: at("https://neha.example.com"),
    };
    expect(resolveAppGuide({ ...common, env: env(UA.androidChrome) }).branch).toBe(
      "android-browser",
    );
    expect(resolveAppGuide({ ...common, env: env(UA.androidWechat) }).branch).toBe("android-inapp");
    expect(resolveAppGuide({ ...common, env: env(UA.nehaAndroid) }).branch).toBe("android-shell");
  });

  it("offers no desktop package on Linux or an unknown platform", () => {
    const common = {
      deployment: HOSTED_SINGLE,
      downloads: downloads(FULL),
      location: at("https://neha.example.com"),
    };
    expect(resolveAppGuide({ ...common, env: env(UA.linux) }).branch).toBe("linux");
    expect(resolveAppGuide({ ...common, env: env(UA.playstation) }).branch).toBe("other");
  });
});

describe("the other devices under the primary block", () => {
  const location = at("https://neha.example.com");

  it("lists the desktop apps and Android under an iOS primary, and nothing native when downloads are off", () => {
    expect(
      resolveAppGuide({
        env: env(UA.iosSafari),
        deployment: HOSTED_SINGLE,
        downloads: downloads(FULL),
        location,
      }).others,
    ).toEqual(["android", "macos", "windows"]);
    expect(
      resolveAppGuide({
        env: env(UA.iosSafari),
        deployment: HOSTED_SINGLE,
        downloads: downloads(FULL, true),
        location,
      }).others,
    ).toEqual([]);
  });

  it("puts Android first under a desktop primary and names the other desktop once", () => {
    const common = { deployment: HOSTED_SINGLE, downloads: downloads(FULL), location };
    expect(resolveAppGuide({ ...common, env: env(UA.macChrome) }).others).toEqual([
      "android",
      "windows",
      "ios",
    ]);
    expect(resolveAppGuide({ ...common, env: env(UA.windowsEdge) }).others).toEqual([
      "android",
      "macos",
      "ios",
    ]);
  });

  it("keeps the phone from scanning its own screen", () => {
    const common = { deployment: HOSTED_SINGLE, downloads: downloads(FULL), location };
    expect(resolveAppGuide({ ...common, env: env(UA.androidChrome) }).others).toEqual([
      "macos",
      "windows",
    ]);
    expect(resolveAppGuide({ ...common, env: env(UA.androidWechat) }).others).toEqual([
      "macos",
      "windows",
    ]);
    expect(resolveAppGuide({ ...common, env: env(UA.nehaAndroid) }).others).toEqual([
      "macos",
      "windows",
      "ios",
    ]);
  });

  it("lists only the devices the Operator's source has something for", () => {
    const guide = resolveAppGuide({
      env: env(UA.iosSafari),
      deployment: HOSTED_SINGLE,
      downloads: downloads(APK_ONLY),
      location,
    });
    expect(guide.others).toEqual(["android"]);
    expect(
      resolveAppGuide({
        env: env(UA.desktopShell, { desktopShell: true }),
        deployment: HOSTED_SINGLE,
        downloads: downloads(APK_ONLY),
        location,
      }).others,
    ).toEqual(["ios"]);
    // An N-1 server: only the releases page. No device has a download of its
    // own, so no empty "Windows" heading is listed; the releases page itself
    // is the footer link.
    expect(
      resolveAppGuide({
        env: env(UA.iosSafari),
        deployment: HOSTED_SINGLE,
        downloads: downloads(null),
        location,
      }).others,
    ).toEqual([]);
  });

  it("names the Console root and the Deployment address a phone scans there", () => {
    const subdomain = {
      deployment_mode: "cluster",
      address_mode: "subdomain",
      root_origin: "https://neha.example.com",
    } as const;
    const space = resolveAppGuide({
      env: env(UA.macChrome),
      deployment: subdomain,
      downloads: downloads(FULL),
      location: at("https://alice.neha.example.com"),
    });
    expect(space.consoleRoot).toBe(false);
    // The code adds every Space at once, so it is the deployment root even on
    // one Space's own page.
    expect(space.deploymentAddress).toBe("https://neha.example.com");

    const root = resolveAppGuide({
      env: env(UA.macChrome),
      deployment: subdomain,
      downloads: downloads(FULL),
      location,
    });
    expect(root.consoleRoot).toBe(true);
    expect(root.deploymentAddress).toBe("https://neha.example.com");

    const rootWithTrailingSlash = resolveAppGuide({
      env: env(UA.macChrome),
      deployment: { ...subdomain, root_origin: "https://neha.example.com/" },
      downloads: downloads(FULL),
      location,
    });
    expect(rootWithTrailingSlash.consoleRoot).toBe(true);

    const paired = resolveAppGuide({
      env: env(UA.macChrome),
      deployment: { ...subdomain, connect_enabled: true },
      downloads: downloads(FULL),
      location,
    });
    expect(paired.deploymentAddress).toBeNull();
  });

  it("offers the browser alternative only under a desktop primary on HTTPS outside an installed app", () => {
    const common = { deployment: HOSTED_SINGLE, downloads: downloads(FULL) };
    expect(
      resolveAppGuide({ ...common, env: env(UA.macChrome), location }).showBrowserAlternative,
    ).toBe(true);
    expect(
      resolveAppGuide({
        ...common,
        env: env(UA.macChrome, { standalone: true }),
        location,
      }).showBrowserAlternative,
    ).toBe(false);
    expect(
      resolveAppGuide({ ...common, env: env(UA.iosSafari), location }).showBrowserAlternative,
    ).toBe(false);
    expect(
      resolveAppGuide({
        ...common,
        env: env(UA.macChrome),
        location: at("http://neha.lan"),
      }).showBrowserAlternative,
    ).toBe(false);
  });
});

describe("the download links", () => {
  it("puts the reader's Mac architecture first and keeps the other one beside it", () => {
    expect(macDownloadLinks(FULL, null)).toMatchObject({
      primary: { label: "apple-silicon", href: FULL.macos_arm64 },
      secondary: { label: "intel", href: FULL.macos_x64 },
    });
    expect(macDownloadLinks(FULL, "x64")).toMatchObject({
      primary: { label: "intel", href: FULL.macos_x64 },
      secondary: { label: "apple-silicon", href: FULL.macos_arm64 },
    });
    // Only one package published: it is the primary whatever the architecture says.
    const armOnly = { ...FULL, macos_x64: undefined };
    expect(macDownloadLinks(armOnly, "x64")).toEqual({
      primary: { label: "apple-silicon", href: FULL.macos_arm64 },
      secondary: null,
    });
    expect(macDownloadLinks(APK_ONLY, null)).toBeNull();
  });

  it("falls back to the compact redirect for an Android download and names the releases page", () => {
    expect(androidDownloadLink(FULL)?.href).toBe(FULL.android_apk);
    expect(
      androidDownloadLink({ ...APK_ONLY, android_qr_url: "https://neha.example.com/d/android" })
        ?.href,
    ).toBe(APK_ONLY.android_apk);
    expect(
      androidDownloadLink({ source: "official", android_qr_url: "https://x.example/a" })?.href,
    ).toBe("https://x.example/a");
    expect(windowsDownloadLink(FULL)?.href).toBe(FULL.windows_x64);
    expect(windowsDownloadLink(APK_ONLY)).toBeNull();
    expect(releasesLink(FULL)?.href).toBe(FULL.releases_url);
    expect(releasesLink(APK_ONLY)).toBeNull();
  });

  it("counts the releases page as a desktop offer when the platform has no package", () => {
    const pageOnly: ClientDownloadsView = {
      source: "official",
      releases_url: "https://github.com/suraciii/neha/releases",
    };
    expect(hasDesktopOffer(pageOnly, "macos")).toBe(true);
    expect(hasDesktopOffer(pageOnly, "windows")).toBe(true);
    expect(hasDesktopOffer(APK_ONLY, "windows")).toBe(false);
    expect(hasDesktopOffer(null, "macos")).toBe(false);
  });
});

describe("the entry that opens the dialog", () => {
  const https = at("https://neha.example.com");
  const lan = at("http://192.168.1.10:7337");
  const entry = (
    userAgent: string,
    state: AppDownloadState,
    location = https,
    options: { standalone?: boolean; desktopShell?: boolean } = {},
  ) =>
    getAppsEntry(
      env(userAgent, options),
      resolveAppGuide({
        env: env(userAgent, options),
        deployment: HOSTED_SINGLE,
        downloads: state,
        location,
      }),
    );
  const GET = { label: "clientApps.title", icon: "app-download" };
  const MOBILE = { label: "clientApps.mobile", icon: "smartphone" };
  const HOME_SCREEN = { label: "clientApps.ios.safariTitle", icon: "share-ios" };

  it("offers nothing inside the Android app, and only the Android installer inside the Desktop app", () => {
    expect(entry(UA.nehaAndroid, downloads(FULL))).toBeNull();
    const shell = { desktopShell: true };
    expect(entry(UA.desktopShell, downloads(FULL), https, shell)).toEqual(MOBILE);
    expect(entry(UA.desktopShell, downloads(APK_ONLY), https, shell)).toEqual(MOBILE);
    // A mirror that publishes no APK and no compact redirect leaves the shell nothing to say.
    const noAndroid: ClientDownloadsView = {
      ...FULL,
      android_apk: undefined,
      android_qr_url: undefined,
    };
    expect(entry(UA.desktopShell, downloads(noAndroid), https, shell)).toBeNull();
    expect(entry(UA.desktopShell, downloads(FULL, true), https, shell)).toBeNull();
  });

  it("names the Home Screen step for iOS Safari until the page is installed", () => {
    expect(entry(UA.iosSafari, downloads(FULL))).toEqual(HOME_SCREEN);
    // An in-app browser still gets the Safari detour, so the entry stays.
    expect(entry(UA.iosWechat, downloads(FULL))).toEqual(HOME_SCREEN);
    // Once on the Home Screen the entry is about the other devices only.
    expect(entry(UA.iosSafari, downloads(FULL), https, { standalone: true })).toEqual(GET);
    expect(entry(UA.iosSafari, downloads(FULL, true), https, { standalone: true })).toBeNull();
  });

  it("stays for an installer or an installable page, and goes when neither is left", () => {
    expect(entry(UA.androidChrome, downloads(FULL))).toEqual(GET);
    expect(entry(UA.linux, downloads(FULL))).toEqual(GET);
    // No package at all on HTTPS: the page itself can still be installed as an app.
    expect(entry(UA.linux, downloads(null))).toEqual(GET);
    expect(entry(UA.androidChrome, downloads(FULL, true))).toEqual(GET);
    // Downloads off on plain HTTP: nothing native, and no browser install either.
    expect(entry(UA.linux, downloads(FULL, true), lan)).toBeNull();
    expect(entry(UA.androidChrome, downloads(FULL, true), lan)).toBeNull();
    // An installed app on plain HTTP or HTTPS with downloads off has nothing left to add.
    expect(entry(UA.linux, downloads(FULL, true), lan, { standalone: true })).toBeNull();
    expect(entry(UA.androidChrome, downloads(FULL, true), https, { standalone: true })).toBeNull();
    expect(entry(UA.macChrome, downloads(FULL, true), https, { standalone: true })).toBeNull();
  });

  it("keeps the entry for a releases page alone, on any connection", () => {
    const pageOnly: ClientDownloadsView = {
      source: "official",
      releases_url: "https://github.com/suraciii/neha/releases",
    };
    // An N-1 server or a dev build names only its releases page; the reader
    // still has somewhere to go, so the entry stays on plain HTTP too.
    expect(entry(UA.macChrome, downloads(pageOnly), lan)).toEqual(GET);
    expect(entry(UA.macChrome, downloads(pageOnly))).toEqual(GET);
    // Downloads off leaves no page either.
    expect(entry(UA.macChrome, downloads(pageOnly, true), lan)).toBeNull();
  });
});

describe("login platform icons and explicit platform focus", () => {
  const https = at("https://neha.example.com");
  const loopback = at("http://127.0.0.1:7337");

  it("lists only platforms the deployment serves, omitting iOS on loopback and desktop inside the desktop shell", () => {
    expect(
      loginPlatformEntries(downloads(FULL), https, env(UA.macChrome)).map((e) => e.platform),
    ).toEqual(["macos", "windows", "android", "ios"]);
    expect(
      loginPlatformEntries(downloads(FULL), loopback, env(UA.macChrome)).map((e) => e.platform),
    ).toEqual(["macos", "windows", "android"]);
    expect(
      loginPlatformEntries(
        downloads(FULL),
        https,
        env(UA.desktopShell, { desktopShell: true }),
      ).map((e) => e.platform),
    ).toEqual(["android", "ios"]);
    expect(loginPlatformEntries(downloads(FULL), https, env(UA.nehaAndroid))).toEqual([]);
    // Releases page alone or downloads off falls back to the single text link.
    expect(
      loginPlatformEntries(
        downloads({
          source: "official",
          releases_url: "https://github.com/suraciii/neha/releases",
        }),
        https,
        env(UA.macChrome),
      ),
    ).toEqual([]);
    expect(loginPlatformEntries(downloads(FULL, true), https, env(UA.macChrome))).toEqual([]);
  });

  it("uses desktop-friendly iOS and Android branches when picked from a computer", () => {
    const iosPicked = resolveAppGuide({
      env: env(UA.macChrome),
      deployment: HOSTED_SINGLE,
      downloads: downloads(FULL),
      location: https,
      initialPlatform: "ios",
    });
    expect(iosPicked.branch).toBe("ios-desktop");
    expect(iosPicked.others).toEqual(["android", "macos", "windows"]);

    const androidPicked = resolveAppGuide({
      env: env(UA.macChrome),
      deployment: HOSTED_SINGLE,
      downloads: downloads(FULL),
      location: https,
      initialPlatform: "android",
    });
    expect(androidPicked.branch).toBe("android-desktop");
    expect(androidPicked.others).toEqual(["macos", "windows", "ios"]);

    const windowsPicked = resolveAppGuide({
      env: env(UA.macChrome),
      deployment: HOSTED_SINGLE,
      downloads: downloads(FULL),
      location: https,
      initialPlatform: "windows",
    });
    expect(windowsPicked.branch).toBe("windows");
    expect(windowsPicked.others).toEqual(["android", "macos", "ios"]);
  });
});

describe("a desktop browser with no desktop package", () => {
  it("falls back to the browser branch instead of an empty desktop card", () => {
    // MODE=off: no package and no releases page at all.
    const off = { deployment: HOSTED_SINGLE, location, downloads: downloads(FULL, true) };
    for (const ua of [UA.macChrome, UA.windowsEdge] as const) {
      const guide = resolveAppGuide({ ...off, env: env(ua) });
      expect(guide.branch).toBe("other");
      // The browser alternative is the primary block itself, so the quiet
      // duplicate below it is gone.
      expect(guide.showBrowserAlternative).toBe(false);
    }
    // A Hosted directory that serves only the APK: a macOS reader has no
    // desktop package either.
    expect(
      resolveAppGuide({
        deployment: HOSTED_SINGLE,
        location,
        downloads: downloads(APK_ONLY),
        env: env(UA.macChrome),
      }).branch,
    ).toBe("other");
  });

  it("keeps the desktop branch when the platform's own package exists", () => {
    expect(
      resolveAppGuide({
        deployment: HOSTED_SINGLE,
        location,
        downloads: downloads(FULL),
        env: env(UA.macChrome),
      }).branch,
    ).toBe("macos");
    expect(
      resolveAppGuide({
        deployment: HOSTED_SINGLE,
        location,
        downloads: downloads(FULL),
        env: env(UA.windowsEdge),
      }).branch,
    ).toBe("windows");
    // A macOS reader on an APK-only directory has no macOS package either.
    expect(
      resolveAppGuide({
        deployment: HOSTED_SINGLE,
        location,
        downloads: downloads(APK_ONLY),
        env: env(UA.macChrome),
      }).branch,
    ).toBe("other");
    // Windows is unaffected by a macOS-only directory.
    const macOnly: ClientDownloadsView = {
      source: "hosted",
      macos_arm64: "https://neha.example.com/downloads/Neha-2026.12.1-mac-arm64.dmg",
    };
    expect(
      resolveAppGuide({
        deployment: HOSTED_SINGLE,
        location,
        downloads: downloads(macOnly),
        env: env(UA.windowsEdge),
      }).branch,
    ).toBe("other");
  });
});
