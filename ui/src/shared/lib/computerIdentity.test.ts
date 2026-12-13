import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { setLocale } from "@/shared/i18n";
import { space } from "@/test/fakeSpace";
import {
  botDisplayName,
  computerDisplayName,
  computerNameOf,
  setLocalComputerAlias,
} from "./computerIdentity";

const first = { ...space.computer, id: "rack-e2345", name: "Computer", paired: true };
const second = { ...first, id: "rack-f2345", name: "Ｃomputer", online: false };

describe("Computer identities", () => {
  beforeEach(() => setLocale("en-US"));
  afterEach(() => localStorage.clear());

  it("keeps names consistent across ordering, offline status, literal suffixes and reassignment", () => {
    const literal = { ...first, id: "third", name: "Computer · e2345" };
    const all = [first, second, literal];
    const labels = all.map((known) => computerDisplayName(known, all));
    expect(new Set(labels).size).toBe(3);
    expect(labels[1]).toBe("Ｃomputer · f2345");
    expect(computerNameOf(first.id, [...all].reverse(), undefined)).toBe(labels[0]);
    const old = { ...first, paired: false };
    expect(computerDisplayName(second, [old, second])).toBe(second.name);
    expect(computerDisplayName(old, [old, second])).not.toBe(first.name);
  });

  it("uses a local nickname for the owner's records only and never reuses it by name", () => {
    const home = { ...first, space: true, name: "This computer" };
    expect(computerDisplayName(home, [home])).toBe("Default Computer");
    expect(setLocalComputerAlias(home, "  Studio  ")).toBe(true);
    expect(computerDisplayName(home, [home])).toBe("Studio");
    expect(computerDisplayName(home, [])).toBe("Default Computer");
    const replacement = { ...home, id: "new" };
    expect(computerDisplayName(replacement, [replacement])).toBe("Default Computer");
    expect(setLocalComputerAlias(home, "")).toBe(true);
    expect(computerDisplayName(home, [home])).toBe("Default Computer");
  });

  it("distinguishes matching Bots by Home or by their own identity if Home is not enough", () => {
    const one = { ...space.bot, id: "bot-1234", computer: first.id };
    const two = { ...one, id: "bot-5678", computer: second.id };
    const bots = [one, two];
    expect(botDisplayName(one, [one], [first])).toBe(one.name);
    expect(botDisplayName(one, bots, [first, second])).toBe(`${one.name} · Computer · e2345`);
    expect(botDisplayName(one, [one, { ...two, computer: one.computer }], [first])).toBe(
      `${one.name} · 1234`,
    );
    const removed = [first, second].map((computer) => ({ ...computer, paired: false }));
    expect(botDisplayName(one, bots, removed)).toBe(`${one.name} · 1234`);
    expect(botDisplayName(two, bots, removed)).toBe(`${one.name} · 5678`);
  });
});
