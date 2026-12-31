export interface StreamPosition {
  scrollTop: number;
  clientHeight: number;
  scrollHeight: number;
}

export function readStreamPosition(
  element: Pick<HTMLElement, "scrollTop" | "clientHeight" | "scrollHeight">,
): StreamPosition {
  return {
    scrollTop: element.scrollTop,
    clientHeight: element.clientHeight,
    scrollHeight: element.scrollHeight,
  };
}

// When the space above the stream changes height (a conditional Task row
// appears or disappears, the origin expands, the composer wraps, or the phone
// keyboard shrinks the viewport), a reader pinned at the foot stays at the
// foot, and a reader partway through keeps the same Message at the same visual
// place by offsetting scrollTop by the viewport delta.
export function compensateStreamPosition(
  previous: StreamPosition,
  nextHeight: number,
  nextScrollHeight: number,
): number {
  const maxScroll = Math.max(0, nextScrollHeight - nextHeight);
  const atFoot =
    previous.clientHeight > 0 &&
    previous.scrollHeight - previous.scrollTop - previous.clientHeight <= 24;
  const target = atFoot ? maxScroll : previous.scrollTop + previous.clientHeight - nextHeight;
  return Math.min(maxScroll, Math.max(0, target));
}
