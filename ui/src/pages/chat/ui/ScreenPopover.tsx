import type { JSX } from "@solidjs/web";
import { onCleanup, onSettled } from "solid-js";

// How a screen popover left the screen: a press outside it, a key (Escape), or
// the panel closing it because its trigger can no longer show. A touch picker
// only takes typing focus back when the reader closed it with a real click or a
// pick, not when a prevented outside press swallowed the completion click.
export type ScreenPopoverDismiss = "pointer" | "key" | "panel";

// The one lightweight dialog the Screen's footer opens: the Vault blind-fill
// picker and the desktop Keys popover share its focus loop, Escape handling,
// outside press dismissal, and click swallowing, so the two never drift apart.
//
// The popover sits directly above the footer row that summoned it. It holds
// focus while open, keeps Tab inside its own controls (and out of any enclosing
// modal's focus trap), closes on Escape or a press elsewhere, and swallows the
// click that completes a dismissing press so the control behind it never acts.
export default function ScreenPopover(props: {
  class?: string;
  // The dialog's accessible name.
  label: string;
  // A control that toggles this popover owns its own click, so a press on it
  // must not be treated as an outside dismissal.
  trigger: string | ((target: Element) => boolean);
  // Called when the reader dismissed the popover; the panel then restores
  // focus to the right place for its input mode.
  onClose: (via: ScreenPopoverDismiss) => void;
  children: JSX.Element;
}) {
  let panel: HTMLDivElement | undefined;

  const focusable = () => [
    ...(panel?.querySelectorAll<HTMLElement>(
      'button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), a[href], [tabindex]:not([tabindex="-1"])',
    ) ?? []),
  ];

  function triggers(target: Element): boolean {
    if (typeof props.trigger === "function") return props.trigger(target);
    return target.closest(props.trigger) !== null;
  }

  // A press anywhere else closes the popover before that control acts. The
  // listener is on the capture phase so a control that stops propagation
  // still dismisses it.
  function onPointerDown(event: PointerEvent) {
    const target = event.target;
    if (!(target instanceof Element)) return;
    if (panel?.contains(target)) return;
    if (triggers(target)) return;
    // Dismissing the popover must not also press the screen or another panel
    // control underneath it. The panel arms the one-click swallow because the
    // press that dismissed the popover completes with a click after the
    // popover has already unmounted.
    event.preventDefault();
    event.stopPropagation();
    props.onClose("pointer");
  }

  function onKeyDown(event: KeyboardEvent) {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      props.onClose("key");
      return;
    }
    if (event.key !== "Tab") return;
    // The popover is a dialog: Tab cycles through its fields rather than
    // wandering onto the controls behind it. Stopping propagation at the
    // window capture phase keeps an enclosing phone-room focus trap from
    // seeing the key first and pulling focus onto a single-field dialog.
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
    window.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("keydown", onKeyDown, true);
  });

  onCleanup(() => {
    window.removeEventListener("pointerdown", onPointerDown, true);
    window.removeEventListener("keydown", onKeyDown, true);
  });

  return (
    <div ref={panel} class={props.class ?? "screen__pop"} role="dialog" aria-label={props.label}>
      {props.children}
    </div>
  );
}
