import type { JSX } from "@solidjs/web";
import "./TabBar.css";

// The panel a Tab controls: a named region that starts one tab stop in by
// default so its content is reachable from the keyboard.
export interface TabPanelProps {
  id?: string;
  labelledBy?: string;
  tabIndex?: number;
  class?: string;
  children?: JSX.Element;
}

export function TabPanel(props: TabPanelProps) {
  return (
    <div
      role="tabpanel"
      id={props.id}
      class={["tab-panel", props.class ?? ""].filter(Boolean).join(" ")}
      aria-labelledby={props.labelledBy}
      tabindex={props.tabIndex ?? 0}
    >
      {props.children}
    </div>
  );
}
