// Where one Page's current HTML is loaded. The route checks the reader's access
// on every request and serves the current version under a strict policy; the
// client never builds the document itself. The version rides in the query so a
// save the viewer hears about reloads the frame, while the route itself ignores
// it and always serves the current version.
import { spaceEndpoints } from "@/generated/endpoints";

export function pageContentUrl(page: string, version: number): string {
  return `${spaceEndpoints.pagesByPageContent(page)}?v=${version}`;
}
