import type { JSX } from "@solidjs/web";
import { children, Show } from "solid-js";
import { t } from "@/shared/i18n";
import { dataAttrs } from "@/shared/lib/interaction";
import Icon, { type IconName } from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import Spinner from "@/shared/ui/Spinner";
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
  retryLoading?: boolean;
  retryLoadingLabel?: string;
  onRetry?: () => void;
  icon?: IconName;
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
  const iconName = (): IconName =>
    props.icon ??
    (tone() === "error" || tone() === "warning"
      ? "alert"
      : tone() === "success"
        ? "check"
        : "info");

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
      <Icon name={iconName()} size="sm" />
      <span class="banner__text">{props.children}</span>
      <Show when={hasAction()}>
        <div class="banner__action">{resolvedAction()}</div>
      </Show>
      <Show when={props.onRetry && props.retryLabel}>
        <button
          type="button"
          class="banner__retry"
          disabled={props.retryDisabled || props.retryLoading}
          aria-busy={props.retryLoading ? "true" : undefined}
          aria-label={props.retryLoading ? props.retryLoadingLabel : undefined}
          onClick={() => props.onRetry?.()}
        >
          <Show when={props.retryLoading} fallback={props.retryLabel}>
            <span class="banner__retry-busy">
              <span class="banner__retry-label">{props.retryLabel}</span>
              <Spinner size="sm" class="banner__retry-spinner" />
            </span>
          </Show>
        </button>
      </Show>
      <Show when={props.onDismiss}>
        {(onDismiss) => (
          <IconButton
            icon="x"
            label={dismissLabel()}
            size="xs"
            class="banner__dismiss"
            onClick={() => onDismiss()()}
          />
        )}
      </Show>
    </div>
  );
}
