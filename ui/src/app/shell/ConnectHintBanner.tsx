import { createMemo, createSignal, Show } from "solid-js";
import type { DeploymentConfig } from "@/shared/api";
import {
  type AppDownloadState,
  GetAppsDialog,
  resolveAppConnectability,
} from "@/shared/client-apps";
import { t } from "@/shared/i18n";
import { currentClientEnvironment, currentPushEnvironment, isIos } from "@/shared/lib/browser";
import Button from "@/shared/ui/Button";
import IconButton from "@/shared/ui/IconButton";

// Shown once after a phone connected through /connect, and once on the first
// workspace an iPhone on Safari opens: the browser can install the page it is
// already reading. No native install prompt is used, so the hint names the
// platform's own menu steps instead and says how several Spaces share one
// folder on the Home Screen. On iPhone the steps also open the Get the app
// dialog, and an Android installer the Deployment serves rides along as a
// quiet link.
export default function ConnectHintBanner(props: {
  onDismiss: () => void;
  // The Deployment this page resolved, which names the installers; absent
  // keeps the banner to its words.
  deployment?: DeploymentConfig | null;
  // The installers the server offers, or the Operator's off switch.
  downloads?: AppDownloadState;
  // Open Settings on this device's notification settings from the dialog.
  onOpenNotifications?: () => void;
  // Open Settings on the Connect phone view from the dialog.
  onOpenConnect?: () => void;
  // Open the desktop shell's Remote Access view for a Local Space on this computer.
  onOpenRemoteAccess?: () => void;
}) {
  const [appsOpen, setAppsOpen] = createSignal(false);
  const clientEnv = currentClientEnvironment();
  const ios = () => isIos(currentPushEnvironment());
  const pageLocation = {
    origin: window.location.origin,
    protocol: window.location.protocol,
    hostname: window.location.hostname,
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
  // The one Android address a phone can reach, by the rule the dialog applies.
  const androidHref = createMemo(() => {
    const known = apps();
    return known === null
      ? null
      : resolveAppConnectability({
          deployment: known.deployment,
          downloads: known.downloads,
          location: pageLocation,
          standalone: clientEnv.standalone,
          inAppBrowser: clientEnv.inAppBrowser,
        }).androidQrTarget;
  });
  const hint = () => t(ios() ? "connect.homeScreen.ios" : "connect.homeScreen.other");
  return (
    <div class="connect-hint" role="status">
      <p class="connect-hint__text">{t("connect.homeScreen.text")}</p>
      <p class="connect-hint__hint">
        {hint()}
        {/* An iPhone has no use for the Android installer, so it is not offered
            there; the iOS button below carries that reader's next step. */}
        <Show when={!ios() && androidHref()}>
          {(href) => (
            <>
              {" "}
              <Button variant="link" size="sm" href={href()} icon="download">
                {t("clientApps.android.apkOr")}
              </Button>
            </>
          )}
        </Show>
      </p>
      <IconButton
        icon="x"
        size="sm"
        class="connect-hint__dismiss"
        label={t("connect.homeScreen.dismiss")}
        onClick={props.onDismiss}
      />
      <Show when={ios() && apps()}>
        <Button variant="link" size="sm" onClick={() => setAppsOpen(true)}>
          {t("clientApps.ios.viewSteps")}
        </Button>
      </Show>
      <Show when={appsOpen() ? apps() : null}>
        {(known) => (
          <GetAppsDialog
            deployment={known().deployment}
            downloads={known().downloads}
            location={pageLocation}
            env={clientEnv}
            macArchitecture={null}
            onOpenNotifications={props.onOpenNotifications}
            onOpenConnect={props.onOpenConnect}
            onOpenRemoteAccess={props.onOpenRemoteAccess}
            onClose={() => setAppsOpen(false)}
          />
        )}
      </Show>
    </div>
  );
}
