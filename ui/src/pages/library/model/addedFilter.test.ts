import { describe, expect, it } from "vitest";
import type { InstalledPackage, McpServer, PackageBrowseView, Skill } from "@/shared/api";
import { addedMatches, browseEntryFor, hasAddedResults } from "./addedFilter";
import { type BrowseFilter, browseFilterStart } from "./browseFilter";

function pkg(name: string): InstalledPackage {
  return {
    plugin: `g-${name}`,
    name,
    version: "1.0.0",
    commit: null,
    digest: `sha256:${name}`,
    source: "https://github.com/example/package",
    enabled: true,
    servers: [],
    skills: [],
  };
}

function server(name: string): McpServer {
  return {
    server: `s-${name}`,
    name,
    url: null,
    scope: "user",
    user: "u1",
    by: "u1",
    by_name: "Ada",
    connected: true,
  };
}

function skill(name: string, description: string): Skill {
  return {
    id: `k-${name}`,
    name,
    description,
    body: "",
    scripts: [],
    library: "space",
    bot: null,
    plugin: null,
  };
}

const browse: PackageBrowseView = {
  indexes: [
    {
      url: "builtin://official",
      state: "ready",
      error: null,
      fetched_at: "2026-01-01T00:00:00.000Z",
    },
  ],
  packages: [
    {
      index: 0,
      name: "notion",
      version: "1.0.0",
      description: "Search and edit pages and databases",
      category: "knowledge",
      keywords: ["notes", "wiki"],
      installed: true,
      icon: null,
      installed_version: "1.0.0",
      update_available: false,
    },
  ],
  truncated: false,
};

describe("added filter", () => {
  it("narrows a directory package by the Discover source and category", () => {
    const filter: BrowseFilter = { query: "", source: "builtin", category: "knowledge" };
    const official = { ...pkg("notion"), source: "builtin://official" };
    const matched = addedMatches(
      [official],
      [server("Search")],
      [skill("Weekly notes", "Keeps notes for its own Bot.")],
      browse,
      filter,
    );
    expect(matched.packages.map((packageView) => packageView.name)).toEqual(["notion"]);
    expect(matched.servers).toEqual([]);
    expect(matched.skills).toEqual([]);
    expect(browseEntryFor(official, browse)?.name).toBe("notion");
  });

  it("matches an item outside the directory by its own name and description only", () => {
    const outside = pkg("gmail");
    const start = browseFilterStart;
    expect(hasAddedResults([outside], [], [], browse, { ...start, query: "mail" })).toBe(true);
    // The built-in Gmail copy is not this package's content, so it does not match.
    expect(hasAddedResults([outside], [], [], browse, { ...start, query: "summarize" })).toBe(
      false,
    );
    // A source or category choice belongs to the directory, not to this item.
    expect(hasAddedResults([outside], [], [], browse, { ...start, source: "remote" })).toBe(false);
    expect(
      hasAddedResults([], [], [skill("Weekly notes", "Keeps notes for its own Bot.")], browse, {
        ...start,
        query: "notes",
      }),
    ).toBe(true);
  });

  it("keeps a same-name package on its own source instead of the official entry", () => {
    const external = {
      ...pkg("notion"),
      source_identity: "repository:https://github.com/example/notion",
    };
    expect(browseEntryFor(external, browse)).toBeNull();

    const official = {
      ...pkg("notion"),
      source: "builtin://official",
      source_identity: "builtin://official",
    };
    expect(browseEntryFor(official, browse)?.name).toBe("notion");
  });

  it("does not lend the official entry to a legacy record from another source", () => {
    const legacy = pkg("notion");
    expect(legacy.source_identity).toBeUndefined();
    expect(legacy.source).not.toBe("builtin://official");
    expect(browseEntryFor(legacy, browse)).toBeNull();
  });

  it("reports whether any matching Added item exists", () => {
    expect(
      hasAddedResults([], [server("Search")], [], browse, {
        ...browseFilterStart,
        query: "search",
      }),
    ).toBe(true);
    expect(
      hasAddedResults([], [server("Search")], [], browse, {
        ...browseFilterStart,
        query: "missing",
      }),
    ).toBe(false);
    expect(
      hasAddedResults([pkg("notion")], [], [], browse, {
        ...browseFilterStart,
        category: "monitoring",
      }),
    ).toBe(false);
  });
});
