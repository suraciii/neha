import type { JSX } from "@solidjs/web";
import Icon, { type IconName } from "@/shared/ui/Icon";

// One square or round icon target. A 28px square handles dense row triggers,
// a 32px square is the desktop page Back, dialog Close, and row action, and
// 40px aligns beside single-line inputs. On a phone a navigation circle grows
// to 44px, and other icon controls keep 40px.
export interface IconButtonProps {
  icon: IconName;
  label: string;
  size?: "sm" | "md" | "lg";
  shape?: "square" | "circle";
  variant?: "ghost" | "outline";
  tone?: "neutral" | "danger";
  type?: "button" | "submit" | "reset";
  disabled?: boolean;
  class?: string;
  ref?: (element: HTMLButtonElement) => void;
  ariaPressed?: boolean;
  ariaExpanded?: boolean;
  ariaHasPopup?: JSX.AriaAttributes["aria-haspopup"];
  ariaControls?: string;
  onClick?: JSX.EventHandlerUnion<HTMLButtonElement, MouseEvent>;
  onKeyDown?: JSX.EventHandlerUnion<HTMLButtonElement, KeyboardEvent>;
  [key: `data-${string}`]: string | boolean | undefined;
}

function dataAttrs(props: IconButtonProps): Record<string, string | boolean | undefined> {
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

export default function IconButton(props: IconButtonProps) {
  return (
    <button
      {...dataAttrs(props)}
      ref={(element) => props.ref?.(element)}
      class={[
        "icon-btn",
        props.size === "sm" ? "icon-btn--sm" : "",
        props.size === "lg" ? "icon-btn--lg" : "",
        props.shape === "circle" ? "icon-btn--circle" : "",
        props.variant === "outline" ? "icon-btn--outline" : "",
        props.tone === "danger" ? "icon-btn--danger" : "",
        props.class ?? "",
      ]
        .filter(Boolean)
        .join(" ")}
      type={props.type ?? "button"}
      aria-label={props.label}
      title={props.label}
      aria-pressed={
        props.ariaPressed === undefined ? undefined : props.ariaPressed ? "true" : "false"
      }
      aria-expanded={
        props.ariaExpanded === undefined ? undefined : props.ariaExpanded ? "true" : "false"
      }
      aria-haspopup={props.ariaHasPopup}
      aria-controls={props.ariaControls}
      disabled={props.disabled}
      onClick={props.onClick}
      onKeyDown={props.onKeyDown}
    >
      <Icon name={props.icon} size="sm" />
    </button>
  );
}
