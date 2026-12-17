import type { JSX } from "@solidjs/web";
import { onSettled } from "solid-js";
import Popover from "@/shared/ui/Popover";

// How a screen popover left the screen: a press outside it, a key (Escape), or
// the panel closing it because its trigger can no longer show. A touch picker
// only takes typing focus back when the reader closed it with a real click or a
// pick, not when a prevented outside press swallowed the completion click.
export type ScreenPopoverDismiss = "pointer" | "key" | "panel";

const FOCUSABLE =
  'button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), a[href], [tabindex]:not([tabindex="-1"])';

// The one lightweight dialog the Screen's footer opens: the Vault blind-fill
// picker and the desktop Keys popover. The shared Popover owns the portaled
// surface, placement over its trigger, elevation, Escape layer, and outside
// press dismissal; this wrapper adds only what a screen dialog owns: focus
// lands on its first control, Tab cycles inside its own fields, and a dismiss
// names the reason the panel restores focus by.
export default function ScreenPopover(props: {
  anchor?: HTMLElement;
  class?: string;
  // The dialog's accessible name.
  label: string;
  minWidth?: number;
  maxWidth?: number;
  onClose: (via: ScreenPopoverDismiss) => void;
  children: JSX.Element;
}) {
  let panel: HTMLDivElement | undefined;

  const focusable = () => [...(panel?.querySelectorAll<HTMLElement>(FOCUSABLE) ?? [])];

  function onKeyDown(event: KeyboardEvent) {
    if (event.key !== "Tab") return;
    // The popover is a dialog: Tab cycles through its fields rather than
    // wandering onto the controls behind it.
    event.stopPropagation();
    const list = focusable();
    const first = list[0];
    const last = list[list.length - 1];
    if (!first || !last) return;
    const active = document.activeElement;
    const inside = panel?.contains(active) === true;
    if (event.shiftKey && (active === first || !inside)) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && (active === last || !inside)) {
      event.preventDefault();
      first.focus();
    }
  }

  onSettled(() => {
    focusable()[0]?.focus({ preventScroll: true });
    // A press outside belongs to this dialog, not to the remote screen under
    // it: swallow the pointer press in the capture phase so the canvas never
    // sees the click that dismissed the popover. The shared Popover's own
    // dismiss would only close after the screen already received the press.
    const swallowOutside = (event: PointerEvent) => {
      const target = event.target as Node | null;
      if (target && (panel?.contains(target) || props.anchor?.contains(target))) return;
      event.preventDefault();
      event.stopPropagation();
      props.onClose("pointer");
    };
    window.addEventListener("pointerdown", swallowOutside, true);
    return () => window.removeEventListener("pointerdown", swallowOutside, true);
  });

  return (
    <Popover
      anchor={props.anchor}
      open={true}
      onClose={(reason) => props.onClose(reason === "escape" ? "key" : "pointer")}
      align="end"
      minWidth={props.minWidth}
      maxWidth={props.maxWidth}
      role="dialog"
      label={props.label}
      class={["screen__pop", props.class ?? ""].filter(Boolean).join(" ")}
      panelRef={(element) => {
        panel = element;
      }}
      onKeyDown={onKeyDown}
    >
      {props.children}
    </Popover>
  );
}
