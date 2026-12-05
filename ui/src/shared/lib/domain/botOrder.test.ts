import { describe, expect, it, vi } from "vitest";
import { compareBotIds, orderBots } from "./botOrder";

describe("Bot order", () => {
  it("compares canonical ids by ordinal rather than locale collation", () => {
    const localeCompare = vi.spyOn(String.prototype, "localeCompare").mockImplementation(() => {
      throw new Error("Bot id ordering must not use locale collation");
    });
    try {
      const left = "01890a5d-ac96-774b-bcce-aaaaaaaaaaaa";
      const right = "01890a5d-ac96-774b-bcce-abaaaaaaaaaa";
      expect(compareBotIds(left, right)).toBe(-1);
      expect(compareBotIds(right, left)).toBe(1);
      expect(compareBotIds(left, left)).toBe(0);
    } finally {
      localeCompare.mockRestore();
    }
  });

  it("keeps the Primary Bot first and orders the rest by id", () => {
    const bots = [
      { id: "b", primary: false },
      { id: "c", primary: true },
      { id: "a", primary: false },
    ];
    expect(orderBots(bots).map((bot) => bot.id)).toEqual(["c", "a", "b"]);
  });
});
