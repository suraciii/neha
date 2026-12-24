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

function iphone(userAgent: string, standalone = false) {
  return clientEnvironmentFrom({
    userAgent,
    navigatorPlatform: "iPhone",
    maxTouchPoints: 5,
    standalone,
    desktopShell: false,
  });
}

function stubMatchMedia(standalone: boolean): void {
  vi.stubGlobal("matchMedia", (query: string) => ({
    matches: query === STANDALONE ? standalone : false,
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
    stubMatchMedia(true);
    expect(browserConnectHintApplies()).toBe(false);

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

describe("the first-visit home-screen hint on iOS Safari", () => {
  it("is raised once per tab on the first workspace render, and not again on refresh", () => {
    expect(takeFirstVisitHint(iphone(IPHONE_SAFARI), true)).toBe(true);
    // The tab has had its one hint, whether the reader refreshed or switched Account.
    expect(takeFirstVisitHint(iphone(IPHONE_SAFARI), true)).toBe(false);
    expect(sessionStorage.getItem(FIRST_VISIT)).toBe("1");
  });

  it("stays away from a page already on the Home Screen, from in-app browsers, and from plain HTTP", () => {
    expect(firstVisitHomeScreenApplies({ ...iphone(IPHONE_SAFARI, true), https: true })).toBe(
      false,
    );
    // WeChat cannot add a Home Screen app at all; the entry in the account menu covers it.
    expect(firstVisitHomeScreenApplies({ ...iphone(IPHONE_WECHAT), https: true })).toBe(false);
    expect(firstVisitHomeScreenApplies({ ...iphone(IPHONE_CHROME), https: true })).toBe(false);
    // The Home Screen app cannot notify over HTTP, so the steps promise nothing.
    expect(firstVisitHomeScreenApplies({ ...iphone(IPHONE_SAFARI), https: false })).toBe(false);
    expect(takeFirstVisitHint(iphone(IPHONE_WECHAT), true)).toBe(false);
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
