import type { PushSubscriptionBody } from "@/shared/api";
import { api } from "@/shared/http";
import { shouldRegisterServiceWorker } from "../pwa/pwa";

// What this client can do with Web Push. A phone that has not installed the
// web app cannot receive it on iOS, the Electron shell shows native
// notifications instead, and an insecure origin cannot subscribe at all.
export type PushCapability =
  | "ready"
  | "ios-install"
  | "desktop-shell"
  | "insecure-origin"
  | "android-inapp"
  | "android-webview"
  | "browser-unsupported";

export interface PushEnvironment {
  userAgent: string;
  platform: string;
  maxTouchPoints: number;
  standalone: boolean;
  https: boolean;
  desktopShell: boolean;
  androidInAppBrowser: boolean;
  androidWebView: boolean;
  registration: boolean;
  notification: boolean;
  pushManager: boolean;
  serviceWorker: boolean;
}

// Display modes an installed web app uses across iOS, Android, and desktop
// Chromium. `(display-mode: fullscreen)` is intentionally excluded: desktop
// F11 and macOS fullscreen browser tabs match it even when the page is not
// installed.
const STANDALONE_DISPLAY_MODES = [
  "(display-mode: standalone)",
  "(display-mode: minimal-ui)",
  "(display-mode: window-controls-overlay)",
] as const;

// Third-party in-app browsers that intercept `.apk` downloads and cannot add
// an iOS Home Screen app: WeChat, QQ, DingTalk, Feishu/Lark, Weibo, Alipay,
// and Line.
const IN_APP_BROWSER = /\b(?:MicroMessenger|QQ\/|DingTalk|Lark|Feishu|Weibo|AlipayClient|Line\/)/i;

/** Whether this is an iPhone, iPad, or an iPad reporting as a Mac. */
export function isIos(
  environment: Pick<PushEnvironment, "userAgent" | "platform" | "maxTouchPoints">,
): boolean {
  return (
    /iPad|iPhone|iPod/.test(environment.userAgent) ||
    (environment.platform === "MacIntel" && environment.maxTouchPoints > 1)
  );
}

/** Whether the client runs as an installed Home Screen or desktop app. */
export function isStandalone(): boolean {
  if (typeof window === "undefined") return false;
  if (typeof window.matchMedia === "function") {
    try {
      if (STANDALONE_DISPLAY_MODES.some((query) => window.matchMedia(query).matches)) {
        return true;
      }
    } catch {
      // A browser that refuses the query still answers the iOS flag below.
    }
  }
  if (typeof navigator === "undefined") return false;
  const navigatorWithStandalone = navigator as Navigator & { standalone?: boolean };
  return navigatorWithStandalone.standalone === true;
}

/** Whether this window is the Electron shell rather than a plain browser. */
export function isDesktopShell(): boolean {
  if (typeof window === "undefined") return false;
  return (window as Window & { nehaDesktop?: unknown }).nehaDesktop !== undefined;
}

/** Whether this is a third-party in-app browser (WeChat, QQ, DingTalk, Feishu, Weibo, Alipay, Line). */
export function isInAppBrowser(userAgent: string): boolean {
  return IN_APP_BROWSER.test(userAgent);
}

/**
 * Whether this is an Android third-party in-app browser (WeChat, QQ, DingTalk,
 * Feishu/Lark, Weibo, Alipay, Line), whether or not its user agent includes
 * `; wv)`.
 */
export function isAndroidInAppBrowser(userAgent: string): boolean {
  return /Android/i.test(userAgent) && isInAppBrowser(userAgent);
}

/**
 * Whether this is an Android system WebView, the shell the APK runs the
 * client in. The WebView marks itself with `wv` in the user agent; the Space
 * page gets no native bridge to ask.
 */
export function isAndroidWebView(userAgent: string): boolean {
  return /Android/i.test(userAgent) && /(?:^|[;\s])wv[;)]/i.test(userAgent);
}

/** Classifies what the current browser can offer. */
export function pushCapability(environment: PushEnvironment): PushCapability {
  // The desktop shell has no Web Push: it shows native notifications from its
  // own main process. Asking for a browser subscription there would only be
  // refused by the shell's permission handler.
  if (environment.desktopShell) return "desktop-shell";
  // iOS exposes no Web Push APIs outside an installed Home Screen app. The
  // install hint has to come before the API checks, or the control vanishes.
  if (isIos(environment) && !environment.standalone) return "ios-install";
  // Third-party Android in-app browsers (WeChat, DingTalk, Feishu, etc.) run
  // inside another app's WebView and cannot deliver Web Push reliably; check
  // them before `androidWebView` so they never show the Neha APK UnifiedPush copy.
  if (environment.androidInAppBrowser) return "android-inapp";
  // The APK runs the client in the system WebView, which has no Web Push. The
  // installed browser client is the device that receives notifications.
  if (environment.androidWebView) return "android-webview";
  // Web Push needs a public HTTPS origin. A loopback or `*.localhost` origin is
  // a secure context in some browsers, but its push service subscription does
  // not survive the local address, so the panel names the real requirement.
  if (!environment.https) return "insecure-origin";
  if (
    !environment.registration ||
    !environment.notification ||
    !environment.pushManager ||
    !environment.serviceWorker
  ) {
    return "browser-unsupported";
  }
  return "ready";
}

