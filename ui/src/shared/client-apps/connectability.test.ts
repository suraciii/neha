import { describe, expect, it } from "vitest";

import { resolveAppConnectability } from "./connectability";
import type { AppDownloadState, ClientDownloadsView } from "./model";

const HOSTED: ClientDownloadsView = {
  source: "hosted",
  version: "2026.12.1",
  releases_url: "https://neha.example.com/downloads/",
  macos_arm64: "https://neha.example.com/downloads/Neha-2026.12.1-mac-arm64.dmg",
  windows_x64: "https://neha.example.com/downloads/Neha-Setup-2026.12.1.exe",
  android_apk: "https://neha.example.com/downloads/Neha-2026.12.1-release.apk",
  android_qr_url: "https://neha.example.com/downloads/android",
};

const OFFICIAL: ClientDownloadsView = {
  source: "official",
  releases_url: "https://github.com/suraciii/neha/releases/tag/v2026.12.1",
  android_apk:
    "https://github.com/suraciii/neha/releases/download/v2026.12.1/Neha-2026.12.1-release.apk",
};

const at = (origin: string) => {
  const url = new URL(origin);
  return { origin, protocol: url.protocol, hostname: url.hostname };
};

const downloads = (view: ClientDownloadsView | null, disabled = false): AppDownloadState => ({
  downloads: view,
  disabled,
});

describe("Hosted Deployments", () => {
  it("hands a single-origin Space to both clients and pairs the phone in Settings", () => {
    expect(
      resolveAppConnectability({
        deployment: {
          deployment_mode: "standalone",
          address_mode: "single_origin",
          root_origin: "https://neha.example.com",
          connect_enabled: true,
        },
        downloads: downloads(HOSTED),
        location: at("https://neha.example.com"),
        standalone: false,
      }),
    ).toEqual({
      desktopTargetOrigin: "https://neha.example.com",
      desktopBlocker: null,
      androidQrTarget: "https://neha.example.com/downloads/android",
      androidOpenTarget: `neha://open?url=${encodeURIComponent("https://neha.example.com")}`,
      androidPairing: "connect",
      browserInstall: "available",
    });
  });

  it("reads a server that predates the mode fields as Hosted single-origin", () => {
    const answer = resolveAppConnectability({
      deployment: { address_mode: "single_origin", root_origin: "https://neha.example.com" },
      downloads: downloads(OFFICIAL),
      location: at("https://neha.example.com"),
      standalone: false,
    });
    expect(answer.desktopTargetOrigin).toBe("https://neha.example.com");
    expect(answer.androidPairing).toBe("connect");
    // Without the compact redirect, the QR encodes the file itself.
    expect(answer.androidQrTarget).toBe(OFFICIAL.android_apk);
  });

  it("gives a subdomain Space the address QR when the Deployment has no Browser connect", () => {
    const answer = resolveAppConnectability({
      deployment: {
        deployment_mode: "cluster",
        address_mode: "subdomain",
        root_origin: "https://neha.example.com",
      },
      downloads: downloads(HOSTED),
      location: at("https://alice.neha.example.com"),
      standalone: false,
    });
    expect(answer.desktopTargetOrigin).toBe("https://alice.neha.example.com");
    expect(answer.androidPairing).toBe("deployment-address");
    expect(answer.androidQrTarget).toBe(HOSTED.android_qr_url);
  });

  it("keeps the Console root as the Desktop target and pairs in Settings when Browser connect is on", () => {
    const answer = resolveAppConnectability({
      deployment: {
        deployment_mode: "standalone",
        address_mode: "subdomain",
        root_origin: "https://neha.example.com",
        connect_enabled: true,
      },
      downloads: downloads(HOSTED),
      location: at("https://neha.example.com"),
      standalone: false,
    });
    expect(answer.desktopTargetOrigin).toBe("https://neha.example.com");
    expect(answer.androidPairing).toBe("connect");
  });
});

