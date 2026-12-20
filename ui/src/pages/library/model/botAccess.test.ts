import { describe, expect, it } from "vitest";
import type { Bot, McpServer } from "@/shared/api";
import { botAccessSummary, packageHasEnableable, packageReady } from "./botAccess";

function bot(id: string, mcps: string[] = [], skills: string[] = []): Bot {
  return {
    id,
    name: `Bot ${id}`,
    owner: "u1",
    mcps,
    skills,
  } as Bot;
}

const contents = { servers: [{ server: "s1" }], skills: [{ skill: "k1" }] };

function server(connected: boolean): McpServer {
  return {
    server: "s1",
    name: "Search",
    url: "https://mcp.example.com/search",
    scope: "user",
    user: "u1",
    by: "u1",
    by_name: "Ada",
    connected,
    credential: connected ? "user" : "none",
  } as McpServer;
}

describe("package readiness", () => {
  it("needs every package server connected, and nothing for a pure Skill package", () => {
    expect(packageReady([], { servers: [{ server: "s1" }], skills: [] })).toBe(false);
    expect(packageReady([server(false)], contents)).toBe(false);
    expect(packageReady([server(true)], contents)).toBe(true);
    expect(packageReady([], { servers: [], skills: [{ skill: "k1" }] })).toBe(true);
    expect(packageHasEnableable(contents)).toBe(true);
    expect(packageHasEnableable({ servers: [], skills: [] })).toBe(false);
  });
});

describe("bot access summary", () => {
  it("states no owned Bots, none assigned, one and two names, all, and a count", () => {
    expect(botAccessSummary([], contents).kind).toBe("none");
    expect(botAccessSummary([bot("b1")], contents).kind).toBe("choose");
    expect(botAccessSummary([bot("b1", ["s1"], ["k1"])], contents)).toMatchObject({
      kind: "names",
      count: 1,
      avatars: [expect.objectContaining({ id: "b1" })],
    });

    const pair = [bot("b1", ["s1"], ["k1"]), bot("b2", ["s1"], ["k1"])];
    expect(botAccessSummary(pair, contents)).toMatchObject({ kind: "all", count: 2 });
    expect(botAccessSummary([bot("b1", ["s1"], ["k1"]), bot("b2")], contents)).toMatchObject({
      kind: "names",
      count: 1,
    });

    const partial = [bot("b1", ["s1"], ["k1"]), bot("b2")];
    expect(botAccessSummary(partial, contents)).toMatchObject({ kind: "names", count: 1 });
    const three = [
      bot("b1", ["s1"], ["k1"]),
      bot("b2", ["s1"], ["k1"]),
      bot("b3", ["s1"], ["k1"]),
      bot("b4"),
    ];
    expect(botAccessSummary(three, contents)).toMatchObject({ kind: "count", count: 3 });
  });

  it("shows at most three stacked avatars for 7, 8, and longer rosters", () => {
    for (const size of [7, 8, 16]) {
      const owned = Array.from({ length: size }, (_, index) =>
        index < 3 ? bot(`b${index}`, ["s1"], ["k1"]) : bot(`b${index}`),
      );
      const summary = botAccessSummary(owned, contents);
      expect(summary.avatars).toHaveLength(3);
      expect(summary.count).toBe(3);
      expect(summary.kind).toBe("count");
      expect(summary.enabled.map((known) => known.id)).toEqual(["b0", "b1", "b2"]);
    }
    for (const size of [7, 8, 16]) {
      const all = Array.from({ length: size }, (_, index) => bot(`b${index}`, ["s1"], ["k1"]));
      expect(botAccessSummary(all, contents)).toMatchObject({ kind: "all", count: size });
      expect(botAccessSummary(all, contents).avatars).toHaveLength(3);
    }
  });

  it("requires every component for a Bot to use the whole package", () => {
    const partial = bot("b1", ["s1"], []);
    expect(botAccessSummary([partial], contents)).toMatchObject({ kind: "choose", count: 0 });
    const full = bot("b1", ["s1"], ["k1"]);
    expect(botAccessSummary([full], contents)).toMatchObject({ kind: "names", count: 1 });
  });
});
