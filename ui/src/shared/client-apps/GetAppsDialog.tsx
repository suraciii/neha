import { createMemo, createSignal, For, onCleanup, Show } from "solid-js";
import { t } from "@/shared/i18n";
import {
  type ClientEnvironment,
  canInstallFromPrompt,
  notificationsGranted,
  promptInstall,
  wasAppInstalled,
  watchAppInstalled,
  watchInstallPrompt,
} from "@/shared/lib/browser";
import Badge from "@/shared/ui/Badge";
import Button from "@/shared/ui/Button";
import CopyableValue from "@/shared/ui/CopyableValue";
import DialogShell from "@/shared/ui/DialogShell";
import Icon, { type IconName } from "@/shared/ui/Icon";
import LinkQr from "@/shared/ui/LinkQr";
import "./GetAppsDialog.css";
import type { AppDeploymentFacts } from "./connectability";
import { type AppDownloadState, desktopOpenHref, isLoopbackHostname, isLoopbackUrl } from "./model";
import {
  type AppGuide,
  androidDownloadLink,
  type DownloadLink,
  type LoginPlatform,
  macDownloadLinks,
  releasesLink,
  resolveAppGuide,
  windowsDownloadLink,
} from "./presentation";

export interface GetAppsDialogProps {
  /** The Deployment facts this page resolved. */
  deployment: AppDeploymentFacts;
  /** The installers the server offers, or the Operator's off switch. */
  downloads: AppDownloadState;
  /** The page's own address, so the dialog can decide reachability. */
  location: { origin: string; protocol: string; hostname: string };
  /** The browser facts this page runs in. */
  env: ClientEnvironment;
  /** The Mac's CPU architecture, when the browser would say. */
  macArchitecture: "arm64" | "x64" | null;
  /** Platform explicitly picked by the reader (e.g. from the login platform row). */
  initialPlatform?: LoginPlatform;
  /** Close the dialog. */
  onClose: () => void;
  /** Open the notification settings beside an already installed Home Screen app. */
  onOpenNotifications?: () => void;
  /** Open Settings on this Space's Connect phone view, where the installed Android app pairs. */
  onOpenConnect?: () => void;
  /** Open the desktop shell's Remote Access view for a Local Space on this computer. */
  onOpenRemoteAccess?: () => void;
}

// One dialog for every "how do I get the native app" question. It is a pure
// function of the browser it runs in and the plan the server resolved: the
// primary block is this reader's own device, the blocks below name what is
// left, and nothing is offered that the deployment cannot actually serve.
export default function GetAppsDialog(props: GetAppsDialogProps) {
  const guide = createMemo<AppGuide>(() =>
    resolveAppGuide({
      env: props.env,
      deployment: props.deployment,
      downloads: props.downloads,
      location: props.location,
      initialPlatform: props.initialPlatform,
    }),
  );
  const downloads = () => guide().downloads;
  // The desktop primary block shows the releases page itself when the active
  // platform has no installer to offer, so the quiet footer link would be the
  // same control twice on one screen.
  const releasesIsPrimary = createMemo(() => {
    const value = guide();
    if (releasesLink(value.downloads) === null) return false;
    if (value.branch === "macos") {
      return macDownloadLinks(value.downloads, props.macArchitecture) === null;
    }
    if (value.branch === "windows") {
      return windowsDownloadLink(value.downloads) === null;
    }
    return false;
  });

  return (
    <DialogShell
      title={t("clientApps.title")}
      closeLabel={t("clientApps.close")}
      size="md"
      onClose={props.onClose}
    >
      <div class="get-apps">
        <Show when={guide().branch === "ios-safari"}>
          <IosSafariGuide guide={guide()} />
        </Show>
        <Show when={guide().branch === "ios-other"}>
          <IosOtherGuide guide={guide()} location={props.location} />
        </Show>
        <Show when={guide().branch === "ios-installed"}>
          <IosInstalledGuide onOpenNotifications={props.onOpenNotifications} />
        </Show>
        <Show when={guide().branch === "ios-desktop"}>
          <IosDesktopGuide guide={guide()} location={props.location} />
        </Show>
        <Show when={guide().branch === "macos"}>
          <DesktopGuide
            platform="macos"
            guide={guide()}
            macArchitecture={props.env.platform === "macos" ? props.macArchitecture : null}
          />
        </Show>
        <Show when={guide().branch === "windows"}>
          <DesktopGuide platform="windows" guide={guide()} macArchitecture={null} />
        </Show>
        <Show when={guide().branch === "android-browser" || guide().branch === "android-inapp"}>
          <AndroidGuide
            guide={guide()}
            location={props.location}
            onOpenConnect={props.onOpenConnect}
          />
        </Show>
        <Show when={guide().branch === "android-desktop"}>
          <AndroidDesktopGuide guide={guide()} onOpenConnect={props.onOpenConnect} />
        </Show>
        <Show when={guide().branch === "linux"}>
          <LinuxGuide guide={guide()} />
        </Show>
        <Show when={guide().branch === "desktop-shell" || guide().branch === "android-shell"}>
          <ShellGuide
            guide={guide()}
            branch={guide().branch}
            onOpenConnect={props.onOpenConnect}
            onOpenRemoteAccess={props.onOpenRemoteAccess}
          />
        </Show>
        <Show when={guide().branch === "other"}>
          <OtherDeviceGuide guide={guide()} />
        </Show>

        <Show when={guide().showBrowserAlternative}>
          <BrowserInstallBlock />
        </Show>
        <Show when={guide().others.length > 0}>
          <OtherDevices
            guide={guide()}
            location={props.location}
            onOpenConnect={props.onOpenConnect}
          />
        </Show>
        <Show when={!releasesIsPrimary()}>
          <Show when={releasesLink(downloads())}>
            {(link) => (
              <p class="get-apps__releases">
                <a href={link().href} target="_blank" rel="noopener noreferrer">
                  {t("clientApps.releases")}
                </a>
              </p>
            )}
          </Show>
        </Show>
      </div>
    </DialogShell>
  );
}

