// A brief disconnect is silent: the commands layer absorbs it and reconnects.
// Only a connection that stays down earns this small notice, and even then it
// takes no focus and covers no control while it is there.
import { createEffect, createSignal, Show, untrack } from "solid-js";
import type { Commands } from "@/shared/api";
import { t } from "@/shared/i18n";

// How long the connection may stay down before the page says so.
const NOTICE_DELAY_MS = 3_000;

export default function ReconnectNotice(props: { commands: Commands }) {
  const [visible, setVisible] = createSignal(false);
  let timer: number | null = null;

  function clearTimer(): void {
    if (timer === null) return;
    window.clearTimeout(timer);
    timer = null;
  }

  function hide(): void {
    clearTimer();
    setVisible(false);
  }

  function wait(): void {
    if (untrack(visible) || timer !== null) return;
    timer = window.setTimeout(() => {
      timer = null;
      setVisible(true);
    }, NOTICE_DELAY_MS);
  }

  createEffect(
    () => props.commands,
    (commands) => {
      const onConnectionState = (connected: boolean) => {
        if (connected) hide();
        else wait();
      };
      commands.onConnectionState = onConnectionState;
      // The page may mount while the connection is already down.
      if (!commands.isConnected()) wait();
      else hide();
      return () => {
        clearTimer();
        if (commands.onConnectionState === onConnectionState) commands.onConnectionState = null;
      };
    },
  );

  return (
    <div role="status" aria-live="polite">
      <Show when={visible()}>
        <span class="reconnect-notice">{t("connection.reconnecting")}</span>
      </Show>
    </div>
  );
}
