import { describe, expect, it } from "vitest";

import type { PushEnvironment } from "./push";
import { isAndroidWebView, isIos, pushCapability, urlBase64ToUint8Array } from "./push";

function environment(overrides: Partial<PushEnvironment> = {}): PushEnvironment {
  return {
    userAgent: "Mozilla/5.0 (Linux; Android 14)",
    platform: "Linux armv8l",
    maxTouchPoints: 5,
    standalone: false,
    https: true,
    desktopShell: false,
    androidWebView: false,
    registration: true,
    notification: true,
    pushManager: true,
    serviceWorker: true,
    ...overrides,
  };
}

const iphone = {
  userAgent: "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X)",
  platform: "iPhone",
  maxTouchPoints: 5,
};

describe("push capability", () => {
  it("asks an iPhone to install before checking for push APIs", () => {
    expect(
      pushCapability(
        environment({
          ...iphone,
          registration: false,
          notification: false,
          pushManager: false,
          serviceWorker: false,
        }),
      ),
    ).toBe("ios-install");
    expect(pushCapability(environment({ ...iphone, standalone: true }))).toBe("ready");
  });

  it("recognizes an iPad that reports a Mac platform", () => {
    expect(
      isIos({ userAgent: "Mozilla/5.0 (Macintosh)", platform: "MacIntel", maxTouchPoints: 5 }),
    ).toBe(true);
    expect(
      isIos({ userAgent: "Mozilla/5.0 (Macintosh)", platform: "MacIntel", maxTouchPoints: 0 }),
    ).toBe(false);
  });

  it("names the browser that cannot receive notifications", () => {
    expect(pushCapability(environment({ registration: false }))).toBe("browser-unsupported");
    expect(pushCapability(environment({ notification: false }))).toBe("browser-unsupported");
    expect(pushCapability(environment({ pushManager: false }))).toBe("browser-unsupported");
    expect(pushCapability(environment({ ...iphone, standalone: true, notification: false }))).toBe(
      "browser-unsupported",
    );
  });

  it("names the desktop shell rather than offering a refused Web Push switch", () => {
    expect(pushCapability(environment({ desktopShell: true }))).toBe("desktop-shell");
  });

  it("asks for a public HTTPS origin even on a loopback hostname", () => {
    expect(pushCapability(environment({ https: false }))).toBe("insecure-origin");
  });

  it("names the Android WebView instead of asking it for Web Push", () => {
    const userAgent = "Mozilla/5.0 (Linux; Android 14; Pixel 8; wv) AppleWebKit/537.36";
    expect(isAndroidWebView(userAgent)).toBe(true);
    expect(isAndroidWebView("Mozilla/5.0 (Linux; Android 14; Pixel 8) Chrome/140")).toBe(false);
    expect(pushCapability(environment({ userAgent, androidWebView: true }))).toBe(
      "android-webview",
    );
  });

  it("decodes the VAPID key", () => {
    const bytes = urlBase64ToUint8Array("AQID");
    expect([...bytes]).toEqual([1, 2, 3]);
  });
});
