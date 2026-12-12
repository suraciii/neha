import type { JSX } from "@solidjs/web";

// A page's own navigation: a single-row scrollable list of quiet 32px tab pills
// (40px on a phone), one selected. Items render as `.tab-pill` buttons with
// `role="tab"` and `aria-selected`.
export default function TabBar(props: { label?: string; class?: string; children?: JSX.Element }) {
  return (
    <div
      role="tablist"
      class={["tab-bar", props.class ?? ""].filter(Boolean).join(" ")}
      aria-label={props.label}
    >
      {props.children}
    </div>
  );
}
