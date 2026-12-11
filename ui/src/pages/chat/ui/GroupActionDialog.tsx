import { createSignal, createUniqueId, onCleanup, onSettled, Show } from "solid-js";
import { t } from "@/shared/i18n";
import { holdFocusIn } from "@/shared/lib/focusTrap";
import { openShortcutLayer } from "@/shared/lib/shortcuts";
import Icon from "@/shared/ui/Icon";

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
  let panel: HTMLDivElement | undefined;
  let cancel: HTMLButtonElement | undefined;
  const descriptionId = createUniqueId();
  const restore = document.activeElement instanceof HTMLElement ? document.activeElement : null;

  function close() {
    if (!busy()) props.onClose();
  }

  onSettled(() => {
    cancel?.focus();
    let remove = () => {};
    const layer = {
      id: `group-${props.action}`,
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
  const releaseFocus = holdFocusIn({ panel: () => panel, fallback: () => cancel });
  onCleanup(() => {
    releaseFocus();
    if (restore?.isConnected) restore.focus();
  });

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
    <div class="dialog-layer">
      <div
        class="dialog group-action"
        ref={panel}
        role="alertdialog"
        aria-modal="true"
        aria-label={title()}
        aria-describedby={descriptionId}
      >
        <header class="dialog__head">
          <h2 class="dialog__title">{title()}</h2>
          <button
            class="icon-btn dialog__close"
            type="button"
            aria-label={t("group.action.close")}
            title={t("group.action.close")}
            disabled={busy()}
            onClick={close}
          >
            <Icon name="x" size="sm" />
          </button>
        </header>
        <div class="group-action__body">
          <p class="group-action__text" id={descriptionId}>
            {props.action === "leave"
              ? t("group.leave.confirm", { name: props.groupName })
              : t("group.delete.confirm", { name: props.groupName })}
          </p>
          <Show when={error()}>
            {(said) => (
              <p class="roster__form-error" role="alert">
                {said()}
              </p>
            )}
          </Show>
          <div class="group-action__actions">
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
              class={`btn ${props.action === "delete" ? "btn--danger" : "btn--primary"}`}
              type="button"
              disabled={busy()}
              onClick={() => void confirm()}
            >
              {busy() ? t("group.action.working") : actionLabel()}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
