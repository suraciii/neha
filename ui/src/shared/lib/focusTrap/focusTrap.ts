// A modal surface holds the keyboard while it is open.
//
// Tab and Shift+Tab stay on the surface's own controls, and a focus that lands
// outside it comes back to the control that takes a stray focus. The listeners
// sit on the document in the capture phase: a click on the surface's words can
// leave the focus on the page body, and the keys must still be the surface's.
const FOCUSABLE =
  'button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), a[href], [tabindex]:not([tabindex="-1"])';

// An open portaled popover renders above the modal that opened it, so its
// controls are part of that surface's keyboard, not a stray focus outside it.
function inOpenPopover(node: Node | null): boolean {
  const element = node instanceof Element ? node : (node?.parentElement ?? null);
  const popover = element?.closest<HTMLElement>(".popover");
  return popover !== null && popover !== undefined && popover.isConnected;
}

export interface FocusTrap {
  // The element whose controls the trap holds.
  panel: () => HTMLElement | undefined;
  // The control a focus outside the panel comes back to.
  fallback: () => HTMLElement | undefined;
}

/** Holds the keyboard in `trap` until the answer is called. */
export function holdFocusIn(trap: FocusTrap): () => void {
  const focusable = (): HTMLElement[] => {
    const panel = trap.panel();
    if (!panel) return [];

    return Array.from(panel.querySelectorAll<HTMLElement>(FOCUSABLE));
  };
  function holdKey(event: KeyboardEvent) {
    // Escape closes the surface through the client's keyboard layer, which
    // registers while the surface covers the client.
    if (event.key !== "Tab") return;
    const items = focusable();
    const first = items[0];
    const last = items[items.length - 1];
    if (first === undefined || last === undefined) {
      // The surface is open but its controls are not rendered yet: a Tab that
      // reached the client behind it belongs to the surface all the same.
      event.preventDefault();
      return;
    }
    const panel = trap.panel();
    const active = document.activeElement;
    if (inOpenPopover(active)) return;
    const inside = panel !== undefined && active instanceof Node && panel.contains(active);
    if (!inside) {
      event.preventDefault();
      (event.shiftKey ? last : first).focus();
      return;
    }
    if (event.shiftKey && active === first) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && active === last) {
      event.preventDefault();
      first.focus();
    }
  }
  function holdFocus(event: FocusEvent) {
    const panel = trap.panel();
    const target = event.target;
    if (!panel?.isConnected || !(target instanceof Node) || panel.contains(target)) return;
    if (inOpenPopover(target)) return;
    trap.fallback()?.focus();
  }
  document.addEventListener("keydown", holdKey, true);
  document.addEventListener("focusin", holdFocus, true);

  return () => {
    document.removeEventListener("keydown", holdKey, true);
    document.removeEventListener("focusin", holdFocus, true);
  };
}
