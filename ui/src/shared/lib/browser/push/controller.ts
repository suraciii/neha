import type { Accessor } from "solid-js";
import { createSignal, untrack } from "solid-js";
import { api } from "@/shared/http";
import { t } from "@/shared/i18n";
import {
  createPushSyncCoordinator,
  currentPushEnvironment,
  type PushSyncCoordinator,
  pushCapability,
  serviceWorkerReady,
  subscriptionBody,
  urlBase64ToUint8Array,
} from "./push";

// What the inline control has to say right now. The unavailable kinds name
// why this client cannot receive a Web Push notification, so the panel never
// offers an enable control that would be refused.
export type DevicePushState =
  | "loading"
  | "desktop-shell"
  | "insecure-origin"
  | "ios-install"
  | "android-inapp"
  | "android-webview"
  | "browser-unsupported"
  | "unavailable"
  | "off"
  | "on"
  | "denied";

export interface DevicePushSettingController {
  state: Accessor<DevicePushState>;
  busy: Accessor<boolean>;
  error: Accessor<string | null>;
  permission: () => NotificationPermission | null;
  initialise: () => Promise<void>;
  recheck: () => Promise<DevicePushState>;
  enable: () => Promise<void>;
  turnOff: () => Promise<void>;
  retry: () => void;
  reset: () => void;
}

// The signed-in page owns the startup sync coordinator so an existing
// subscription is re-posted on every client open without colliding with a
// Settings toggle or duplicating the first Settings POST. The Space holds the
// subscriptions and the one VAPID key; this only asks the browser and stores
// what it answered.
export function createDevicePushSetting(
  options: { sync?: PushSyncCoordinator } = {},
): DevicePushSettingController {
  const sync = options.sync ?? createPushSyncCoordinator();
  // The controller's state settles from async browser work and is reset from
  // teardown cleanups, so its signals allow writes from owned scopes.
  const [state, setState] = createSignal<DevicePushState>("loading", { ownedWrite: true });
  const [busy, setBusy] = createSignal(false, { ownedWrite: true });
  const [error, setError] = createSignal<string | null>(null, { ownedWrite: true });
  const support = () => pushCapability(currentPushEnvironment());
  // Signals stage their writes until the next flush; this synchronous token
  // keeps two presses in one tick from both prompting or clearing each other.
  let activeOperation: number | null = null;
  let operationSeq = 0;
  let readSeq = 0;

  function beginOperation(): number | null {
    if (activeOperation !== null) return null;
    activeOperation = ++operationSeq;
    return activeOperation;
  }

  function finishOperation(token: number) {
    if (activeOperation === token) {
      activeOperation = null;
      setBusy(false);
    }
  }

  function permission(): NotificationPermission | null {
    return typeof Notification === "undefined" ? null : Notification.permission;
  }

  async function readState(initOptions: { force?: boolean }, owner: number | null) {
    const generation = sync.generation();
    const readTicket = ++readSeq;
    const isStale = () =>
      generation !== sync.generation() || activeOperation !== owner || readTicket !== readSeq;
    const capability = support();
    if (capability === "desktop-shell") {
      setState("desktop-shell");
      return;
    }
    if (capability === "browser-unsupported") {
      setState("browser-unsupported");
      return;
    }
    if (capability === "ios-install") {
      setState("ios-install");
      return;
    }
    if (capability === "android-inapp") {
      setState("android-inapp");
      return;
    }
    if (capability === "android-webview") {
      setState("android-webview");
      return;
    }
    if (capability === "insecure-origin") {
      setState("insecure-origin");
      return;
    }
    try {
      // Opening Settings right after this device enabled already holds the
      // confirmed subscription: re-check the browser side without probing
      // GET /api/push again. Forced reads (recheck, retry) still probe.
      const confirmed =
        !initOptions.force &&
        untrack(() => state()) === "on" &&
        Notification.permission === "granted";
      if (!confirmed) await api.pushStatus();
      if (isStale()) return;
      if (Notification.permission === "denied") {
        setState("denied");
        return;
      }
      if (Notification.permission === "granted") {
        // A server restart keeps its state file, but re-posting makes the
        // device and the Space agree after either one lost the other.
        const active = await sync.repostExisting(initOptions);
        if (isStale()) return;
        if (active) {
          setState("on");
          return;
        }
      }
      if (isStale()) return;
      setState("off");
    } catch {
      if (!isStale()) setState("unavailable");
    }
  }

  async function initialise(initOptions: { force?: boolean } = {}) {
    if (activeOperation !== null) return;
    await readState(initOptions, null);
  }

  // Re-reads the browser capability and permission without ever asking the
  // browser for permission: the denied recovery path uses this from a button
  // or a return to the page, and only a user gesture may prompt.
  async function recheck(): Promise<DevicePushState> {
    const token = beginOperation();
    if (token === null) return state();
    setBusy(true);
    setError(null);
    try {
      await readState({ force: true }, token);
      return state();
    } finally {
      finishOperation(token);
    }
  }

  async function enable() {
    const token = beginOperation();
    if (token === null) return;
    const change = sync.beginChange();
    setBusy(true);
    setError(null);
    try {
      const permission = await Notification.requestPermission();
      if (change !== sync.generation()) return;
      if (permission !== "granted") {
        setState(permission === "denied" ? "denied" : "off");
        return;
      }
      const status = await api.pushStatus();
      if (change !== sync.generation()) return;
      const registration = await serviceWorkerReady();
      if (change !== sync.generation()) return;
      let subscription = await registration.pushManager.getSubscription();
      if (change !== sync.generation()) return;
      if (!subscription) {
        subscription = await registration.pushManager.subscribe({
          userVisibleOnly: true,
          applicationServerKey: urlBase64ToUint8Array(status.key),
        });
        if (change !== sync.generation()) return;
      }
      const body = subscriptionBody(subscription);
      if (!body) throw new Error("the browser returned no subscription keys");
      await api.subscribePush(body);
      if (change !== sync.generation()) return;
      sync.markSynced(change, body.endpoint);
      setState("on");
    } catch {
      if (change === sync.generation()) setError(t("notify.error"));
    } finally {
      finishOperation(token);
    }
  }

  async function turnOff() {
    const token = beginOperation();
    if (token === null) return;
    const change = sync.beginChange();
    setBusy(true);
    setError(null);
    try {
      const registration = await serviceWorkerReady();
      if (change !== sync.generation()) return;
      const subscription = await registration.pushManager.getSubscription();
      if (change !== sync.generation()) return;
      if (subscription) {
        // Delete the server record first. If that fails the device stays
        // subscribed, so the user can retry instead of leaving a stale entry.
        await api.unsubscribePush(subscription.endpoint);
        if (change !== sync.generation()) return;
        await subscription.unsubscribe();
        if (change !== sync.generation()) return;
      }
      setState("off");
    } catch {
      if (change === sync.generation()) setError(t("notify.error"));
    } finally {
      finishOperation(token);
    }
  }

  function retry() {
    if (activeOperation !== null) return;
    setError(null);
    setState("loading");
    void initialise({ force: true });
  }

  function reset() {
    sync.reset();
    activeOperation = null;
    setState("loading");
    setBusy(false);
    setError(null);
  }

  return {
    state,
    busy,
    error,
    permission,
    initialise,
    recheck,
    enable,
    turnOff,
    retry,
    reset,
  };
}
