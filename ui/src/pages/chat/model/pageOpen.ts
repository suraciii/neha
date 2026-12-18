import { createSignal } from "solid-js";

/** A Page another surface asked one conversation to open in its viewer. */
export interface PageOpenRequest {
  // The Chat or Group whose viewer opens the Page.
  conversation: string;
  page: string;
  // When the surface asked, so a request nobody consumed in time is dropped
  // rather than opening a Page minutes after the reader looked for it.
  at: number;
}

// How long a request may wait for its conversation to mount before it is
// dropped. A Chat the route selects mounts well inside this; a reader who
// navigated elsewhere in the meantime finds no Page opening behind them.
export const PAGE_OPEN_REQUEST_TTL_MS = 10_000;

// The pending request a surface outside the Chat made for one conversation,
// such as a Page a search result named. The Chat that shows the conversation
// applies it once and clears it, so reopening the conversation never reopens
// the Page; a Chat that mounts later applies it as it arrives.
const [request, setRequest] = createSignal<PageOpenRequest | null>(null);

export function pageOpenRequest(): PageOpenRequest | null {
  return request();
}

export function clearPageOpenRequest(): void {
  setRequest(null);
}

// Asks one conversation to open one Page in its viewer. A later request for
// the same conversation replaces an earlier one, so the last choice wins.
export function requestPageOpen(conversation: string, page: string): void {
  setRequest({ conversation, page, at: Date.now() });
}
