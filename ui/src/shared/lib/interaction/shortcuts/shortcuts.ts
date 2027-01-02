import { createSignal } from "solid-js";

// The client's one keyboard layer.
//
// Every shortcut the product promises lives here: the keys, the capability it
// names, and the one rule about text fields. The shell installs one document
// listener and asks this module what an event means, so no surface invents a
// second handler for a shortcut another surface already answers.
//
// A surface the Escape shortcut closes registers itself as a layer when it
// opens. The top layer is the surface that covers the others, so Escape closes
// exactly one surface and every surface returns focus the way its own Close
// control does.

/** The shortcuts the client ships. */
export type ShortcutId =
  "search" | "triage" | "new-bot" | "roster-row" | "previous-chat" | "next-chat" | "escape";

/** What one press means: the shortcut it names, and the row a numbered shortcut names. */
export interface ShortcutMatch {
  id: ShortcutId;
  // The roster row a `roster-row` press names, counting from one.
  row?: number;
}

/** Whether the shortcut runs while the focus is in a text field. */
const WHILE_TYPING: Record<ShortcutId, boolean> = {
  // The browser reserves Cmd/Ctrl+K in a text field for the app's search, and
  // every app the User knows opens search from there.
  search: true,
  // The triage shortcut is global: it opens the waiting deck from anywhere,
  // including while the reader is typing in a composer or reply field.
  triage: true,
  "new-bot": false,
  "roster-row": false,
  "previous-chat": false,
  "next-chat": false,
  // Escape closes the surface the User is in, wherever the focus is.
  escape: true,
};

/** The platform modifier: Command on a Mac, Control elsewhere. */
function platformModifier(event: KeyboardEvent): boolean {
  return (event.metaKey || event.ctrlKey) && !event.altKey && !event.shiftKey;
}

/** Whether a modifier that makes a shortcut is held, whatever the platform. */
function anyModifier(event: KeyboardEvent): boolean {
  return event.metaKey || event.ctrlKey;
}

// The rows Cmd/Ctrl+1 through Cmd/Ctrl+9 name.
const NUMBERED_ROWS: Record<string, number> = {
  "1": 1,
  "2": 2,
  "3": 3,
  "4": 4,
  "5": 5,
  "6": 6,
  "7": 7,
  "8": 8,
  "9": 9,
};

/** Whether the event's target takes typed text, so most shortcuts must not fire. */
export function isTyping(event: KeyboardEvent): boolean {
  const target = event.target;
  if (!(target instanceof HTMLElement)) return false;
  if (target.isContentEditable) return true;
  if (target instanceof HTMLTextAreaElement) return true;
  if (target instanceof HTMLInputElement) {
    // A checkbox or a button answers Space and Enter; it takes no typed text.
    return !["checkbox", "radio", "range", "button", "submit", "reset", "file", "color"].includes(
      target.type,
    );
  }

  return false;
}

/** Names the shortcut one press runs, or nothing when it runs none. */
export function shortcutFor(event: KeyboardEvent): ShortcutMatch | null {
  // A press an input method is composing belongs to the composition.
  if (event.isComposing || event.keyCode === 229) return null;
  if (event.repeat) return null;
  const press = matchEvent(event);
  if (press === null) return null;
  if (isTyping(event) && !WHILE_TYPING[press.id]) return null;

  return press;
}

function matchEvent(event: KeyboardEvent): ShortcutMatch | null {
  if (event.key === "Escape" && !anyModifier(event)) return { id: "escape" };
  // New Bot takes the platform modifier and Alt together: every browser
  // reserves Cmd/Ctrl+N for its own new window before the page sees it, and
  // Cmd/Ctrl+Shift+N for a private one. The extra Alt is delivered to the page
  // in Chrome, Firefox, and Safari, and no browser claims it.
  if (anyModifier(event) && event.altKey && !event.shiftKey && event.key.toLowerCase() === "n") {
    return { id: "new-bot" };
  }
  if (platformModifier(event)) {
    const key = event.key.toLowerCase();
    if (key === "k") return { id: "search" };
    if (key === "j") return { id: "triage" };
    const row = NUMBERED_ROWS[event.key];
    if (row !== undefined) return { id: "roster-row", row };
    return null;
  }
  if (event.altKey && !anyModifier(event) && !event.shiftKey) {
    if (event.key === "ArrowUp") return { id: "previous-chat" };
    if (event.key === "ArrowDown") return { id: "next-chat" };
  }

  return null;
}

