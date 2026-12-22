// Shared rules for custom context menus on rows and content objects.
//
// A custom menu is only ever an accelerator over the visible controls: when
// the native menu knows more about the target (editing, copying selected text,
// a link, a code block, an image), the browser or Electron menu stays in
// charge. Every custom `onContextMenu` uses these two predicates so the same
// pass-through rules hold across the client.

export interface ContextMenuYieldOptions {
  /** Keep the custom menu inside an anchor, such as a card whose title links. */
  allowInsideLink?: boolean;
  /** Keep the custom menu inside `<pre>`/`<code>` blocks. */
  allowInsideCode?: boolean;
}

const EDITABLE_SELECTOR =
  "input, textarea, select, [contenteditable='true'], [contenteditable=''], [contenteditable='plaintext-only']";

function elementOf(target: EventTarget | null): Element | null {
  if (target instanceof Element) return target;
  if (target instanceof Node) return target.parentElement;
  return null;
}

/**
 * Whether a right-click belongs to the browser or Electron native menu instead
 * of a custom one: editable fields, links, code blocks, and any non-empty text
 * selection that intersects the element the handler is attached to.
 */
export function shouldYieldToNativeContextMenu(
  event: MouseEvent,
  options: ContextMenuYieldOptions = {},
): boolean {
  const target = elementOf(event.target);
  if (target !== null) {
    if (target.closest(EDITABLE_SELECTOR) !== null) return true;
    if (options.allowInsideLink !== true && target.closest("a[href]") !== null) return true;
    if (options.allowInsideCode !== true && target.closest("pre, code") !== null) return true;
  }
  if (typeof window === "undefined" || typeof window.getSelection !== "function") return false;
  const selection = window.getSelection();
  if (selection === null || selection.toString().trim() === "") return false;
  const current = event.currentTarget;
  if (!(current instanceof Node)) return false;
  // Range.intersectsNode checks each side of the selection against the row;
  // Selection.containsNode's partial mode is unreliable for selections in a
  // neighbouring element (jsdom reports a false positive).
  for (let index = 0; index < selection.rangeCount; index += 1) {
    const range = selection.getRangeAt(index);
    if (typeof range.intersectsNode === "function") {
      if (range.intersectsNode(current)) return true;
    } else if (selection.containsNode?.(current, true) === true) {
      return true;
    }
  }
  return (
    (selection.anchorNode !== null && current.contains(selection.anchorNode)) ||
    (selection.focusNode !== null && current.contains(selection.focusNode))
  );
}

/** Whether a keyboard event is the platform's context-menu key. */
export function isContextMenuKey(event: KeyboardEvent): boolean {
  return event.key === "ContextMenu" || (event.shiftKey && event.key === "F10");
}
