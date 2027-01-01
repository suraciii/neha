import { createSignal, createUniqueId, onSettled, Show } from "solid-js";
import {
  type DesktopUpdateReason,
  type DesktopUpdaterBridge,
  type DesktopUpdateState,
  desktopUpdaterBridge,
} from "@/shared/desktop";
import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import Switch from "@/shared/ui/Switch";
import "./DesktopUpdateFooter.css";

// The shell update stays on the two trusted desktop pages. A browser, a Space,
// or a deployment root has no bridge and therefore draws no update chrome.
export default function DesktopUpdateFooter() {
  const bridge = desktopUpdaterBridge();
  if (!bridge) return null;
  const api: DesktopUpdaterBridge = bridge;
  const nightlyInfoId = createUniqueId();
  const autoInstallHintId = createUniqueId();
  const [nightlyInfoOpen, setNightlyInfoOpen] = createSignal(false);

  const [state, setState] = createSignal<DesktopUpdateState | null>(null);
  const [armed, setArmed] = createSignal(false);
  const [remoteSession, setRemoteSession] = createSignal(false);
  const [actionError, setActionError] = createSignal<string | null>(null);
  const [toggling, setToggling] = createSignal(false);
  const [autoInstallPending, setAutoInstallPending] = createSignal<boolean | null>(null);
  let autoInstallInput: HTMLInputElement | undefined;
  let mounted = true;
  let receivedChange = false;

  onSettled(() => {
    const stop = api.onChanged((next) => {
      if (!mounted) return;
      receivedChange = true;
      setState(next);
      setAutoInstallPending(null);
      // A new state is the latest word: an error from an earlier action no
      // longer describes it.
      setActionError(null);
      if (next.status !== "ready") setArmed(false);
    });
    void api
      .state()
      .then((next) => {
        // A late initial read must not overwrite a state the shell already
        // pushed while this page was mounting.
        if (mounted && !receivedChange) setState(next);
      })
      .catch(() => {});
    return () => {
      mounted = false;
      stop();
    };
  });

  function isNightly(current: DesktopUpdateState): boolean {
    return current.track === "nightly";
  }

  function nightlyRun(current: DesktopUpdateState): string {
    return current.nightlyRun === null ? "" : String(current.nightlyRun);
  }

  function restartHint(current: DesktopUpdateState, remote: boolean): string {
    const message = isNightly(current)
      ? t("desktop.update.nightly.confirm", { run: nightlyRun(current) })
      : t("desktop.update.confirm", { version: current.availableVersion ?? "" });
    return remote ? `${message} ${t("desktop.update.confirmRemote")}` : message;
  }

  function statusText(current: DesktopUpdateState): string | null {
    if (!current.supported && current.manual) {
      if (current.reason === "development") {
        return t("desktop.update.unsupported");
      }
      if (current.reason === "nightly") {
        return isNightly(current) && current.nightlyRun !== null
          ? t("desktop.update.unsupportedNightly")
          : t("desktop.update.unsupported");
      }
      return t("desktop.update.unsupportedBuild");
    }
    const nightly = isNightly(current);
    switch (current.status) {
      case "checking":
        return t("desktop.update.checking");
      case "available":
        return t("desktop.update.available", { version: current.availableVersion ?? "" });
      case "downloading":
        return nightly
          ? t("desktop.update.nightly.downloading", {
              run: nightlyRun(current),
              progress: Math.round(current.progress),
            })
          : t("desktop.update.downloading", {
              version: current.availableVersion ?? "",
              progress: Math.round(current.progress),
            });
      case "ready":
        return nightly
          ? t("desktop.update.nightly.ready", { run: nightlyRun(current) })
          : t("desktop.update.ready", { version: current.availableVersion ?? "" });
      case "installing":
        return t("desktop.update.installing");
      case "upToDate":
        return nightly ? t("desktop.update.nightly.upToDate") : t("desktop.update.upToDate");
      default:
        return null;
    }
  }

  // One reason-to-copy map for the broadcast state and for button results. A
  // raw error from the main process is never shown: it is an OS or English
  // message, and this page speaks the User's language.
  function reasonText(reason: DesktopUpdateReason | null | undefined): string | null {
    switch (reason) {
      case "cleanup-timeout":
        return t("desktop.update.error.cleanupTimeout");
      case "backup-failed":
        return t("desktop.update.error.backupFailed");
      case "install-failed":
        return t("desktop.update.error.installFailed");
      case "install-timeout":
        return t("desktop.update.error.installTimeout");
      case "installer-missing":
        return t("desktop.update.error.installerMissing");
      case "download-failed":
        return t("desktop.update.error.downloadFailed");
      case "verification-failed":
        return t("desktop.update.error.verificationFailed");
      case "check-failed":
        return t("desktop.update.failed");
      case "update-in-progress":
        return t("desktop.update.autoInstall.blockedBySpaceUpdate");
      case "auto-install-busy":
        return t("desktop.update.autoInstall.blockedWhileBusy");
      default:
        return null;
    }
  }

  function failedVersion(current: DesktopUpdateState): string | null {
    const version = current.availableVersion ?? current.autoInstallFailedVersion;
    return typeof version === "string" && version !== "" ? version : null;
  }

  function errorText(current: DesktopUpdateState): string | null {
    if (
      current.status !== "error" &&
      current.status !== "ready" &&
      current.status !== "available"
    ) {
      return null;
    }
    if (!current.error) return null;
    return reasonText(current.reason) ?? t("desktop.update.failed");
  }

  async function check() {
    setActionError(null);
    try {
      const result = await api.check();
      if (result.supported === false) {
        setState((current) =>
          current ? { ...current, manual: true, reason: result.reason ?? current.reason } : current,
        );
      } else if (!result.ok) {
        setActionError(reasonText(result.reason) ?? t("desktop.update.failed"));
      }
    } catch {
      setActionError(t("desktop.update.failed"));
    }
  }

  async function restart() {
    setActionError(null);
    try {
      const result = await api.install();
      if (result.confirmationRequired) {
        setRemoteSession(result.remoteSession === true);
        setArmed(true);
      } else if (!result.ok) {
        setActionError(reasonText(result.reason) ?? t("desktop.update.error.installFailed"));
      }
    } catch {
      setActionError(t("desktop.update.error.installFailed"));
    }
  }

  async function confirmInstall() {
    setActionError(null);
    try {
      const result = await api.install(true);
      if (!result.ok) {
        setActionError(reasonText(result.reason) ?? t("desktop.update.error.installFailed"));
      } else {
        setArmed(false);
      }
    } catch {
      setActionError(t("desktop.update.error.installFailed"));
    }
  }

  async function releaseNotes() {
    setActionError(null);
    try {
      const result = await api.openReleaseNotes();
      if (!result.ok) setActionError(t("desktop.update.releaseNotesFailed"));
    } catch {
      setActionError(t("desktop.update.releaseNotesFailed"));
    }
  }

  async function download() {
    setActionError(null);
    try {
      const result = await api.download();
      if (!result.ok) {
        setActionError(reasonText(result.reason) ?? t("desktop.update.error.downloadFailed"));
      }
    } catch {
      setActionError(t("desktop.update.error.downloadFailed"));
    }
  }

  async function setAutoInstall(enabled: boolean) {
    setActionError(null);
    setToggling(true);
    try {
      const result = await api.setAutoInstall(enabled);
      if (!result.ok) {
        setActionError(reasonText(result.reason) ?? t("desktop.update.failed"));
        const checked =
          typeof result.autoInstall === "boolean"
            ? result.autoInstall
            : state()?.autoInstall === true;
        setAutoInstallPending(checked);
        if (autoInstallInput) autoInstallInput.checked = checked;
      } else {
        const next = typeof result.autoInstall === "boolean" ? result.autoInstall : enabled;
        setAutoInstallPending(state()?.autoInstall === next ? null : next);
      }
    } catch {
      setActionError(t("desktop.update.failed"));
      const checked = state()?.autoInstall === true;
      setAutoInstallPending(checked);
      if (autoInstallInput) autoInstallInput.checked = checked;
    } finally {
      setToggling(false);
    }
  }

  return (
    <Show when={state()}>
      {(current) => (
        <footer class="desktop-update">
          <div class="desktop-update__row">
            <div class="desktop-update__summary">
              <span class="desktop-update__version">
                {t("desktop.update.version", { version: current().currentVersion })}
              </span>
              <Show when={statusText(current())}>
                {(status) => (
                  <span class="desktop-update__status" role="status">
                    {status()}
                  </span>
                )}
              </Show>
              <Show when={actionError() ?? errorText(current())}>
                {(error) => (
                  <p class="desktop-update__error" role="alert">
                    {error()}
                  </p>
                )}
              </Show>
            </div>
            <div class="desktop-update__actions">
              <Show when={!current().supported && current().manual}>
                <Button
                  variant="link"
                  class="desktop-update__action"
                  onClick={() => void releaseNotes()}
                >
                  {isNightly(current()) &&
                  current().nightlyRun !== null &&
                  current().reason === "nightly"
                    ? t("desktop.update.viewNightly")
                    : t("desktop.update.viewReleases")}
                </Button>
              </Show>
              <Show
                when={
                  (current().status === "idle" ||
                    current().status === "upToDate" ||
                    current().status === "error") &&
                  (current().supported || !current().manual)
                }
              >
                <Button variant="link" class="desktop-update__action" onClick={() => void check()}>
                  {current().status === "error"
                    ? t("desktop.update.retry")
                    : t("desktop.update.check")}
                </Button>
              </Show>
              <Show when={current().status === "ready"}>
                <InlineConfirm
                  armed={armed()}
                  label={t("desktop.update.restart")}
                  confirmLabel={t("desktop.update.restart")}
                  hint={restartHint(current(), remoteSession())}
                  tone="neutral"
                  actionVariant="link"
                  actionClass="desktop-update__action"
                  onArm={() => void restart()}
                  onCancel={() => setArmed(false)}
                  onConfirm={confirmInstall}
                />
                <Button
                  variant="link"
                  class="desktop-update__action"
                  onClick={() => void releaseNotes()}
                >
                  {isNightly(current())
                    ? t("desktop.update.viewChanges")
                    : t("desktop.update.releaseNotes")}
                </Button>
              </Show>
              <Show when={current().status === "available"}>
                <Button
                  variant="link"
                  class="desktop-update__action"
                  onClick={() => void download()}
                >
                  {t("desktop.update.download", { version: current().availableVersion ?? "" })}
                </Button>
                <Button
                  variant="link"
                  class="desktop-update__action"
                  onClick={() => void releaseNotes()}
                >
                  {isNightly(current())
                    ? t("desktop.update.viewChanges")
                    : t("desktop.update.releaseNotes")}
                </Button>
              </Show>
              <Show when={isNightly(current()) && current().supported}>
                <IconButton
                  icon="info"
                  size="sm"
                  label={t("desktop.update.nightly.infoLabel")}
                  ariaExpanded={nightlyInfoOpen()}
                  ariaControls={nightlyInfoId}
                  onClick={() => setNightlyInfoOpen((shown) => !shown)}
                />
              </Show>
            </div>
          </div>
          <Show when={current().supported}>
            <div class="desktop-update__auto">
              <div class="desktop-update__auto-copy">
                <span class="desktop-update__auto-title">
                  {t("desktop.update.autoInstall.title")}
                </span>
                <span class="desktop-update__auto-hint" id={autoInstallHintId}>
                  {t("desktop.update.autoInstall.hint")}
                </span>
              </div>
              <Switch
                ref={(element) => {
                  autoInstallInput = element;
                }}
                checked={autoInstallPending() ?? current().autoInstall}
                disabled={
                  toggling() ||
                  current().status === "downloading" ||
                  current().status === "installing"
                }
                ariaLabel={t("desktop.update.autoInstall.title")}
                ariaDescribedBy={autoInstallHintId}
                onChange={(checked) => {
                  setAutoInstallPending(checked);
                  void setAutoInstall(checked);
                }}
              />
            </div>
            <Show when={current().autoInstallBlockedReason === "permission"}>
              <p class="desktop-update__blocked" role="status">
                {t("desktop.update.autoInstall.blockedPermission")}
              </p>
            </Show>
            <Show when={current().autoInstallBlockedReason === "failed"}>
              <p class="desktop-update__blocked" role="status">
                {failedVersion(current()) !== null
                  ? t("desktop.update.autoInstall.blockedFailed", {
                      version: failedVersion(current()) ?? "",
                    })
                  : t("desktop.update.autoInstall.blockedFailedNoVersion")}
              </p>
            </Show>
          </Show>
          <Show when={isNightly(current()) && current().supported}>
            <p class="desktop-update__hint" id={nightlyInfoId} hidden={!nightlyInfoOpen()}>
              {t("desktop.update.nightly.info")}
            </p>
          </Show>
        </footer>
      )}
    </Show>
  );
}
