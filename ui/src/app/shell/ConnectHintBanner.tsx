import { createMemo, createSignal, Loading, onCleanup, Show } from "solid-js";
import type { DeploymentConfig } from "@/shared/api";
import {
  type AppDownloadState,
  GetAppsDialog,
  resolveAppConnectability,
} from "@/shared/client-apps";
import { t } from "@/shared/i18n";
import {
  canInstallFromPrompt,
  currentClientEnvironment,
  promptInstall,
  watchInstallPrompt,
} from "@/shared/lib/browser";
import Button from "@/shared/ui/Button";
import IconButton from "@/shared/ui/IconButton";

type BannerVariant =
  "ios-safari" | "ios-inapp" | "ios-other" | "android-browser" | "android-inapp" | "other";

// Shown once after a phone connected through /connect, and once on the first
// HTTPS workspace render in a mobile browser that has not installed Neha yet.
// On Android Chromium the primary button calls the browser's own install
// prompt directly; iOS Safari, non-Safari iOS, and third-party in-app browsers
// show one calm sentence and open the Get the app dialog for details.
export default function ConnectHintBanner(props: {
  onDismiss: () => void;
  // The Deployment this page resolved, which names the installers; absent
  // keeps the banner to its words and any native browser install prompt.
  deployment?: DeploymentConfig | null;
  // The installers the server offers, or the Operator's off switch.
  downloads?: AppDownloadState;
  // Optional page address override for tests; defaults to window.location.
  location?: { origin: string; protocol: string; hostname: string; href?: string };
}) {
  const [appsOpen, setAppsOpen] = createSignal(false);
  const [offered, setOffered] = createSignal(canInstallFromPrompt());
  onCleanup(watchInstallPrompt(() => setOffered(canInstallFromPrompt())));

  const clientEnv = currentClientEnvironment();
  const variant = (): BannerVariant => {
    if (clientEnv.platform === "ios") {
      if (clientEnv.iosSafari) return "ios-safari";
      return clientEnv.inAppBrowser ? "ios-inapp" : "ios-other";
    }
    if (clientEnv.platform === "android") {
      return clientEnv.inAppBrowser ? "android-inapp" : "android-browser";
    }
    return "other";
  };

  const pageLocation = () =>
    props.location ?? {
      origin: window.location.origin,
      protocol: window.location.protocol,
      hostname: window.location.hostname,
      href: window.location.href,
    };
  // The installers to offer, once the page knows both its Deployment and the
  // server's plan; the dialog is the same one the account menu opens.
  const apps = createMemo(() => {
    const deployment = props.deployment;
    const downloads = props.downloads;
    return deployment !== null &&
      deployment !== undefined &&
      downloads !== undefined &&
      downloads !== null
      ? { deployment, downloads }
      : null;
  });
  // Reachability for the Android system browser: both the APK download and the
  // one-tap `neha://open?url=...` handoff follow the same rules as the dialog.
  const androidConnectability = createMemo(() => {
    if (variant() !== "android-browser") return null;
    const known = apps();
    return known === null
      ? null
      : resolveAppConnectability({
          deployment: known.deployment,
          downloads: known.downloads,
          location: pageLocation(),
          standalone: clientEnv.standalone,
          inAppBrowser: clientEnv.inAppBrowser,
        });
  });
  const androidHref = () => androidConnectability()?.androidQrTarget ?? null;
  const androidOpenTarget = () => androidConnectability()?.androidOpenTarget ?? null;

  const headline = () => {
    switch (variant()) {
      case "ios-inapp":
      case "ios-other":
        return t("connect.homeScreen.iosOtherTitle");
      case "android-inapp":
        return t("connect.homeScreen.androidInappTitle");
      default:
        return t("connect.homeScreen.text");
    }
  };

  const hint = () => {
    switch (variant()) {
      case "ios-safari":
        return t("connect.homeScreen.ios");
      case "ios-inapp":
        return t("connect.homeScreen.iosInappBody");
      case "ios-other":
        return t("connect.homeScreen.iosOtherBody");
      case "android-browser":
        return offered()
          ? t("connect.homeScreen.androidPrompt")
          : t("connect.homeScreen.androidMenu");
      case "android-inapp":
        return t("connect.homeScreen.androidInappBody");
      default:
        return t("connect.homeScreen.other");
    }
  };

  const showAndroidPrompt = () => variant() === "android-browser" && offered();
  const showSteps = () => {
    if (apps() === null) return false;
    const current = variant();
    if (
      current === "ios-safari" ||
      current === "ios-inapp" ||
      current === "ios-other" ||
      current === "android-inapp"
    ) {
      return true;
    }
    return current === "android-browser" && !offered();
  };
  const hasActions = () =>
    showAndroidPrompt() || showSteps() || androidHref() !== null || androidOpenTarget() !== null;

  return (
    <div class="connect-hint" role="status">
      <p class="connect-hint__text">{headline()}</p>
      <p class="connect-hint__hint">{hint()}</p>
      <IconButton
        icon="x"
        size="xs"
        class="connect-hint__dismiss"
        label={t("connect.homeScreen.dismiss")}
        onClick={props.onDismiss}
      />
      <Show when={hasActions()}>
        <div class="connect-hint__actions">
          <Show when={showAndroidPrompt()}>
            <Button
              variant="primary"
              size="sm"
              icon="download"
              onClick={() => void promptInstall()}
            >
              {t("clientApps.android.addNow")}
            </Button>
          </Show>
          <Show when={showSteps()}>
            <Button variant="link" size="sm" onClick={() => setAppsOpen(true)}>
              {t("clientApps.ios.viewSteps")}
            </Button>
          </Show>
          <Show when={androidOpenTarget()}>
            {(href) => (
              <Button variant="link" size="sm" href={href()} icon="arrow-up-right">
                {t("clientApps.android.openInstalled")}
              </Button>
            )}
          </Show>
          <Show when={androidHref()}>
            {(href) => (
              <Button variant="link" size="sm" href={href()} icon="platform-android">
                {t("clientApps.android.apkOr")}
              </Button>
            )}
          </Show>
        </div>
      </Show>
      <Show when={appsOpen() ? apps() : null}>
        {(known) => (
          <Loading fallback={null}>
            <GetAppsDialog
              deployment={known().deployment}
              downloads={known().downloads}
              location={pageLocation()}
              env={clientEnv}
              onClose={() => setAppsOpen(false)}
            />
          </Loading>
        )}
      </Show>
    </div>
  );
}
