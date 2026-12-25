import type { JSX } from "@solidjs/web";
import { createSignal, Show } from "solid-js";

import { dataAttrs } from "@/shared/lib/interaction";
import Icon, { type IconName } from "@/shared/ui/Icon";
import Spinner from "@/shared/ui/Spinner";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import "./Button.css";

// One text button for the whole client: primary, quiet, soft (low-noise tinted
// fill for list/directory actions), danger, ghost, ghost-danger, and link, on
// the 4px height grid. A loading button swaps its leading mark for a spinner
// and refuses the press while keeping its accessible name and size.
export type ButtonVariant =
  "primary" | "quiet" | "soft" | "danger" | "ghost" | "ghost-danger" | "link";
export type ButtonSize = "sm" | "md" | "lg";

export interface ButtonProps {
  variant?: ButtonVariant;
  size?: ButtonSize;
  wide?: boolean;
  icon?: IconName;
  iconEnd?: IconName;
  loading?: boolean;
  href?: string;
  target?: string;
  rel?: string;
  download?: string;
  type?: "button" | "submit" | "reset";
  form?: string;
  disabled?: boolean;
  hidden?: boolean;
  class?: string;
  ariaLabel?: string;
  /** Use `ariaLabel` instead of `aria-label`. */
  "aria-label"?: never;
  ariaPressed?: boolean;
  ariaExpanded?: boolean;
  ariaHasPopup?: JSX.AriaAttributes["aria-haspopup"];
  ariaControls?: string;
  ariaDescribedBy?: string;
  ariaBusy?: boolean;
  title?: string;
  ref?: (element: HTMLButtonElement) => void;
  anchorRef?: (element: HTMLAnchorElement) => void;
  children?: JSX.Element;
  onClick?: JSX.EventHandlerUnion<HTMLButtonElement, MouseEvent>;
  onKeyDown?: JSX.EventHandlerUnion<HTMLButtonElement, KeyboardEvent>;
  [key: `data-${string}`]: string | boolean | undefined;
}

export function buttonClass(props: ButtonProps): string {
  const variant = props.variant ?? "quiet";
  return [
    "btn",
    `btn--${variant}`,
    // A ghost-danger button is the ghost control in the danger ink.
    variant === "ghost-danger" ? "btn--ghost" : "",
    props.size && props.size !== "md" ? `btn--${props.size}` : "",
    props.wide ? "btn--wide" : "",
    props.class ?? "",
  ]
    .filter(Boolean)
    .join(" ");
}

function pressBlocked(props: ButtonProps): boolean {
  return Boolean(props.disabled || props.loading);
}

// Solid accepts either a plain handler or a bound `[handler, data]` pair; both
// run against the control the press landed on.
function callClick(
  props: ButtonProps,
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
  props: ButtonProps,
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

function buttonContent(props: ButtonProps): JSX.Element {
  return (
    <>
      <Show when={props.loading}>
        <Spinner size="sm" />
      </Show>
      <Show when={props.icon}>
        {(icon) => (
          <Show when={!props.loading}>
            <Icon name={icon()} size="sm" />
          </Show>
        )}
      </Show>
      {props.children}
      <Show when={props.iconEnd}>{(icon) => <Icon name={icon()} size="sm" />}</Show>
    </>
  );
}

export default function Button(props: ButtonProps) {
  const [anchor, setAnchor] = createSignal<HTMLElement>();
  const busy = () => Boolean(props.loading || props.ariaBusy);
  const tip = useTooltip({
    content: () => props.title,
    anchor,
    disabled: () => pressBlocked(props) || Boolean(props.ariaExpanded),
    describe: () => false,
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
            class={buttonClass(props)}
            type={props.type ?? "button"}
            form={props.form}
            disabled={pressBlocked(props)}
            hidden={props.hidden}
            aria-label={props.ariaLabel}
            aria-pressed={
              props.ariaPressed === undefined ? undefined : props.ariaPressed ? "true" : "false"
            }
            aria-expanded={
              props.ariaExpanded === undefined ? undefined : props.ariaExpanded ? "true" : "false"
            }
            aria-haspopup={props.ariaHasPopup}
            aria-controls={props.ariaControls}
            aria-describedby={props.ariaDescribedBy}
            aria-busy={busy() ? "true" : undefined}
            onMouseEnter={tip.onMouseEnter}
            onMouseLeave={tip.onMouseLeave}
            onPointerDown={tip.onPointerDown}
            onFocus={tip.onFocusIn}
            onBlur={tip.onFocusOut}
            onClick={props.onClick}
            onKeyDown={props.onKeyDown}
          >
            {buttonContent(props)}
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
          class={buttonClass(props)}
          href={props.href}
          target={props.target}
          rel={props.rel}
          download={props.download}
          hidden={props.hidden}
          aria-label={props.ariaLabel}
          aria-pressed={
            props.ariaPressed === undefined ? undefined : props.ariaPressed ? "true" : "false"
          }
          aria-expanded={
            props.ariaExpanded === undefined ? undefined : props.ariaExpanded ? "true" : "false"
          }
          aria-haspopup={props.ariaHasPopup}
          aria-controls={props.ariaControls}
          aria-describedby={props.ariaDescribedBy}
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
          {buttonContent(props)}
        </a>
      </Show>
      <TooltipPopover
        anchor={anchor()}
        open={tip.open()}
        tooltipId={tip.tooltipId}
        content={props.title}
        onClose={tip.hide}
      />
    </>
  );
}
