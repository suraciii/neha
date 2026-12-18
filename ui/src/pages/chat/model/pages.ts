// What a Page Card says, and how the Chat reads a Page.

export { PAGE_CARD_KIND, pageCardReference } from "@/shared/ui/PageViewer";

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
    kind === "neha.page.public_link_enabled" ||
    kind === "neha.page.public_link_revoked" ||
    kind === "neha.page.deleted"
  );
}