describe("Local Spaces", () => {
  it("pairs over Direct access on a LAN address and says why the Desktop cannot take it", () => {
    const answer = resolveAppConnectability({
      deployment: {
        deployment_mode: "local",
        address_mode: "single_origin",
        root_origin: "http://192.168.1.10:7337",
        direct_access: true,
      },
      downloads: downloads(OFFICIAL),
      location: at("http://192.168.1.10:7337"),
      standalone: false,
    });
    expect(answer.desktopTargetOrigin).toBeNull();
    // The reader is on another computer, so "this computer only" would be a
    // lie; the plain-HTTP address is the honest reason.
    expect(answer.desktopBlocker).toBe("plain-http-lan");
    expect(answer.androidQrTarget).toBe(OFFICIAL.android_apk);
    expect(answer.androidPairing).toBe("direct-access");
    expect(answer.browserInstall).toBe("needs-https");
  });

  it("never hands a phone this computer's loopback address", () => {
    const answer = resolveAppConnectability({
      deployment: {
        deployment_mode: "local",
        address_mode: "single_origin",
        root_origin: "http://127.0.0.1:7337",
        direct_access: true,
      },
      downloads: downloads({
        ...HOSTED,
        source: "hosted",
        android_apk: "http://127.0.0.1:7337/downloads/Neha-2026.12.1-release.apk",
        android_qr_url: "http://127.0.0.1:7337/downloads/android",
      }),
      location: at("http://127.0.0.1:7337"),
      standalone: false,
    });
    expect(answer.androidQrTarget).toBeNull();
    expect(answer.desktopTargetOrigin).toBeNull();
    expect(answer.desktopBlocker).toBe("local-loopback");
  });

  it("falls back to the file address when only the QR redirect points at loopback", () => {
    const answer = resolveAppConnectability({
      deployment: {
        deployment_mode: "local",
        address_mode: "single_origin",
        root_origin: "http://127.0.0.1:7337",
        direct_access: true,
      },
      downloads: downloads({
        ...OFFICIAL,
        android_qr_url: "http://localhost:7337/downloads/android",
      }),
      location: at("http://127.0.0.1:7337"),
      standalone: false,
    });
    expect(answer.androidQrTarget).toBe(OFFICIAL.android_apk);
  });

  it("offers the phone nothing on a purely local Space and names loopback as the reason", () => {
    expect(
      resolveAppConnectability({
        deployment: {
          deployment_mode: "local",
          address_mode: "single_origin",
          root_origin: "http://127.0.0.1:7337",
        },
        downloads: downloads(OFFICIAL),
        location: at("http://127.0.0.1:7337"),
        standalone: false,
      }),
    ).toEqual({
      desktopTargetOrigin: null,
      desktopBlocker: "local-loopback",
      androidQrTarget: null,
      androidOpenTarget: null,
      androidPairing: "unavailable",
      browserInstall: "needs-https",
    });
  });

  it("names the plain HTTP LAN address as the reason on a Local Space without Direct access", () => {
    expect(
      resolveAppConnectability({
        deployment: {
          deployment_mode: "local",
          address_mode: "single_origin",
          root_origin: "http://192.168.1.10:7337",
        },
        downloads: downloads(OFFICIAL),
        location: at("http://192.168.1.10:7337"),
        standalone: false,
      }),
    ).toEqual({
      desktopTargetOrigin: null,
      desktopBlocker: "plain-http-lan",
      androidQrTarget: null,
      androidOpenTarget: null,
      androidPairing: "unavailable",
      browserInstall: "needs-https",
    });
  });

  it("reaches the clients through the external HTTPS origin while the page is on loopback", () => {
    const localWithOrigin = {
      deployment_mode: "local",
      address_mode: "single_origin",
      root_origin: "http://127.0.0.1:7337",
      external_origin: "https://home.example.com/",
    } as const;
    const direct = resolveAppConnectability({
      deployment: localWithOrigin,
      downloads: downloads({
        ...OFFICIAL,
        android_qr_url: "https://home.example.com/downloads/android",
      }),
      location: at("http://127.0.0.1:7337"),
      standalone: false,
    });
    expect(direct.desktopTargetOrigin).toBe("https://home.example.com");
    expect(direct.desktopBlocker).toBeNull();
    expect(direct.androidQrTarget).toBe("https://home.example.com/downloads/android");
    expect(direct.androidOpenTarget).toBe(
      `neha://open?url=${encodeURIComponent("https://home.example.com")}`,
    );
    expect(direct.androidPairing).toBe("direct-access");

    const connect = resolveAppConnectability({
      deployment: { ...localWithOrigin, connect_enabled: true },
      downloads: downloads(OFFICIAL),
      location: at("https://home.example.com"),
      standalone: false,
    });
    expect(connect.desktopTargetOrigin).toBe("https://home.example.com");
    expect(connect.androidPairing).toBe("connect");
    expect(connect.browserInstall).toBe("available");
  });

  it("ignores an external origin that is not HTTPS", () => {
    const answer = resolveAppConnectability({
      deployment: {
        deployment_mode: "local",
        address_mode: "single_origin",
        root_origin: "http://127.0.0.1:7337",
        external_origin: "http://home.example.com",
      },
      downloads: downloads(OFFICIAL),
      location: at("http://127.0.0.1:7337"),
      standalone: false,
    });
    expect(answer.desktopTargetOrigin).toBeNull();
    expect(answer.desktopBlocker).toBe("local-loopback");
    expect(answer.androidQrTarget).toBeNull();
  });
});

