import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";

import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import "./SubpageFormFoot.css";

export interface SubpageFormFootProps {
  /** Left action's wording, such as Cancel or Back. */
  cancelLabel: string;
  onCancel: () => void;
  /** Right action's wording; omit when `children` supplies the whole end group. */
  confirmLabel?: string;
  onConfirm?: () => void;
  /** Disables both actions and marks the bar busy while a change saves. */
  busy?: boolean;
  /** Disables only the confirm action, such as while required fields are missing. */
  confirmDisabled?: boolean;
  disabled?: boolean;
  /** Hides the left action when the subpage has no exit of its own. */
  showCancel?: boolean;
  tone?: "primary" | "danger";
  /** Failure shown above the actions; announced as an alert. */
  error?: string;
  /** Extra controls that sit before the confirm action on the right. */
  children?: JSX.Element;
  type?: "button" | "submit";
  /** Form id for a submit confirm placed outside the form element. */
  form?: string;
  class?: string;
}

// The shared bottom action bar for management subpages: Cancel stays on the
// left, the confirm or submit action stays on the right, and the shared Button
// and spacing tokens keep it aligned with every dialog foot.
export default function SubpageFormFoot(props: SubpageFormFootProps) {
  const blocked = () => props.disabled || props.busy;

  return (
    <footer
      class={["subpage-form-foot", props.class ?? ""].filter(Boolean).join(" ")}
      aria-busy={props.busy ? "true" : undefined}
    >
      <Show when={props.error}>
        {(error) => (
          <Banner tone="error" class="subpage-form-foot__error">
            {error()}
          </Banner>
        )}
      </Show>
      <div class="subpage-form-foot__bar">
        <div class="subpage-form-foot__start">
          <Show when={props.showCancel !== false}>
            <Button variant="quiet" disabled={blocked()} onClick={() => props.onCancel()}>
              {props.cancelLabel}
            </Button>
          </Show>
        </div>
        <div class="subpage-form-foot__end">
          {props.children}
          <Show when={props.confirmLabel}>
            {(confirmLabel) => (
              <Button
                variant={props.tone === "danger" ? "danger" : "primary"}
                type={props.type ?? "button"}
                form={props.form}
                disabled={blocked() || Boolean(props.confirmDisabled)}
                ariaBusy={props.busy}
                onClick={() => props.onConfirm?.()}
              >
                {confirmLabel()}
              </Button>
            )}
          </Show>
        </div>
      </div>
    </footer>
  );
}
