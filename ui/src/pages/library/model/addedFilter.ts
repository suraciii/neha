import type {
  IndexEntryView,
  InstalledPackage,
  McpServer,
  PackageBrowseView,
  Skill,
} from "@/shared/api";
import { type BrowseFilter, matchesBrowseFilter } from "./browseFilter";
import { updateEntry } from "./selectors";
import { displayPackageName, packageKeywords } from "./text";

// The directory entry an installed package can narrow by. A package installed
// from a repository, or an older record, may have no entry; it is then an item
// outside the directory, not a package with the directory's copy.
export function browseEntryFor(
  pkg: InstalledPackage,
  browse: PackageBrowseView | null,
): IndexEntryView | null {
  return updateEntry(pkg, browse);
}

function plainText(fields: readonly (string | null | undefined)[], query: string): boolean {
  const needle = query.trim().toLowerCase();
  if (needle === "") return true;
  return fields.some((field) => (field ?? "").toLowerCase().includes(needle));
}

// One rule for an Added item: a directory entry narrows like Discover. An item
// no index states (a custom server, a custom Skill, or a package installed from
// outside the directory) narrows by its own name and description only, and the
// directory's source and category choices do not apply to it.
export function matchesAdded(
  entry: IndexEntryView | null,
  fields: readonly (string | null | undefined)[],
  browse: PackageBrowseView | null,
  filter: BrowseFilter,
): boolean {
  if (entry !== null) return matchesBrowseFilter(entry, browse, filter);
  if (filter.source !== "all" || filter.category !== "all") return false;
  return plainText(fields, filter.query);
}

export interface AddedMatches {
  packages: InstalledPackage[];
  servers: McpServer[];
  skills: Skill[];
}

// The searchable words one installed package contributes to the Added view.
// An official built-in without a directory entry keeps its localized search
// keywords; every other package narrows by its own name and display name.
export function addedPackageFields(
  pkg: InstalledPackage,
  browse: PackageBrowseView | null,
): (string | null | undefined)[] {
  const entry = browseEntryFor(pkg, browse);
  const keywords =
    entry === null && pkg.source === "builtin://official" ? packageKeywords(pkg.name) : [];
  return [pkg.name, displayPackageName(pkg.name, pkg.source), ...keywords];
}

export function matchesAddedPackage(
  pkg: InstalledPackage,
  browse: PackageBrowseView | null,
  filter: BrowseFilter,
): boolean {
  return matchesAdded(browseEntryFor(pkg, browse), addedPackageFields(pkg, browse), browse, filter);
}

// The installed packages, custom MCP servers, and custom Skills the Discover
// filter still matches, in the order Added lists them. Both the overview's
// count and its rows read this, so a row and the count cannot disagree.
export function addedMatches(
  packages: InstalledPackage[],
  servers: McpServer[],
  skills: Skill[],
  browse: PackageBrowseView | null,
  filter: BrowseFilter,
): AddedMatches {
  return {
    packages: packages.filter((pkg) => matchesAddedPackage(pkg, browse, filter)),
    servers: servers
      .filter((server) => server.plugin == null)
      .filter((server) => matchesAdded(null, [server.name], browse, filter)),
    skills: skills
      .filter((skill) => skill.plugin == null)
      .filter((skill) => matchesAdded(null, [skill.name, skill.description], browse, filter)),
  };
}

// Whether the combined Discover screen has an Added section to show for this
// filter: at least one matching item. An empty Added list stays reachable
// through its Manage action even when this is false.
export function hasAddedResults(
  packages: InstalledPackage[],
  servers: McpServer[],
  skills: Skill[],
  browse: PackageBrowseView | null,
  filter: BrowseFilter,
): boolean {
  const matched = addedMatches(packages, servers, skills, browse, filter);
  return matched.packages.length > 0 || matched.servers.length > 0 || matched.skills.length > 0;
}
