import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";

// One text button for the whole client: primary, quiet, soft (low-noise tinted
// fill for list/directory actions), danger, and ghost, on the 4px height grid.
export type ButtonVariant = "primary" | "quiet" | "soft" | "danger" | "ghost";
export type ButtonSize = "sm" | "md" | "lg";

export interface ButtonProps {
  variant?: ButtonVariant;
  tone?: "neutral" | "danger";
  size?: ButtonSize;
  wide?: boolean;
  href?: string;
  target?: string;
  rel?: string;
  type?: "button" | "submit" | "reset";
  form?: string;
  disabled?: boolean;
  hidden?: boolean;
  class?: string;
  ariaLabel?: string;
  ariaPressed?: boolean;
  ariaExpanded?: boolean;
  ariaControls?: string;
  ariaDescribedBy?: string;
  ariaBusy?: boolean;
  title?: string;
  ref?: (element: HTMLButtonElement) => void;
  children?: JSX.Element;
  onClick?: JSX.EventHandlerUnion<HTMLButtonElement, MouseEvent>;
  [key: `data-${string}`]: string | boolean | undefined;
}

export function buttonClass(props: ButtonProps): string {
  return [
    "btn",
    `btn--${props.variant ?? "quiet"}`,
    props.variant === "ghost" && props.tone === "danger" ? "btn--ghost-danger" : "",
    props.size && props.size !== "md" ? `btn--${props.size}` : "",
    props.wide ? "btn--wide" : "",
    props.class ?? "",
  ]
    .filter(Boolean)
    .join(" ");
}

function dataAttrs(props: ButtonProps): Record<string, string | boolean | undefined> {
  const result: Record<string, string | boolean | undefined> = {};
  for (const key of Object.keys(props)) {
    if (key.startsWith("data-")) {
      Object.defineProperty(result, key, {
        enumerable: true,
        get: () => props[key as `data-${string}`],
      });
    }
  }
  return result;
}

export default function Button(props: ButtonProps) {
  return (
    <Show
      when={props.href !== undefined}
      fallback={
        <button
          {...dataAttrs(props)}
          ref={(element) => props.ref?.(element)}
          class={buttonClass(props)}
          type={props.type ?? "button"}
          form={props.form}
          disabled={props.disabled}
          hidden={props.hidden}
          aria-label={props.ariaLabel}
          aria-pressed={
            props.ariaPressed === undefined ? undefined : props.ariaPressed ? "true" : "false"
          }
          aria-expanded={
            props.ariaExpanded === undefined ? undefined : props.ariaExpanded ? "true" : "false"
          }
          aria-controls={props.ariaControls}
          aria-describedby={props.ariaDescribedBy}
          aria-busy={props.ariaBusy ? "true" : undefined}
          title={props.title}
          onClick={props.onClick}
        >
          {props.children}
        </button>
      }
    >
      <a
        {...dataAttrs(props)}
        class={buttonClass(props)}
        href={props.href}
        target={props.target}
        rel={props.rel}
        aria-label={props.ariaLabel}
        title={props.title}
      >
        {props.children}
      </a>
    </Show>
  );
}
