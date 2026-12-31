// A brief disconnect is silent: the commands layer absorbs it and reconnects.
// Only a connection that stays down earns this small notice, and even then it
// takes no focus and covers no control while it is there. When the device is
// explicitly offline, the notice says so instead and offers no retry.
import { createEffect, createSignal, Show, untrack } from "solid-js";
import type { Commands } from "@/shared/api";
import { t } from "@/shared/i18n";

// How long the connection may stay down before the page says so.
const NOTICE_DELAY_MS = 3_000;
// The retry action is offered only after the connection has been down this
// long in total, measured from the disconnect rather than from the pill.
const ACTION_DELAY_MS = 15_000;
// A manual retry that never reports back still restores the action, so a
// connection that keeps failing cannot become a permanent wait.
const RETRY_FALLBACK_MS = 6_000;

function browserOnline(): boolean {
  return typeof navigator === "undefined" || navigator.onLine !== false;
}

export default function ReconnectNotice(props: { commands: Commands; onRetry?: () => void }) {
  const [offline, setOffline] = createSignal(!browserOnline());
  const [visible, setVisible] = createSignal(false);
  const [actionable, setActionable] = createSignal(false);
  let retrying = false;

  let showTimer: number | null = null;
  let actionTimer: number | null = null;
  let retryTimer: number | null = null;

  function clearShowTimer(): void {
    if (showTimer === null) return;
    window.clearTimeout(showTimer);
    showTimer = null;
  }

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
    clearShowTimer();
    clearActionTimer();
    clearRetryTimer();
  }

  function hide(): void {
    clearTimers();
    retrying = false;
    setVisible(false);
    setActionable(false);
  }

  function restoreAction(): void {
    clearRetryTimer();
    retrying = false;
    setVisible(true);
    setActionable(true);
  }

  function startReconnectFlow(): void {
    clearTimers();
    retrying = false;
    setVisible(false);
    setActionable(false);
    if (props.commands.isConnected()) return;
    showTimer = window.setTimeout(() => {
      showTimer = null;
      if (untrack(offline) || props.commands.isConnected()) return;
      setVisible(true);
    }, NOTICE_DELAY_MS);
    actionTimer = window.setTimeout(() => {
      actionTimer = null;
      if (untrack(offline) || props.commands.isConnected()) return;
      setVisible(true);
      setActionable(true);
    }, ACTION_DELAY_MS);
  }

  function beginDisconnect(): void {
    if (untrack(offline)) return;
    if (props.commands.isConnected()) {
      hide();
      return;
    }
    if (retrying) {
      restoreAction();
      return;
    }
    if (untrack(visible) || showTimer !== null || actionTimer !== null) return;
    startReconnectFlow();
  }

  function retry(): void {
    if (untrack(offline) || !untrack(visible) || !untrack(actionable) || retrying) return;
    clearShowTimer();
    clearActionTimer();
    retrying = true;
    setActionable(false);
    retryTimer = window.setTimeout(() => {
      retryTimer = null;
      if (untrack(offline)) return;
      if (props.commands.isConnected()) {
        hide();
        return;
      }
      restoreAction();
    }, RETRY_FALLBACK_MS);
    props.commands.reconnectNow?.();
    props.onRetry?.();
  }

  createEffect(
    () => props.commands,
    (commands) => {
      const onConnectionState = (connected: boolean) => {
        if (connected) hide();
        else beginDisconnect();
      };
      const onOffline = () => {
        setOffline(true);
        hide();
      };
      const onOnline = () => {
        if (!untrack(offline)) return;
        setOffline(false);
        startReconnectFlow();
      };
      commands.onConnectionState = onConnectionState;
      window.addEventListener("offline", onOffline);
      window.addEventListener("online", onOnline);
      if (!browserOnline()) {
        setOffline(true);
        hide();
      } else {
        setOffline(false);
        startReconnectFlow();
      }
      return () => {
        clearTimers();
        window.removeEventListener("offline", onOffline);
        window.removeEventListener("online", onOnline);
        if (commands.onConnectionState === onConnectionState) commands.onConnectionState = null;
      };
    },
  );

  return (
    <div role="status" aria-live="polite" class="reconnect-slot">
      <Show when={offline()}>
        <div class="reconnect-notice reconnect-notice--offline">{t("connection.offline")}</div>
      </Show>
      <Show when={!offline() && visible()}>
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