// iOS Safari: the three steps that add the Space to the Home Screen.
function IosSafariGuide(props: { guide: AppGuide }) {
  return (
    <section class="get-apps__primary" aria-labelledby="get-apps-primary-title">
      <h3 class="get-apps__primary-title" id="get-apps-primary-title">
        {t("clientApps.ios.safariTitle")}
      </h3>
      <p class="get-apps__text">{t("clientApps.ios.safariBody")}</p>
      <ol class="get-apps__steps">
        <li>{t("clientApps.ios.safariStep1")}</li>
        <li>{t("clientApps.ios.safariStep2")}</li>
        <li>{t("clientApps.ios.safariStep3")}</li>
      </ol>
      <Show when={props.guide.consoleRoot}>
        <p class="get-apps__note">{t("clientApps.ios.spaceNote")}</p>
      </Show>
      <Show when={props.guide.connectability.browserInstall === "needs-https"}>
        <p class="get-apps__note">{t("clientApps.ios.httpsNote")}</p>
      </Show>
    </section>
  );
}

// iOS behind a browser that cannot add a Home Screen app.
function IosOtherGuide(props: { guide: AppGuide; location: { origin: string } }) {
  const browserUrl = () =>
    props.guide.consoleRoot ? `${props.location.origin}/console` : props.location.origin;
  return (
    <section class="get-apps__primary" aria-labelledby="get-apps-primary-title">
      <h3 class="get-apps__primary-title" id="get-apps-primary-title">
        {t("clientApps.ios.otherTitle")}
      </h3>
      <p class="get-apps__text">{t("clientApps.ios.otherBody")}</p>
      <ol class="get-apps__steps">
        <li>{t("clientApps.ios.otherStep1")}</li>
        <li>{t("clientApps.ios.otherStep2")}</li>
      </ol>
      <CopyableValue value={browserUrl()} class="get-apps__copy" />
    </section>
  );
}

function IosInstalledGuide(props: { onOpenNotifications?: () => void }) {
  return (
    <section class="get-apps__primary" aria-labelledby="get-apps-primary-title">
      <h3 class="get-apps__primary-title" id="get-apps-primary-title">
        {t("clientApps.ios.alreadyAdded")}
      </h3>
      {/* The link is for a device that has not turned notifications on yet. */}
      <Show when={props.onOpenNotifications && !notificationsGranted()}>
        <Button variant="link" size="sm" onClick={() => props.onOpenNotifications?.()}>
          {t("clientApps.ios.notifications")}
        </Button>
      </Show>
    </section>
  );
}

