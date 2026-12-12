import type { IndexEntryView, PackageBrowseView } from "@/shared/api";
import { browseBase } from "./selectors";
import { categoryLabel, packageDescription, packageName } from "./text";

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

export function isBuiltinBrowseEntry(
  entry: IndexEntryView,
  data: PackageBrowseView | null,
): boolean {
  return browseBase(entry, data) === "builtin://official";
}

function matchesSource(
  entry: IndexEntryView,
  data: PackageBrowseView | null,
  source: BrowseSource,
): boolean {
  if (source === "all") return true;
  return isBuiltinBrowseEntry(entry, data) === (source === "builtin");
}

function matchesCategory(entry: IndexEntryView, category: string): boolean {
  if (category === "all") return true;
  return (entry.category?.trim() ?? "") === category;
}

function matchesText(
  entry: IndexEntryView,
  data: PackageBrowseView | null,
  query: string,
): boolean {
  const needle = query.trim().toLowerCase();
  if (needle === "") return true;
  const official = isBuiltinBrowseEntry(entry, data);
  // Search covers every reader-facing word a row states: the package name, its
  // description in the reader's language, its keywords and category label, and
  // the index address that tells two sources apart.
  return [
    entry.name,
    official ? packageName(entry.name) : "",
    entry.description ?? "",
    official ? (packageDescription(entry.name, entry.description) ?? "") : "",
    entry.category ?? "",
    categoryLabel(entry.category),
    entry.keywords.join(" "),
    browseBase(entry, data) ?? "",
  ].some((field) => field.toLowerCase().includes(needle));
}

// One predicate for Discover and Added. Both surfaces narrow the same directory
// entry with the same query, source, and category, so a filter means the same
// thing on either list. An installed package with no matching index entry is
// matched by whatever entry the caller can build for it; with `index: -1` the
// source is unknown, which passes "all" and "remote" and fails "builtin".
export function matchesBrowseFilter(
  entry: IndexEntryView,
  data: PackageBrowseView | null,
  filter: BrowseFilter,
): boolean {
  return (
    matchesSource(entry, data, filter.source) &&
    matchesCategory(entry, filter.category) &&
    matchesText(entry, data, filter.query)
  );
}
