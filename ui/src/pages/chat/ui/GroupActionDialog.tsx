import { createSignal, createUniqueId, Show } from "solid-js";
import { t } from "@/shared/i18n";
import DialogShell from "@/shared/ui/DialogShell";

export type GroupAction = "leave" | "delete";

interface GroupActionDialogProps {
  action: GroupAction;
  groupName: string;
  onConfirm: () => Promise<string | null>;
  onClose: () => void;
}

// Leaving and deleting end work, so both ask before sending the command. The
// dialog keeps the refusal beside its controls and never closes over a failure.
export default function GroupActionDialog(props: GroupActionDialogProps) {
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  let cancel: HTMLButtonElement | undefined;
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
      : t("group.delete.title", { name: props.groupName });
  const actionLabel = () =>
    props.action === "leave" ? t("group.leave.action") : t("group.delete.action");

  return (
    <DialogShell
      title={title()}
      closeLabel={t("group.action.close")}
      size="sm"
      role="alertdialog"
      describedBy={descriptionId}
      busy={busy()}
      class="group-action"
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
          label: busy() ? t("group.action.working") : actionLabel(),
          tone: props.action === "delete" ? "danger" : "primary",
          disabled: busy(),
          onClick: () => void confirm(),
        },
      }}
    >
      <p class="dialog__text group-action__text" id={descriptionId}>
        {props.action === "leave"
          ? t("group.leave.confirm", { name: props.groupName })
          : t("group.delete.confirm", { name: props.groupName })}
      </p>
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
