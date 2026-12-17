import { flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";
import type { IndexEntryView, PackageBrowseView, PackageIndexView } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { browseFilterStart, isBuiltinBrowseEntry, matchesBrowseFilter } from "./browseFilter";

function entry(overrides: Partial<IndexEntryView> = {}): IndexEntryView {
  return {
    index: 0,
    name: "gmail",
    version: "1.0.0",
    description: "English manifest description.",
    category: "communication",
    keywords: ["inbox", "mail"],
    installed: false,
    icon: null,
    installed_version: null,
    update_available: false,
    ...overrides,
  };
}

function index(url: string): PackageIndexView {
  return { url, state: "ready", error: null, fetched_at: null, trusted: false };
}

const data: PackageBrowseView = {
  indexes: [index("builtin://official"), index("https://index.example.com")],
  packages: [],
  truncated: false,
};

afterEach(() => flush(() => setLocale("en-US")));

describe("Discover filtering", () => {
  it("searches the words a reader sees, including the localized copy and the source", () => {
    flush(() => setLocale("zh-CN"));
    const gmail = entry();

    for (const query of ["gmail", "收件箱", "通信", "inbox", "builtin://official"]) {
      expect(matchesBrowseFilter(gmail, data, { ...browseFilterStart, query })).toBe(true);
    }
    expect(matchesBrowseFilter(gmail, data, { ...browseFilterStart, query: "  " })).toBe(true);
    expect(
      matchesBrowseFilter(gmail, data, { ...browseFilterStart, query: "not-in-this-package" }),
    ).toBe(false);
  });

  it("narrows by the index's raw category and by built-in versus remote source", () => {
    const gmail = entry();
    const reports = entry({ index: 1, name: "reports", category: "Writing" });

    expect(
      matchesBrowseFilter(gmail, data, { ...browseFilterStart, category: "communication" }),
    ).toBe(true);
    expect(
      matchesBrowseFilter(gmail, data, { ...browseFilterStart, category: "Communication" }),
    ).toBe(false);
    expect(matchesBrowseFilter(reports, data, { ...browseFilterStart, category: "Writing" })).toBe(
      true,
    );

    expect(isBuiltinBrowseEntry(gmail, data)).toBe(true);
    expect(isBuiltinBrowseEntry(reports, data)).toBe(false);
    expect(matchesBrowseFilter(gmail, data, { ...browseFilterStart, source: "builtin" })).toBe(
      true,
    );
    expect(matchesBrowseFilter(reports, data, { ...browseFilterStart, source: "builtin" })).toBe(
      false,
    );
    expect(matchesBrowseFilter(gmail, data, { ...browseFilterStart, source: "remote" })).toBe(
      false,
    );
    expect(matchesBrowseFilter(reports, data, { ...browseFilterStart, source: "remote" })).toBe(
      true,
    );
  });

  it("does not search another index by the official localized copy", () => {
    flush(() => setLocale("zh-CN"));
    const remote = entry({ index: 1, description: "Private mail bridge." });
    expect(matchesBrowseFilter(remote, data, { ...browseFilterStart, query: "收件箱" })).toBe(
      false,
    );
    expect(matchesBrowseFilter(remote, data, { ...browseFilterStart, query: "gmail" })).toBe(true);
  });

  it("keeps an entry whose index is unknown out of the built-in filter", () => {
    const manual = entry({ index: -1, name: "team-calendar" });
    expect(isBuiltinBrowseEntry(manual, data)).toBe(false);
    expect(matchesBrowseFilter(manual, null, browseFilterStart)).toBe(true);
    expect(matchesBrowseFilter(manual, data, { ...browseFilterStart, source: "remote" })).toBe(
      true,
    );
    expect(matchesBrowseFilter(manual, data, { ...browseFilterStart, source: "builtin" })).toBe(
      false,
    );
    expect(
      matchesBrowseFilter(manual, data, { ...browseFilterStart, query: "team-calendar" }),
    ).toBe(true);
  });
});
