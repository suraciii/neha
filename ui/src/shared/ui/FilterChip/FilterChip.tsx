import type { JSX } from "@solidjs/web";
import { dataAttrs } from "@/shared/lib/interaction";
import "./FilterChip.css";

// A narrowing that can be on or off: a 32px pill (40px on a phone) with an
// optional count. The chip is a real toggle, so it carries aria-pressed.
export default function FilterChip(props: {
  active?: boolean;
  count?: number;
  disabled?: boolean;
  class?: string;
  onClick?: () => void;
  children?: JSX.Element;
  [key: `data-${string}`]: string | boolean | undefined;
}) {
  return (
    <button
      {...dataAttrs(props)}
      class={["chip", "chip--button", props.class ?? ""].filter(Boolean).join(" ")}
      type="button"
      aria-pressed={props.active ? "true" : "false"}
      disabled={props.disabled}
      onClick={props.onClick}
    >
      {props.children}
      {props.count !== undefined ? <span class="chip__count">{props.count}</span> : null}
    </button>
  );
}
