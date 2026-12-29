import { createEffect, createSignal, Loading, onSettled, Show } from "solid-js";
import type { DeploymentConfig } from "@/shared/api";
import { appDownloadStateFrom, GetAppsDialog } from "@/shared/client-apps";
import { type MessageKey, t } from "@/shared/i18n";
import {
  createDevicePushSetting,
  currentClientEnvironment,
  currentPushEnvironment,
  type DevicePushSettingController,
  type DevicePushState,
  isIos,
} from "@/shared/lib/browser";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import Switch from "@/shared/ui/Switch";

export { createDevicePushSetting, type DevicePushSettingController, type DevicePushState };

const STATE_MESSAGE: Record<DevicePushState, MessageKey> = {
  loading: "notify.loading",
  "desktop-shell": "notify.desktopShell",
  "insecure-origin": "notify.insecureOrigin",
  "ios-install": "notify.ios",
  "android-inapp": "notify.androidInapp",
  "android-webview": "notify.androidWebview",
  "browser-unsupported": "settings.notifications.device.unsupported",
  unavailable: "notify.unavailable",
  off: "settings.notifications.device.off",
  on: "settings.notifications.device.on",
  denied: "notify.denied",
};

// The Settings section's inline control that turns a browser into a
// notification device. A standalone mount initialises itself; the signed-in
// page passes its long-lived controller instead. The switch appears only in
// the two states it can change: every other state names the reason and, where
// a request can be retried, offers that one action.
export default function DevicePushSetting(props: {
  controller?: DevicePushSettingController;
  spaceMuted?: boolean;
  // The Deployment this page resolved, which lets the iOS note open the Add to
  // Home Screen steps in the Get the app dialog. Absent keeps the note alone.
  deployment?: DeploymentConfig | null;
}) {
  const controller = props.controller ?? createDevicePushSetting();
  const { state, busy, error } = controller;
  const [pending, setPending] = createSignal<boolean | null>(null);
  const [recheckBlocked, setRecheckBlocked] = createSignal(false);
  const switchable = () => state() === "on" || state() === "off";
  const pushEnv = () => currentPushEnvironment();
  const iosStandalone = () => {
    const env = pushEnv();
    return isIos(env) && env.standalone;
  };
  // A switch already shows whether it is on. Its note names the scope instead,
  // or the one reason delivery is currently stopped.
  const note = () => {
    if (state() === "denied") {
      return t(iosStandalone() ? "notify.denied.ios" : "notify.denied");
    }
    if (!switchable()) return t(STATE_MESSAGE[state()]);
    if (props.spaceMuted) return t("settings.notifications.device.muted");
    return t(
      state() === "on" ? "settings.notifications.device.on" : "settings.notifications.device.off",
    );
  };
  // The Home Screen steps an iPhone needs before it can notify at all.
  const [appsOpen, setAppsOpen] = createSignal(false);
  const clientEnv = currentClientEnvironment();
  const pageLocation = {
    origin: window.location.origin,
    protocol: window.location.protocol,
    hostname: window.location.hostname,
  };

  async function runRecheck(manual: boolean): Promise<void> {
    if (manual) setRecheckBlocked(false);
    const result = await controller.recheck();
    if (manual && result === "denied") setRecheckBlocked(true);
  }

  createEffect(
    () => state(),
    (current) => {
      if (current !== "denied") setRecheckBlocked(false);
    },
  );

  // A blocked permission is re-read when the reader returns to the page or the
  // browser reports a change. Both paths are read-only: only a click may prompt.
  createEffect(
    () => state(),
    (current) => {
      if (current !== "denied") return;
      const onVisibility = () => {
        if (document.visibilityState === "visible") void controller.recheck();
      };
      document.addEventListener("visibilitychange", onVisibility);
      let disposed = false;
      let permissionStatus: PermissionStatus | null = null;
      let onPermissionChange: (() => void) | null = null;
      const permissions = typeof navigator === "undefined" ? undefined : navigator.permissions;
      if (permissions && typeof permissions.query === "function") {
        let pending: Promise<PermissionStatus> | undefined;
        try {
          pending = permissions.query({ name: "notifications" });
        } catch {
          pending = undefined;
        }
        if (pending && typeof pending.then === "function") {
          void pending
            .then((status) => {
              if (disposed) return;
              permissionStatus = status;
              onPermissionChange = () => {
                void controller.recheck();
              };
              status.addEventListener?.("change", onPermissionChange);
            })
            .catch(() => {});
        }
      }
      return () => {
        disposed = true;
        document.removeEventListener("visibilitychange", onVisibility);
        if (permissionStatus && onPermissionChange) {
          permissionStatus.removeEventListener?.("change", onPermissionChange);
        }
      };
    },
  );

  onSettled(() => {
    if (!props.controller) void controller.initialise();
  });

  return (
    <div class="settings-notifications__device">
      <div class="detail-row detail-row--inline switch-row">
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
          <Show when={state() === "denied"}>
            <Button variant="quiet" disabled={busy()} onClick={() => void runRecheck(true)}>
              {busy() ? t("notify.denied.checking") : t("notify.denied.recheck")}
            </Button>
          </Show>
        </div>
      </div>
      <Show when={state() === "denied"}>
        <Banner tone="warning" role="status">
          {t(iosStandalone() ? "notify.denied.guide.ios" : "notify.denied.guide.web")}
        </Banner>
        <Show when={recheckBlocked()}>
          <p class="field__hint" role="status">
            {t("notify.denied.stillBlocked")}
          </p>
        </Show>
      </Show>
      <Show when={state() === "ios-install" && props.deployment}>
        <Button variant="link" size="sm" onClick={() => setAppsOpen(true)}>
          {t("clientApps.ios.addSteps")}
        </Button>
      </Show>
      <Show when={state() === "android-inapp" && props.deployment}>
        <Button variant="link" size="sm" onClick={() => setAppsOpen(true)}>
          {t("clientApps.inapp.openSteps")}
        </Button>
      </Show>
      <Show when={error()}>
        <p class="field__error" role="alert">
          {error()}
        </p>
      </Show>
      <Show when={appsOpen() ? props.deployment : null}>
        {(deployment) => (
          <Loading fallback={null}>
            <GetAppsDialog
              deployment={deployment()}
              downloads={appDownloadStateFrom(deployment())}
              location={pageLocation}
              env={clientEnv}
              onClose={() => setAppsOpen(false)}
            />
          </Loading>
        )}
      </Show>
    </div>
  );
}
