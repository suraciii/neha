import { createSignal, createUniqueId, For } from "solid-js";
import type { Bot, ChatStatus } from "@/shared/api";
import { t } from "@/shared/i18n";
import ConfirmDialog from "@/shared/ui/ConfirmDialog";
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
  const descriptionId = createUniqueId();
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
    <ConfirmDialog
      title={t("bot.delete.title", { name: props.bot.name })}
      describedBy={descriptionId}
      class="delete-bot-dialog"
      closeLabel={t("common.cancel")}
      cancelLabel={t("common.cancel")}
      confirmLabel={busy() ? t("bot.delete.deleting") : t("bot.delete.action")}
      size="sm"
      busy={busy()}
      tone="danger"
      error={error() ?? undefined}
      onCancel={close}
      onConfirm={() => void confirm()}
    >
      <ul class="dialog__list" id={descriptionId}>
        <For each={consequences()}>
          {(line, index) => (
            <li class="dialog__text" data-delete-consequence={index()}>
              {t(line.key, line.values)}
            </li>
          )}
        </For>
      </ul>
    </ConfirmDialog>
  );
}
