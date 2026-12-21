import type { IndexEntryView, PackageBrowseView } from "@/shared/api";
import { locale } from "@/shared/i18n";
import { browseBase } from "./selectors";
import { categoryLabel, packageDescription, packageKeywords, packageName } from "./text";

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
    ...(official ? packageKeywords(entry.name) : []),
    browseBase(entry, data) ?? "",
  ].some((field) => field.toLowerCase().includes(needle));
}

// The order a Chinese reader reaches for first: everyday mail, office
// documents, and diagram tools before the developer utilities. Only the
// official built-in packages are ranked; every remote index keeps the order
// it reported.
const ZH_BUILTIN_ORDER = [
  "email",
  "office",
  "drawio",
  "excalidraw",
  "coding",
  "github",
  "notion",
  "gmail",
  "linear",
  "fastmail",
  "sentry",
  "context7",
];

function zhBuiltinRank(entry: IndexEntryView): number {
  const rank = ZH_BUILTIN_ORDER.indexOf(entry.name);
  // An unranked built-in shares the length rank so two of them tie on the
  // input position instead of comparing `Infinity - Infinity`.
  return rank === -1 ? ZH_BUILTIN_ORDER.length : rank;
}

// Puts official built-ins first in the Chinese priority order, then keeps every
// remote index in the relative order it reported. English stays in the order
// the catalog returned.
export function orderBrowseEntries(
  entries: readonly IndexEntryView[],
  data: PackageBrowseView | null,
): IndexEntryView[] {
  if (locale() !== "zh-CN") return [...entries];
  return entries
    .map((entry, position) => ({ entry, position }))
    .sort((left, right) => {
      const leftBuiltin = isBuiltinBrowseEntry(left.entry, data);
      const rightBuiltin = isBuiltinBrowseEntry(right.entry, data);
      if (leftBuiltin !== rightBuiltin) return leftBuiltin ? -1 : 1;
      if (leftBuiltin) {
        const byRank = zhBuiltinRank(left.entry) - zhBuiltinRank(right.entry);
        if (byRank !== 0) return byRank;
      }
      return left.position - right.position;
    })
    .map(({ entry }) => entry);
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
