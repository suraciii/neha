import type { JSX } from "@solidjs/web";
import Icon, { type IconName } from "@/shared/ui/Icon";

// One square or round icon target. A 32px square is the desktop page Back,
// dialog Close, and row action; 40px is the search-adjacent size. On a phone
// a navigation circle grows to 44px, and other icon controls keep 40px.
export interface IconButtonProps {
  icon: IconName;
  label: string;
  size?: "md" | "lg";
  shape?: "square" | "circle";
  variant?: "ghost" | "outline";
  disabled?: boolean;
  class?: string;
  onClick?: JSX.EventHandlerUnion<HTMLButtonElement, MouseEvent>;
}

export default function IconButton(props: IconButtonProps) {
  return (
    <button
      class={[
        "icon-btn",
        props.size === "lg" ? "icon-btn--lg" : "",
        props.shape === "circle" ? "icon-btn--circle" : "",
        props.variant === "outline" ? "icon-btn--outline" : "",
        props.class ?? "",
      ]
        .filter(Boolean)
        .join(" ")}
      type="button"
      aria-label={props.label}
      title={props.label}
      disabled={props.disabled}
      onClick={props.onClick}
    >
      <Icon name={props.icon} size="sm" />
    </button>
  );
}
