import { describe, expect, it } from "vitest";
import { parseActionDsl, parseActionTarget } from "./actionTarget";

const boardId = "0190a5b0-0000-7000-8000-000000000001";
const groupId = "0190a5b0-0000-7000-8000-000000000002";

describe("parseActionTarget", () => {
  it("accepts every contract target and normalizes an omitted open mode", () => {
    expect(parseActionTarget({ kind: "settings", section: "models" })).toEqual({
      kind: "settings",
      section: "models",
    });
    expect(parseActionTarget({ kind: "settings", section: "computers", add: true })).toEqual({
      kind: "settings",
      section: "computers",
      add: true,
    });
    expect(parseActionTarget({ kind: "settings", section: "labs" })).toEqual({
      kind: "settings",
      section: "labs",
    });
    expect(
      parseActionTarget({ kind: "settings", section: "computers", computer_id: boardId }),
    ).toEqual({
      kind: "settings",
      section: "computers",
      computer_id: boardId,
    });
    expect(parseActionTarget({ kind: "remote_access" })).toEqual({ kind: "remote_access" });
    expect(parseActionTarget({ kind: "plugins", tab: "discover" })).toEqual({
      kind: "plugins",
      tab: "discover",
    });
    expect(parseActionTarget({ kind: "plugins", plugin: "gmail" })).toEqual({
      kind: "plugins",
      plugin: "gmail",
    });
    expect(parseActionTarget({ kind: "plugins", plugin: "  my plugin  " })).toEqual({
      kind: "plugins",
      plugin: "my plugin",
    });
    expect(parseActionTarget({ kind: "plugins", plugin: "😀".repeat(80) })).toEqual({
      kind: "plugins",
      plugin: "😀".repeat(80),
    });
    expect(parseActionTarget({ kind: "automations" })).toEqual({ kind: "automations" });
    expect(parseActionTarget({ kind: "board", board_id: boardId })).toEqual({
      kind: "board",
      board_id: boardId,
      open: "view",
    });
    expect(parseActionTarget({ kind: "board", board_id: boardId, open: "share" })).toEqual({
      kind: "board",
      board_id: boardId,
      open: "share",
    });
    expect(parseActionTarget({ kind: "group", group_id: groupId })).toEqual({
      kind: "group",
      group_id: groupId,
      open: "view",
    });
    expect(parseActionTarget({ kind: "group", group_id: groupId, open: "members" })).toEqual({
      kind: "group",
      group_id: groupId,
      open: "members",
    });
  });

  it("refuses unknown fields, unknown sections, and wrong pairing", () => {
    expect(parseActionTarget({ kind: "settings", section: "models", add: true })).toBeNull();
    expect(parseActionTarget({ kind: "settings", section: "models", add: false })).toBeNull();
    expect(
      parseActionTarget({ kind: "settings", section: "models", computer_id: boardId }),
    ).toBeNull();
    expect(
      parseActionTarget({ kind: "settings", section: "computers", computer_id: "nope" }),
    ).toBeNull();
    expect(
      parseActionTarget({
        kind: "settings",
        section: "computers",
        add: true,
        computer_id: boardId,
      }),
    ).toBeNull();
    expect(parseActionTarget({ kind: "settings", section: "space-computers" })).toBeNull();
    expect(parseActionTarget({ kind: "settings", section: "models", url: "https://x" })).toBeNull();
    expect(parseActionTarget({ kind: "remote_access", url: "https://x" })).toBeNull();
    expect(parseActionTarget({ kind: "plugins", tab: "discover", plugin: "gmail" })).toBeNull();
    expect(parseActionTarget({ kind: "plugins" })).toBeNull();
    expect(parseActionTarget({ kind: "plugins", plugin: "" })).toBeNull();
    expect(parseActionTarget({ kind: "plugins", plugin: "x".repeat(81) })).toBeNull();
    expect(parseActionTarget({ kind: "plugins", plugin: "😀".repeat(81) })).toBeNull();
    expect(parseActionTarget({ kind: "plugins", plugin: "has\u0000space" })).toBeNull();
    expect(parseActionTarget({ kind: "plugins", plugin: "has\u061cspace" })).toBeNull();
    expect(parseActionTarget({ kind: "plugins", plugin: "has\u2065space" })).toBeNull();
    expect(parseActionTarget({ kind: "plugins", plugin: "has\u2066space" })).toBeNull();
    expect(parseActionTarget({ kind: "plugins", plugin: "has\u206fspace" })).toBeNull();
    expect(parseActionTarget({ kind: "plugins", plugin: "has\u200bspace" })).toBeNull();
    expect(parseActionTarget({ kind: "plugins", plugin: "   " })).toBeNull();
    expect(parseActionTarget({ kind: "board", board_id: "not-a-uuid" })).toBeNull();
    expect(
      parseActionTarget({ kind: "board", board_id: boardId.replace("-7000-", "-4000-") }),
    ).toBeNull();
    expect(parseActionTarget({ kind: "board", board_id: boardId.toUpperCase() })).toBeNull();
    expect(parseActionTarget({ kind: "board", board_id: boardId, open: null })).toBeNull();
    expect(parseActionTarget({ kind: "group", group_id: groupId, open: null })).toBeNull();
    expect(parseActionTarget({ kind: "settings", section: "models", add: null })).toBeNull();
    expect(parseActionTarget({ kind: "plugins", plugin: null })).toBeNull();
    expect(parseActionTarget({ kind: "plugins", tab: null })).toBeNull();
    expect(parseActionTarget({ kind: "board", board_id: boardId, open: "manage" })).toBeNull();
    expect(parseActionTarget({ kind: "group", group_id: groupId, open: "share" })).toBeNull();
    expect(parseActionTarget({ kind: "board", board_id: boardId, url: "https://x" })).toBeNull();
    expect(parseActionTarget({ kind: "shell", command: "rm -rf /" })).toBeNull();
    expect(parseActionTarget(null)).toBeNull();
    expect(parseActionTarget([])).toBeNull();
  });

  it("accepts a plugins add_url target and its optional display name", () => {
    expect(
      parseActionTarget({
        kind: "plugins",
        add_url: "https://mcp.example.com/@alpha/mcp",
        name: "  Alpha Pilot  ",
      }),
    ).toEqual({
      kind: "plugins",
      add_url: "https://mcp.example.com/@alpha/mcp",
      name: "Alpha Pilot",
    });
    expect(parseActionTarget({ kind: "plugins", add_url: "http://localhost:8080/mcp" })).toEqual({
      kind: "plugins",
      add_url: "http://localhost:8080/mcp",
    });
    expect(parseActionTarget({ kind: "plugins", add_url: "http://127.0.0.1/mcp" })).toEqual({
      kind: "plugins",
      add_url: "http://127.0.0.1/mcp",
    });
    expect(parseActionTarget({ kind: "plugins", add_url: "http://[::1]:9000/mcp" })).toEqual({
      kind: "plugins",
      add_url: "http://[::1]:9000/mcp",
    });
    expect(parseActionTarget({ kind: "plugins", add_url: "https://[2001:db8::1]/mcp" })).toEqual({
      kind: "plugins",
      add_url: "https://[2001:db8::1]/mcp",
    });
    expect(parseActionTarget({ kind: "plugins", add_url: "https://single" })).toEqual({
      kind: "plugins",
      add_url: "https://single",
    });

    const base = "https://example.com/";
    const longest = `${base}${"a".repeat(512 - base.length)}`;
    expect(parseActionTarget({ kind: "plugins", add_url: longest })).toEqual({
      kind: "plugins",
      add_url: longest,
    });
    // The limit counts UTF-8 bytes, not UTF-16 code units.
    const unicode = `${base}${"😀".repeat(123)}`;
    expect(new TextEncoder().encode(unicode).length).toBe(512);
    expect(parseActionTarget({ kind: "plugins", add_url: unicode })).toEqual({
      kind: "plugins",
      add_url: unicode,
    });
  });

  it("refuses malformed add_url targets, URLs, and names", () => {
    const url = "https://mcp.example.com/mcp";
    expect(parseActionTarget({ kind: "plugins", add_url: url, tab: "discover" })).toBeNull();
    expect(parseActionTarget({ kind: "plugins", add_url: url, plugin: "gmail" })).toBeNull();
    expect(parseActionTarget({ kind: "plugins", add_url: url, extra: true })).toBeNull();
    expect(parseActionTarget({ kind: "plugins", name: "Alpha" })).toBeNull();
    expect(parseActionTarget({ kind: "plugins", plugin: "gmail", name: "Alpha" })).toBeNull();
    expect(parseActionTarget({ kind: "plugins", tab: "discover", name: "Alpha" })).toBeNull();
    expect(parseActionTarget({ kind: "plugins", add_url: 42 })).toBeNull();
    expect(parseActionTarget({ kind: "plugins", add_url: null })).toBeNull();

    for (const bad of [
      "",
      "http://example.com/mcp",
      "ftp://example.com/mcp",
      "HTTPS://example.com/mcp",
      "https://",
      "https:///mcp",
      "https://example.com/mcp?key=1",
      "https://example.com/mcp#fragment",
      "https://user:token@example.com/mcp",
      "https://example.com:0/mcp",
      "https://example.com:65536/mcp",
      "https://example.com:port/mcp",
      "https://example.com:/mcp",
      "https://exa mple.com/mcp",
      "https://example.com/mcp ",
      "https://example.com/mcp\n",
      "https://example.com/mcp\u0007",
      "https://example.com/mcp\\path",
      "https://example.com/mcp\u202e",
      "https://example.com/mcp\u200b",
      "https://-example.com/mcp",
      "https://example..com/mcp",
      "https://example.com./mcp",
      "https://[2001:db8:::1]/mcp",
      "https://[::1]:70000/mcp",
    ]) {
      expect(parseActionTarget({ kind: "plugins", add_url: bad }), bad).toBeNull();
    }
    const base = "https://example.com/";
    expect(
      parseActionTarget({
        kind: "plugins",
        add_url: `${base}${"a".repeat(513 - base.length)}`,
      }),
    ).toBeNull();
    expect(
      parseActionTarget({ kind: "plugins", add_url: `${base}${"😀".repeat(124)}` }),
    ).toBeNull();

    expect(parseActionTarget({ kind: "plugins", add_url: url, name: "" })).toBeNull();
    expect(parseActionTarget({ kind: "plugins", add_url: url, name: "   " })).toBeNull();
    expect(parseActionTarget({ kind: "plugins", add_url: url, name: "x".repeat(81) })).toBeNull();
    expect(parseActionTarget({ kind: "plugins", add_url: url, name: "bad\u0000name" })).toBeNull();
    expect(parseActionTarget({ kind: "plugins", add_url: url, name: "bad\u2065name" })).toBeNull();
    expect(parseActionTarget({ kind: "plugins", add_url: url, name: 42 })).toBeNull();
  });
});

