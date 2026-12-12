import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";
import Icon from "@/shared/ui/Icon";

export type BannerTone = "info" | "warning" | "error" | "success";

export interface BannerProps {
  tone?: BannerTone;
  role?: "alert" | "status";
  class?: string;
  retryLabel?: string;
  retryDisabled?: boolean;
  onRetry?: () => void;
  children?: JSX.Element;
}

export default function Banner(props: BannerProps) {
  const tone = () => props.tone ?? "info";
  const resolvedRole = () =>
    props.role ?? (tone() === "error" || tone() === "warning" ? "alert" : "status");

  return (
    <div
      class={["banner", `banner--${tone()}`, props.class ?? ""].filter(Boolean).join(" ")}
      role={resolvedRole()}
    >
      <Show when={tone() === "error"}>
        <Icon name="alert" size="sm" />
      </Show>
      <Show when={tone() === "success"}>
        <Icon name="check" size="sm" />
      </Show>
      <span class="banner__text">{props.children}</span>
      <Show when={props.onRetry && props.retryLabel}>
        <button
          type="button"
          class="banner__retry"
          disabled={props.retryDisabled}
          onClick={() => props.onRetry?.()}
        >
          {props.retryLabel}
        </button>
      </Show>
    </div>
  );
}
