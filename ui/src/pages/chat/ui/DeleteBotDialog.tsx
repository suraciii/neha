import { createSignal, For, Show } from "solid-js";
import type { Bot, ChatStatus } from "@/shared/api";
import { t } from "@/shared/i18n";
import DialogShell from "@/shared/ui/DialogShell";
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
    <DialogShell
      title={t("bot.delete.title", { name: props.bot.name })}
      closeLabel={t("common.cancel")}
      size="sm"
      busy={busy()}
      class="delete-bot-dialog"
      bodyClass="dialog__stack"
      initialFocus={() => cancel}
      cancelRef={(element) => {
        cancel = element;
      }}
      onClose={close}
      footer={{
        cancel: {
          label: t("common.cancel"),
          disabled: busy(),
          onClick: close,
        },
        confirm: {
          label: busy() ? t("bot.delete.deleting") : t("bot.delete.action"),
          tone: "danger",
          disabled: busy(),
          onClick: () => void confirm(),
        },
      }}
    >
      <ul class="dialog__list">
        <For each={consequences()}>
          {(line, index) => (
            <li class="dialog__text" data-delete-consequence={index()}>
              {t(line.key, line.values)}
            </li>
          )}
        </For>
      </ul>
      <Show when={error()}>
        {(said) => (
          <p class="field__error" role="alert">
            {said()}
          </p>
        )}
      </Show>
    </DialogShell>
  );
}