function reachablePhoneOrigin(
  guide: AppGuide,
  location: { origin: string; hostname: string },
): string | null {
  const target = guide.connectability.desktopTargetOrigin;
  const base =
    target !== null && !isLoopbackUrl(target)
      ? target
      : isLoopbackHostname(location.hostname)
        ? null
        : location.origin;
  if (base === null) return null;
  return guide.consoleRoot ? `${base.replace(/\/+$/, "")}/console` : base;
}

// Desktop reader explicitly inspecting iPhone / iPad instructions: show a
// scannable QR and copyable origin for Safari on the phone, never instructions
// telling a computer browser to tap Share at the bottom.
function IosDesktopGuide(props: {
  guide: AppGuide;
  location: { origin: string; hostname: string };
}) {
  const origin = () => reachablePhoneOrigin(props.guide, props.location);
  return (
    <section class="get-apps__primary" aria-labelledby="get-apps-primary-title">
      <h3
        class="get-apps__primary-title get-apps__device-title--with-icon"
        id="get-apps-primary-title"
      >
        <Icon name="smartphone" size="sm" />
        <span>{t("clientApps.ios.desktopTitle")}</span>
      </h3>
      <Show
        when={origin()}
        fallback={<p class="get-apps__note">{t("clientApps.other.iosLoopbackHint")}</p>}
      >
        {(address) => (
          <>
            <p class="get-apps__text">{t("clientApps.ios.desktopBody")}</p>
            <div class="get-apps__qr">
              <LinkQr
                value={address()}
                label={t("clientApps.qr.openOnPhone")}
                class="get-apps__qr-code"
              />
              <CopyableValue value={address()} class="get-apps__copy" />
            </div>
          </>
        )}
      </Show>
    </section>
  );
}

// Desktop reader explicitly inspecting Android: show the APK download, the
// phone-scannable QR code, and the deployment pairing hint without mobile-only
// browser PWA actions.
function AndroidDesktopGuide(props: { guide: AppGuide; onOpenConnect?: () => void }) {
  const apk = createMemo(() => androidDownloadLink(props.guide.downloads));
  return (
    <section class="get-apps__primary" aria-labelledby="get-apps-primary-title">
      <h3
        class="get-apps__primary-title get-apps__device-title--with-icon"
        id="get-apps-primary-title"
      >
        <Icon name="platform-android" size="sm" />
        <span>{t("clientApps.android.title")}</span>
      </h3>
      <Show when={apk()}>{(link) => <DownloadAnchor link={link()} variant="primary" />}</Show>
      <Show when={props.guide.connectability.androidQrTarget}>
        {(target) => (
          <div class="get-apps__qr">
            <LinkQr value={target()} label={t("clientApps.qr.android")} class="get-apps__qr-code" />
            <p class="get-apps__note">{t("clientApps.qr.android")}</p>
          </div>
        )}
      </Show>
      <p class="get-apps__note">{t("clientApps.other.androidHint")}</p>
      <PairingHint guide={props.guide} onOpenConnect={props.onOpenConnect} showQr />
    </section>
  );
}

// The macOS and Windows primary blocks: the download, the preview badge, and
// the handoff that opens the page in the app once it is installed.
function DesktopGuide(props: {
  platform: "macos" | "windows";
  guide: AppGuide;
  macArchitecture: "arm64" | "x64" | null;
}) {
  const macLinks = createMemo(() =>
    props.platform === "macos"
      ? macDownloadLinks(props.guide.downloads, props.macArchitecture)
      : null,
  );
  const windows = createMemo(() =>
    props.platform === "windows" ? windowsDownloadLink(props.guide.downloads) : null,
  );
  // An HTTP dev build, or an N-1 server that only names its releases page, has
  // no direct installer to link; the releases page is then the primary button
  // rather than an empty action row.
  const releases = createMemo(() => releasesLink(props.guide.downloads));
  return (
    <section class="get-apps__primary" aria-labelledby="get-apps-primary-title">
      <div class="get-apps__primary-head">
        <h3 class="get-apps__primary-title" id="get-apps-primary-title">
          {t(props.platform === "macos" ? "clientApps.desktop.title" : "clientApps.windows.title")}
        </h3>
        <Badge>{t("clientApps.desktop.preview")}</Badge>
      </div>
      <p class="get-apps__text">
        {t(props.platform === "macos" ? "clientApps.desktop.text" : "clientApps.windows.text")}
      </p>
      <div class="get-apps__actions">
        <Show when={macLinks()}>
          {(links) => (
            <>
              <DownloadAnchor link={links().primary} variant="primary" />
              <Show when={links().secondary}>
                {(secondary) => <DownloadAnchor link={secondary()} variant="link" />}
              </Show>
            </>
          )}
        </Show>
        <Show when={windows()}>{(link) => <DownloadAnchor link={link()} variant="primary" />}</Show>
        <Show when={macLinks() === null && windows() === null}>
          <Show when={releases()}>
            {(link) => (
              <Button
                href={link().href}
                variant="primary"
                size="sm"
                icon="download"
                target="_blank"
                rel="noopener noreferrer"
              >
                {t("clientApps.releases")}
              </Button>
            )}
          </Show>
        </Show>
      </div>
      <DesktopHandoff guide={props.guide} platform={props.platform} />
      <p class="get-apps__note">{t("clientApps.desktop.previewHint")}</p>
    </section>
  );
}

