import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";

import Banner from "@/shared/ui/Banner";
import DialogShell from "@/shared/ui/DialogShell";
import "./ConfirmDialog.css";

export interface ConfirmDialogProps {
  title: string;
  titleId?: string;
  /** Id of the element that explains what the action does. */
  describedBy?: string;
  /** Caller class for the dialog surface (for example a dialog-specific hook). */
  class?: string;
  /** Plain confirmation sentence shown above any children. */
  message?: string;
  /** Failure from the last attempt; announced as an alert. */
  error?: string;
  confirmLabel: string;
  cancelLabel: string;
  /** Accessible label of the header Close; defaults to the cancel wording. */
  closeLabel?: string;
  /** Mark the confirmation as destructive: the confirm action turns danger red. */
  tone?: "danger";
  busy?: boolean;
  size?: "sm" | "md";
  onConfirm: () => void;
  onCancel: () => void;
  children?: JSX.Element;
}

// One confirmation dialog for destructive and high-consequence actions:
// an alertdialog with Cancel on the left and Confirm on the right, busy
// refusing every close path, an inline error above the actions, and initial
// focus on Cancel so an accidental Enter cannot confirm.
export default function ConfirmDialog(props: ConfirmDialogProps) {
  let cancelButton: HTMLButtonElement | undefined;
  const footer = () => ({
    cancel: { label: props.cancelLabel, onClick: () => props.onCancel() },
    confirm: {
      label: props.confirmLabel,
      onClick: () => props.onConfirm(),
      tone: props.tone === "danger" ? ("danger" as const) : ("primary" as const),
    },
  });

  return (
    <DialogShell
      title={props.title}
      titleId={props.titleId}
      describedBy={props.describedBy}
      class={props.class}
      role="alertdialog"
      size={props.size ?? "sm"}
      closeLabel={props.closeLabel ?? props.cancelLabel}
      busy={props.busy}
      cancelRef={(element) => {
        cancelButton = element;
      }}
      initialFocus={() => cancelButton}
      onClose={() => props.onCancel()}
      footer={footer()}
    >
      <div class="confirm-dialog__body">
        <Show when={props.message}>
          {(message) => <p class="confirm-dialog__message">{message()}</p>}
        </Show>
        {props.children}
        <Show when={props.error}>
          {(error) => (
            <Banner tone="error" class="confirm-dialog__error">
              {error()}
            </Banner>
          )}
        </Show>
      </div>
    </DialogShell>
  );
}
