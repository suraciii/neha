import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { clientEnvironmentFrom } from "../clientEnv";
import {
  browserConnectHintApplies,
  dismissBrowserConnectHint,
  firstVisitHomeScreenApplies,
  markBrowserConnected,
  takeBrowserConnectHint,
  takeFirstVisitHint,
} from "./connectHint";

const STANDALONE = "(display-mode: standalone)";
const FIRST_VISIT = "neha.connect.homeScreenHint.firstVisit";
const IPHONE_SAFARI =
  "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1";
const IPHONE_WECHAT =
  "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148 MicroMessenger/8.0.49";
const IPHONE_CHROME =
  "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) CriOS/128.0 Mobile/15E148 Safari/604.1";
const ANDROID_CHROME =
  "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/128.0.0.0 Mobile Safari/537.36";
const ANDROID_WECHAT =
  "Mozilla/5.0 (Linux; Android 14; Pixel 8 Build/UQ1A; wv) AppleWebKit/537.36 (KHTML, like Gecko) Version/4.0 Chrome/126.0.0.0 Mobile Safari/537.36 MicroMessenger/8.0.49";
const NEHA_ANDROID =
  "Mozilla/5.0 (Linux; Android 14; Pixel 8 Build/UQ1A; wv) AppleWebKit/537.36 (KHTML, like Gecko) Version/4.0 Chrome/126.0.0.0 Mobile Safari/537.36 NehaAndroid/2026.12.1";
const MAC_CHROME =
  "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/128.0.0.0 Safari/537.36";

function iphone(userAgent: string, standalone = false) {
  return clientEnvironmentFrom({
    userAgent,
    navigatorPlatform: "iPhone",
    maxTouchPoints: 5,
    standalone,
    desktopShell: false,
  });
}

function android(userAgent: string, standalone = false) {
  return clientEnvironmentFrom({
    userAgent,
    navigatorPlatform: "Linux armv8l",
    maxTouchPoints: 5,
    standalone,
    desktopShell: false,
  });
}

function macDesktop(standalone = false, desktopShell = false) {
  return clientEnvironmentFrom({
    userAgent: MAC_CHROME,
    navigatorPlatform: "MacIntel",
    maxTouchPoints: 0,
    standalone,
    desktopShell,
  });
}

function stubMatchMedia(matching: string | null): void {
  vi.stubGlobal("matchMedia", (query: string) => ({
    matches: query === matching,
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    dispatchEvent: () => false,
  }));
}

beforeEach(() => {
  sessionStorage.clear();
  localStorage.clear();
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  sessionStorage.clear();
  localStorage.clear();
  delete (navigator as Navigator & { standalone?: boolean }).standalone;
});

describe("the browser connect home-screen hint", () => {
  it("is offered once per connect and keeps a dismissal for later connects", () => {
    expect(browserConnectHintApplies()).toBe(true);

    markBrowserConnected();
    expect(takeBrowserConnectHint()).toBe(true);
    // The mark belongs to one visit; a second render finds nothing to take.
    expect(takeBrowserConnectHint()).toBe(false);

    dismissBrowserConnectHint();
    expect(localStorage.getItem("neha.connect.homeScreenHint.dismissed")).toBe("1");

    // A later connect leaves a fresh mark, and the remembered dismissal still
    // wins over it. The mark is consumed either way.
    markBrowserConnected();
    expect(takeBrowserConnectHint()).toBe(false);
    expect(sessionStorage.getItem("neha.connect.homeScreenHint")).toBeNull();
  });

  it("is suppressed when the page already runs as an installed app", () => {
    stubMatchMedia(STANDALONE);
    expect(browserConnectHintApplies()).toBe(false);

    stubMatchMedia("(display-mode: minimal-ui)");
    expect(browserConnectHintApplies()).toBe(false);

    stubMatchMedia("(display-mode: window-controls-overlay)");
    expect(browserConnectHintApplies()).toBe(false);

    // A fullscreen browser tab is not an installed PWA.
    stubMatchMedia("(display-mode: fullscreen)");
    expect(browserConnectHintApplies()).toBe(true);

    stubMatchMedia(STANDALONE);
    markBrowserConnected();
    expect(takeBrowserConnectHint()).toBe(true);
    expect(browserConnectHintApplies()).toBe(false);
  });

  it("treats the iOS standalone flag as an installed app", () => {
    Object.defineProperty(navigator, "standalone", { configurable: true, value: true });
    expect(browserConnectHintApplies()).toBe(false);
  });

  it("is suppressed when notifications are already granted", () => {
    vi.stubGlobal("Notification", { permission: "granted" });
    expect(browserConnectHintApplies()).toBe(false);
  });
});

