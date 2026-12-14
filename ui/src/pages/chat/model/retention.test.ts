import { describe, expect, it } from "vitest";
import type { Message } from "@/shared/api";
import { LIVE_MESSAGE_LIMIT } from "./reads";
import { createLiveRetention } from "./retention";

function message(id: string, chat = "c1"): Message {
  return { id, chat } as Message;
}

describe("createLiveRetention", () => {
  it("keeps the newest Messages within the bound", () => {
    const retention = createLiveRetention();
    for (let index = 0; index <= LIVE_MESSAGE_LIMIT; index += 1) {
      retention.keepMessage(message(`m${index}`));
    }
    const kept = retention.withCards("c1", []);
    expect(kept).toHaveLength(LIVE_MESSAGE_LIMIT);
    expect(kept.some((row) => row.id === "m0")).toBe(false);
    expect(kept.some((row) => row.id === `m${LIVE_MESSAGE_LIMIT}`)).toBe(true);
  });

  it("drops a live Message a read already carries", () => {
    const retention = createLiveRetention();
    retention.keepMessage(message("m1"));
    expect(retention.withCards("c1", [message("m1")])).toHaveLength(1);
    expect(retention.withCards("c1", [])).toHaveLength(0);
  });

  it("retires the live copies of a Chat that left", () => {
    const retention = createLiveRetention();
    retention.keepMessage(message("m1", "c1"));
    retention.keepMessage(message("m2", "c2"));
    retention.forgetChat("c1");
    expect(retention.withCards("c1", [])).toHaveLength(0);
    expect(retention.withCards("c2", [])).toHaveLength(1);
  });
});
