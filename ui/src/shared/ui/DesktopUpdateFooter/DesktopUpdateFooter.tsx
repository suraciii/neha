import { createEffect, createSignal, createUniqueId, onSettled, Show } from "solid-js";
import {
  type DesktopUpdateReason,
  type DesktopUpdaterBridge,
  type DesktopUpdateState,
  desktopUpdaterBridge,
} from "@/shared/desktop";
import { t } from "@/shared/i18n";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import "./DesktopUpdateFooter.css";

// The shell update stays on the two trusted desktop pages. A browser, a Space,
// or a deployment root has no bridge and therefore draws no update chrome.
export default function DesktopUpdateFooter() {
  const bridge = desktopUpdaterBridge();
  if (!bridge) return null;
  const api: DesktopUpdaterBridge = bridge;
  const betaSwitchId = createUniqueId();
  const betaHintId = createUniqueId();
  const [showBetaHelp, setShowBetaHelp] = createSignal(false);

  const [state, setState] = createSignal<DesktopUpdateState | null>(null);
  const betaHelpVisible = () => state()?.receiveBeta || showBetaHelp();
  let betaHint: HTMLParagraphElement | undefined;
  // Only a disclosure within the open page should scroll the picker. A saved
  // preference arriving on startup must leave the Space list in view.
  createEffect(
    () => (state() ? betaHelpVisible() : undefined),
    (visible, previous) => {
      if (visible && previous === false) betaHint?.scrollIntoView?.({ block: "nearest" });
    },
  );
  const [armed, setArmed] = createSignal(false);
  const [remoteSession, setRemoteSession] = createSignal(false);
  const [actionError, setActionError] = createSignal<string | null>(null);
  let mounted = true;
  let receivedChange = false;

  onSettled(() => {
    const stop = api.onChanged((next) => {
      if (!mounted) return;
      receivedChange = true;
      setState(next);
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

  function statusText(current: DesktopUpdateState): string | null {
    if (!current.supported && current.manual) {
      switch (current.reason) {
        case "nightly":
          return t("desktop.update.unsupportedTest");
        case "development":
          return t("desktop.update.unsupported");
        default:
          return t("desktop.update.unsupportedBuild");
      }
    }
    switch (current.status) {
      case "checking":
        return t("desktop.update.checking");
      case "available":
        return t("desktop.update.available", { version: current.availableVersion ?? "" });
      case "downloading":
        return t("desktop.update.downloading", {
          version: current.availableVersion ?? "",
          progress: Math.round(current.progress),
        });
      case "ready":
        return t("desktop.update.ready", { version: current.availableVersion ?? "" });
      case "installing":
        return t("desktop.update.installing");
      case "upToDate":
        return t("desktop.update.upToDate");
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
      case "check-failed":
        return t("desktop.update.failed");
      default:
        return null;
    }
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

  async function preferBeta(enabled: boolean) {
    setActionError(null);
    setShowBetaHelp(false);
    try {
      const result = await api.setReceiveBeta(enabled);
      if (!result.ok) setActionError(t("desktop.update.failed"));
    } catch {
      setActionError(t("desktop.update.failed"));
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
                <button
                  class="link-btn desktop-update__action"
                  type="button"
                  onClick={() => void releaseNotes()}
                >
                  {t("desktop.update.viewReleases")}
                </button>
              </Show>
              <Show
                when={
                  (current().status === "idle" ||
                    current().status === "upToDate" ||
                    current().status === "error") &&
                  (current().supported || !current().manual)
                }
              >
                <button
                  class="link-btn desktop-update__action"
                  type="button"
                  onClick={() => void check()}
                >
                  {current().status === "error"
                    ? t("desktop.update.retry")
                    : t("desktop.update.check")}
                </button>
              </Show>
              <Show when={current().status === "ready"}>
                <InlineConfirm
                  armed={armed()}
                  label={t("desktop.update.restart")}
                  confirmLabel={t("desktop.update.restart")}
                  hint={`${t("desktop.update.confirm", { version: current().availableVersion ?? "" })}${remoteSession() ? ` ${t("desktop.update.confirmRemote")}` : ""}`}
                  tone="neutral"
                  actionClass="link-btn desktop-update__action"
                  onArm={() => void restart()}
                  onCancel={() => setArmed(false)}
                  onConfirm={confirmInstall}
                />
                <button
                  class="link-btn desktop-update__action"
                  type="button"
                  onClick={() => void releaseNotes()}
                >
                  {t("desktop.update.releaseNotes")}
                </button>
              </Show>
              <Show when={current().status === "available"}>
                <button
                  class="link-btn desktop-update__action"
                  type="button"
                  onClick={() => void download()}
                >
                  {t("desktop.update.download", { version: current().availableVersion ?? "" })}
                </button>
                <button
                  class="link-btn desktop-update__action"
                  type="button"
                  onClick={() => void releaseNotes()}
                >
                  {t("desktop.update.releaseNotes")}
                </button>
              </Show>
            </div>
          </div>
          <Show when={current().supported}>
            <div class="desktop-update__toggle">
              <label for={betaSwitchId}>{t("desktop.update.beta")}</label>
              <Show when={!current().receiveBeta}>
                <IconButton
                  icon="info"
                  size="sm"
                  label={t("desktop.update.betaHelp")}
                  ariaExpanded={showBetaHelp()}
                  ariaControls={betaHintId}
                  onClick={() => setShowBetaHelp((shown) => !shown)}
                />
              </Show>
              <label class="switch">
                <input
                  id={betaSwitchId}
                  class="switch__input"
                  type="checkbox"
                  role="switch"
                  aria-describedby={betaHintId}
                  aria-checked={current().receiveBeta ? "true" : "false"}
                  checked={current().receiveBeta}
                  disabled={current().status === "downloading" || current().status === "installing"}
                  onChange={(event) => void preferBeta(event.currentTarget.checked)}
                />
                <span class="switch__track" aria-hidden="true">
                  <span class="switch__thumb" />
                </span>
              </label>
            </div>
            <p
              ref={betaHint}
              class="desktop-update__hint"
              id={betaHintId}
              hidden={!betaHelpVisible()}
            >
              {t("desktop.update.betaHint")} <code>neha deployment backup</code>
            </p>
          </Show>
        </footer>
      )}
    </Show>
  );
}