describe("plain HTTP Hosted and the PWA switch", () => {
  it("refuses a Hosted page served over plain HTTP as a client target", () => {
    expect(
      resolveAppConnectability({
        deployment: {
          deployment_mode: "standalone",
          address_mode: "single_origin",
          root_origin: "http://neha.lan",
          connect_enabled: true,
        },
        downloads: downloads(HOSTED),
        location: at("http://neha.lan"),
        standalone: false,
      }),
    ).toEqual({
      desktopTargetOrigin: null,
      desktopBlocker: "plain-http-lan",
      androidQrTarget: null,
      androidOpenTarget: null,
      androidPairing: "unavailable",
      browserInstall: "needs-https",
    });
  });

  it("keeps the browser guidance when the Operator turned native clients off", () => {
    const disabled = downloads(HOSTED, true);
    expect(
      resolveAppConnectability({
        deployment: {
          deployment_mode: "standalone",
          address_mode: "single_origin",
          root_origin: "https://neha.example.com",
          connect_enabled: true,
        },
        downloads: disabled,
        location: at("https://neha.example.com"),
        standalone: false,
      }),
    ).toEqual({
      desktopTargetOrigin: null,
      desktopBlocker: null,
      androidQrTarget: null,
      androidOpenTarget: null,
      androidPairing: "unavailable",
      browserInstall: "available",
    });
    expect(
      resolveAppConnectability({
        deployment: { deployment_mode: "local", root_origin: "http://127.0.0.1:7337" },
        downloads: disabled,
        location: at("http://127.0.0.1:7337"),
        standalone: false,
      }).browserInstall,
    ).toBe("needs-https");
  });

  it("offers the browser install only on HTTPS, outside an installed app, and outside an in-app browser", () => {
    const base = {
      deployment: { deployment_mode: "standalone", root_origin: "https://neha.example.com" },
      downloads: downloads(HOSTED),
      location: at("https://neha.example.com"),
    };
    expect(resolveAppConnectability({ ...base, standalone: true }).browserInstall).toBe(
      "already-installed",
    );
    expect(
      resolveAppConnectability({ ...base, standalone: false, inAppBrowser: true }).browserInstall,
    ).toBe("unsupported");
    expect(
      resolveAppConnectability({ ...base, standalone: false, inAppBrowser: true })
        .androidOpenTarget,
    ).toBeNull();
    expect(resolveAppConnectability({ ...base, standalone: false }).browserInstall).toBe(
      "available",
    );
  });

  it("preserves the current HTTPS Space route in androidOpenTarget when href is provided", () => {
    const answer = resolveAppConnectability({
      deployment: {
        deployment_mode: "cluster",
        address_mode: "subdomain",
        root_origin: "https://neha.example.com",
      },
      downloads: downloads(HOSTED),
      location: {
        ...at("https://alice.neha.example.com"),
        href: "https://alice.neha.example.com/c/h1#frag",
      },
      standalone: false,
    });
    expect(answer.androidOpenTarget).toBe(
      `neha://open?url=${encodeURIComponent("https://alice.neha.example.com/c/h1")}`,
    );
  });
});
