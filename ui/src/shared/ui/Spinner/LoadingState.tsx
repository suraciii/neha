import Spinner, { type SpinnerSize } from "./Spinner";

export interface LoadingStateProps {
  /** The text the reader sees and a screen reader announces. */
  label: string;
  size?: SpinnerSize;
  class?: string;
  ariaBusy?: boolean;
}

// One calm loading row for a whole surface: the spinner beside a real sentence
// instead of a bare "Loading…" string.
export default function LoadingState(props: LoadingStateProps) {
  return (
    <div
      class={["loading-state", props.class ?? ""].filter(Boolean).join(" ")}
      role="status"
      aria-live="polite"
      aria-busy={props.ariaBusy ? "true" : undefined}
    >
      <Spinner size={props.size ?? "md"} />
      <span class="loading-state__label">{props.label}</span>
    </div>
  );
}
