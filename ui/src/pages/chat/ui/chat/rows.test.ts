import { describe, expect, it } from "vitest";
import type { Message } from "@/shared/api";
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

    expect(startsTimeGroup(first, burst, "en-US")).toBe(false);
    expect(startsTimeGroup(first, lull, "en-US")).toBe(true);
    expect(startsAuthorRun(first, burst, "en-US")).toBe(false);
    expect(startsAuthorRun(lull, otherAuthor, "en-US")).toBe(true);
    expect(startsDay(otherAuthor, nextDay, "en-US")).toBe(true);
  });
});
