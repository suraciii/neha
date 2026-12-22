import { createSignal } from "solid-js";
import type { BoardView } from "@/shared/api";
import { t } from "@/shared/i18n";
import ConfirmDialog from "@/shared/ui/ConfirmDialog";
import { boardConfirmCopy } from "../model/boardMenu";

export interface BoardConfirmDialogProps {
  board: BoardView;
  action: "archive" | "delete";
  onConfirm: () => Promise<string | null>;
  onClose: () => void;
}

// The shell's one Board Archive/Delete confirmation: Cancel holds focus, a
// refusal stays inside the dialog, and the command runs only on Confirm.
export default function BoardConfirmDialog(props: BoardConfirmDialogProps) {
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const copy = () => boardConfirmCopy(props.action, props.board.name);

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
      title={copy().title}
      class="board-confirm"
      message={copy().message}
      cancelLabel={t("common.cancel")}
      closeLabel={t("common.cancel")}
      confirmLabel={busy() ? t("common.working") : copy().confirmLabel}
      tone={copy().danger ? "danger" : undefined}
      busy={busy()}
      error={error() ?? undefined}
      onCancel={() => {
        if (!busy()) props.onClose();
      }}
      onConfirm={() => void confirm()}
    />
  );
}