/** A surface the Escape shortcut closes. */
export interface ShortcutLayer {
  // What the layer is, for the tests that name the surface a press closed.
  id: string;
  // Closes the surface, giving focus back the way its Close control does.
  close: () => void;
  // Whether this surface actually covers the surfaces behind it. A docked
  // Page viewer owns Escape without covering the Chat beside it; every other
  // layer covers by default.
  covers?: () => boolean;
  // The element this layer owns, when it is a surface with a DOM root. Cards
  // inside a dialog or pane use this to tell the top covering surface apart
  // from a non-covering layer and from another surface stacked above it.
  owner?: () => Element | null;
}

// The open surfaces, in the order they opened: the last one covers the others.
const layers: ShortcutLayer[] = [];
// How many surfaces own the keyboard. The shell defers surfaces that would
// otherwise open on top of one, and keeps its shortcuts out of their way.
const [layerCount, setLayerCount] = createSignal(0);
const syncLayerCount = () => setLayerCount(layers.length);

/** How many keyboard-owning surfaces are open. */
export function shortcutLayerCount(): number {
  return layerCount();
}

/** The id of the surface that owns the keyboard right now. */
export function shortcutLayerTopId(): string | null {
  return layers.at(-1)?.id ?? null;
}

/** Whether the named surface is the top keyboard owner. */
export function isTopShortcutLayer(id: string): boolean {
  return shortcutLayerTopId() === id;
}

/** How many open shortcut layers actually cover the surfaces behind them. */
export function coveringShortcutLayerCount(): number {
  let count = 0;
  for (const layer of layers) if (layer.covers?.() !== false) count += 1;
  return count;
}

/** The topmost open shortcut layer that actually covers what is behind it. */
export function topCoveringShortcutLayer(): ShortcutLayer | null {
  for (let index = layers.length - 1; index >= 0; index -= 1) {
    const layer = layers[index];
    if (layer !== undefined && layer.covers?.() !== false) return layer;
  }
  return null;
}

/** Whether the named surface is the top covering keyboard owner. */
export function isTopCoveringShortcutLayer(id: string): boolean {
  return topCoveringShortcutLayer()?.id === id;
}

/**
 * The open surface that owns the element a key event started on, when a
 * surface registered a DOM owner. A docked pane owns its own controls without
 * covering the Chat beside it; a fallback shortcut from one surface never
 * borrows a key that started in another surface's owner.
 */
export function shortcutLayerOwningTarget(target: EventTarget | null): ShortcutLayer | null {
  if (!(target instanceof Node)) return null;
  for (let index = layers.length - 1; index >= 0; index -= 1) {
    const layer = layers[index];
    if (layer === undefined) continue;
    const owner = layer.owner?.() ?? null;
    if (owner !== null && owner.contains(target)) return layer;
  }
  return null;
}

/**
 * Registers the surface Escape closes next; returns the registration's remover.
 *
 * A surface registers while it is open and removes the layer when it closes:
 * the caller owns the signal, so a surface that closed itself is not closed a
 * second time.
 */
export function openShortcutLayer(layer: ShortcutLayer): () => void {
  layers.push(layer);
  syncLayerCount();
  let registered = true;

  return () => {
    if (!registered) return;
    registered = false;
    const at = layers.lastIndexOf(layer);
    if (at >= 0) layers.splice(at, 1);
    syncLayerCount();
  };
}

/**
 * Makes everything a reader nested in `.main` covers inert.
 *
 * A reader covers its siblings on every level up to `.main`: the Page viewer
 * sits in the Chat pane, so the Computer panel beside that pane is covered
 * too. The Roster outside `.main` keeps the keyboard unless `boundary` names a
 * wider edge, such as `document.body` for a dialog that covers the viewport.
 * Returns the cleanup that restores the siblings.
 */
export function coverSiblingsOf(
  root: Element | null | undefined,
  boundary?: Element | null,
): () => void {
  const edge =
    boundary ??
    root?.closest(".main") ??
    root?.parentElement?.closest("[data-focus-owner]") ??
    (typeof document !== "undefined" ? document.body : null);
  const covered: Element[] = [];
  let node: Element | null = root ?? null;
  while (node) {
    const parent = node.parentElement;
    if (!parent) break;
    for (const sibling of [...parent.children]) {
      if (sibling === node || sibling.hasAttribute("inert")) continue;
      covered.push(sibling);
    }
    if (parent === edge) break;
    node = parent;
  }
  for (const element of covered) element.setAttribute("inert", "");
  return () => {
    for (const element of covered) element.removeAttribute("inert");
  };
}

/** Closes the surface that covers the others; returns whether one was open. */
export function closeShortcutLayer(): boolean {
  const top = layers.at(-1);
  if (top === undefined) return false;
  layers.pop();
  top.close();

  return true;
}

/**
 * Forgets every open layer without closing it, as leaving the signed-in client
 * does: the surfaces unmount with the client, and a close that ran here would
 * take the history step the leaving client no longer owns.
 */
export function forgetShortcutLayers(): void {
  layers.length = 0;
  syncLayerCount();
}
