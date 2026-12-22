import type { ChatQuote } from "../../model/chatQuote";

const SOURCE = "[data-quote-source]";
// Preserve native links, code tools, embeds, tables and editing gestures.
const CONTROL =
  "a,code,pre,.md-code,.md-visual,.md-table,.md-raw,button,input,textarea,select,img,picture,svg,video,audio,iframe,object,embed,[contenteditable=true],[data-no-quote]";

type Bounds = Pick<DOMRect, "left" | "top" | "right" | "bottom">;

export interface QuoteSelectionCandidate {
  quote: ChatQuote;
  range: Range;
  rect: DOMRect;
  source: HTMLElement;
}

export interface QuotePlacement {
  left: number;
  top: number;
}

function elementOf(node: Node) {
  return node instanceof Element ? node : node.parentElement;
}

export function quoteSourceForTap(node: Node, root: HTMLElement | undefined): HTMLElement | null {
  const element = elementOf(node);
  if (!root || !element || element.closest(CONTROL)) return null;
  const source = element.closest<HTMLElement>(SOURCE);
  return source && root.contains(source) ? source : null;
}

// DOM offsets, unlike Markdown positions, agree with Range.toString() even
// when a phrase starts midway through emphasis or contains surrogate pairs.
function textOffset(source: HTMLElement, node: Node, offset: number): number {
  const prefix = source.ownerDocument.createRange();
  prefix.selectNodeContents(source);
  prefix.setEnd(node, offset);
  return prefix.toString().length;
}

export function textRange(source: HTMLElement, offset: number, text: string): Range | null {
  const walker = source.ownerDocument.createTreeWalker(source, NodeFilter.SHOW_TEXT);
  const range = source.ownerDocument.createRange();
  let position = 0;
  const end = offset + text.length;
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    const next = position + (node.textContent?.length ?? 0);
    if (position <= offset && offset < next) range.setStart(node, offset - position);
    if (end <= next) {
      range.setEnd(node, end - position);
      return range.toString() === text ? range : null;
    }
    position = next;
  }
  return null;
}

function selectionBounds(root: HTMLElement): Bounds {
  const view = root.ownerDocument.defaultView;
  const visual = view?.visualViewport;
  const left = visual?.offsetLeft ?? 0;
  const top = visual?.offsetTop ?? 0;
  const box = root.getBoundingClientRect();
  return {
    left: Math.max(box.left, left),
    top: Math.max(box.top, top),
    right: Math.min(box.right, left + (visual?.width ?? view?.innerWidth ?? 0)),
    bottom: Math.min(box.bottom, top + (visual?.height ?? view?.innerHeight ?? 0)),
  };
}

function visibleEnd(range: Range, root: HTMLElement, source: HTMLElement) {
  const bounds = selectionBounds(root);
  const rect = Array.from(range.getClientRects())
    .reverse()
    .find((r) => r.width > 0 && r.height > 0);
  if (!rect) return null;
  const left = Math.max(rect.left, bounds.left);
  const top = Math.max(rect.top, bounds.top);
  const right = Math.min(rect.right, bounds.right);
  const bottom = Math.min(rect.bottom, bounds.bottom);
  if (right <= left || bottom <= top) return null;
  const hit = source.ownerDocument.elementFromPoint?.((left + right) / 2, (top + bottom) / 2);
  if (hit && !source.contains(hit)) return null;
  return new DOMRect(left, top, right - left, bottom - top);
}

export function readQuoteSelection(
  selection: Selection | null,
  root: HTMLElement | undefined,
): QuoteSelectionCandidate | null {
  if (!root || !selection || selection.rangeCount !== 1 || selection.isCollapsed) return null;
  const range = selection.getRangeAt(0);
  const source = quoteSourceForTap(range.startContainer, root);
  const messageId = source?.dataset.quoteSource;
  if (
    !source ||
    !messageId ||
    source !== quoteSourceForTap(range.endContainer, root) ||
    source.closest("[hidden], [aria-hidden=true], [inert]") ||
    source.getClientRects().length === 0
  )
    return null;
  for (const control of source.querySelectorAll(CONTROL)) {
    if (range.intersectsNode(control)) return null;
  }
  const raw = range.toString();
  if (!raw.trim()) return null;
  const rect = visibleEnd(range, root, source);
  if (!rect) return null;
  const offset =
    textOffset(source, range.startContainer, range.startOffset) +
    raw.length -
    raw.trimStart().length;
  // Selection keeps the line breaks a reader would copy across paragraphs.
  return {
    quote: { messageId, text: selection.toString().trim(), offset },
    range: range.cloneRange(),
    rect,
    source,
  };
}