describe("parseActionDsl", () => {
  it("reads the compact text spelling for every target", () => {
    expect(parseActionDsl("settings:account")).toEqual({ kind: "settings", section: "account" });
    expect(parseActionDsl("settings:computers:add")).toEqual({
      kind: "settings",
      section: "computers",
      add: true,
    });
    expect(parseActionDsl("settings:labs")).toEqual({ kind: "settings", section: "labs" });
    expect(parseActionDsl(`settings:computers:${boardId}`)).toEqual({
      kind: "settings",
      section: "computers",
      computer_id: boardId,
    });
    expect(parseActionDsl("remote_access")).toEqual({ kind: "remote_access" });
    expect(parseActionDsl("plugins:discover")).toEqual({ kind: "plugins", tab: "discover" });
    expect(parseActionDsl("plugins:added")).toEqual({ kind: "plugins", tab: "added" });
    expect(parseActionDsl("plugin:gmail")).toEqual({ kind: "plugins", plugin: "gmail" });
    expect(parseActionDsl("plugin:my plugin")).toEqual({
      kind: "plugins",
      plugin: "my plugin",
    });
    expect(parseActionDsl("automations")).toEqual({ kind: "automations" });
    expect(parseActionDsl(`board:${boardId}`)).toEqual({
      kind: "board",
      board_id: boardId,
      open: "view",
    });
    expect(parseActionDsl(`board:${boardId}:share`)).toEqual({
      kind: "board",
      board_id: boardId,
      open: "share",
    });
    expect(parseActionDsl(`group:${groupId}`)).toEqual({
      kind: "group",
      group_id: groupId,
      open: "view",
    });
    expect(parseActionDsl(`group:${groupId}:members`)).toEqual({
      kind: "group",
      group_id: groupId,
      open: "members",
    });
  });

  it("refuses malformed deep links quietly", () => {
    expect(parseActionDsl("")).toBeNull();
    expect(parseActionDsl("settings:models:add")).toBeNull();
    expect(parseActionDsl("settings:computers:share")).toBeNull();
    expect(parseActionDsl("plugins:all")).toBeNull();
    expect(parseActionDsl("plugins:add_url")).toBeNull();
    expect(parseActionDsl("plugin:")).toBeNull();
    expect(parseActionDsl("plugin:bad\u0000name")).toBeNull();
    expect(parseActionDsl("plugin:bad\u061cname")).toBeNull();
    expect(parseActionDsl("plugin:bad\u2065name")).toBeNull();
    expect(parseActionDsl(`board:${boardId.replace("-7000-", "-4000-")}`)).toBeNull();
    expect(parseActionDsl(`board:${boardId.toUpperCase()}`)).toBeNull();
    expect(parseActionDsl(`board:${boardId}:view`)).toBeNull();
    expect(parseActionDsl(`group:${groupId}:share`)).toBeNull();
    expect(parseActionDsl("https://evil.example/")).toBeNull();
  });
});
