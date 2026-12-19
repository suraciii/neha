import { describe, expect, it } from "vitest";
import type { Card, Message } from "@/shared/api";
import { mergeRefreshedMessages, prependEarlierMessages } from "./messages";
import { LIVE_MESSAGE_LIMIT } from "./reads";
import { createLiveRetention } from "./retention";
import { compareTimestamps } from "./store";

function message(id: string, chat = "c1", seq = "1"): Message {
  return { id, chat, seq, text: id } as Message;
}

describe("createLiveRetention", () => {
  it("keeps the newest Messages within the bound", () => {
    const retention = createLiveRetention();
    for (let index = 0; index <= LIVE_MESSAGE_LIMIT; index += 1) {
      retention.keepMessage(message(`m${index}`, "c1", String(index + 1)));
    }
    const kept = retention.withCards("c1", []);
    expect(kept).toHaveLength(LIVE_MESSAGE_LIMIT);
    expect(kept.some((row) => row.id === "m0")).toBe(false);
    expect(kept.some((row) => row.id === `m${LIVE_MESSAGE_LIMIT}`)).toBe(true);
  });

  it("drops a live Message a read already carries or supersedes by seq", () => {
    const retention = createLiveRetention();
    retention.keepMessage(message("m1", "c1", "10"));
    retention.keepMessage(message("m2", "c1", "12"));
    retention.keepMessage(message("m3", "c1", "20"));
    const shown = retention.withCards("c1", [
      message("m1", "c1", "10"),
      message("m-later", "c1", "15"),
    ]);
    expect(shown.map((row) => row.id)).toEqual(["m1", "m-later", "m3"]);
    // m2 (seq 12 <= 15) was retired instead of leaking forever.
    expect(retention.withCards("c1", []).map((row) => row.id)).toEqual(["m3"]);
  });

  it("attaches Cards without splicing retained newest live Messages into older pages", () => {
    const retention = createLiveRetention();
    const card: Card = { kind: "app", file: "f1" };
    retention.keepMessage(message("m101", "c1", "101"));
    retention.keepCard("m5", "c1", card);
    const attached = retention.attachCards([message("m5", "c1", "5")]);
    expect(attached.map((row) => row.id)).toEqual(["m5"]);
    expect(attached[0]?.card).toEqual(card);
  });

  it("retires the live copies of a Chat that left", () => {
    const retention = createLiveRetention();
    retention.keepMessage(message("m1", "c1"));
    retention.keepMessage(message("m2", "c2"));
    retention.forgetChat("c1");
    expect(retention.withCards("c1", [])).toHaveLength(0);
    expect(retention.withCards("c2", [])).toHaveLength(1);
  });

  it("keeps every File on a retained Message until a read carries it", () => {
    const retention = createLiveRetention();
    const retained = {
      ...message("m1", "c1", "10"),
      file: "f1",
      files: ["f1", "f2", "f3"],
    };
    retention.keepMessage(retained);

    const shown = retention.withCards("c1", []);
    expect(shown).toEqual([retained]);
    expect(shown[0]).toBe(retained);
    expect(shown[0]?.files).toEqual(["f1", "f2", "f3"]);
  });
});

describe("message pagination helpers", () => {
  it("snaps cleanly on disjoint refreshes instead of creating an unreachable middle gap", () => {
    const previous = [message("m1", "c1", "1"), message("m2", "c1", "2")];
    const latest = [message("m50", "c1", "50"), message("m51", "c1", "51")];
    const merged = mergeRefreshedMessages(previous, latest, true);
    expect(merged.map((row) => row.id)).toEqual(["m50", "m51"]);
  });

  it("merges earlier pages chronologically around deep-linked messages and keeps optimistic rows at the tail", () => {
    const deepLinked = message("m5", "c1", "5");
    const recent = message("m51", "c1", "51");
    const optimistic = message("opt-1", "c1", "optimistic");
    const earlier = [message("m4", "c1", "4"), message("m5", "c1", "5"), message("m6", "c1", "6")];
    const merged = prependEarlierMessages([deepLinked, recent, optimistic], earlier);
    expect(merged.map((row) => row.id)).toEqual(["m4", "m5", "m6", "m51", "opt-1"]);
    expect(merged[1]).toBe(deepLinked);
  });

  it("compares UTC timestamps with sub-millisecond precision", () => {
    expect(
      compareTimestamps("2026-01-01T00:00:00.001200Z", "2026-01-01T00:00:00.001100Z"),
    ).toBeGreaterThan(0);
    expect(compareTimestamps("2026-01-01T00:00:00.001000Z", "2026-01-01T00:00:00.001Z")).toBe(0);
  });
});
