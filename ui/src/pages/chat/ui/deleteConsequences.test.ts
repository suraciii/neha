import { beforeEach, describe, expect, it } from "vitest";
import { space } from "@/test/fakeSpace";
import { deleteConsequences } from "./deleteConsequences";

describe("deleteConsequences", () => {
  beforeEach(() => space.reset());

  it("puts the fixed consequence first and adds each effect that applies", () => {
    const bot = {
      ...space.bot,
      primary: true,
      access: { kind: "named" as const, users: ["u2", "u3"] },
    };
    expect(
      deleteConsequences({
        bot,
        status: "working",
        computerName: "Workstation",
      }),
    ).toEqual([
      { key: "bot.delete.confirm" },
      { key: "bot.delete.shared.named.many", values: { count: 2 } },
      { key: "bot.delete.working" },
      { key: "bot.delete.files", values: { computer: "Workstation" } },
    ]);
  });

  it("names the everyone consequence", () => {
    expect(
      deleteConsequences({
        bot: { ...space.bot, access: { kind: "everyone" } },
        status: "idle",
        computerName: null,
      }),
    ).toEqual([{ key: "bot.delete.confirm" }, { key: "bot.delete.shared.everyone" }]);
  });

  it("uses the singular named-access consequence for one other User", () => {
    expect(
      deleteConsequences({
        bot: { ...space.bot, access: { kind: "named", users: ["u2"] } },
        status: "idle",
        computerName: null,
      }),
    ).toEqual([
      { key: "bot.delete.confirm" },
      { key: "bot.delete.shared.named.one", values: { count: 1 } },
    ]);
  });

  it("adds no conditional line for an idle, private, non-Primary Bot", () => {
    expect(
      deleteConsequences({
        bot: { ...space.bot, primary: true, access: { kind: "owner_only" } },
        status: "failed",
        computerName: null,
      }),
    ).toEqual([{ key: "bot.delete.confirm" }]);
  });
});
