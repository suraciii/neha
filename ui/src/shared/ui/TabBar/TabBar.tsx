import type { JSX } from "@solidjs/web";

// A page's own navigation: a single-row scrollable list of quiet 32px tab pills
// (40px on a phone), one selected. Items render as `.tab-pill` buttons with
// `role="tab"` and `aria-selected`.
export default function TabBar(props: {
  label?: string;
  class?: string;
  ref?: (element: HTMLDivElement) => void;
  onKeyDown?: JSX.EventHandlerUnion<HTMLDivElement, KeyboardEvent>;
  children?: JSX.Element;
}) {
  return (
    <div
      ref={(element) => props.ref?.(element)}
      role="tablist"
      class={["tab-bar", props.class ?? ""].filter(Boolean).join(" ")}
      aria-label={props.label}
      onKeyDown={props.onKeyDown}
    >
      {props.children}
    </div>
  );
}
