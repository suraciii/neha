import type { JSX } from "@solidjs/web";

import "./Kbd.css";

export interface KbdProps {
  size?: "sm" | "md";
  /** Names a symbol key for assistive technology (for example "Command"). */
  ariaLabel?: string;
  /** Hides a decorative key cap from assistive technology. */
  ariaHidden?: boolean;
  class?: string;
  children?: JSX.Element;
}

// One keyboard cap for shortcuts: semantic <kbd>, the monospace face, and the
// quiet sunken surface that sits beside labels and search hints.
export default function Kbd(props: KbdProps) {
  return (
    <kbd
      class={[
        "kbd",
        props.size && props.size !== "md" ? `kbd--${props.size}` : "",
        props.class ?? "",
      ]
        .filter(Boolean)
        .join(" ")}
      aria-label={props.ariaLabel}
      aria-hidden={props.ariaHidden ? "true" : undefined}
    >
      {props.children}
    </kbd>
  );
}
