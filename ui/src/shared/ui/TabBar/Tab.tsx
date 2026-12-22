import type { JSX } from "@solidjs/web";
import { dataAttrs } from "@/shared/lib/interaction";
import "./TabBar.css";

// One tab pill inside a TabBar: the tab role, the selected state, and the
// roving tab stop the bar's arrow-key walk expects (selected 0, others -1).
export interface TabProps {
  id?: string;
  controls?: string;
  selected?: boolean;
  disabled?: boolean;
  class?: string;
  onClick?: JSX.EventHandlerUnion<HTMLButtonElement, MouseEvent>;
  children?: JSX.Element;
  [key: `data-${string}`]: string | boolean | undefined;
}

export function Tab(props: TabProps) {
  const selected = () => Boolean(props.selected);
  return (
    <button
      {...dataAttrs(props)}
      type="button"
      role="tab"
      id={props.id}
      class={["tab-pill", props.class ?? ""].filter(Boolean).join(" ")}
      aria-selected={selected() ? "true" : "false"}
      aria-controls={props.controls}
      tabindex={selected() ? 0 : -1}
      disabled={props.disabled}
      onClick={props.onClick}
    >
      {props.children}
    </button>
  );
}
