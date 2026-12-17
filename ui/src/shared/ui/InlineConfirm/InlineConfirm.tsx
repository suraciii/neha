import { createEffect, createSignal, createUniqueId, Show } from "solid-js";
import { t } from "@/shared/i18n";
import Button, { type ButtonSize, type ButtonVariant } from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import "./InlineConfirm.css";

// A destructive action stays on its row until the User confirms it. The first
// press only arms the action; Cancel and Escape put the keyboard back without
// writing. The component never registers a shortcut layer: the surface that
// owns it already does.
export default function InlineConfirm(props: {
  armed: boolean;
  label: string;
  ariaLabel?: string;
  cancelLabel?: string;
  confirmLabel: string;
  hint: string;
  detail?: string;
  class?: string;
  disabled?: boolean;
  working?: boolean;
  tone?: "danger" | "neutral";
  /** Visual variant of the resting trigger; Cancel and Confirm stay quiet/danger. */
  actionVariant?: ButtonVariant;
  actionSize?: ButtonSize;
  /** Extra page-level class for the resting trigger, never a raw `btn--*` token. */
  actionClass?: string;
  hiddenTrigger?: boolean;
  onArm: () => void;
  onCancel: () => void;
  onConfirm: () => Promise<void>;
  fallback?: HTMLElement | null | (() => HTMLElement | null | undefined);
}) {
  const [working, setWorking] = createSignal(false);
  const hintId = createUniqueId();
  let trigger: HTMLButtonElement | undefined;
  let cancelButton: HTMLButtonElement | undefined;
  let confirmButton: HTMLButtonElement | undefined;
  let group: HTMLFieldSetElement | undefined;
  let ownerDialog: HTMLElement | null = null;
  let submitting = false;
  const afterRender = (focus: () => void) => {
    if (typeof requestAnimationFrame === "function") requestAnimationFrame(focus);
    else setTimeout(focus, 0);
  };

  createEffect(
    () => props.armed,
    (armed, previous) => {
      // A pane can reopen with an action already armed. Only the press that armed
      // it moves focus; restoring the pane must leave the section Back in control.
      if (armed && previous === false) {
        ownerDialog ??= group?.closest<HTMLElement>(".dialog") ?? null;
        afterRender(() => cancelButton?.focus());
      }
    },
  );

  createEffect(
    () => props.armed,
    (armed) => {
      if (!armed) return;
      const onEscape = (event: KeyboardEvent) => {
        if (event.key !== "Escape" || !group?.contains(event.target as Node)) return;
        if (working() || submitting) {
          event.preventDefault();
          event.stopImmediatePropagation();
          return;
        }
        event.preventDefault();
        event.stopImmediatePropagation();
        cancel();
      };
      document.addEventListener("keydown", onEscape, true);
      return () => document.removeEventListener("keydown", onEscape, true);
    },
  );

  function cancel() {
    if (working() || submitting) return;
    ownerDialog ??= group?.closest<HTMLElement>(".dialog") ?? null;
    props.onCancel();
    afterRender(() => {
      if (trigger?.isConnected && !trigger.disabled && !trigger.hidden) trigger.focus();
      else focusFallback();
    });
  }

  function focusFallback() {
    const dialog = ownerDialog?.isConnected ? ownerDialog : null;
    const fallback = typeof props.fallback === "function" ? props.fallback() : props.fallback;
    const targets = [fallback, dialog?.querySelector<HTMLElement>(".dialog__close")];
    for (const target of targets) {
      if (!target?.isConnected) continue;
      target.focus();
      return;
    }
  }

  async function confirm() {
    if (submitting) return;
    ownerDialog ??= group?.closest<HTMLElement>(".dialog") ?? null;
    submitting = true;
    setWorking(true);
    try {
      await props.onConfirm();
    } finally {
      submitting = false;
      setWorking(false);
      afterRender(() => {
        const active = document.activeElement;
        const ownsFocus =
          active === null ||
          active === document.body ||
          active === confirmButton ||
          active === cancelButton ||
          active === trigger;
        if (!ownsFocus) return;
        if (props.armed) {
          if (cancelButton?.isConnected) cancelButton.focus();
          else focusFallback();
          return;
        }
        if (trigger?.isConnected && !trigger.disabled && !trigger.hidden) trigger.focus();
        else focusFallback();
      });
    }
  }

  return (
    <Show
      when={props.armed}
      fallback={
        <Button
          ref={(element) => {
            trigger = element;
          }}
          variant={props.actionVariant}
          size={props.actionSize}
          class={props.actionClass}
          ariaLabel={props.ariaLabel}
          hidden={props.hiddenTrigger}
          disabled={props.disabled}
          onClick={props.onArm}
        >
          {props.label}
        </Button>
      }
    >
      <fieldset
        ref={(element) => {
          group = element;
          ownerDialog = element.closest<HTMLElement>(".dialog");
        }}
        class={[
          "inline-confirm",
          props.tone === "neutral" ? "inline-confirm--neutral" : "",
          props.class ?? "",
        ]
          .filter(Boolean)
          .join(" ")}
      >
        <legend class="inline-confirm__hint" id={hintId}>
          {props.hint}
        </legend>
        <Show when={props.detail}>
          {(detail) => <p class="inline-confirm__detail">{detail()}</p>}
        </Show>
        <div class="inline-confirm__actions">
          <Button
            ref={(element) => {
              cancelButton = element;
            }}
            ariaDescribedBy={hintId}
            disabled={working() || props.working}
            onClick={cancel}
          >
            {props.cancelLabel ?? t("common.cancel")}
          </Button>
          <Button
            ref={(element) => {
              confirmButton = element;
            }}
            variant={props.tone === "neutral" ? "primary" : "danger"}
            ariaDescribedBy={hintId}
            ariaBusy={working() || props.working || undefined}
            disabled={working() || props.working || props.disabled}
            onClick={() => void confirm()}
          >
            <Show when={props.tone !== "neutral"}>
              <Icon name="alert" size="sm" />
            </Show>
            {props.confirmLabel}
          </Button>
        </div>
      </fieldset>
    </Show>
  );
}
