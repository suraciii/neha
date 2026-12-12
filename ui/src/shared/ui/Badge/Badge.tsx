import type { JSX } from "@solidjs/web";

export type BadgeTone = "neutral" | "default" | "subtle" | "warning";

export interface BadgeProps {
  tone?: BadgeTone;
  class?: string;
  children?: JSX.Element;
}

export default function Badge(props: BadgeProps) {
  return (
    <span
      class={[
        "badge",
        props.tone && props.tone !== "neutral" ? `badge--${props.tone}` : "",
        props.class ?? "",
      ]
        .filter(Boolean)
        .join(" ")}
    >
      {props.children}
    </span>
  );
}
