import { beforeEach, describe, expect, it, vi } from "vitest";
import type { FileSummary, PageSummary } from "@/shared/api";
import {
  clearLegacyPins,
  fileDownloadUrl,
  filterLibrary,
  groupLibrary,
  itemKey,
  itemName,
  itemTime,
  libraryItems,
  pinKey,
  pinOfKey,
  pinStorageKey,
  readLegacyPins,
  searchLibrary,
} from "./library";

// One Page as `page_library` answers it, at a local time the test names.
function page(id: string, overrides: Partial<PageSummary> = {}): PageSummary {
  return {
    id,
    chat: "h1",
    title: id,
    current_version: 1,
    owner: "u1",
    bot: "b1",
    access: { kind: "owner_only" },
    shared: false,
    updated: new Date(2026, 0, 7, 9).toISOString(),
    ...overrides,
  };
}

// One File as `page_library` answers it.
function file(id: string, at = new Date(2026, 0, 7, 9)): FileSummary {
  return {
    id,
    chat: "h1",
    name: `${id}.txt`,
    media_type: "text/plain",
    size: 10,
    sha256: "ab".repeat(32),
    author: { kind: "bot", id: "b1" },
    at: at.toISOString(),
    seq: "1",
  };
}

beforeEach(() => {
  localStorage.clear();
});

describe("the Library's narrowing", () => {
  const items = libraryItems(
    [page("own"), page("shared", { owner: "u2", shared: true })],
    [file("delivered")],
  );

  it("narrows to Pages, Files, or the Pages shared with the reader", () => {
    expect(filterLibrary(items, "all", "u1").map(itemKey)).toEqual([
      "page:own",
      "page:shared",
      "file:delivered",
    ]);
    expect(filterLibrary(items, "pages", "u1").map(itemKey)).toEqual(["page:own", "page:shared"]);
    expect(filterLibrary(items, "files", "u1").map(itemKey)).toEqual(["file:delivered"]);
    // Shared names the Pages the reader does not own; it never names a File.
    expect(filterLibrary(items, "shared", "u1").map(itemKey)).toEqual(["page:shared"]);
  });
});

describe("the Library's groups", () => {
  it("puts pinned items first and does not repeat them in a time group", () => {
    const pinned = page("pinned", { updated: new Date(2025, 11, 20).toISOString() });
    const today = page("today", { updated: new Date(2026, 0, 7, 8).toISOString() });
    const groups = groupLibrary(
      libraryItems(
        [pinned, today],
        [file("week", new Date(2026, 0, 5, 10)), file("older", new Date(2026, 0, 4))],
      ),
      new Set(["page:pinned"]),
      new Date(2026, 0, 7, 12),
    );

    expect(groups.map((group) => group.id)).toEqual(["pinned", "today", "week", "older"]);
    expect(groups[0]?.items.map(itemKey)).toEqual(["page:pinned"]);
    expect(groups[1]?.items.map(itemKey)).toEqual(["page:today"]);
    expect(groups[2]?.items.map(itemKey)).toEqual(["file:week"]);
    expect(groups[3]?.items.map(itemKey)).toEqual(["file:older"]);
    expect(groups.slice(1).flatMap((group) => group.items.map(itemKey))).not.toContain(
      "page:pinned",
    );
  });

  it("orders each group newest first", () => {
    const early = page("early", { updated: new Date(2026, 0, 7, 8).toISOString() });
    const late = page("late", { updated: new Date(2026, 0, 7, 11).toISOString() });
    const groups = groupLibrary(
      libraryItems([early, late], []),
      new Set(),
      new Date(2026, 0, 7, 12),
    );
    expect(groups).toHaveLength(1);
    expect(groups[0]?.items.map(itemKey)).toEqual(["page:late", "page:early"]);
  });

  it("draws the week boundary from the viewer's local Monday", () => {
    // Monday noon: the same day is Today, and Sunday night is already Older.
    const monday = new Date(2026, 0, 5, 12);
    const groups = groupLibrary(
      libraryItems(
        [
          page("monday", { updated: new Date(2026, 0, 5, 0, 30).toISOString() }),
          page("sunday", { updated: new Date(2026, 0, 4, 23, 30).toISOString() }),
        ],
        [],
      ),
      new Set(),
      monday,
    );
    expect(groups.map((group) => group.id)).toEqual(["today", "older"]);
  });

  it("draws the day and week boundaries in the named zone", () => {
    // 2026-01-04T16:30Z is Monday 00:30 in Shanghai and Sunday 11:30 in New
    // York, so the two zones disagree about what Today and This week mean.
    const now = new Date("2026-01-04T16:30:00.000Z");
    const items = libraryItems(
      [
        page("sunday", { updated: "2026-01-04T12:00:00.000Z" }),
        page("monday", { updated: "2025-12-29T12:00:00.000Z" }),
        page("justAfterMidnight", { updated: "2026-01-04T16:20:00.000Z" }),
        page("unreadable", { updated: "not a time" }),
      ],
      [],
    );

    const shanghai = groupLibrary(items, new Set(), now, "Asia/Shanghai");
    expect(shanghai.map((group) => group.items.map(itemKey))).toEqual([
      ["page:justAfterMidnight"],
      ["page:sunday", "page:monday", "page:unreadable"],
    ]);

    const newYork = groupLibrary(items, new Set(), now, "America/New_York");
    expect(newYork.map((group) => group.items.map(itemKey))).toEqual([
      ["page:justAfterMidnight", "page:sunday"],
      ["page:monday"],
      ["page:unreadable"],
    ]);
  });

  it("sorts an unreadable time as the oldest", () => {
    expect(
      itemTime({ kind: "page", id: "bad", page: page("bad", { updated: "not a time" }) }),
    ).toBe(Number.NEGATIVE_INFINITY);
    const groups = groupLibrary(
      libraryItems([page("bad", { updated: "not a time" }), page("good")], []),
      new Set(),
      new Date(2026, 0, 7, 12),
    );
    expect(groups.map((group) => group.id)).toEqual(["today", "older"]);
    expect(groups[1]?.items.map(itemKey)).toEqual(["page:bad"]);
  });
});

