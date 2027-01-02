// A modal surface holds the keyboard while it is open.
//
// Tab and Shift+Tab stay on the surface's own controls, and a focus that lands
// outside it comes back to the control that takes a stray focus. The listeners
// sit on the document in the capture phase: a click on the surface's words can
// leave the focus on the page body, and the keys must still be the surface's.
// A details disclosure is a native focus stop too. Leaving it out wrapped Tab
// before it, so the keyboard could not reach e.g. a Plugin's technical
// details inside the modal.
const FOCUSABLE = "button, input, select, textarea, a[href], [tabindex], summary, iframe";

function canTabTo(item: HTMLElement): boolean {
  if (item.tabIndex < 0 || item.matches(':disabled, input[type="hidden"]')) return false;
  if (item.closest("[hidden], [inert]")) return false;
  return item.checkVisibility?.({ visibilityProperty: true }) ?? true;
}

function namedRadio(item: HTMLElement): item is HTMLInputElement {
  return item instanceof HTMLInputElement && item.type === "radio" && item.name !== "";
}

function tabStops(panel: HTMLElement | undefined): HTMLElement[] {
  if (!panel) return [];
  const items = Array.from(panel.querySelectorAll<HTMLElement>(FOCUSABLE)).filter(canTabTo);
  // A named group has one Tab stop. Without a usable selection, native Tab
  // enters from either end and leaves from whichever radio received focus.
  const active = document.activeElement;
  const stops = items.filter(namedRadio).filter((radio) => radio.checked || radio === active);
  return items.filter((item) => {
    if (!namedRadio(item) || item === active) return true;
    return !stops.some(
      (radio) => radio !== item && radio.name === item.name && radio.form === item.form,
    );
  });
}

// Every open modal holds the keyboard in turn. Only the one that opened last
// acts: a surface underneath must not pull focus out of the dialog above it,
// and the dialog above must still take a stray focus back from the surface
// underneath. Traps release in the order they started, so the last connected
// one is the topmost.
const activeTraps: FocusTrap[] = [];

/**
 * The panel of the most recently opened surface whose panel is still in the
 * document, or undefined when no surface holds the keyboard. A surface whose
 * panel left the document no longer takes the keyboard, so it is skipped.
 * @returns the topmost live panel.
 */
function topmostPanel(): HTMLElement | undefined {
  for (let at = activeTraps.length - 1; at >= 0; at -= 1) {
    const panel = activeTraps[at]?.panel();
    if (panel?.isConnected) return panel;
  }
  return undefined;
}

function holdsKeyboard(trap: FocusTrap): boolean {
  const panel = topmostPanel();
  return panel === undefined ? true : panel === trap.panel();
}

/**
 * The panel of the surface that currently holds the keyboard, or undefined when
 * no surface holds it. A control that needs a temporary focus outside its own
 * subtree (the clipboard copy's transient field) mounts there instead of on the
 * document body, so the surface's focus hold accepts it rather than pulling the
 * focus back and leaving nothing selected.
 */
export function keyboardHolder(): HTMLElement | undefined {
  return topmostPanel();
}

// An open portaled popover renders above the modal that opened it, so its
// controls are part of that surface's keyboard, not a stray focus outside it.
function inOwnedPopover(node: Node | null, panel: HTMLElement | undefined): boolean {
  const element = node instanceof Element ? node : (node?.parentElement ?? null);
  const popover = element?.closest<HTMLElement>(".popover");
  if (!popover?.isConnected) return false;
  // A popover belongs to the surface whose anchor opened it, recorded when the
  // portal mounted; a different surface's portal does not take this keyboard.
  const owner = panel?.dataset.focusOwner;
  return owner !== undefined && owner === popover.dataset.focusOwner;
}

export interface FocusTrap {
  // The element whose controls the trap holds.
  panel: () => HTMLElement | undefined;
  // The control a focus outside the panel comes back to.
  fallback: () => HTMLElement | undefined;
}

/** The first control a surface should focus when it opens. */
export function firstFocusable(panel: HTMLElement | undefined): HTMLElement | undefined {
  return tabStops(panel)[0];
}

/**
 * Moves the keyboard to the next tab stop after `from`, or the previous one
 * when `backwards`. A surface that unmounts on Tab (a portaled menu, whose
 * panel sits at the end of the body) would otherwise send the keyboard to the
 * document's first control instead of the control beside its trigger.
 */
export function moveFocusFrom(from: HTMLElement, backwards = false): void {
  // The same stop list a modal walks, so a named radio group stays one stop
  // and Tab enters it where the browser would.
  const stops = tabStops(document.body);
  const at = stops.indexOf(from);
  if (at === -1) return;
  const step = backwards ? -1 : 1;
  stops[(at + step + stops.length) % stops.length]?.focus();
}

/** Holds the keyboard in `trap` until the answer is called. */
export function holdFocusIn(trap: FocusTrap): () => void {
  activeTraps.push(trap);
  function holdKey(event: KeyboardEvent) {
    // Escape closes the surface through the client's keyboard layer, which
    // registers while the surface covers the client.
    if (event.key !== "Tab" || !holdsKeyboard(trap)) return;
    const panel = trap.panel();
    const items = tabStops(panel);
    const first = items[0];
    const last = items[items.length - 1];
    if (first === undefined || last === undefined) {
      // The surface is open but its controls are not rendered yet: a Tab that
      // reached the client behind it belongs to the surface all the same.
      event.preventDefault();
      return;
    }
    const active = document.activeElement;
    if (inOwnedPopover(active, panel)) return;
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
    if (!holdsKeyboard(trap)) return;
    if (!panel?.isConnected || !(target instanceof Node) || panel.contains(target)) return;
    if (inOwnedPopover(target, panel)) return;
    (trap.fallback() ?? firstFocusable(panel))?.focus();
  }
  document.addEventListener("keydown", holdKey, true);
  document.addEventListener("focusin", holdFocus, true);

  return () => {
    document.removeEventListener("keydown", holdKey, true);
    document.removeEventListener("focusin", holdFocus, true);
    const at = activeTraps.indexOf(trap);
    if (at !== -1) activeTraps.splice(at, 1);
  };
}
