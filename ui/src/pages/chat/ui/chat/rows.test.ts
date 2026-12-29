import { flush } from "solid-js";
import { describe, expect, it } from "vitest";
import type { Message } from "@/shared/api";
import { setTimeZonePreference } from "@/shared/lib/format";
import { type ChatRow, orderRows, startsAuthorRun, startsDay, startsTimeGroup } from "./rows";

function message(id: string, at: string, author: "bot" | "user" = "bot"): Message {
  return {
    id,
    chat: "h1",
    author: { kind: author, id: author === "bot" ? "b1" : "u1" },
    acting: null,
    text: id,
    file: null,
    at,
    seq: id,
    run: null,
  };
}

function row(id: string, at: string, app = false): ChatRow {
  const known = message(id, at);
  return {
    message: app ? { ...known, card: { kind: "app", file: null } } : known,
    id,
    app,
  };
}

describe("Chat timeline rows", () => {
  it("keeps row identity while the snapshot order wins", () => {
    const first = row("m1", "2026-01-01T09:00:00.000Z");
    const second = row("m2", "2026-01-01T09:00:01.000Z");
    const ordered = orderRows(
      [first, second],
      [
        { message: second.message, id: second.id, app: second.app },
        { message: first.message, id: first.id, app: first.app },
      ],
    );

    expect(ordered).toEqual([second, first]);
    expect(ordered[0]).toBe(second);
    expect(ordered[1]).toBe(first);
  });

  it("keeps a retired app row at its old anchor until the app closes", () => {
    const app = row("m1", "2026-01-01T09:00:00.000Z", true);
    const kept = row("m2", "2026-01-01T09:00:01.000Z");
    const trailingApp = row("m3", "2026-01-01T09:00:02.000Z", true);
    const ordered = orderRows([app, kept, trailingApp], [kept]);

    expect(ordered.map((entry) => entry.id)).toEqual(["m1", "m2", "m3"]);
    expect(ordered[0]).toBe(app);
    expect(ordered[2]).toBe(trailingApp);
  });

  it("opens a time group at the five-minute boundary and a run at an author change", () => {
    const first = message("m1", "2026-01-01T09:00:00.000Z");
    const burst = message("m2", "2026-01-01T09:04:59.000Z");
    const lull = message("m3", "2026-01-01T09:05:00.000Z");
    const otherAuthor = message("m4", "2026-01-01T09:05:01.000Z", "user");
    const nextDay = message("m5", "2026-01-02T09:05:01.000Z", "user");

    expect(startsTimeGroup(first, burst)).toBe(false);
    expect(startsTimeGroup(first, lull)).toBe(true);
    expect(startsAuthorRun(first, burst)).toBe(false);
    expect(startsAuthorRun(lull, otherAuthor)).toBe(true);
    expect(startsDay(otherAuthor, nextDay)).toBe(true);
  });

  it("opens the day in the reader's zone, not the host's", () => {
    const before = message("m1", "2026-01-01T23:00:00.000Z");
    const after = message("m2", "2026-01-02T01:00:00.000Z");
    expect(startsDay(before, after, "UTC")).toBe(true);
    // Shanghai has already turned to Jan 2 for both instants.
    expect(startsDay(before, after, "Asia/Shanghai")).toBe(false);

    // The timeline passes no zone: the chosen display zone decides.
    flush(() => setTimeZonePreference("Asia/Shanghai"));
    try {
      expect(startsDay(before, after)).toBe(false);
      flush(() => setTimeZonePreference("UTC"));
      expect(startsDay(before, after)).toBe(true);
    } finally {
      flush(() => setTimeZonePreference("system"));
    }
  });

  it("keeps a DST day one day at both ends", () => {
    const springStart = message("m1", "2026-03-08T05:30:00.000Z"); // 00:30 EST
    const springEnd = message("m2", "2026-03-09T03:30:00.000Z"); // 23:30 EDT
    expect(startsDay(springStart, springEnd, "America/New_York")).toBe(false);
    expect(startsTimeGroup(springStart, springEnd, "America/New_York")).toBe(true);

    const fallStart = message("m3", "2026-11-01T04:30:00.000Z"); // 00:30 EDT
    const fallEnd = message("m4", "2026-11-02T04:30:00.000Z"); // 23:30 EST
    expect(startsDay(fallStart, fallEnd, "America/New_York")).toBe(false);
  });
});
