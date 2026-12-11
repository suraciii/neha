import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  browserConnectHintApplies,
  dismissBrowserConnectHint,
  markBrowserConnected,
  takeBrowserConnectHint,
} from "./connectHint";

const STANDALONE = "(display-mode: standalone)";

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
