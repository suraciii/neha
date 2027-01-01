import type { JSX } from "@solidjs/web";
import { children, createSignal, Show } from "solid-js";

import { dataAttrs } from "@/shared/lib/interaction";
import Icon, { type IconName } from "@/shared/ui/Icon";
import Spinner from "@/shared/ui/Spinner";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import "./IconButton.css";

// One square or round icon target sharing Button's exact size scale:
// xs (28px `--h-pill-bar`) for dense inline row/badge triggers,
// sm (32px `--h-ctl-sm`, default) for headers, dialogs, and compact toolbars,
// md (36px `--h-ctl-md`) beside single-line inputs and default Buttons, and
// lg (40px `--h-ctl-lg`) beside large submits. On phones, xs/sm/md rise to
// 40px (`--h-ctl-md`) and lg rises to 44px (`--h-ctl-lg`).
export type IconButtonSize = "xs" | "sm" | "md" | "lg";
export type IconButtonVariant = "ghost" | "quiet" | "primary" | "soft";

export interface IconButtonProps {
  icon: IconName;
  label: string;
  /** Use `label` instead of `aria-label`. */
  "aria-label"?: never;
  /** Optional shorter tooltip when the accessible label is more descriptive. */
  title?: string;
  /** Show the built-in design-system tooltip on hover and keyboard focus (default true). */
  tooltip?: boolean;
  /** Prefer placing the tooltip above the button when it fits (default below). */
  preferAbove?: boolean;
  /** Optional compact numeric indicator (such as an active filter or running count). */
  badge?: JSX.Element;
  size?: IconButtonSize;
  shape?: "square" | "circle";
  variant?: IconButtonVariant;
  tone?: "neutral" | "danger" | "danger-hover";
  loading?: boolean;
  ariaBusy?: boolean;
  id?: string;
  href?: string;
  target?: string;
  rel?: string;
  download?: string;
  type?: "button" | "submit" | "reset";
  disabled?: boolean;
  class?: string;
  ref?: (element: HTMLButtonElement) => void;
  anchorRef?: (element: HTMLAnchorElement) => void;
  ariaPressed?: boolean;
  ariaExpanded?: boolean;
  ariaHasPopup?: JSX.AriaAttributes["aria-haspopup"];
  ariaControls?: string;
  ariaDescribedBy?: string;
  ariaKeyshortcuts?: string;
  onClick?: JSX.EventHandlerUnion<HTMLButtonElement, MouseEvent>;
  onKeyDown?: JSX.EventHandlerUnion<HTMLButtonElement, KeyboardEvent>;
  [key: `data-${string}`]: string | boolean | undefined;
}

function iconButtonClass(props: IconButtonProps, hasBadge: boolean): string {
  return [
    "icon-btn",
    props.size === "xs" ? "icon-btn--xs" : "",
    props.size === "sm" ? "icon-btn--sm" : "",
    props.size === "md" ? "icon-btn--md" : "",
    props.size === "lg" ? "icon-btn--lg" : "",
    props.shape === "circle" ? "icon-btn--circle" : "",
    props.variant === "quiet" ? "icon-btn--quiet" : "",
    props.variant === "primary" ? "icon-btn--primary" : "",
    props.variant === "soft" ? "icon-btn--soft" : "",
    props.tone === "danger" ? "icon-btn--danger" : "",
    props.tone === "danger-hover" ? "icon-btn--danger-hover" : "",
    hasBadge ? "icon-btn--badged" : "",
    props.class ?? "",
  ]
    .filter(Boolean)
    .join(" ");
}

function pressBlocked(props: IconButtonProps): boolean {
  return Boolean(props.disabled || props.loading);
}

function callClick(
  props: IconButtonProps,
  event: MouseEvent & { currentTarget: HTMLAnchorElement; target: Element },
): void {
  const handler = props.onClick;
  if (handler === undefined) return;
  if (Array.isArray(handler)) {
    const bound = handler as unknown as [(data: unknown, event: MouseEvent) => void, unknown];
    bound[0].call(event.currentTarget, bound[1], event);
  } else {
    (handler as unknown as (event: MouseEvent) => void).call(event.currentTarget, event);
  }
}

function callKeyDown(
  props: IconButtonProps,
  event: KeyboardEvent & { currentTarget: HTMLAnchorElement; target: Element },
): void {
  const handler = props.onKeyDown;
  if (handler === undefined) return;
  if (Array.isArray(handler)) {
    const bound = handler as unknown as [(data: unknown, event: KeyboardEvent) => void, unknown];
    bound[0].call(event.currentTarget, bound[1], event);
  } else {
    (handler as unknown as (event: KeyboardEvent) => void).call(event.currentTarget, event);
  }
}

