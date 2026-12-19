import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setLocale } from "@/shared/i18n";
import { space } from "@/test/fakeSpace";
import {
  botDisplayName,
  computerDisplayName,
  computerNameOf,
  isWindowsComputer,
  isWindowsPlatform,
} from "./computerIdentity";

const first = { ...space.computer, id: "rack-e2345", name: "Computer", paired: true };
const second = { ...first, id: "rack-f2345", name: "Ｃomputer", online: false };

describe("Computer identities", () => {
  beforeEach(() => setLocale("en-US"));
  afterEach(() => {
    localStorage.clear();
    Reflect.deleteProperty(window, "nehaDesktop");
    vi.restoreAllMocks();
  });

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

  it("names a default Local Computer from its record and falls back when it has no name", () => {
    const home = { ...first, space: true, name: "This computer" };
    expect(computerDisplayName(home, [home])).toBe("Default Computer");
    const replacement = { ...home, id: "new" };
    expect(computerDisplayName(replacement, [replacement])).toBe("Default Computer");
    const renamed = { ...home, id: "renamed", name: "Ada's Laptop" };
    expect(computerDisplayName(renamed, [renamed])).toBe("Ada's Laptop");
    const hosted = { ...home, id: "hosted", kind: "hosted", name: "Work" };
    expect(computerDisplayName(hosted, [hosted])).toBe("Default Computer");
    const unnamed = { ...first, id: "unnamed", name: "   " };
    expect(computerDisplayName(unnamed, [unnamed])).toBe("Computer");
    expect(Object.keys(localStorage).some((key) => key.startsWith("neha.computerAlias."))).toBe(
      false,
    );
  });

  it("knows Windows from the shell's platform, or from the browser without a shell", () => {
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      writable: true,
      value: { platform: "win32" },
    });
    expect(isWindowsPlatform()).toBe(true);
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      writable: true,
      value: { platform: "darwin" },
    });
    expect(isWindowsPlatform()).toBe(false);
    Reflect.deleteProperty(window, "nehaDesktop");

    const platform = vi.spyOn(window.navigator, "platform", "get").mockReturnValue("Win32");
    expect(isWindowsPlatform()).toBe(true);
    platform.mockReturnValue("MacIntel");
    const agent = vi
      .spyOn(window.navigator, "userAgent", "get")
      .mockReturnValue("Mozilla/5.0 (Windows NT 10.0)");
    expect(isWindowsPlatform()).toBe(true);
    agent.mockReturnValue("Mozilla/5.0 (X11; Linux x86_64)");
    expect(isWindowsPlatform()).toBe(false);
  });

  it("judges a target Computer by its own path_style before falling back to the viewer platform", () => {
    const platform = vi.spyOn(window.navigator, "platform", "get").mockReturnValue("MacIntel");
    const agent = vi
      .spyOn(window.navigator, "userAgent", "get")
      .mockReturnValue("Mozilla/5.0 (Macintosh)");
    // A Mac viewer inspecting a Windows Computer sees Windows.
    expect(isWindowsComputer({ path_style: "windows" })).toBe(true);
    // A Windows viewer inspecting a POSIX Computer does not see Windows.
    platform.mockReturnValue("Win32");
    agent.mockReturnValue("Mozilla/5.0 (Windows NT 10.0)");
    expect(isWindowsComputer({ path_style: "posix" })).toBe(false);
    // Older records that omit path_style fall back to the viewer's platform.
    expect(isWindowsComputer({ path_style: undefined })).toBe(true);
    expect(isWindowsComputer({ path_style: null })).toBe(true);
    platform.mockReturnValue("Linux x86_64");
    agent.mockReturnValue("Mozilla/5.0 (X11; Linux x86_64)");
    expect(isWindowsComputer({ path_style: undefined })).toBe(false);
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