// Select only the tapped paragraph, using the platform's sentence boundaries
// across inline styling. A hard break also ends a line without punctuation.
export function quoteSentenceAt(source: HTMLElement, node: Node, offset: number): Range | null {
  if (!source.contains(node)) return null;
  const block = elementOf(node)?.closest<HTMLElement>("p,li,h1,h2,h3,h4,h5,h6,blockquote");
  const parent = block && source.contains(block) ? block : source;
  const text = parent.textContent ?? "";
  if (!text.trim()) return null;
  const tap = Math.min(text.length - 1, textOffset(parent, node, offset));
  let start = 0,
    end = text.length;
  for (const br of parent.querySelectorAll("br")) {
    const boundary = textOffset(parent, br, 0);
    if (boundary > tap) {
      end = boundary;
      break;
    }
    start = boundary;
  }
  const line = text.slice(start, end);
  const sentence =
    typeof Intl.Segmenter === "function"
      ? new Intl.Segmenter(undefined, { granularity: "sentence" })
          .segment(line)
          .containing(tap - start)
      : undefined;
  const part = sentence?.segment ?? line;
  if (!part.trim()) return null;
  return textRange(
    parent,
    start + (sentence?.index ?? 0) + part.length - part.trimStart().length,
    part.trim(),
  );
}

function clamp(value: number, min: number, max: number) {
  return Math.max(min, Math.min(value, max));
}

export function placeQuoteSelection(
  candidate: QuoteSelectionCandidate,
  root: HTMLElement,
  size: { width: number; height: number },
  preferBelow: boolean,
): QuotePlacement | null {
  const bounds = selectionBounds(root);
  const { width, height } = size;
  const left = bounds.left + 8,
    right = bounds.right - 8 - width;
  const top = bounds.top + 8,
    bottom = bounds.bottom - 8 - height;
  if (right < left || bottom < top) return null;
  const end = candidate.rect;
  const box = candidate.range.getBoundingClientRect();
  const atEnd = clamp(end.right - width, left, right);
  // A touch target is taller than a line of text. Slide it past the ends of
  // neighbouring lines, trying a small vertical shift before covering prose.
  const contents = root.ownerDocument.createRange();
  contents.selectNodeContents(candidate.source);
  const lines = Array.from(contents.getClientRects()).filter(
    (r) => r.width > 0 && r.height > 0 && r.height <= height,
  );
  for (const y of [(end.top + end.bottom - height) / 2, end.top, end.bottom - height]) {
    const row = clamp(y, top, bottom);
    let x = end.right + 14;
    for (const line of lines) {
      if (line.top < row + height + 1 && line.bottom > row - 1) x = Math.max(x, line.right + 10);
    }
    if (x <= right && x - end.right <= width) return { left: x, top: row };
  }
  const below = { left: atEnd, top: box.bottom + 8 };
  const above = { left: atEnd, top: box.top - 8 - height };
  const choices = preferBelow ? [below, above] : [above, below];
  const bubble = candidate.source.getBoundingClientRect();
  if (bubble.bottom - box.bottom < height) choices.push({ left: atEnd, top: bubble.bottom + 8 });
  const visible = choices.filter((p) => p.top >= top && p.top <= bottom);
  const free = visible.find(
    (p) =>
      !lines.some(
        (r) =>
          r.right > atEnd - 4 &&
          r.left < atEnd + width + 4 &&
          r.bottom > p.top &&
          r.top < p.top + height,
      ),
  );
  return free ?? visible[0] ?? { left: right, top: end.top > top + height + 8 ? top : bottom };
}
