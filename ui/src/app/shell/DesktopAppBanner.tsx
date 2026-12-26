// Shown once on the first workspace render when a Hosted Space opens in a
// desktop browser that has not installed Neha yet. Reuses the quiet roster
// `.connect-hint` card anatomy:
// - Branch A (macOS / Windows with a published installer on HTTPS): one-click
//   download for this OS + one-click `neha://open?origin=...` handoff for
//   readers who already installed the Desktop app.
// - Branch B (Linux, or macOS/Windows without a published installer, on HTTPS
//   when Chromium offered `beforeinstallprompt`): one-click browser app
//   install, with an optional desktop handoff link when reachable.
// Never shown on Local Spaces, plain-HTTP Hosted Spaces, mobile browsers,
// inside the Desktop or Android shells, or in an already-installed PWA.
import { createMemo, createSignal, onCleanup, Show } from "solid-js";
import { type DeploymentConfig, isLocalDeployment } from "@/shared/api";
import {
  appDownloadStateFrom,
  desktopOpenHref,
  effectiveClientDownloads,
  macDownloadLink,
  resolveAppConnectability,
  windowsDownloadLink,
} from "@/shared/client-apps";
import { t } from "@/shared/i18n";
import {
  type ClientEnvironment,
  canInstallFromPrompt,
  currentClientEnvironment,
  promptInstall,
  wasAppInstalled,
  watchAppInstalled,
  watchInstallPrompt,
} from "@/shared/lib/browser";
import Button from "@/shared/ui/Button";
import IconButton from "@/shared/ui/IconButton";

export const DESKTOP_APP_HINT_DISMISS_KEY = "neha.desktopAppHint.dismissed";

function readDismissed(): boolean {
  try {
    return window.localStorage.getItem(DESKTOP_APP_HINT_DISMISS_KEY) === "1";
  } catch {
    return false;
  }
}

function writeDismissed(): void {
  try {
    window.localStorage.setItem(DESKTOP_APP_HINT_DISMISS_KEY, "1");
  } catch {
    // Restricted storage keeps the dismissal for this visit only.
  }
}

export interface DesktopAppBannerProps {
  workspaceReady: boolean;
  accountId: string | null;
  deployment: DeploymentConfig | null;
  /** Suppresses this banner while a higher-priority connect hint is visible. */
  suppressed?: boolean;
  /** Optional page address override for tests; defaults to window.location. */
  location?: { origin: string; protocol: string; hostname: string; href?: string };
  /** Optional environment override for tests; defaults to currentClientEnvironment(). */
  env?: ClientEnvironment;
}

type DesktopBannerBranch =
  | {
      kind: "native";
      platform: "macos" | "windows";
      downloadHref: string;
      openOrigin: string;
    }
  | {
      kind: "pwa";
      openOrigin: string | null;
    };

