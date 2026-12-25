import { createSignal, createUniqueId } from "solid-js";
import { t } from "@/shared/i18n";
import ConfirmDialog from "@/shared/ui/ConfirmDialog";

export type GroupAction = "leave" | "delete" | "archive";

interface GroupActionDialogProps {
  action: GroupAction;
  groupName: string;
  onConfirm: () => Promise<string | null>;
  onClose: () => void;
}

// Leaving, archiving, and deleting end active work, so each asks before
// sending the command. The dialog keeps the refusal beside its controls and
// never closes over a failure.
export default function GroupActionDialog(props: GroupActionDialogProps) {
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const descriptionId = createUniqueId();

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

  const title = () =>
    props.action === "leave"
      ? t("group.leave.title", { name: props.groupName })
      : props.action === "archive"
        ? t("group.archive.title", { name: props.groupName })
        : t("group.delete.title", { name: props.groupName });
  const actionLabel = () =>
    props.action === "leave"
      ? t("group.leave.action")
      : props.action === "archive"
        ? t("group.archive.action")
        : t("group.delete.action");

  return (
    <ConfirmDialog
      title={title()}
      describedBy={descriptionId}
      class="group-action"
      closeLabel={t("group.action.close")}
      cancelLabel={t("common.cancel")}
      confirmLabel={busy() ? t("group.action.working") : actionLabel()}
      size="sm"
      busy={busy()}
      tone={props.action === "delete" ? "danger" : undefined}
      error={error() ?? undefined}
      onCancel={close}
      onConfirm={() => void confirm()}
    >
      <p class="dialog__text group-action__text" id={descriptionId}>
        {props.action === "leave"
          ? t("group.leave.confirm", { name: props.groupName })
          : props.action === "archive"
            ? t("group.archive.confirm", { name: props.groupName })
            : t("group.delete.confirm", { name: props.groupName })}
      </p>
    </ConfirmDialog>
  );
}
