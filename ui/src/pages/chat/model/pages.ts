// What a Page Card says, and how the Chat reads a Page.

import type { Card, PageCardReference } from "@/shared/api";

// The kind of Card that opens a Page.
export const PAGE_CARD_KIND = "page";

// The Page and version a `page` Card names, or null when the Card is not a
// well-formed Page Card. A Card's data is the record's, so a client that reads
// a Card written by a newer Space must not guess: a reference that names no
// Page, names one with another shape, or carries a version the record could
// not have written is an unknown Card, and the Chat shows the placeholder.
//
// The Card carries no title, HTML, or other Page data. A reader sees a Page
// only through `page_show`, which checks the reader's access again.
export function pageCardReference(card: Card): PageCardReference | null {
  if (card.kind !== PAGE_CARD_KIND) return null;
  // A Page Card is a reference and nothing else: the record refuses one that
  // names a File, a tool result, or a policy.
  if (card.file != null || card.result != null || card.csp != null) return null;
  const input = card.input;
  if (input === null || typeof input !== "object" || Array.isArray(input)) return null;
  const value = input as Record<string, unknown>;
  const keys = Object.keys(value);
  if (keys.length !== 2 || !("page" in value) || !("version" in value)) return null;
  const page = value.page;
  const version = value.version;
  if (typeof page !== "string" || page.trim() === "") return null;
  if (typeof version !== "number" || !Number.isSafeInteger(version) || version < 1) return null;
  return { page, version };
}

// Where one Page's current HTML is loaded. The route checks the reader's access
// on every request and serves the current version under a strict policy; the
// client never builds the document itself. The version rides in the query so a
// save the viewer hears about reloads the frame, while the route itself ignores
// it and always serves the current version.
export function pageContentUrl(page: string, version: number): string {
  return `/api/pages/${encodeURIComponent(page)}/content?v=${version}`;
}

// Whether an event changed what a Page Card or an open Page viewer shows. The
// record names the Page, so the page re-reads the one it shows rather than
// guessing from the Chat.
export function isPageEvent(kind: string): boolean {
  return (
    kind === "neha.page.saved" ||
    kind === "neha.page.renamed" ||
    kind === "neha.page.access.changed" ||
    kind === "neha.page.transferred" ||
    kind === "neha.page.archived" ||
    kind === "neha.page.deleted"
  );
}
