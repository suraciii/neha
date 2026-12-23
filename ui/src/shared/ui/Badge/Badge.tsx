import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";
import { dataAttrs } from "@/shared/lib/interaction";
import Icon, { type IconName } from "@/shared/ui/Icon";
import "./Badge.css";

// The shared pill for metadata and status: neutral by default, with accent for
// the highlighted solid step, subtle for a quiet fill, and the semantic
// success, warning (crisp-orange attention), and danger inks.
export type BadgeTone = "neutral" | "accent" | "subtle" | "success" | "warning" | "danger";

export interface BadgeProps {
  tone?: BadgeTone;
  dot?: boolean;
  /** Gently pulse the status dot while work is in flight. */
  pulse?: boolean;
  count?: number;
  icon?: IconName;
  class?: string;
  /** Render the pill as an ARIA note, for a marker that is read as one. */
  note?: boolean;
  ariaLabel?: string;
  children?: JSX.Element;
  [key: `data-${string}`]: string | boolean | undefined;
}

export default function Badge(props: BadgeProps) {
  const tone = () => props.tone ?? "neutral";
  const classes = () =>
    [
      "badge",
      tone() !== "neutral" ? `badge--${tone()}` : "",
      props.pulse ? "badge--pulse" : "",
      props.class ?? "",
    ]
      .filter(Boolean)
      .join(" ");
  const content = () => (
    <>
      <Show when={props.dot}>
        <span class="badge__dot" aria-hidden="true" />
      </Show>
      <Show when={props.icon}>{(icon) => <Icon name={icon()} size="sm" />}</Show>
      {props.children}
      <Show when={props.count !== undefined}>
        <span class="badge__count">{props.count}</span>
      </Show>
    </>
  );
  return (
    <Show
      when={props.note}
      fallback={
        <span {...dataAttrs(props)} class={classes()}>
          {content()}
        </span>
      }
    >
      <span {...dataAttrs(props)} class={classes()} role="note" aria-label={props.ariaLabel}>
        {content()}
      </span>
    </Show>
  );
}
