import { Show } from "solid-js";

import "./Spinner.css";

export type SpinnerSize = "sm" | "md" | "lg";

export interface SpinnerProps {
  size?: SpinnerSize;
  /** When supplied the spinner announces itself as a status with this label. */
  label?: string;
  /** Pauses the ring while the page cannot confirm live work. */
  paused?: boolean;
  class?: string;
}

// The neutral busy mark: a rotating ring that inherits the quiet ink, is
// hidden from assistive technology unless it carries a label, and stops
// turning under prefers-reduced-motion.
export default function Spinner(props: SpinnerProps) {
  const size = () => props.size ?? "md";
  return (
    <span
      class={[
        "spinner",
        `spinner--${size()}`,
        props.paused ? "spinner--paused" : "",
        props.class ?? "",
      ]
        .filter(Boolean)
        .join(" ")}
      role={props.label ? "status" : undefined}
      aria-hidden={props.label ? undefined : "true"}
    >
      <svg class="spinner__ring" viewBox="0 0 24 24" aria-hidden="true">
        <circle class="spinner__track" cx="12" cy="12" r="9" />
        <circle class="spinner__arc" cx="12" cy="12" r="9" />
      </svg>
      <Show when={props.label}>
        {(label) => <span class="spinner__label sr-only">{label()}</span>}
      </Show>
    </span>
  );
}