// The "open it in the desktop app, or copy the address" row.
function DesktopHandoff(props: { guide: AppGuide; platform: "macos" | "windows" }) {
  const connectability = () => props.guide.connectability;
  return (
    <div class="get-apps__handoff">
      <Show
        when={connectability().desktopTargetOrigin}
        fallback={
          // No handoff target and no named reason means the deployment simply
          // names no address a client could use; saying "this computer only"
          // there would be a lie about a Hosted deployment.
          <Show when={connectability().desktopBlocker}>
            {(blocker) => (
              <p class="get-apps__note">
                {t(
                  blocker() === "plain-http-lan"
                    ? "clientApps.desktop.plainHttp"
                    : "clientApps.desktop.localLoopback",
                )}
              </p>
            )}
          </Show>
        }
      >
        {(origin) => (
          <>
            <Button href={desktopOpenHref(origin())} variant="soft" size="sm" icon="arrow-up-right">
              {t("clientApps.desktop.openInstalled")}
            </Button>
            <p class="get-apps__note">
              {t(
                props.platform === "windows"
                  ? "clientApps.windows.connectHint"
                  : "clientApps.desktop.connectHint",
              )}
            </p>
            <CopyableValue value={origin()} class="get-apps__copy" />
          </>
        )}
      </Show>
    </div>
  );
}

// The Android primary block: the installer, the browser app alternative, and
// what the reader should do inside a third-party browser first.
function AndroidGuide(props: {
  guide: AppGuide;
  location: { origin: string };
  onOpenConnect?: () => void;
}) {
  const inApp = () => props.guide.branch === "android-inapp";
  const inAppBrowserUrl = () =>
    props.guide.consoleRoot ? `${props.location.origin}/console` : props.location.origin;
  const apk = createMemo(() => androidDownloadLink(props.guide.downloads));
  // A phone cannot scan a code drawn on its own screen, so this block - the
  // reader's own Android device - offers the installer and the browser app.
  // The code lives in the other-devices block, where a computer reads it.
  return (
    <section class="get-apps__primary" aria-labelledby="get-apps-primary-title">
      <Show when={inApp()}>
        <h3 class="get-apps__primary-title" id="get-apps-primary-title">
          {t("clientApps.android.inappTitle")}
        </h3>
        <p class="get-apps__text">{t("clientApps.android.inappBody")}</p>
        <CopyableValue value={inAppBrowserUrl()} class="get-apps__copy" />
      </Show>
      <Show when={!inApp()}>
        <h3 class="get-apps__primary-title" id="get-apps-primary-title">
          {t("clientApps.android.title")}
        </h3>
        <div class="get-apps__paths">
          <Show when={apk()}>
            {(link) => (
              <div class="get-apps__path">
                <DownloadAnchor link={link()} variant="primary" />
                <p class="get-apps__note">{t("clientApps.android.apkHint")}</p>
              </div>
            )}
          </Show>
          <Show when={props.guide.connectability.browserInstall === "available"}>
            <div class="get-apps__path">
              <p class="get-apps__text">{t("clientApps.browser.addHint")}</p>
              <InstallAsAppButton surface="mobile" />
            </div>
          </Show>
          <Show
            when={
              props.guide.connectability.browserInstall === "already-installed" && apk() === null
            }
          >
            <p class="get-apps__note">{t("clientApps.browser.alreadyInstalled")}</p>
          </Show>
          <Show
            when={props.guide.connectability.browserInstall === "needs-https" && apk() === null}
          >
            <p class="get-apps__note">{t("clientApps.browser.https")}</p>
          </Show>
        </div>
        <Show when={apk() !== null}>
          <PairingHint guide={props.guide} onOpenConnect={props.onOpenConnect} showQr={false} />
        </Show>
      </Show>
    </section>
  );
}

