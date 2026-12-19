import { type Accessor, createSignal, onSettled, Show } from "solid-js";
import { api } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import {
  currentPushEnvironment,
  pushCapability,
  serviceWorkerReady,
  subscriptionBody,
  urlBase64ToUint8Array,
} from "@/shared/lib/browser";
import Button from "@/shared/ui/Button";
import Switch from "@/shared/ui/Switch";

// What the inline control has to say right now. The unavailable kinds name
// why this client cannot receive a Web Push notification, so the panel never
// offers an enable control that would be refused.
export type DevicePushState =
  | "loading"
  | "desktop-shell"
  | "insecure-origin"
  | "ios-install"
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
  initialise: () => Promise<void>;
  enable: () => Promise<void>;
  turnOff: () => Promise<void>;
  retry: () => void;
}

const STATE_MESSAGE: Record<DevicePushState, MessageKey> = {
  loading: "notify.loading",
  "desktop-shell": "notify.desktopShell",
  "insecure-origin": "notify.insecureOrigin",
  "ios-install": "notify.ios",
  "android-webview": "notify.androidWebview",
  "browser-unsupported": "settings.notifications.device.unsupported",
  unavailable: "notify.unavailable",
  off: "notify.device.off",
  on: "notify.device.on",
  denied: "notify.denied",
};

// The signed-in page owns the controller so an existing subscription is
// re-posted on every client open, not only when the User visits Notifications.
// The Space holds the subscriptions and the one VAPID key; this only asks the
// browser and stores what it answered.
export function createDevicePushSetting(): DevicePushSettingController {
  const [state, setState] = createSignal<DevicePushState>("loading");
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const support = () => pushCapability(currentPushEnvironment());

  async function initialise() {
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
    if (capability === "android-webview") {
      setState("android-webview");
      return;
    }
    if (capability === "insecure-origin") {
      setState("insecure-origin");
      return;
    }
    try {
      await api.pushStatus();
      if (Notification.permission === "denied") {
        setState("denied");
        return;
      }
      if (Notification.permission === "granted") {
        const registration = await serviceWorkerReady();
        const subscription = await registration.pushManager.getSubscription();
        if (subscription) {
          const body = subscriptionBody(subscription);
          // A server restart keeps its state file, but re-posting makes the
          // device and the Space agree after either one lost the other.
          if (body) await api.subscribePush(body);
          setState("on");
          return;
        }
      }
      setState("off");
    } catch {
      setState("unavailable");
    }
  }

  async function enable() {
    setBusy(true);
    setError(null);
    try {
      const permission = await Notification.requestPermission();
      if (permission !== "granted") {
        setState(permission === "denied" ? "denied" : "off");
        return;
      }
      const status = await api.pushStatus();
      const registration = await serviceWorkerReady();
      let subscription = await registration.pushManager.getSubscription();
      if (!subscription) {
        subscription = await registration.pushManager.subscribe({
          userVisibleOnly: true,
          applicationServerKey: urlBase64ToUint8Array(status.key),
        });
      }
      const body = subscriptionBody(subscription);
      if (!body) throw new Error("the browser returned no subscription keys");
      await api.subscribePush(body);
      setState("on");
    } catch {
      setError(t("notify.error"));
    } finally {
      setBusy(false);
    }
  }

  async function turnOff() {
    setBusy(true);
    setError(null);
    try {
      const registration = await serviceWorkerReady();
      const subscription = await registration.pushManager.getSubscription();
      if (subscription) {
        // Delete the server record first. If that fails the device stays
        // subscribed, so the user can retry instead of leaving a stale entry.
        await api.unsubscribePush(subscription.endpoint);
        await subscription.unsubscribe();
      }
      setState("off");
    } catch {
      setError(t("notify.error"));
    } finally {
      setBusy(false);
    }
  }

  function retry() {
    setError(null);
    setState("loading");
    void initialise();
  }

  return { state, busy, error, initialise, enable, turnOff, retry };
}

// The Settings section's inline control that turns a browser into a
// notification device. A standalone mount initialises itself; the signed-in
// page passes its long-lived controller instead. The switch appears only in
// the two states it can change: every other state names the reason and, where
// a request can be retried, offers that one action.
export default function DevicePushSetting(props: {
  controller?: DevicePushSettingController;
  spaceMuted?: boolean;
}) {
  const controller = props.controller ?? createDevicePushSetting();
  const { state, busy, error } = controller;
  const [pending, setPending] = createSignal<boolean | null>(null);
  const switchable = () => state() === "on" || state() === "off";
  // A switch already shows whether it is on. Its note names the scope instead,
  // or the one reason delivery is currently stopped.
  const note = () => {
    if (!switchable()) return t(STATE_MESSAGE[state()]);
    if (props.spaceMuted) return t("settings.notifications.device.muted");
    return t("settings.notifications.device.scope");
  };

  onSettled(() => {
    if (!props.controller) void controller.initialise();
  });

  return (
    <div class="settings-notifications__device">
      <div class="detail-row detail-row--inline check-row">
        <div class="detail-row__head">
          <span class="detail-row__label">{t("settings.notifications.device.title")}</span>
          <span class="detail-row__note" role="status">
            {note()}
          </span>
        </div>
        <div class="detail-row__value">
          <Show when={switchable()}>
            <Switch
              checked={pending() ?? state() === "on"}
              disabled={busy()}
              ariaLabel={t("settings.notifications.device.switch")}
              onChange={(enabled) => {
                setPending(enabled);
                const action = enabled ? controller.enable() : controller.turnOff();
                const clearPending = () => setPending(null);
                void action.then(clearPending, clearPending);
              }}
            />
          </Show>
          <Show when={state() === "unavailable"}>
            <Button variant="quiet" disabled={busy()} onClick={() => controller.retry()}>
              {t("notify.retry")}
            </Button>
          </Show>
        </div>
      </div>
      <Show when={error()}>
        <p class="field__error" role="alert">
          {error()}
        </p>
      </Show>
    </div>
  );
}
