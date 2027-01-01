// Whether a control is visible inside the reader's current view.
//
// In a Chat the scrolling stream (`.chat__stream`) is the readable viewport:
// a control at the far end of an off-screen Message is not reachable even
// though it still has a layout box. Standalone surfaces use the window.

export function isInReadableViewport(element: HTMLElement | null | undefined): boolean {
  if (!element?.isConnected) return false;
  const rect = element.getBoundingClientRect();
  if (rect.width <= 0 || rect.height <= 0) return false;
  const stream = element.closest<HTMLElement>(".chat__stream");
  if (stream !== null) {
    const bounds = stream.getBoundingClientRect();
    if (bounds.width <= 0 || bounds.height <= 0) return false;
    return (
      rect.top >= bounds.top - 0.5 &&
      rect.bottom <= bounds.bottom + 0.5 &&
      rect.left >= bounds.left - 0.5 &&
      rect.right <= bounds.right + 0.5
    );
  }
  if (typeof window === "undefined") return false;
  return (
    rect.top >= -0.5 &&
    rect.bottom <= window.innerHeight + 0.5 &&
    rect.left >= -0.5 &&
    rect.right <= window.innerWidth + 0.5
  );
}

// The persistent inline error row for one Message owns the failure
// announcement; this finds its Retry key so the current-position entry can
// step aside while the row itself is readable.
export function inlineCopyFailureRetry(messageId: string): HTMLButtonElement | null {
  if (typeof document === "undefined") return null;
  for (const node of document.querySelectorAll<HTMLElement>("[data-copy-failure-inline]")) {
    if (node.dataset.copyFailureInline !== messageId) continue;
    return node.querySelector<HTMLButtonElement>(".chat__copy-failure-retry");
  }
  return null;
}

const COPY_FAILURE_SOURCE_SELECTOR =
  ".chat__message-trigger, .chat__bubble-sheet-trigger, .chat__message-menu, .chat__continued-menu, .chat__copy, .chat__turn-copy";

function copyFailureArticle(messageId: string): HTMLElement | null {
  if (typeof document === "undefined") return null;
  for (const node of document.querySelectorAll<HTMLElement>("article[data-message]")) {
    if (node.dataset.message === messageId) return node;
  }
  return null;
}

// The visible control that opened the current-position entry for a failed
// Message, preferring the control that owned focus when the failure arrived.
// An off-screen key never receives focus; the stream itself is the final
// focusable reading area when the failed Message has scrolled away.
export function copyFailureFocusTarget(
  messageId: string,
  preferred: HTMLElement | null,
): HTMLElement | null {
  const inline = inlineCopyFailureRetry(messageId);
  if (isInReadableViewport(inline)) return inline;
  if (preferred?.isConnected && isInReadableViewport(preferred)) return preferred;
  const article = copyFailureArticle(messageId);
  if (article !== null) {
    for (const node of article.querySelectorAll<HTMLElement>(COPY_FAILURE_SOURCE_SELECTOR)) {
      if (isInReadableViewport(node)) return node;
    }
  }
  const stream = document.querySelector<HTMLElement>(".chat__stream");
  return isInReadableViewport(stream) ? stream : null;
}