// The browser's own install offer, when it made one; otherwise the one-line
// menu instruction. The offer arrives once per page load, so the button
// follows it: a dialog open when it arrives gains the button, a spent prompt
// falls back to the instruction, and a confirmed `appinstalled` switches to
// the quiet installed note.
function InstallAsAppButton(props: { surface: "mobile" | "desktop" }) {
  const [offered, setOffered] = createSignal(canInstallFromPrompt());
  const [installed, setInstalled] = createSignal(wasAppInstalled());
  onCleanup(watchInstallPrompt(() => setOffered(canInstallFromPrompt())));
  onCleanup(watchAppInstalled(() => setInstalled(wasAppInstalled())));
  return (
    <Show
      when={!installed()}
      fallback={<p class="get-apps__note">{t("clientApps.browser.alreadyInstalled")}</p>}
    >
      <Show
        when={offered()}
        fallback={
          <p class="get-apps__note">
            {t(
              props.surface === "mobile"
                ? "clientApps.android.addHint"
                : "clientApps.browser.desktopHint",
            )}
          </p>
        }
      >
        <Button variant="primary" size="sm" icon="download" onClick={() => void promptInstall()}>
          {t(
            props.surface === "mobile"
              ? "clientApps.android.addNow"
              : "clientApps.browser.installNow",
          )}
        </Button>
      </Show>
    </Show>
  );
}

// How the installed app joins this Deployment.
function PairingHint(props: {
  guide: AppGuide;
  onOpenConnect?: () => void;
  /** Whether to draw the deployment address as a code. A phone cannot scan its own screen. */
  showQr?: boolean;
}) {
  const pairing = () => props.guide.connectability.androidPairing;
  const showQr = () => props.showQr !== false;
  return (
    <>
      <Show when={pairing() === "connect"}>
        <p class="get-apps__note">{t("clientApps.connect.afterInstall")}</p>
        <Show when={props.onOpenConnect}>
          <Button variant="link" size="sm" onClick={() => props.onOpenConnect?.()}>
            {t("clientApps.connect.openSettings")}
          </Button>
        </Show>
      </Show>
      <Show when={pairing() === "direct-access"}>
        <p class="get-apps__note">{t("clientApps.connect.directAfterInstall")}</p>
      </Show>
      <Show when={props.guide.deploymentAddress}>
        {(address) => (
          <>
            <p class="get-apps__note">{t("clientApps.connect.switchSpaces")}</p>
            <Show
              when={showQr()}
              fallback={<CopyableValue value={address()} class="get-apps__copy" />}
            >
              <div class="get-apps__qr">
                <LinkQr
                  value={address()}
                  label={t("clientApps.qr.deployment")}
                  class="get-apps__qr-code"
                />
                <CopyableValue value={address()} class="get-apps__copy" />
              </div>
            </Show>
          </>
        )}
      </Show>
    </>
  );
}

function LinuxGuide(props: { guide: AppGuide }) {
  return (
    <section class="get-apps__primary" aria-labelledby="get-apps-primary-title">
      <h3
        class="get-apps__primary-title get-apps__device-title--with-icon"
        id="get-apps-primary-title"
      >
        <Icon name="terminal" size="sm" />
        <span>{t("clientApps.linux.title")}</span>
      </h3>
      <p class="get-apps__text">{t("clientApps.linux.body")}</p>
      <Show when={props.guide.connectability.browserInstall === "already-installed"}>
        <p class="get-apps__note">{t("clientApps.browser.alreadyInstalled")}</p>
      </Show>
      <Show when={props.guide.connectability.browserInstall === "needs-https"}>
        <p class="get-apps__note">{t("clientApps.browser.https")}</p>
      </Show>
    </section>
  );
}

