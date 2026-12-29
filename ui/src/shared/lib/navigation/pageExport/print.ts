// Where one Page prints whole. The Space serves the Page's own document for
// printing: its current HTML under the strict policy the viewer uses, plus
// `allow-modals` so the document's one controlled trigger may open the
// browser's print dialog, and the trigger itself, which prints as soon as the
// document has loaded. The route checks the reader's access on every request;
// the version rides in the query only so a new version never answers from a
// stale cache.
import { spaceEndpoints } from "@/generated/endpoints";

export function pagePrintUrl(page: string, version: number): string {
  return `${spaceEndpoints.pagesByPagePrint(page)}?v=${version}`;
}

// The Page a print layer shows, fixed when the reader asked: a refresh during
// printing must never swap the document under the print dialog.
export interface PrintDocument {
  page: string;
  version: number;
  title: string;
}
