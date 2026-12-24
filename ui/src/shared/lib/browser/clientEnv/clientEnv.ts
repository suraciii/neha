// Which client this page runs in: a plain browser, a third-party in-app
// browser, the Neha Desktop shell, or the Android app.
//
// Every predicate is a pure function of the facts a caller hands in, so a test
// can name each shell; `currentClientEnvironment()` at the bottom is the one
// reader that takes them from the live `navigator`.
//
// Two older predicates keep their meaning and are not narrowed here:
// `isAndroidWebView` says "a system WebView", which every Android in-app
// browser also is, and the QR code and page export rely on that for their
// `blob:` download fallback; `isDesktopShell` says "the IPC bridge exists".
// They are not re-exported from this module on purpose: a name star-exported
// from two modules of the browser barrel would silently disappear from it.

import { isAndroidWebView, isDesktopShell, isIos, isStandalone } from "../push";

// Third-party in-app browsers that intercept `.apk` downloads and cannot add
// an iOS Home Screen app: WeChat, QQ, DingTalk, Feishu/Lark, Weibo, Alipay,
// and Line.
const IN_APP_BROWSER = /\b(?:MicroMessenger|QQ\/|DingTalk|Lark|Feishu|Weibo|AlipayClient|Line\/)/i;

// iOS browsers other than Safari. None of them can add a Home Screen app.
const IOS_OTHER_BROWSER = /CriOS|FxiOS|EdgiOS|OPiOS/i;

// Electron names itself in the user agent; the Desktop shell is the only
// Electron client that opens a Space page.
const ELECTRON = /\bElectron\//i;

// The Android app appends this read-only tag to its Space WebView.
const NEHA_ANDROID = /\bNehaAndroid\//i;

/** Whether this is a third-party in-app browser (WeChat, QQ, DingTalk, Feishu, Weibo, Alipay, Line). */
export function isInAppBrowser(userAgent: string): boolean {
  return IN_APP_BROWSER.test(userAgent);
}

/** Whether this is an iPhone, an iPad, or an iPad that reports itself as a Mac. */
export function isIosBrowser(userAgent: string, platform: string, maxTouchPoints: number): boolean {
  return isIos({ userAgent, platform, maxTouchPoints });
}

/**
 * Whether this is Safari on iOS, the one iOS browser with Add to Home Screen.
 * Chrome, Firefox, Edge, Opera Touch, and every in-app browser say no.
 */
export function isIosSafari(userAgent: string, platform: string, maxTouchPoints: number): boolean {
  return (
    isIosBrowser(userAgent, platform, maxTouchPoints) &&
    !isInAppBrowser(userAgent) &&
    !IOS_OTHER_BROWSER.test(userAgent)
  );
}

/**
 * Whether this page runs inside the Neha Desktop app, with or without the IPC
 * bridge (a Console view in the shell has no bridge). Only for hiding the
 * desktop download inside the desktop app; it never stands in for the bridge.
 */
export function inNehaDesktopApp(userAgent: string, desktopShell: boolean): boolean {
  return desktopShell || ELECTRON.test(userAgent);
}

/**
 * Whether this page runs inside the Neha Android app. A current app tags its
 * user agent; an older untagged APK is the one Android WebView that is not a
 * third-party in-app browser.
 */
export function inNehaAndroidApp(userAgent: string): boolean {
  return (
    NEHA_ANDROID.test(userAgent) || (isAndroidWebView(userAgent) && !isInAppBrowser(userAgent))
  );
}

export type ClientPlatform = "macos" | "windows" | "android" | "ios" | "linux" | "other";

/** The browser facts every predicate above reads. */
export interface ClientEnvFacts {
  userAgent: string;
  platform: string;
  maxTouchPoints: number;
}