// Inside a Neha shell: never offer the shell's own installer again.
function ShellGuide(props: {
  guide: AppGuide;
  branch: AppGuide["branch"];
  onOpenConnect?: () => void;
  onOpenRemoteAccess?: () => void;
}) {
  const android = createMemo(() => androidDownloadLink(props.guide.downloads));
  // A Local Space read on this computer only, with no way for a phone to reach
  // it: the note and the Remote Access jump live here, in the one branch a
  // shell page ever reaches. Direct access already gives the phone its code,
  // so the note would be wrong there.
  const loopbackOnly = () =>
    props.guide.connectability.desktopBlocker === "local-loopback" &&
    props.guide.connectability.androidPairing === "unavailable";
  return (
    <section class="get-apps__primary" aria-labelledby="get-apps-primary-title">
      <Show when={props.branch === "android-shell"}>
        <h3 class="get-apps__primary-title" id="get-apps-primary-title">
          {t("clientApps.android.title")}
        </h3>
        <p class="get-apps__text">{t("clientApps.browser.addHint")}</p>
      </Show>
      <Show when={props.branch === "desktop-shell"}>
        <h3 class="get-apps__primary-title" id="get-apps-primary-title">
          {t("clientApps.android.title")}
        </h3>
        <Show when={android()}>{(link) => <DownloadAnchor link={link()} variant="primary" />}</Show>
        {/* The desktop shell's own reader is at a computer, so the phone's
            download code belongs here beside the installer, not in a second
            Android block below. */}
        <Show when={props.guide.connectability.androidQrTarget}>
          {(target) => (
            <div class="get-apps__qr">
              <LinkQr
                value={target()}
                label={t("clientApps.qr.android")}
                class="get-apps__qr-code"
              />
              <p class="get-apps__note">{t("clientApps.qr.android")}</p>
            </div>
          )}
        </Show>
        <PairingHint guide={props.guide} onOpenConnect={props.onOpenConnect} />
        <Show when={loopbackOnly()}>
          <p class="get-apps__note">{t("clientApps.mobile.localLoopback")}</p>
          <Show when={props.onOpenRemoteAccess}>
            <Button variant="link" size="sm" onClick={() => props.onOpenRemoteAccess?.()}>
              {t("clientApps.desktop.remoteAccess")}
            </Button>
          </Show>
        </Show>
      </Show>
    </section>
  );
}

function OtherDeviceGuide(props: { guide: AppGuide }) {
  const alreadyInstalled = () => props.guide.connectability.browserInstall === "already-installed";
  return (
    <section class="get-apps__primary" aria-labelledby="get-apps-primary-title">
      <Show
        when={!alreadyInstalled()}
        fallback={
          <>
            <h3 class="get-apps__primary-title" id="get-apps-primary-title">
              {t("clientApps.browser.alreadyInstalledTitle")}
            </h3>
            <p class="get-apps__text">{t("clientApps.browser.alreadyInstalled")}</p>
          </>
        }
      >
        <h3 class="get-apps__primary-title" id="get-apps-primary-title">
          {t("clientApps.browser.add")}
        </h3>
        <p class="get-apps__text">{t("clientApps.browser.addHint")}</p>
        <Show when={props.guide.connectability.browserInstall === "available"}>
          <InstallAsAppButton surface="desktop" />
        </Show>
        <Show when={props.guide.connectability.browserInstall === "needs-https"}>
          <p class="get-apps__note">{t("clientApps.browser.https")}</p>
        </Show>
      </Show>
    </section>
  );
}

function BrowserInstallBlock() {
  return (
    <section class="get-apps__secondary" aria-label={t("clientApps.browser.add")}>
      <p class="get-apps__text">{t("clientApps.browser.addHint")}</p>
      <InstallAsAppButton surface="desktop" />
    </section>
  );
}