describe("the first-visit home-screen hint on mobile HTTPS browsers", () => {
  it("is raised once per tab on the first workspace render, and not again on refresh", () => {
    expect(takeFirstVisitHint(iphone(IPHONE_SAFARI), true)).toBe(true);
    // The tab has had its one hint, whether the reader refreshed or switched Account.
    expect(takeFirstVisitHint(iphone(IPHONE_SAFARI), true)).toBe(false);
    expect(sessionStorage.getItem(FIRST_VISIT)).toBe("1");
  });

  it("applies to Android, iOS Safari, and mobile in-app browsers on HTTPS", () => {
    expect(firstVisitHomeScreenApplies({ ...iphone(IPHONE_SAFARI), https: true })).toBe(true);
    expect(firstVisitHomeScreenApplies({ ...iphone(IPHONE_WECHAT), https: true })).toBe(true);
    expect(firstVisitHomeScreenApplies({ ...iphone(IPHONE_CHROME), https: true })).toBe(true);
    expect(firstVisitHomeScreenApplies({ ...android(ANDROID_CHROME), https: true })).toBe(true);
    expect(firstVisitHomeScreenApplies({ ...android(ANDROID_WECHAT), https: true })).toBe(true);
  });

  it("stays away from installed PWAs, Neha native apps, desktop browsers, and plain HTTP", () => {
    expect(firstVisitHomeScreenApplies({ ...iphone(IPHONE_SAFARI, true), https: true })).toBe(
      false,
    );
    expect(firstVisitHomeScreenApplies({ ...android(ANDROID_CHROME, true), https: true })).toBe(
      false,
    );
    expect(firstVisitHomeScreenApplies({ ...android(NEHA_ANDROID), https: true })).toBe(false);
    expect(firstVisitHomeScreenApplies({ ...macDesktop(), https: true })).toBe(false);
    expect(firstVisitHomeScreenApplies({ ...macDesktop(false, true), https: true })).toBe(false);
    // The Home Screen app cannot notify over HTTP, so the steps promise nothing.
    expect(firstVisitHomeScreenApplies({ ...iphone(IPHONE_SAFARI), https: false })).toBe(false);
    expect(firstVisitHomeScreenApplies({ ...android(ANDROID_CHROME), https: false })).toBe(false);
    expect(takeFirstVisitHint(macDesktop(), true)).toBe(false);
    expect(sessionStorage.getItem(FIRST_VISIT)).toBeNull();
  });

  it("keeps the device's dismissal, and still spends the tab's one hint", () => {
    dismissBrowserConnectHint();
    expect(takeFirstVisitHint(iphone(IPHONE_SAFARI), true)).toBe(false);
    expect(sessionStorage.getItem(FIRST_VISIT)).toBe("1");
  });

  it("never stacks on the /connect hint the same tab already had", () => {
    markBrowserConnected();
    expect(takeBrowserConnectHint()).toBe(true);
    // That banner was this tab's one hint; the first-visit mark is spent too.
    expect(sessionStorage.getItem(FIRST_VISIT)).toBe("1");
    expect(takeFirstVisitHint(iphone(IPHONE_SAFARI), true)).toBe(false);
  });
});
