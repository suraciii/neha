// Quiet status line shown above the composer when a Bot has scheduled a
// one-shot deferred self-wake (`schedule_wake`) in the current Chat, Group
// Thread, or Board Task. Renders nothing when no wake is pending.

import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import type { Commands, DeferredWakeItem } from "@/shared/api";
import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import "./DeferredWakeBar.css";

interface DeferredWakeBarProps {
  chatId: string;
  threadId?: string;
  commands?: Commands;
}

function relativeFollowUpLabel(dueAtIso: string, nowMs: number): string {
  const dueMs = Date.parse(dueAtIso);
  if (!Number.isFinite(dueMs)) return t("chat.deferredWake.soon");
  const remainingMs = dueMs - nowMs;
  if (remainingMs < 45_000) return t("chat.deferredWake.soon");
  const minutes = Math.max(1, Math.round(remainingMs / 60_000));
  return t("chat.deferredWake.inMinutes", { minutes });
}

export default function DeferredWakeBar(props: DeferredWakeBarProps) {
  const [wakes, setWakes] = createSignal<DeferredWakeItem[]>([]);
  const [cancellingBot, setCancellingBot] = createSignal<string | null>(null);
  const [error, setError] = createSignal<string | null>(null);
  const [nowMs, setNowMs] = createSignal(Date.now());
  // Monotonic token incremented on every load, scope change, and cancel so an
  // older slow `deferred_wake_list` response can never resurrect a cleared row.
  let requestSeq = 0;

  createEffect(
    () => wakes().length > 0,
    (hasWakes) => {
      if (!hasWakes) return;
      setNowMs(Date.now());
      const tickTimer = setInterval(() => {
        setNowMs(Date.now());
      }, 30_000);
      return () => clearInterval(tickTimer);
    },
  );

  // Memoize capability negotiation across connection revisions so a reconnect
  // where `supportsDeferredWakes()` stays true does not tear down the effect
  // or clear `wakes([])`: `onDeferredWakeChanged("", undefined)` is the single
  // reconnect refresh trigger.
  const supported = createMemo(() => {
    props.commands?.connectionRevision?.();
    return props.commands?.supportsDeferredWakes?.() === true;
  });

  createEffect(
    () => ({
      commands: props.commands,
      chatId: props.chatId,
      threadId: props.threadId,
      supported: supported(),
    }),
    ({ commands, chatId, threadId, supported }) => {
      requestSeq += 1;
      setWakes([]);
      setError(null);
      if (
        !commands ||
        !chatId ||
        !supported ||
        typeof commands.onDeferredWakeChanged !== "function"
      ) {
        return;
      }
      let disposed = false;
      const load = () => {
        const seq = ++requestSeq;
        const args = threadId ? { chat: chatId, thread: threadId } : { chat: chatId };
        void Promise.resolve(commands.command("deferred_wake_list", args))
          .then((result) => {
            if (disposed || seq !== requestSeq) return;
            const list = Array.isArray(result?.wakes) ? result.wakes : [];
            setWakes(list);
          })
          .catch(() => {
            // Keep existing wakes on transient read failures rather than
            // clearing the bar while offline or reconnecting.
          });
      };

      load();
      const unsubscribe = commands.onDeferredWakeChanged((changedChat, changedThread) => {
        if (disposed) return;
        const containerLevel = changedThread == null || changedThread === "";
        if (
          changedChat === "" ||
          (changedChat === chatId && (containerLevel || changedThread === threadId))
        ) {
          load();
        }
      });

      return () => {
        disposed = true;
        requestSeq += 1;
        unsubscribe();
      };
    },
  );

  async function cancelWake(item: DeferredWakeItem): Promise<void> {
    if (!props.commands || cancellingBot() !== null) return;
    const targetChat = props.chatId;
    const targetThread = props.threadId;
    requestSeq += 1;
    setCancellingBot(item.bot);
    setError(null);
    try {
      const args = targetThread
        ? { chat: targetChat, thread: targetThread, bot: item.bot }
        : { chat: targetChat, bot: item.bot };
      await props.commands.command("deferred_wake_cancel", args);
      if (props.chatId === targetChat && props.threadId === targetThread) {
        setWakes((current) => current.filter((row) => row.bot !== item.bot));
      }
    } catch {
      if (props.chatId === targetChat && props.threadId === targetThread) {
        setError(t("chat.deferredWake.cancelFailed"));
      }
    } finally {
      setCancellingBot(null);
    }
  }

  return (
    <Show when={wakes().length > 0}>
      <div class="deferred-wake-bar" role="status" aria-label={t("chat.deferredWake.title")}>
        <For each={wakes()}>
          {(item) => (
            <div class="deferred-wake-bar__row">
              <span class="deferred-wake-bar__icon" aria-hidden="true">
                <Icon name="clock" size="sm" />
              </span>
              <span class="deferred-wake-bar__text">
                <span class="deferred-wake-bar__time">
                  {relativeFollowUpLabel(item.due_at, nowMs())}
                </span>
                <span class="deferred-wake-bar__sep" aria-hidden="true">
                  ·
                </span>
                <span class="deferred-wake-bar__reason">{item.reason}</span>
              </span>
              <Show when={item.can_cancel}>
                <Button
                  variant="quiet"
                  size="sm"
                  disabled={cancellingBot() !== null}
                  onClick={() => void cancelWake(item)}
                >
                  {cancellingBot() === item.bot
                    ? t("chat.deferredWake.cancelling")
                    : t("chat.deferredWake.cancel")}
                </Button>
              </Show>
            </div>
          )}
        </For>
        <Show when={error()}>
          {(message) => (
            <p class="deferred-wake-bar__error" role="alert">
              {message()}
            </p>
          )}
        </Show>
      </div>
    </Show>
  );
}
