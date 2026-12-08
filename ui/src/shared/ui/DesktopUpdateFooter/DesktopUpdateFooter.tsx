import { createSignal, onSettled, Show } from "solid-js";
import {
  type DesktopUpdateReason,
  type DesktopUpdaterBridge,
  type DesktopUpdateState,
  desktopUpdaterBridge,
} from "@/shared/desktop";
import { t } from "@/shared/i18n";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import "./DesktopUpdateFooter.css";

// The shell update stays on the two trusted desktop pages. A browser, a Space,
// or a deployment root has no bridge and therefore draws no update chrome.
export default function DesktopUpdateFooter() {
  const bridge = desktopUpdaterBridge();
  if (!bridge) return null;
  const api: DesktopUpdaterBridge = bridge;

  const [state, setState] = createSignal<DesktopUpdateState | null>(null);
  const [armed, setArmed] = createSignal(false);
  const [remoteSession, setRemoteSession] = createSignal(false);
  const [actionError, setActionError] = createSignal<string | null>(null);
  let mounted = true;

  onSettled(() => {
    const stop = api.onChanged((next) => {
      if (!mounted) return;
      setState(next);
      if (next.status === "installing") setArmed(false);
    });
    void api
      .state()
      .then((next) => {
        if (mounted) setState(next);
      })
      .catch(() => {});
    return () => {
      mounted = false;
      stop();
    };
  });

  function statusText(current: DesktopUpdateState): string | null {
    if (!current.supported && current.manual) return t("desktop.update.unsupported");
    switch (current.status) {
      case "checking":
        return t("desktop.update.checking");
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

  function errorText(current: DesktopUpdateState): string | null {
    if (current.status === "ready" && !current.error) return null;
    if (current.status !== "error" && current.status !== "ready") return null;
    if (!current.error) return null;
    switch (current.reason as DesktopUpdateReason) {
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
      default:
        return t("desktop.update.failed");
    }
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
        setActionError(result.error ?? result.message ?? t("desktop.update.failed"));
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
        setActionError(result.error ?? result.message ?? t("desktop.update.error.installFailed"));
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
        setActionError(result.error ?? result.message ?? t("desktop.update.error.installFailed"));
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

  return (
    <Show when={state()}>
      {(current) => (
        <footer class="desktop-update">
          <div class="desktop-update__row">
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
          </div>
          <Show when={actionError() ?? errorText(current())}>
            {(error) => (
              <p class="desktop-update__error" role="alert">
                {error()}
              </p>
            )}
          </Show>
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
          </div>
        </footer>
      )}
    </Show>
  );
}
