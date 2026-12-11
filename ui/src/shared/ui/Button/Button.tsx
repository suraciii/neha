import type { JSX } from "@solidjs/web";

// One text button for the whole client: the four variants the design system
// names, and the three heights on the 4px grid. `sm` grows to the 40px touch
// floor on a phone; `md` and `lg` keep their step everywhere.
export type ButtonVariant = "primary" | "quiet" | "danger" | "ghost";
export type ButtonSize = "sm" | "md" | "lg";

export interface ButtonProps {
  variant?: ButtonVariant;
  tone?: "neutral" | "danger";
  size?: ButtonSize;
  wide?: boolean;
  href?: string;
  type?: "button" | "submit" | "reset";
  form?: string;
  disabled?: boolean;
  class?: string;
  ariaLabel?: string;
  title?: string;
  children?: JSX.Element;
  onClick?: JSX.EventHandlerUnion<HTMLButtonElement, MouseEvent>;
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

export default function Button(props: ButtonProps) {
  if (props.href !== undefined) {
    return (
      <a
        class={buttonClass(props)}
        href={props.href}
        aria-label={props.ariaLabel}
        title={props.title}
      >
        {props.children}
      </a>
    );
  }
  return (
    <button
      class={buttonClass(props)}
      type={props.type ?? "button"}
      form={props.form}
      disabled={props.disabled}
      aria-label={props.ariaLabel}
      title={props.title}
      onClick={props.onClick}
    >
      {props.children}
    </button>
  );
}
