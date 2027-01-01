import { createEffect, untrack } from "solid-js";

import { createCopyFeedback } from "@/shared/lib/interaction";
import IconButton, { type IconButtonSize } from "@/shared/ui/IconButton";
import "./CopyButton.css";

export type CopyResult = "copied" | "failed";

export interface CopyButtonProps {
  /** The text written to the clipboard. */
  value: string;
  /** Accessible name and tooltip while idle. */
  label: string;
  /** Accessible name and tooltip after a successful copy. */
  copiedLabel: string;
  /** Accessible name and tooltip after a failed copy. */
  failedLabel: string;
  size?: IconButtonSize;
  variant?: "ghost" | "quiet" | "soft";
  disabled?: boolean;
  class?: string;
  /** Element to focus and select when the clipboard is unavailable. */
  fallbackElement?: () => HTMLElement | null | undefined;
  /** Prefer placing the tooltip above the button when it fits. */
  preferAbove?: boolean;
  onResult?: (outcome: CopyResult) => void;
}

// One copy control for commands, code, and secrets: the shared clipboard
// controller owns the success and failure states, the icon and label follow
// them through IconButton (with its built-in tooltip), and a polite live region
// tells a screen reader what happened. A failed copy selects a caller-provided
// fallback so keyboard copy still works.
export default function CopyButton(props: CopyButtonProps) {
  const feedback = createCopyFeedback({
    fallbackElement: () => props.fallbackElement?.(),
    onResult: (outcome) => props.onResult?.(outcome),
  });
  const state = feedback.state;
  // A new value retires the old "Copied" state: it described other text.
  let previousValue = untrack(() => props.value);
  createEffect(
    () => props.value,
    (value) => {
      if (value === previousValue) return;
      previousValue = value;
      feedback.reset();
    },
  );

  const icon = () => (state() === "copied" ? "check" : state() === "failed" ? "alert" : "copy");
  const currentLabel = () =>
    state() === "copied"
      ? props.copiedLabel
      : state() === "failed"
        ? props.failedLabel
        : props.label;
  const announcement = () =>
    state() === "copied" ? props.copiedLabel : state() === "failed" ? props.failedLabel : "";

  return (
    <>
      <IconButton
        icon={icon()}
        label={currentLabel()}
        size={props.size}
        variant={props.variant}
        class={["copy-button", props.class ?? ""].filter(Boolean).join(" ")}
        ariaBusy={state() === "working"}
        disabled={props.disabled}
        data-state={state()}
        preferAbove={props.preferAbove}
        onClick={() => void feedback.copy(props.value)}
      />
      <span class="sr-only" role="status" aria-live="polite">
        {announcement()}
      </span>
    </>
  );
}
