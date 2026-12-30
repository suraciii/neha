import { createSignal, onSettled, Show } from "solid-js";
import {
  desktopErrorMessage,
  type LocalRecoveryView,
  launcherBridge,
  spacesBridge,
} from "@/shared/desktop";
import { t } from "@/shared/i18n";
import { dateTimeLabel } from "@/shared/lib/format";
import { watchSystemTheme } from "@/shared/lib/interaction";
import Banner from "@/shared/ui/Banner";
import Brand from "@/shared/ui/Brand";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import LocaleSwitch from "@/shared/ui/LocaleSwitch";
import PageHeader from "@/shared/ui/PageHeader";
import "./DesktopLauncher.css";
import "./RecoveryView.css";

/** Whether the trusted desktop entry must show the Local Space recovery page. */
export function recoveryRequested(search: string): boolean {
  return new URLSearchParams(search).get("recovery") === "1";
}

type Pending = "restore" | "retry" | "logs" | "launcher" | null;

// The trusted page a Local Space start falls back to when its saved database
// refuses to open. It names no path or backup: the main process owns both, and
// nothing is restored until the person presses the primary button.
export default function RecoveryView() {
  const bridge = launcherBridge();
  const list = spacesBridge();
  const [status, setStatus] = createSignal<LocalRecoveryView | null>(null);
  const [loaded, setLoaded] = createSignal(false);
  const [pending, setPending] = createSignal<Pending>(null);
  const [actionError, setActionError] = createSignal<string | null>(null);
  const [hasRemote, setHasRemote] = createSignal(false);
  const [restoreArmed, setRestoreArmed] = createSignal(false);
  let focused = false;
  let disposed = false;
  let pollTimer: number | undefined;

  const busy = () => pending() !== null || status()?.restoring === true;
  const backupAvailable = () => status()?.backupAvailable === true;
  const ready = () => status() !== null && status()?.refused === false;
  const restoreBlocked = () => status()?.hostBackupMissing === true;
  const startFailed = () => status()?.error === "local_recovery.start_failed";
  const installPending = () => status()?.error === "local_recovery.install_pending";
  const canRestore = () =>
    backupAvailable() && status()?.refused === true && !startFailed() && !installPending();
  const showSwitch = () =>
    typeof bridge?.errorOpenLauncher === "function" && (backupAvailable() ? hasRemote() : true);
  const shellError = () => {
    const code = status()?.error;
    return code === undefined ? null : desktopErrorMessage({ code }, "desktop.recovery.failed");
  };
  const shownError = () =>
    actionError() ?? (restoreBlocked() ? t("desktop.recovery.hostBackupMissing") : shellError());

  function schedulePoll() {
    if (disposed || pollTimer !== undefined) return;
    pollTimer = window.setTimeout(() => {
      pollTimer = undefined;
      void loadStatus();
    }, 1_000);
  }

  async function loadStatus() {
    if (typeof bridge?.localRecoveryState !== "function") {
      setLoaded(true);
      setActionError(t("desktop.recovery.failed"));
      return;
    }
    try {
      const answer = await bridge.localRecoveryState();
      if (answer === null || typeof answer !== "object") {
        setStatus(null);
        setActionError(t("desktop.recovery.failed"));
        return;
      }
      setStatus(answer);
      // A page opened while a restore is still running follows it to the end.
      if (answer.restoring === true) schedulePoll();
    } catch {
      setStatus(null);
      setActionError(t("desktop.recovery.failed"));
    } finally {
      setLoaded(true);
    }
  }

  async function loadRemoteSpaces() {
    if (!list) return;
    try {
      const answer = await list.list();
      setHasRemote(answer.spaces.some((entry) => entry.kind === "remote"));
    } catch {
      // Without a list the recovery page keeps its primary restoration path.
    }
  }

  onSettled(() => {
    const stopTheme = watchSystemTheme();
    void loadStatus();
    void loadRemoteSpaces();
    return () => {
      disposed = true;
      if (pollTimer !== undefined) window.clearTimeout(pollTimer);
      stopTheme();
    };
  });

  function focusPrimaryOnce(element: HTMLButtonElement) {
    // The recovery page has no automatic action, so the explicit primary
    // control takes focus once it exists.
    if (focused || !loaded()) return;
    focused = true;
    queueMicrotask(() => element.focus());
  }

  async function restore() {
    if (!bridge || busy() || typeof bridge.localRecoveryRestore !== "function") return;
    setActionError(null);
    setPending("restore");
    try {
      const current = status();
      const result = await bridge.localRecoveryRestore({
        hostRestore: current?.hostRestore === true,
        ...(current?.backupTimeIso === undefined ? {} : { backupTimeIso: current.backupTimeIso }),
        ...(current?.backupFromVersion === undefined
          ? {}
          : { backupFromVersion: current.backupFromVersion }),
      });
      if (result?.ok !== true) {
        setActionError(desktopErrorMessage(result, "desktop.recovery.failed"));
        await loadStatus();
      }
    } catch {
      setActionError(t("desktop.recovery.failed"));
    } finally {
      setPending(null);
      setRestoreArmed(false);
    }
  }

  async function retry() {
    if (!bridge || busy()) return;
    setActionError(null);
    setPending("retry");
    try {
      const result = await bridge.chooseLocal();
      if (result?.ok === true) return;
      setActionError(desktopErrorMessage(result, "desktop.recovery.retryFailed"));
      await loadStatus();
    } catch {
      setActionError(t("desktop.recovery.retryFailed"));
    } finally {
      setPending(null);
    }
  }

  async function openLogs() {
    if (!bridge || busy() || typeof bridge.localRecoveryOpenLogs !== "function") {
      return;
    }
    setActionError(null);
    setPending("logs");
    try {
      const result = await bridge.localRecoveryOpenLogs();
      if (result?.ok !== true) {
        setActionError(desktopErrorMessage(result, "desktop.recovery.actionFailed"));
      }
    } catch {
      setActionError(t("desktop.recovery.actionFailed"));
    } finally {
      setPending(null);
    }
  }

  async function switchSpace() {
    if (!bridge || busy() || typeof bridge.errorOpenLauncher !== "function") return;
    setActionError(null);
    setPending("launcher");
    try {
      const result = await bridge.errorOpenLauncher();
      if (result?.ok === false) setActionError(t("desktop.recovery.actionFailed"));
    } catch {
      setActionError(t("desktop.recovery.actionFailed"));
    } finally {
      setPending(null);
    }
  }

  return (
    <div class="launcher recovery">
      <PageHeader
        class="launcher__head"
        measure="full"
        start={<Brand />}
        actions={<LocaleSwitch />}
      />
      <section class="launcher__body">
        <main class="launcher__card desktop__card recovery__card" aria-labelledby="recovery-title">
          <span class="recovery__mark" aria-hidden="true">
            <Icon name="shield" size="md" />
          </span>
          <h1 id="recovery-title" class="recovery__title">
            {t("desktop.recovery.title")}
          </h1>
          <Show
            when={loaded()}
            fallback={
              <p class="recovery__message" role="status">
                {t("desktop.recovery.checking")}
              </p>
            }
          >
            <Show
              when={ready()}
              fallback={
                <>
                  <p class="recovery__message">{t("desktop.recovery.paused")}</p>
                  <Show
                    when={backupAvailable()}
                    fallback={
                      <Show when={status() !== null}>
                        <p class="recovery__message">{t("desktop.recovery.noBackup")}</p>
                      </Show>
                    }
                  >
                    <p class="recovery__message">{t("desktop.recovery.backupAvailable")}</p>
                    <p class="recovery__meta">
                      {t("desktop.recovery.backupTime", {
                        time: dateTimeLabel(status()?.backupTimeIso ?? ""),
                      })}
                    </p>
                    <Show when={status()?.backupFromVersion}>
                      <p class="recovery__meta">
                        {t("desktop.recovery.backupVersion", {
                          version: status()?.backupFromVersion ?? "",
                        })}
                      </p>
                    </Show>
                    <p class="recovery__note">{t("desktop.recovery.quarantineNote")}</p>
                    <Show when={status()?.hostRestore === true}>
                      <p class="recovery__meta">{t("desktop.recovery.hostRestoreNote")}</p>
                    </Show>
                  </Show>
                </>
              }
            >
              <p class="recovery__message">{t("desktop.recovery.ready")}</p>
            </Show>
            <Show when={shownError()}>
              <Banner tone="error">{shownError()}</Banner>
            </Show>
            <div class="recovery__actions">
              <Show
                when={canRestore()}
                fallback={
                  <Button
                    ref={focusPrimaryOnce}
                    variant="primary"
                    loading={pending() === "retry"}
                    disabled={busy()}
                    onClick={() => void retry()}
                  >
                    {t("desktop.recovery.retry")}
                  </Button>
                }
              >
                <InlineConfirm
                  armed={restoreArmed()}
                  label={
                    status()?.restoring === true
                      ? t("desktop.recovery.restoring")
                      : t("desktop.recovery.restore")
                  }
                  confirmLabel={
                    pending() === "restore" || status()?.restoring === true
                      ? t("desktop.recovery.restoring")
                      : t("desktop.recovery.restoreConfirm")
                  }
                  hint={t("desktop.recovery.restoreHint")}
                  tone="neutral"
                  actionVariant="primary"
                  actionRef={focusPrimaryOnce}
                  disabled={busy() || restoreBlocked()}
                  working={busy()}
                  onArm={() => setRestoreArmed(true)}
                  onCancel={() => setRestoreArmed(false)}
                  onConfirm={restore}
                />
              </Show>
              <Button
                variant="quiet"
                loading={pending() === "logs"}
                disabled={busy() || typeof bridge?.localRecoveryOpenLogs !== "function"}
                onClick={() => void openLogs()}
              >
                {t("desktop.recovery.openLogs")}
              </Button>
              <Show when={showSwitch()}>
                <Button
                  variant="quiet"
                  loading={pending() === "launcher"}
                  disabled={busy()}
                  onClick={() => void switchSpace()}
                >
                  {t("desktop.recovery.switchSpace")}
                </Button>
              </Show>
            </div>
          </Show>
        </main>
      </section>
    </div>
  );
}
