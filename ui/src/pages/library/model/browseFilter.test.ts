import { flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";
import type { IndexEntryView, PackageBrowseView, PackageIndexView } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import {
  browseFilterStart,
  isBuiltinBrowseEntry,
  matchesBrowseFilter,
  orderBrowseEntries,
} from "./browseFilter";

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
    const office = entry({ name: "office", category: "productivity" });
    for (const query of ["office", "办公文档", "PPT", "课件", "教案", "办公"]) {
      expect(matchesBrowseFilter(office, data, { ...browseFilterStart, query })).toBe(true);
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

  it("searches the localized keywords of official built-ins and not of another index", () => {
    flush(() => setLocale("zh-CN"));
    for (const [name, query] of [
      ["email", "邮箱"],
      ["email", "邮件"],
      ["email", "收件箱"],
      ["email", "IMAP"],
      ["email", "发信"],
      ["drawio", "流程图"],
      ["drawio", "白板"],
      ["gmail", "邮箱"],
      ["coding", "代码助手"],
      ["github", "议题"],
      ["github", "拉取请求"],
      ["github", "代码评审"],
      ["github", "持续集成"],
      ["notion", "表格"],
    ] as const) {
      expect(
        matchesBrowseFilter(entry({ name }), data, { ...browseFilterStart, query }),
        `${name} matches ${query}`,
      ).toBe(true);
    }
    expect(
      matchesBrowseFilter(entry({ index: 1, name: "drawio" }), data, {
        ...browseFilterStart,
        query: "流程图",
      }),
    ).toBe(false);
  });

  it("orders only the official built-ins for zh-CN and keeps remote indexes in place", () => {
    const names = [
      "email",
      "office",
      "context7",
      "sentry",
      "fastmail",
      "linear",
      "gmail",
      "notion",
      "coding",
      "github",
      "excalidraw",
      "drawio",
    ];
    const builtins = names.map((name) => entry({ name }));
    const remoteA = entry({ index: 1, name: "remote-z" });
    const remoteB = entry({ index: 1, name: "remote-a" });
    const mixed = [...builtins.slice(0, 5), remoteA, ...builtins.slice(5), remoteB];

    flush(() => setLocale("zh-CN"));
    const orderedZh = orderBrowseEntries(mixed, data);
    expect(
      orderedZh.filter((item) => isBuiltinBrowseEntry(item, data)).map((item) => item.name),
    ).toEqual([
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
    ]);
    expect(
      orderedZh.filter((item) => !isBuiltinBrowseEntry(item, data)).map((item) => item.name),
    ).toEqual(["remote-z", "remote-a"]);
    expect(orderedZh.slice(12).map((item) => item.name)).toEqual(["remote-z", "remote-a"]);

    flush(() => setLocale("en-US"));
    expect(orderBrowseEntries(mixed, data)).toEqual(mixed);
  });

  it("keeps two unranked built-ins in input order after the ranked ones for zh-CN", () => {
    const freshtool = entry({ name: "freshtool" });
    const anothertool = entry({ name: "anothertool" });
    const email = entry({ name: "email" });
    const remoteA = entry({ index: 1, name: "remote-z" });
    const remoteB = entry({ index: 1, name: "remote-a" });
    const mixed = [freshtool, remoteA, email, anothertool, remoteB];

    flush(() => setLocale("zh-CN"));
    expect(orderBrowseEntries(mixed, data).map((item) => item.name)).toEqual([
      "email",
      "freshtool",
      "anothertool",
      "remote-z",
      "remote-a",
    ]);
  });
});
