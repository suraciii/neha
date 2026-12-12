import type { JSX } from "@solidjs/web";
import { children, Show } from "solid-js";

export interface EmptyStateProps {
  title: string;
  description?: string;
  action?: JSX.Element;
  align?: "center" | "start";
  live?: boolean;
  class?: string;
}

// One calm empty or filter-no-match state: 14px semibold title, optional 13px
// muted description, and optional action (such as Clear filters or Retry).
export default function EmptyState(props: EmptyStateProps) {
  const resolvedAction = children(() => props.action);
  const hasAction = () => resolvedAction.toArray().length > 0;

  return (
    <div
      class={["empty-state", props.align === "start" ? "empty-state--start" : "", props.class ?? ""]
        .filter(Boolean)
        .join(" ")}
      role={props.live ? "status" : undefined}
      aria-live={props.live ? "polite" : undefined}
    >
      <p class="empty-state__title">{props.title}</p>
      <Show when={props.description}>
        {(description) => <p class="empty-state__description">{description()}</p>}
      </Show>
      <Show when={hasAction()}>
        <div class="empty-state__action">{resolvedAction()}</div>
      </Show>
    </div>
  );
}