// The devices below the primary block, each with its own next step.
function OtherDevices(props: {
  guide: AppGuide;
  location: { origin: string; hostname: string };
  onOpenConnect?: () => void;
}) {
  // A phone that scanned or was handed this computer's loopback address would
  // only reach itself, so the iPhone block names an address a phone can open:
  // the external origin when the Deployment has one, this page's own origin
  // when it is not loopback, and no address at all otherwise.
  const phoneOrigin = () => reachablePhoneOrigin(props.guide, props.location);
  const deviceIcon = (device: AppGuide["others"][number]): IconName => {
    switch (device) {
      case "android":
        return "platform-android";
      case "macos":
        return "platform-apple";
      case "windows":
        return "platform-windows";
      case "ios":
        return "smartphone";
    }
  };
  return (
    <section class="get-apps__devices" aria-labelledby="get-apps-other-title">
      <h3 class="get-apps__devices-title" id="get-apps-other-title">
        {t("clientApps.other.title")}
      </h3>
      <For each={props.guide.others}>
        {(device) => (
          <div class="get-apps__device">
            <h4 class="get-apps__device-title get-apps__device-title--with-icon">
              <Icon name={deviceIcon(device)} size="sm" />
              <span>
                {t(
                  device === "android"
                    ? "clientApps.other.android"
                    : device === "macos"
                      ? "clientApps.other.macos"
                      : device === "windows"
                        ? "clientApps.other.windows"
                        : "clientApps.other.ios",
                )}
              </span>
            </h4>
            <Show when={device === "android"}>
              <div class="get-apps__device-body">
                <Show when={androidDownloadLink(props.guide.downloads)}>
                  {(link) => <DownloadAnchor link={link()} variant="link" />}
                </Show>
                <Show when={props.guide.connectability.androidQrTarget}>
                  {(target) => (
                    <div class="get-apps__qr">
                      <LinkQr
                        value={target()}
                        label={t("clientApps.qr.android")}
                        class="get-apps__qr-code"
                      />
                      <p class="get-apps__note">{t("clientApps.qr.android")}</p>
                    </div>
                  )}
                </Show>
                <p class="get-apps__note">{t("clientApps.other.androidHint")}</p>
                {/* A computer's reader reads the code, so the phone's second
                    step is spelled out beside the download. */}
                <PairingHint guide={props.guide} onOpenConnect={props.onOpenConnect} showQr />
              </div>
            </Show>
            <Show when={device === "macos"}>
              <div class="get-apps__device-body">
                <Show when={macDownloadLinks(props.guide.downloads, null)}>
                  {(links) => (
                    <>
                      <DownloadAnchor link={links().primary} variant="link" />
                      {/* Both architectures: an Intel Mac reader on an intranet
                          with no releases page has nowhere else to go. */}
                      <Show when={links().secondary}>
                        {(secondary) => <DownloadAnchor link={secondary()} variant="link" />}
                      </Show>
                    </>
                  )}
                </Show>
              </div>
            </Show>
            <Show when={device === "windows"}>
              <div class="get-apps__device-body">
                <Show when={windowsDownloadLink(props.guide.downloads)}>
                  {(link) => <DownloadAnchor link={link()} variant="link" />}
                </Show>
              </div>
            </Show>
            <Show when={device === "ios"}>
              <div class="get-apps__device-body">
                <Show
                  when={phoneOrigin()}
                  fallback={<p class="get-apps__note">{t("clientApps.other.iosLoopbackHint")}</p>}
                >
                  {(origin) => (
                    <>
                      <p class="get-apps__note">{t("clientApps.other.iosHint")}</p>
                      <CopyableValue value={origin()} class="get-apps__copy" />
                    </>
                  )}
                </Show>
              </div>
            </Show>
          </div>
        )}
      </For>
    </section>
  );
}

// One installer link. A file link never opens a second tab: Safari and Chromium
// would leave an empty one behind while the download starts.
function DownloadAnchor(props: { link: DownloadLink; variant: "primary" | "link" }) {
  const icon = (): IconName => {
    switch (props.link.label) {
      case "apple-silicon":
      case "intel":
        return "platform-apple";
      case "windows":
        return "platform-windows";
      case "android":
        return "platform-android";
      default:
        return "download";
    }
  };
  const label = () => {
    switch (props.link.label) {
      case "apple-silicon":
        return t("clientApps.macos.silicon");
      case "intel":
        return t("clientApps.macos.intel");
      case "windows":
        return t("clientApps.windows.download");
      case "android":
        return t("clientApps.android.apk");
      default:
        return t("clientApps.releases");
    }
  };
  return (
    <Button href={props.link.href} variant={props.variant} size="sm" icon={icon()}>
      {label()}
    </Button>
  );
}
