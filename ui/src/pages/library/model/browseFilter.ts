// The Discover search and its two filters survive opening a preview. The
// preview replaces the list on screen, not the reader's place in it.
export type BrowseSource = "all" | "builtin" | "remote";

export interface BrowseFilter {
  query: string;
  source: BrowseSource;
  category: string;
}

export const browseFilterStart: BrowseFilter = {
  query: "",
  source: "all",
  category: "all",
};