describe("the pins an earlier build kept", () => {
  it("names one viewer's key per account and Bot, and reads the keys or nothing", () => {
    const key = pinStorageKey("u1", "b1");
    expect(key).not.toBe(pinStorageKey("u2", "b1"));
    expect(key).not.toBe(pinStorageKey("u1", "b2"));

    // A browser that keeps nothing for the key has nothing to carry over.
    expect(readLegacyPins(key)).toBeNull();
    localStorage.setItem(key, JSON.stringify(["page:p1", "file:f1", 7]));
    expect(readLegacyPins(key)).toEqual(["page:p1", "file:f1"]);

    // A broken value is an empty carry-over, so the key is still cleared.
    localStorage.setItem(key, "{not json");
    expect(readLegacyPins(key)).toEqual([]);

    clearLegacyPins(key);
    expect(localStorage.getItem(key)).toBeNull();
  });

  it("degrades silently when storage refuses the clear", () => {
    const spy = vi.spyOn(Storage.prototype, "removeItem").mockImplementation(() => {
      throw new Error("storage is off");
    });
    try {
      expect(() => clearLegacyPins("key")).not.toThrow();
    } finally {
      spy.mockRestore();
    }
  });

  it("turns a `kind:id` key into the pin the Space names, and refuses other kinds", () => {
    expect(pinOfKey("page:p1")).toEqual({ item_kind: "page", item_id: "p1" });
    expect(pinOfKey("file:f1")).toEqual({ item_kind: "file", item_id: "f1" });
    expect(pinOfKey("note:n1")).toBeNull();
    expect(pinOfKey("page:")).toBeNull();
    expect(pinOfKey("page")).toBeNull();
    // The Space's pin and the item share one identity.
    expect(pinKey({ item_kind: "page", item_id: "p1" })).toBe("page:p1");
  });
});

describe("the Library's search", () => {
  it("keeps the items whose Page title or File name carries the words, whatever the case", () => {
    const items = libraryItems(
      [page("p1", { title: "Q3 Report" }), page("p2", { title: "Notes" })],
      [file("report"), file("plan")],
    );
    expect(searchLibrary(items, "  ").map(itemName)).toEqual([
      "Q3 Report",
      "Notes",
      "report.txt",
      "plan.txt",
    ]);
    expect(searchLibrary(items, "REP").map(itemKey)).toEqual(["page:p1", "file:report"]);
    expect(searchLibrary(items, "notes")).toEqual([items[1]]);
    expect(searchLibrary(items, "nothing")).toEqual([]);
  });
});

describe("a File's download", () => {
  it("links to the same-origin route with the identifier encoded", () => {
    expect(fileDownloadUrl("f 1")).toBe("/api/files/f%201");
  });
});