export default function DesktopAppBanner(props: DesktopAppBannerProps) {
  const [dismissed, setDismissed] = createSignal(readDismissed());
  const [offered, setOffered] = createSignal(canInstallFromPrompt());
  const [installed, setInstalled] = createSignal(wasAppInstalled());
  const [downloaded, setDownloaded] = createSignal(false);

  onCleanup(watchInstallPrompt(() => setOffered(canInstallFromPrompt())));
  onCleanup(
    watchAppInstalled(() => {
      if (!wasAppInstalled()) return;
      writeDismissed();
      setInstalled(true);
      setDismissed(true);
    }),
  );

  const clientEnv = () => props.env ?? currentClientEnvironment();
  const pageLocation = () =>
    props.location ?? {
      origin: window.location.origin,
      protocol: window.location.protocol,
      hostname: window.location.hostname,
      href: window.location.href,
    };

  const branch = createMemo<DesktopBannerBranch | null>(() => {
    if (
      !props.workspaceReady ||
      props.accountId === null ||
      props.suppressed === true ||
      dismissed() ||
      installed()
    ) {
      return null;
    }
    const deployment = props.deployment;
    if (deployment === null || isLocalDeployment(deployment)) return null;

    const env = clientEnv();
    if (env.inNehaDesktopApp || env.inNehaAndroidApp || env.standalone) return null;
    if (env.platform !== "macos" && env.platform !== "windows" && env.platform !== "linux") {
      return null;
    }

    const downloads = appDownloadStateFrom(deployment);
    const view = effectiveClientDownloads(downloads);
    const connectability = resolveAppConnectability({
      deployment,
      downloads,
      location: pageLocation(),
      standalone: env.standalone,
      inAppBrowser: env.inAppBrowser,
    });

    if (env.platform === "macos" || env.platform === "windows") {
      const nativeLink =
        env.platform === "macos" ? macDownloadLink(view) : windowsDownloadLink(view);
      // Plain-HTTP Hosted Spaces cannot be handed to the Desktop app, so Branch
      // A requires a reachable desktop target origin alongside the installer.
      if (nativeLink !== null && connectability.desktopTargetOrigin !== null) {
        return {
          kind: "native",
          platform: env.platform,
          downloadHref: nativeLink.href,
          openOrigin: connectability.desktopTargetOrigin,
        };
      }
    }

    if (connectability.browserInstall === "available" && offered()) {
      return {
        kind: "pwa",
        openOrigin:
          env.platform === "macos" || env.platform === "windows"
            ? connectability.desktopTargetOrigin
            : null,
      };
    }

    return null;
  });

  const nativeBranch = createMemo(() => {
    const active = branch();
    return active?.kind === "native" ? active : null;
  });
  const pwaBranch = createMemo(() => {
    const active = branch();
    return active?.kind === "pwa" ? active : null;
  });

  function dismiss() {
    writeDismissed();
    setDismissed(true);
  }

  return (
    <>
      <Show when={nativeBranch()}>
        {(native) => (
          <div class="connect-hint" role="status">
            <p class="connect-hint__text">
              {t(
                native().platform === "windows"
                  ? "desktopApp.banner.titleWindows"
                  : "desktopApp.banner.titleMac",
              )}
            </p>
            <p class="connect-hint__hint">
              {t(
                downloaded() ? "desktopApp.banner.hintDownloaded" : "desktopApp.banner.hintNative",
              )}
            </p>
            <IconButton
              icon="x"
              size="xs"
              class="connect-hint__dismiss"
              label={t("desktopApp.banner.dismiss")}
              onClick={dismiss}
            />
            <div class="connect-hint__actions">
              <Button
                variant="primary"
                size="sm"
                href={native().downloadHref}
                icon={native().platform === "windows" ? "platform-windows" : "platform-apple"}
                onClick={() => setDownloaded(true)}
              >
                {t(
                  native().platform === "windows"
                    ? "clientApps.windows.download"
                    : "clientApps.macos.silicon",
                )}
              </Button>
              <Button
                variant={downloaded() ? "soft" : "link"}
                size="sm"
                href={desktopOpenHref(native().openOrigin)}
                icon="arrow-up-right"
              >
                {t("clientApps.desktop.openInstalled")}
              </Button>
            </div>
          </div>
        )}
      </Show>
      <Show when={pwaBranch()}>
        {(pwa) => (
          <div class="connect-hint" role="status">
            <p class="connect-hint__text">{t("desktopApp.banner.titlePwa")}</p>
            <p class="connect-hint__hint">{t("desktopApp.banner.hintPwa")}</p>
            <IconButton
              icon="x"
              size="xs"
              class="connect-hint__dismiss"
              label={t("desktopApp.banner.dismiss")}
              onClick={dismiss}
            />
            <div class="connect-hint__actions">
              <Button
                variant="primary"
                size="sm"
                icon="download"
                onClick={() => void promptInstall()}
              >
                {t("clientApps.browser.installNow")}
              </Button>
              <Show when={pwa().openOrigin}>
                {(origin) => (
                  <Button
                    variant="link"
                    size="sm"
                    href={desktopOpenHref(origin())}
                    icon="arrow-up-right"
                  >
                    {t("clientApps.desktop.openInstalled")}
                  </Button>
                )}
              </Show>
            </div>
          </div>
        )}
      </Show>
    </>
  );
}
