import { createEffect, createSignal, For, onCleanup, onSettled, Show } from "solid-js";
import type { Commands, Group, ThreadSummary } from "@/shared/api";
import { t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import { holdFocusIn } from "@/shared/lib/focusTrap";
import { openShortcutLayer } from "@/shared/lib/shortcuts";
import Icon from "@/shared/ui/Icon";

interface GroupThreadsProps {
  group: Group;
  commands: Commands;
  onClose: () => void;
}

// The Group's Threads, read from the Space when the sheet opens. A row returns
// to the Group stream; the Message shape this page holds cannot filter a Thread.
export default function GroupThreads(props: GroupThreadsProps) {
  const [threads, setThreads] = createSignal<ThreadSummary[]>([]);
  const [loading, setLoading] = createSignal(true);
  const [error, setError] = createSignal<string | null>(null);
  let generation = 0;
  let panel: HTMLDivElement | undefined;
  let close: HTMLButtonElement | undefined;
  const restore = document.activeElement instanceof HTMLElement ? document.activeElement : null;

  createEffect(
    () => props.group.id,
    (group) => void load(group),
  );
  onCleanup(() => {
    generation += 1;
  });

  async function load(group: string) {
    const current = ++generation;
    setLoading(true);
    setError(null);
    try {
      const answer = await props.commands.command<ThreadSummary[]>("group_threads_list", { group });
      if (current !== generation) return;
      setThreads(answer);
      setLoading(false);
    } catch (reason) {
      if (current !== generation) return;
      setError(messageFor(reason));
      setLoading(false);
    }
  }

  onSettled(() => {
    close?.focus();
    const remove = openShortcutLayer({ id: "group-threads", close: props.onClose });
    return () => remove();
  });
  const releaseFocus = holdFocusIn({ panel: () => panel, fallback: () => close });
  onCleanup(() => {
    releaseFocus();
    if (restore?.isConnected) restore.focus();
  });

  const statusLabel = (status: ThreadSummary["status"]) => {
    if (status === "working") return t("chat.working");
    if (status === "waiting") return t("chat.waiting.short");
    if (status === "failed") return t("chat.failed");
    return t("group.threads.status.idle");
  };
  const replyLabel = (count: number) =>
    t(count === 1 ? "group.threads.reply.one" : "group.threads.reply.other", { count });
  const participantsLabel = (count: number) =>
    t(count === 1 ? "group.threads.participant.one" : "group.threads.participant.other", {
      count,
    });

  return (
    <div class="dialog-layer">
      <div
        class="dialog group-sheet group-threads"
        ref={panel}
        role="dialog"
        aria-modal="true"
        aria-label={t("group.threads.title", { name: props.group.name })}
      >
        <header class="dialog__head">
          <h2 class="dialog__title">{t("group.threads.title", { name: props.group.name })}</h2>
          <button
            class="dialog__close"
            type="button"
            ref={close}
            aria-label={t("group.threads.close")}
            onClick={props.onClose}
          >
            <Icon name="x" size="sm" />
          </button>
        </header>
        <div class="group-sheet__form group-threads__body">
          <Show when={error()}>
            {(said) => (
              <div class="group-threads__empty">
                <p role="alert">{said()}</p>
                <button
                  class="btn btn--quiet"
                  type="button"
                  onClick={() => void load(props.group.id)}
                >
                  {t("group.threads.retry")}
                </button>
              </div>
            )}
          </Show>
          <Show when={!error() && loading()}>
            <p class="group-threads__empty" role="status">
              {t("common.loading")}
            </p>
          </Show>
          <Show when={!error() && !loading() && threads().length === 0}>
            <p class="group-threads__empty">{t("group.threads.empty")}</p>
          </Show>
          <Show when={!error() && !loading() && threads().length > 0}>
            <ul class="group-threads__list">
              <For each={threads()}>
                {(summary) => (
                  <li>
                    <button
                      class="group-threads__row"
                      type="button"
                      aria-label={t("group.threads.return", { preview: summary.thread.preview })}
                      onClick={props.onClose}
                    >
                      <span class="group-threads__preview">{summary.thread.preview}</span>
                      <span class="group-threads__meta">
                        <span>{replyLabel(summary.thread.reply_count)}</span>
                        <span>{statusLabel(summary.status)}</span>
                        <span>{participantsLabel(summary.thread.participants.length)}</span>
                      </span>
                    </button>
                  </li>
                )}
              </For>
            </ul>
          </Show>
        </div>
      </div>
    </div>
  );
}
