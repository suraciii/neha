import { markdownToClipboard } from "@/shared/ui/Markdown";
import type { ChatQuote } from "../../model/chatQuote";
import { textRange } from "./quoteRange";

export const QUOTE_HIGHLIGHT_NAME = "neha-chat-quote";

export type QuoteRangeMatch =
  | { kind: "text"; source: HTMLElement; range: Range }
  | { kind: "message"; source: HTMLElement; range: Range };

function messageRange(source: HTMLElement): Range {
  const range = source.ownerDocument.createRange();
  range.selectNodeContents(source);
  return range;
}

// The saved offset disambiguates repeated wording only when it still names the
// saved text. Otherwise a unique occurrence survives rich-text and DOM rebuilds;
// ambiguous wording falls back to the real source bubble, never a guessed line.
export function findQuoteRange(
  root: HTMLElement,
  quote: ChatQuote,
  markdown?: string,
): QuoteRangeMatch | null {
  if (quote.text.length === 0) return null;
  const sources = Array.from(root.querySelectorAll<HTMLElement>("[data-quote-source]")).filter(
    (source) => source.dataset.quoteSource === quote.messageId,
  );
  if (sources.length !== 1) return null;
  const source = sources[0];
  if (!source) return null;
  const article = source.closest<HTMLElement>("article[data-message]");
  if (!article || article.dataset.message !== quote.messageId || !root.contains(article))
    return null;

  const contents = messageRange(source);
  const text = contents.toString();
  // A native drag across two paragraphs can include visual line breaks
  // that the DOM's text nodes do not contain. Keep them in the sent text.
  const excerpt = text.includes(quote.text) ? quote.text : quote.text.replace(/\n+/g, "");
  if (!excerpt) return null;
  const offset = quote.offset;
  if (
    offset !== undefined &&
    Number.isInteger(offset) &&
    offset >= 0 &&
    text.startsWith(excerpt, offset)
  ) {
    const range = textRange(source, offset, excerpt);
    if (range) return { kind: "text", source, range };
  }

  const first = text.indexOf(excerpt);
  // Quote message uses the same readable text as Copy. List markers and
  // link destinations in that text are not always DOM text nodes.
  if (first < 0)
    return markdown && markdownToClipboard(markdown).plain.trim() === quote.text
      ? { kind: "message", source, range: contents }
      : null;
  if (text.indexOf(excerpt, first + 1) >= 0) return { kind: "message", source, range: contents };
  const range = textRange(source, first, excerpt);
  return range ? { kind: "text", source, range } : null;
}

export function quoteRangeRect(range: Range): DOMRect | null {
  const rect = range.getBoundingClientRect?.();
  return rect && rect.width > 0 && rect.height > 0 ? rect : null;
}

export function quoteRangeVisible(range: Range, stream: HTMLElement): boolean {
  const rect = quoteRangeRect(range);
  if (!rect) return false;
  const box = stream.getBoundingClientRect();
  const top = box.top + stream.clientTop;
  const bottom = top + (stream.clientHeight || box.height);
  return rect.top >= top - 1 && rect.bottom <= bottom + 1;
}

// Scroll only the stream, centering the quoted lines rather than the whole
// Message. The caller records its return point before this first step.
export function scrollQuoteRangeIntoView(range: Range, stream: HTMLElement): boolean {
  const rect = quoteRangeRect(range);
  if (!rect) return false;
  const box = stream.getBoundingClientRect();
  const top = box.top + stream.clientTop;
  const height = stream.clientHeight || box.height;
  const max = Math.max(0, stream.scrollHeight - height);
  const headroom = Math.max(12, Math.min((height - rect.height) / 2, height * 0.4));
  const next = Math.max(0, Math.min(max, stream.scrollTop + rect.top - top - headroom));
  if (Math.abs(next - stream.scrollTop) <= 1) return false;
  stream.scrollTop = next;
  return true;
}

export function highlightQuoteRange(range: Range, duration: number) {
  const registry = globalThis.CSS?.highlights;
  if (!registry || typeof Highlight !== "function") return;
  const mark = new Highlight(range);
  registry.set(QUOTE_HIGHLIGHT_NAME, mark);
  // A retiring pane must not erase another Chat's newer highlight.
  const clear = () => {
    if (registry.get(QUOTE_HIGHLIGHT_NAME) === mark) registry.delete(QUOTE_HIGHLIGHT_NAME);
  };
  const timer = window.setTimeout(clear, duration);
  return () => {
    window.clearTimeout(timer);
    clear();
  };
}
