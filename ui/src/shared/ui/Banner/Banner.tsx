import type { JSX } from "@solidjs/web";
import { children, Show } from "solid-js";
import { t } from "@/shared/i18n";
import { dataAttrs } from "@/shared/lib/interaction";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import "./Banner.css";

export type BannerTone = "info" | "warning" | "error" | "success";

export interface BannerProps {
  tone?: BannerTone;
  role?: "alert" | "status";
  class?: string;
  action?: JSX.Element;
  onDismiss?: () => void;
  dismissLabel?: string;
  retryLabel?: string;
  retryDisabled?: boolean;
  onRetry?: () => void;
  id?: string;
  tabIndex?: number;
  ariaLive?: "off" | "polite" | "assertive";
  ref?: (element: HTMLDivElement) => void;
  children?: JSX.Element;
  [key: `data-${string}`]: string | boolean | undefined;
}

export default function Banner(props: BannerProps) {
  const tone = () => props.tone ?? "info";
  const resolvedRole = () =>
    props.role ?? (tone() === "error" || tone() === "warning" ? "alert" : "status");
  const resolvedAction = children(() => props.action);
  const hasAction = () => resolvedAction.toArray().length > 0;
  const dismissLabel = () => props.dismissLabel ?? t("common.close");

  return (
    <div
      {...dataAttrs(props)}
      ref={(element) => props.ref?.(element)}
      id={props.id}
      tabindex={props.tabIndex}
      aria-live={props.ariaLive}
      class={["banner", `banner--${tone()}`, props.class ?? ""].filter(Boolean).join(" ")}
      role={resolvedRole()}
    >
      <Show when={tone() === "error" || tone() === "warning"}>
        <Icon name="alert" size="sm" />
      </Show>
      <Show when={tone() === "info"}>
        <Icon name="info" size="sm" />
      </Show>
      <Show when={tone() === "success"}>
        <Icon name="check" size="sm" />
      </Show>
      <span class="banner__text">{props.children}</span>
      <Show when={hasAction()}>
        <div class="banner__action">{resolvedAction()}</div>
      </Show>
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
      <Show when={props.onDismiss}>
        {(onDismiss) => (
          <IconButton
            icon="x"
            label={dismissLabel()}
            size="sm"
            class="banner__dismiss"
            onClick={() => onDismiss()()}
          />
        )}
      </Show>
    </div>
  );
}
