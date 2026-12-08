import type { JSX } from "@solidjs/web";

// A page's own navigation: a row of quiet 34px pills (40px on a phone), one
// chosen. Items render as `.tab-pill` buttons with aria-pressed.
export default function TabBar(props: { label?: string; class?: string; children?: JSX.Element }) {
  return (
    <fieldset
      class={["tab-bar", props.class ?? ""].filter(Boolean).join(" ")}
      aria-label={props.label}
    >
      {props.children}
    </fieldset>
  );
}
