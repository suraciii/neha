// A brief disconnect is silent: the commands layer absorbs it and reconnects.
// Only a connection that stays down earns this small notice, and even then it
// takes no focus and covers no control while it is there. When the device is
// explicitly offline, the notice says so instead and offers no retry.
import { createSignal, onCleanup, Show, untrack } from "solid-js";
import type { Commands } from "@/shared/api";
import { t } from "@/shared/i18n";
import { type ConnectionUncertainty, createConnectionUncertainty } from "@/shared/lib/browser";

// The retry action is offered only after the connection has been down this
// long in total, measured from the disconnect rather than from the pill.
const ACTION_DELAY_MS = 15_000;
// A manual retry that never reports back still restores the action, so a
// connection that keeps failing cannot become a permanent wait.
const RETRY_FALLBACK_MS = 6_000;

export default function ReconnectNotice(props: {
  commands: Commands;
  connection?: ConnectionUncertainty;
  onRetry?: () => void;
}) {
  const ownsConnection = props.connection === undefined;
  const connection = props.connection ?? createConnectionUncertainty(props.commands);
  const [actionable, setActionable] = createSignal(false, { ownedWrite: true });
  let retrying = false;
  let actionTimer: number | null = null;
  let retryTimer: number | null = null;

  function clearActionTimer(): void {
    if (actionTimer === null) return;
    window.clearTimeout(actionTimer);
    actionTimer = null;
  }

  function clearRetryTimer(): void {
    if (retryTimer === null) return;
    window.clearTimeout(retryTimer);
    retryTimer = null;
  }

  function clearTimers(): void {
    clearActionTimer();
    clearRetryTimer();
  }

  function syncActionState(offline: boolean, disconnected: boolean): void {
    if (offline || !disconnected) {
      clearTimers();
      retrying = false;
      setActionable(false);
      return;
    }
    if (retrying) {
      // A fresh disconnect signal confirms the retry did not take.
      clearTimers();
      retrying = false;
      setActionable(true);
      return;
    }
    if (actionTimer !== null || untrack(actionable)) return;
    actionTimer = window.setTimeout(() => {
      actionTimer = null;
      if (connection.isOffline() || !connection.isDisconnected()) return;
      setActionable(true);
    }, ACTION_DELAY_MS);
  }

  function retry(): void {
    if (connection.isOffline() || !actionable() || retrying) return;
    clearActionTimer();
    retrying = true;
    setActionable(false);
    retryTimer = window.setTimeout(() => {
      retryTimer = null;
      if (connection.isOffline() || !connection.isDisconnected()) return;
      retrying = false;
      setActionable(true);
    }, RETRY_FALLBACK_MS);
    props.commands.reconnectNow?.();
    props.onRetry?.();
  }

  const removeChangeListener = connection.onChange((state) => {
    syncActionState(state.offline, state.disconnected);
  });

  onCleanup(() => {
    clearTimers();
    removeChangeListener();
    if (ownsConnection) connection.dispose();
  });

  return (
    <div role="status" aria-live="polite" class="reconnect-slot">
      <Show when={connection.offline()}>
        <div class="reconnect-notice reconnect-notice--offline">{t("connection.offline")}</div>
      </Show>
      <Show when={!connection.offline() && connection.reconnecting()}>
        {/* biome-ignore lint/a11y/noStaticElementInteractions: the pill is a pointer convenience; the native retry button inside is the keyboard control. */}
        {/* biome-ignore lint/a11y/useKeyWithClickEvents: the native retry button inside is the keyboard control, so the pill needs no key handler. */}
        <div
          class={`reconnect-notice${actionable() ? " reconnect-notice--actionable" : ""}`}
          onClick={() => {
            if (actionable()) retry();
          }}
        >
          <span>{t("connection.reconnecting")}</span>
          <span class="reconnect-notice__extra">
            <Show when={actionable()}>
              <button
                type="button"
                class="reconnect-notice__retry"
                onClick={(event) => {
                  event.stopPropagation();
                  retry();
                }}
              >
                <span class="reconnect-notice__cta">{t("boot.retry")}</span>
              </button>
            </Show>
          </span>
        </div>
      </Show>
    </div>
  );
}
