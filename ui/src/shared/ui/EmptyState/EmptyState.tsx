import type { JSX } from "@solidjs/web";
import { children, Show } from "solid-js";
import Icon, { type IconName } from "@/shared/ui/Icon";
import "./EmptyState.css";

export interface EmptyStateProps {
  title: string;
  description?: string;
  action?: JSX.Element;
  icon?: IconName;
  illustration?: JSX.Element;
  size?: "sm" | "md" | "lg";
  align?: "center" | "start";
  live?: boolean;
  class?: string;
}

// One calm empty or filter-no-match state: 14px semibold title, optional 13px
// muted description, and optional action (such as Clear filters or Retry). A
// quiet icon or a caller-drawn illustration sits above the title.
export default function EmptyState(props: EmptyStateProps) {
  const resolvedAction = children(() => props.action);
  const hasAction = () => resolvedAction.toArray().length > 0;
  const resolvedIllustration = children(() => props.illustration);
  const hasIllustration = () => resolvedIllustration.toArray().length > 0;
  const size = () => props.size ?? "md";

  return (
    <div
      class={[
        "empty-state",
        size() !== "md" ? `empty-state--${size()}` : "",
        props.align === "start" ? "empty-state--start" : "",
        props.class ?? "",
      ]
        .filter(Boolean)
        .join(" ")}
      role={props.live ? "status" : undefined}
      aria-live={props.live ? "polite" : undefined}
    >
      <Show
        when={hasIllustration()}
        fallback={
          <Show when={props.icon}>
            {(icon) => (
              <span class="empty-state__icon" aria-hidden="true">
                <Icon name={icon()} size={size() === "sm" ? "sm" : size() === "lg" ? "lg" : "md"} />
              </span>
            )}
          </Show>
        }
      >
        <div class="empty-state__illustration">{resolvedIllustration()}</div>
      </Show>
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