/** The device the page runs on, by its user agent. iPad-as-Mac counts as iOS. */
export function detectClientPlatform(env: ClientEnvFacts): ClientPlatform {
  if (isIosBrowser(env.userAgent, env.platform, env.maxTouchPoints)) return "ios";
  if (/Android/i.test(env.userAgent)) return "android";
  if (/Windows/i.test(env.userAgent)) return "windows";
  if (/Mac OS X|Macintosh/i.test(env.userAgent)) return "macos";
  // ChromeOS reports Linux but runs neither the desktop app nor Linux packages.
  if (/CrOS/i.test(env.userAgent)) return "other";
  if (/Linux/i.test(env.userAgent)) return "linux";
  return "other";
}

export type MacArchitecture = "arm64" | "x64";

/** The slice of `navigator.userAgentData` the architecture read needs, so a test can hand in a stand-in. */
export interface UserAgentDataLike {
  getHighEntropyValues?(hints: string[]): Promise<{ architecture?: string }>;
}

/**
 * The Mac's CPU architecture, or `arm64` when the browser will not say. Safari
 * exposes no `userAgentData`, so there the Apple Silicon download stays the
 * primary and the Intel link stays beside it.
 */
export async function detectMacArchitecture(
  userAgentData?: UserAgentDataLike,
): Promise<MacArchitecture> {
  const read = userAgentData?.getHighEntropyValues;
  if (typeof read !== "function") return "arm64";
  try {
    const values = await read.call(userAgentData, ["architecture"]);
    return values.architecture === "x86" ? "x64" : "arm64";
  } catch {
    return "arm64";
  }
}

/** Everything the app guidance decides on, already answered for this page. */
export interface ClientEnvironment extends ClientEnvFacts {
  platform: ClientPlatform;
  standalone: boolean;
  inAppBrowser: boolean;
  iosBrowser: boolean;
  iosSafari: boolean;
  inNehaDesktopApp: boolean;
  inNehaAndroidApp: boolean;
  /** Present only in Chromium; Safari and Firefox have none. */
  userAgentData?: UserAgentDataLike;
}

/** Answers every client question for one set of browser facts. */
export function clientEnvironmentFrom(facts: {
  userAgent: string;
  navigatorPlatform: string;
  maxTouchPoints: number;
  standalone: boolean;
  desktopShell: boolean;
  userAgentData?: UserAgentDataLike;
}): ClientEnvironment {
  const { userAgent, navigatorPlatform, maxTouchPoints } = facts;
  return {
    userAgent,
    platform: detectClientPlatform({ userAgent, platform: navigatorPlatform, maxTouchPoints }),
    maxTouchPoints,
    standalone: facts.standalone,
    inAppBrowser: isInAppBrowser(userAgent),
    iosBrowser: isIosBrowser(userAgent, navigatorPlatform, maxTouchPoints),
    iosSafari: isIosSafari(userAgent, navigatorPlatform, maxTouchPoints),
    inNehaDesktopApp: inNehaDesktopApp(userAgent, facts.desktopShell),
    inNehaAndroidApp: inNehaAndroidApp(userAgent),
    ...(facts.userAgentData === undefined ? {} : { userAgentData: facts.userAgentData }),
  };
}

/** Reads the live browser's facts and answers every client question for this page. */
export function currentClientEnvironment(): ClientEnvironment {
  if (typeof navigator === "undefined") {
    return clientEnvironmentFrom({
      userAgent: "",
      navigatorPlatform: "",
      maxTouchPoints: 0,
      standalone: false,
      desktopShell: false,
    });
  }
  const agentData = (navigator as Navigator & { userAgentData?: UserAgentDataLike }).userAgentData;
  return clientEnvironmentFrom({
    userAgent: navigator.userAgent,
    navigatorPlatform: navigator.platform,
    maxTouchPoints: navigator.maxTouchPoints ?? 0,
    standalone: isStandalone(),
    desktopShell: isDesktopShell(),
    ...(agentData === undefined ? {} : { userAgentData: agentData }),
  });
}
