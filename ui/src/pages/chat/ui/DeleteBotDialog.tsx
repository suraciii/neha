import { createSignal, onCleanup, onSettled, Show } from "solid-js";
import { t } from "@/shared/i18n";
import { holdFocusIn } from "@/shared/lib/focusTrap";
import { openShortcutLayer } from "@/shared/lib/shortcuts";
import Icon from "@/shared/ui/Icon";

interface DeleteBotDialogProps {
  botName: string;
  onConfirm: () => Promise<string | null>;
  onClose: () => void;
}

// Deleting a Bot ends its private Chats and Pages, so the confirmation names
// those consequences before the owner sends the command.
export default function DeleteBotDialog(props: DeleteBotDialogProps) {
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  let panel: HTMLDivElement | undefined;
  let cancel: HTMLButtonElement | undefined;

  function close() {
    if (!busy()) props.onClose();
  }

  onSettled(() => {
    cancel?.focus();
    const remove = openShortcutLayer({ id: "delete-bot", close });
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
        aria-label={t("bot.delete.title", { name: props.botName })}
      >
        <header class="dialog__head">
          <h2 class="dialog__title">{t("bot.delete.title", { name: props.botName })}</h2>
          <button
            class="dialog__close"
            type="button"
            aria-label={t("common.cancel")}
            disabled={busy()}
            onClick={close}
          >
            <Icon name="x" size="sm" />
          </button>
        </header>
        <div class="confirm-dialog__body">
          <p class="confirm-dialog__text">{t("bot.delete.confirm", { name: props.botName })}</p>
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
              {busy() ? t("bot.delete.working") : t("bot.delete.action")}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