/** Reads the browser facts the capability needs. */
export function currentPushEnvironment(): PushEnvironment {
  const navigatorValue = navigator as Navigator & { standalone?: boolean };
  return {
    userAgent: navigatorValue.userAgent,
    platform: navigatorValue.platform,
    maxTouchPoints: navigatorValue.maxTouchPoints ?? 0,
    standalone: isStandalone(),
    https: window.location.protocol === "https:",
    desktopShell: isDesktopShell(),
    androidInAppBrowser: isAndroidInAppBrowser(navigatorValue.userAgent),
    androidWebView: isAndroidWebView(navigatorValue.userAgent),
    registration: shouldRegisterServiceWorker(window.location),
    notification: "Notification" in window,
    pushManager: "PushManager" in window,
    serviceWorker: "serviceWorker" in navigator,
  };
}

/** Converts the VAPID public key to the bytes `subscribe` expects. */
export function urlBase64ToUint8Array(value: string): Uint8Array<ArrayBuffer> {
  const padding = "=".repeat((4 - (value.length % 4)) % 4);
  const base64 = (value + padding).replace(/-/g, "+").replace(/_/g, "/");
  const raw = atob(base64);
  const bytes = new Uint8Array(new ArrayBuffer(raw.length));
  for (let index = 0; index < raw.length; index += 1) {
    bytes[index] = raw.charCodeAt(index);
  }
  return bytes;
}

/** The JSON the Space stores for one browser. */
export function subscriptionBody(subscription: PushSubscription): PushSubscriptionBody | null {
  const json = subscription.toJSON();
  if (!json.endpoint || !json.keys?.p256dh || !json.keys.auth) return null;
  return {
    endpoint: json.endpoint,
    keys: { p256dh: json.keys.p256dh, auth: json.keys.auth },
  };
}

// `navigator.serviceWorker.ready` never settles when registration or
// installation fails, so the panel needs a bounded wait to report it.
export function serviceWorkerReady(timeout = 5000): Promise<ServiceWorkerRegistration> {
  if (!("serviceWorker" in navigator)) {
    return Promise.reject(new Error("the browser has no service worker"));
  }
  return new Promise((resolve, reject) => {
    const timer = setTimeout(
      () => reject(new Error("the service worker did not become ready")),
      timeout,
    );
    navigator.serviceWorker.ready.then(
      (registration) => {
        clearTimeout(timer);
        resolve(registration);
      },
      (error: unknown) => {
        clearTimeout(timer);
        reject(error);
      },
    );
  });
}

/**
 * Coordinates startup Web Push re-posting with explicit user changes in
 * Settings and sign-out. Any explicit change or sign-out advances the
 * generation so an older in-flight background sync cannot re-post a
 * subscription the user just turned off or a previous account owned. Recording
 * the confirmed endpoint lets the first Settings open skip a redundant
 * subscribe POST while Retry still forces a fresh re-post.
 */
export interface PushSyncCoordinator {
  generation: () => number;
  syncExisting: (environment?: PushEnvironment) => Promise<void>;
  repostExisting: (options?: { force?: boolean }) => Promise<boolean>;
  beginChange: () => number;
  markSynced: (expectedGeneration: number, endpoint: string) => void;
  reset: () => void;
}

export function createPushSyncCoordinator(): PushSyncCoordinator {
  let generation = 0;
  let syncedEndpoint: string | null = null;
  let inFlightSync: { generation: number; promise: Promise<void> } | null = null;

  function beginChange(): number {
    generation += 1;
    syncedEndpoint = null;
    inFlightSync = null;
    return generation;
  }

  function markSynced(expectedGeneration: number, endpoint: string): void {
    if (expectedGeneration === generation) syncedEndpoint = endpoint;
  }

  function reset(): void {
    beginChange();
  }

  async function syncExisting(
    environment: PushEnvironment = currentPushEnvironment(),
  ): Promise<void> {
    if (pushCapability(environment) !== "ready") return;
    if (typeof Notification === "undefined" || Notification.permission !== "granted") return;
    const current = generation;
    const flight = {
      generation: current,
      promise: Promise.resolve(),
    };
    const run = (async () => {
      try {
        await api.pushStatus();
        if (current !== generation) return;
        const registration = await serviceWorkerReady();
        if (current !== generation) return;
        const subscription = await registration.pushManager.getSubscription();
        if (current !== generation || !subscription) return;
        const body = subscriptionBody(subscription);
        if (!body) return;
        if (syncedEndpoint === body.endpoint) return;
        await api.subscribePush(body);
        if (current === generation) syncedEndpoint = body.endpoint;
      } catch {
        // The Space or the browser is unavailable; the next client open retries.
      } finally {
        if (inFlightSync === flight) inFlightSync = null;
      }
    })();
    flight.promise = run;
    inFlightSync = flight;
    await run;
  }

  async function repostExisting(options: { force?: boolean } = {}): Promise<boolean> {
    const current = generation;
    if (!options.force && inFlightSync !== null && inFlightSync.generation === current) {
      await inFlightSync.promise;
      if (current !== generation) return false;
    }
    const registration = await serviceWorkerReady();
    if (current !== generation) return false;
    const subscription = await registration.pushManager.getSubscription();
    if (current !== generation || !subscription) return false;
    const body = subscriptionBody(subscription);
    if (body && (options.force || syncedEndpoint !== body.endpoint)) {
      await api.subscribePush(body);
      if (current !== generation) return false;
      syncedEndpoint = body.endpoint;
    }
    return true;
  }

  return {
    generation: () => generation,
    syncExisting,
    repostExisting,
    beginChange,
    markSynced,
    reset,
  };
}
