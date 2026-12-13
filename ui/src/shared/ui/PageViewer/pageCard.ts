// What a Page Card names: the Page id and the version recorded when the Card
// was written. The Card carries no title, HTML, or other Page data; a reader
// reads metadata only through `page_show`, which checks access again.

import type { Card, PageCardReference } from "@/shared/api";

// The kind of Card that opens a Page.
export const PAGE_CARD_KIND = "page";

// The Page and version a `page` Card names, or null when the Card is not a
// well-formed Page Card.
export function pageCardReference(card: Card): PageCardReference | null {
  if (card.kind !== PAGE_CARD_KIND) return null;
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
