import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";
import { dataAttrs } from "@/shared/lib/dataAttrs";
import Icon, { type IconName } from "@/shared/ui/Icon";
import "./Badge.css";

// The shared pill for metadata and status: neutral by default, with accent for
// the highlighted solid step, subtle for a quiet fill, and the semantic
// success, warning (neutral attention), and danger inks.
export type BadgeTone = "neutral" | "accent" | "subtle" | "success" | "warning" | "danger";

export interface BadgeProps {
  tone?: BadgeTone;
  dot?: boolean;
  count?: number;
  icon?: IconName;
  class?: string;
  children?: JSX.Element;
  [key: `data-${string}`]: string | boolean | undefined;
}

export default function Badge(props: BadgeProps) {
  const tone = () => props.tone ?? "neutral";
  return (
    <span
      {...dataAttrs(props)}
      class={["badge", tone() !== "neutral" ? `badge--${tone()}` : "", props.class ?? ""]
        .filter(Boolean)
        .join(" ")}
    >
      <Show when={props.dot}>
        <span class="badge__dot" aria-hidden="true" />
      </Show>
      <Show when={props.icon}>{(icon) => <Icon name={icon()} size="sm" />}</Show>
      {props.children}
      <Show when={props.count !== undefined}>
        <span class="badge__count">{props.count}</span>
      </Show>
    </span>
  );
}