function iconContent(props: IconButtonProps, badge: () => JSX.Element): JSX.Element {
  const iconSize = () =>
    props.size === "xs" ? "xs" : props.size === "md" || props.size === "lg" ? "md" : "sm";
  return (
    <>
      <Show when={props.loading} fallback={<Icon name={props.icon} size={iconSize()} />}>
        <Spinner size="sm" />
      </Show>
      {badge()}
    </>
  );
}

export default function IconButton(props: IconButtonProps) {
  const [anchor, setAnchor] = createSignal<HTMLElement>();
  // Resolve the optional badge once so Solid does not construct duplicate
  // subtrees across class calculation and rendering.
  const resolvedBadge = children(() => props.badge);
  const hasBadge = () => Boolean(resolvedBadge());
  const busy = () => Boolean(props.loading || props.ariaBusy);
  const pressed = () =>
    props.ariaPressed === undefined ? undefined : props.ariaPressed ? "true" : "false";
  const expanded = () =>
    props.ariaExpanded === undefined ? undefined : props.ariaExpanded ? "true" : "false";
  const tooltipText = () => props.title ?? props.label;
  const tooltipEnabled = () => props.tooltip !== false;
  const tip = useTooltip({
    content: tooltipText,
    anchor,
    disabled: () => !tooltipEnabled() || pressBlocked(props) || Boolean(props.ariaExpanded),
    // IconButton already names itself via aria-label; attaching aria-describedby
    // with the same text would make screen readers announce it twice.
    describe: () => false,
    // Programmatic focus (e.g., a dialog focusing Close on open) must not pop
    // a tooltip or intercept the user's Escape key.
    keyboardFocusOnly: true,
  });

  return (
    <>
      <Show
        when={props.href !== undefined}
        fallback={
          <button
            {...dataAttrs(props)}
            ref={(element) => {
              setAnchor(element);
              props.ref?.(element);
            }}
            id={props.id}
            class={iconButtonClass(props, hasBadge())}
            type={props.type ?? "button"}
            aria-label={props.label}
            aria-pressed={pressed()}
            aria-expanded={expanded()}
            aria-haspopup={props.ariaHasPopup}
            aria-controls={props.ariaControls}
            aria-describedby={props.ariaDescribedBy}
            aria-keyshortcuts={props.ariaKeyshortcuts}
            aria-busy={busy() ? "true" : undefined}
            disabled={pressBlocked(props)}
            onMouseEnter={tip.onMouseEnter}
            onMouseLeave={tip.onMouseLeave}
            onPointerDown={tip.onPointerDown}
            onFocus={tip.onFocusIn}
            onBlur={tip.onFocusOut}
            onClick={props.onClick}
            onKeyDown={props.onKeyDown}
          >
            {iconContent(props, resolvedBadge)}
          </button>
        }
      >
        {/* biome-ignore lint/a11y/useAriaPropsSupportedByRole: link-shaped toggle */}
        <a
          {...dataAttrs(props)}
          ref={(element) => {
            setAnchor(element);
            props.anchorRef?.(element);
          }}
          id={props.id}
          class={iconButtonClass(props, hasBadge())}
          href={props.href}
          target={props.target}
          rel={props.rel}
          download={props.download}
          aria-label={props.label}
          aria-pressed={pressed()}
          aria-expanded={expanded()}
          aria-haspopup={props.ariaHasPopup}
          aria-controls={props.ariaControls}
          aria-describedby={props.ariaDescribedBy}
          aria-keyshortcuts={props.ariaKeyshortcuts}
          aria-busy={busy() ? "true" : undefined}
          aria-disabled={pressBlocked(props) ? "true" : undefined}
          onMouseEnter={tip.onMouseEnter}
          onMouseLeave={tip.onMouseLeave}
          onPointerDown={tip.onPointerDown}
          onFocus={tip.onFocusIn}
          onBlur={tip.onFocusOut}
          onClick={(event) => {
            if (pressBlocked(props)) {
              event.preventDefault();
              return;
            }
            callClick(props, event);
          }}
          onKeyDown={(event) => callKeyDown(props, event)}
        >
          {iconContent(props, resolvedBadge)}
        </a>
      </Show>
      <TooltipPopover
        anchor={anchor()}
        open={tip.open()}
        tooltipId={tip.tooltipId}
        content={tooltipText()}
        preferAbove={props.preferAbove}
        onClose={tip.hide}
      />
    </>
  );
}
