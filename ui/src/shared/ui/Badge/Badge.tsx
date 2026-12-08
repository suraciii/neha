import type { JSX } from "@solidjs/web";

// One pill label at the 24px step: an owner, a count, or a tag. It is never a
// control; a filter or a view switch uses its own primitive.
export type BadgeTone = "default" | "subtle" | "warning";

export default function Badge(props: {
  tone?: BadgeTone;
  class?: string;
  title?: string;
  children?: JSX.Element;
}) {
  return (
    <span
      class={["badge", `badge--${props.tone ?? "default"}`, props.class ?? ""]
        .filter(Boolean)
        .join(" ")}
      title={props.title}
    >
      {props.children}
    </span>
  );
}
