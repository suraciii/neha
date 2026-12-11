import { createSignal, For, onCleanup, onSettled, Show } from "solid-js";
import type { Bot, ChatStatus } from "@/shared/api";
import { t } from "@/shared/i18n";
import { holdFocusIn } from "@/shared/lib/focusTrap";
import { openShortcutLayer } from "@/shared/lib/shortcuts";
import Icon from "@/shared/ui/Icon";
import { deleteConsequences } from "./deleteConsequences";

interface DeleteBotDialogProps {
  bot: Bot;
  status: ChatStatus;
  computerName: string | null;
  nextPrimary: Bot | null;
  onConfirm: () => Promise<string | null>;
  onClose: () => void;
}

// The App owns the one deletion dialog, so either entry point asks with the
// same consequences before the owner sends the command.
export default function DeleteBotDialog(props: DeleteBotDialogProps) {
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  let panel: HTMLDivElement | undefined;
  let cancel: HTMLButtonElement | undefined;
  const consequences = () =>
    deleteConsequences({
      bot: props.bot,
      status: props.status,
      computerName: props.computerName,
      nextPrimary: props.nextPrimary,
    });

  function close() {
    if (!busy()) props.onClose();
  }

  onSettled(() => {
    cancel?.focus();
    let remove = () => {};
    const layer = {
      id: "delete-bot",
      close: () => {
        if (busy()) {
          // The shortcut layer pops before it asks, so a refusal while busy
          // must re-register the dialog on top.
          remove = openShortcutLayer(layer);
          return;
        }
        props.onClose();
      },
    };
    remove = openShortcutLayer(layer);
    return () => remove();
  });
  onCleanup(holdFocusIn({ panel: () => panel, fallback: () => cancel }));

  async function confirm() {
    if (busy()) return;
    setBusy(true);
    setError(null);
    const refused = await props.onConfirm();
    setBusy(false);
    if (refused === null) props.onClose();
    else setError(refused);
  }

  return (
    <div class="dialog-layer">
      <div
        class="dialog confirm-dialog"
        ref={panel}
        role="dialog"
        aria-modal="true"
        aria-label={t("bot.delete.title", { name: props.bot.name })}
      >
        <header class="dialog__head">
          <h2 class="dialog__title">{t("bot.delete.title", { name: props.bot.name })}</h2>
          <button
            class="icon-btn dialog__close"
            type="button"
            aria-label={t("common.cancel")}
            title={t("common.cancel")}
            disabled={busy()}
            onClick={close}
          >
            <Icon name="x" size="sm" />
          </button>
        </header>
        <div class="confirm-dialog__body">
          <ul class="confirm-dialog__list">
            <For each={consequences()}>
              {(line, index) => (
                <li class="confirm-dialog__text" data-delete-consequence={index()}>
                  {t(line.key, line.values)}
                </li>
              )}
            </For>
          </ul>
          <Show when={error()}>
            {(said) => (
              <p class="roster__form-error" role="alert">
                {said()}
              </p>
            )}
          </Show>
          <div class="confirm-dialog__actions">
            <button
              class="btn btn--quiet"
              type="button"
              ref={cancel}
              disabled={busy()}
              onClick={close}
            >
              {t("common.cancel")}
            </button>
            <button
              class="btn btn--danger"
              type="button"
              disabled={busy()}
              onClick={() => void confirm()}
            >
              {busy() ? t("bot.delete.deleting") : t("bot.delete.action")}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
