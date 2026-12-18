import { flush } from "solid-js";
import { beforeEach, describe, expect, it } from "vitest";
import type { Bot, Computer, Rule, User } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { LEGACY_SCREEN_TOOLS } from "@/shared/lib/computerTool";
import { groupRulesForDisplay, presentRuleItem, type RulePresentationContext } from "./index";

const bot = (overrides: Partial<Bot> = {}): Bot =>
  ({
    id: "b1",
    name: "Scout",
    owner: "u1",
    computer: "c1",
    ...overrides,
  }) as unknown as Bot;

const computer = (overrides: Partial<Computer> = {}): Computer =>
  ({
    id: "c1",
    owner: "u1",
    kind: "local",
    online: true,
    name: "Workstation",
    ...overrides,
  }) as unknown as Computer;

const user = (overrides: Partial<User> = {}): User => ({
  id: "u1",
  display_name: "Ada",
  role: "owner",
  authenticator: false,
  ...overrides,
});

function rule(overrides: Partial<Rule> = {}): Rule {
  return {
    rule: "r1",
    bot: "b1",
    user: "u1",
    effect: "allow",
    tool: "shell",
    command_prefix: null,
    path_prefix: null,
    screen: false,
    seq: "1",
    ...overrides,
  };
}

beforeEach(() => setLocale("en-US"));

describe("groupRulesForDisplay screen family", () => {
  it("folds current screen rules and legacy screen tools into one item", () => {
    const items = groupRulesForDisplay([
      rule({ rule: "r1", tool: "screenshot", screen: true }),
      rule({ rule: "r2", tool: "screen_act", screen: true }),
      rule({ rule: "r3", tool: "left_click" }),
      rule({ rule: "r4", tool: "double_click" }),
    ]);
    expect(items).toHaveLength(1);
    expect(items[0]?.kind).toBe("screen_family");
    expect(items[0]?.ruleIds).toEqual(["r1", "r2", "r3", "r4"]);
  });

  it("folds two legacy screen tools without a screen tag", () => {
    const items = groupRulesForDisplay([
      rule({ rule: "r1", tool: "left_click" }),
      rule({ rule: "r2", tool: "double_click" }),
    ]);
    expect(items).toHaveLength(1);
    expect(items[0]?.kind).toBe("screen_family");
    expect(items[0]?.ruleIds).toEqual(["r1", "r2"]);
  });

  it("folds every retired screen tool into one Screen control family", () => {
    const tools = [...LEGACY_SCREEN_TOOLS];
    const items = groupRulesForDisplay(
      tools.map((tool, index) => rule({ rule: `r${index + 1}`, tool })),
    );
    expect(items).toHaveLength(1);
    expect(items[0]?.kind).toBe("screen_family");
    expect(items[0]?.rules.map((known) => known.tool).sort()).toEqual(tools.sort());
  });

  it("folds an unbound screen rule with the Bot's Home-bound screen rules", () => {
    const rules = [
      rule({ rule: "r1", tool: "left_click", computer: null }),
      rule({ rule: "r2", tool: "screenshot", screen: true, computer: "c1" }),
    ];
    const apart = groupRulesForDisplay(rules);
    expect(apart.map((item) => item.kind)).toEqual(["single", "screen_family"]);

    const merged = groupRulesForDisplay(rules, [bot()]);
    expect(merged).toHaveLength(1);
    expect(merged[0]?.kind).toBe("screen_family");
    expect(merged[0]?.ruleIds).toEqual(["r1", "r2"]);
  });

  it("leaves one legacy screen tool single and never folds scoped tools", () => {
    const single = groupRulesForDisplay([rule({ rule: "r1", tool: "left_click" })]);
    expect(single).toHaveLength(1);
    expect(single[0]?.kind).toBe("single");

    const scoped = groupRulesForDisplay([
      rule({ rule: "r1", tool: "left_click", command_prefix: "git" }),
      rule({ rule: "r2", tool: "double_click", server: "s1" }),
    ]);
    expect(scoped.map((item) => item.kind)).toEqual(["single", "single"]);
    expect(scoped.map((item) => item.ruleIds)).toEqual([["r1"], ["r2"]]);
  });

  it("keeps families apart across bots, users, effects, and computers", () => {
    const tagged = groupRulesForDisplay([
      rule({ rule: "r1", screen: true, tool: "screenshot" }),
      rule({ rule: "r2", bot: "b2", screen: true, tool: "screenshot" }),
      rule({ rule: "r3", user: "u2", screen: true, tool: "screenshot" }),
      rule({ rule: "r4", effect: "ask", screen: true, tool: "screenshot" }),
      rule({ rule: "r5", computer: "c2", screen: true, tool: "screenshot" }),
    ]);
    expect(tagged.map((item) => item.kind)).toEqual(
      Array.from({ length: 5 }, () => "screen_family"),
    );
    expect(tagged.map((item) => item.ruleIds)).toEqual([["r1"], ["r2"], ["r3"], ["r4"], ["r5"]]);

    const legacy = groupRulesForDisplay([
      rule({ rule: "r1", tool: "left_click" }),
      rule({ rule: "r2", user: "u2", tool: "double_click" }),
      rule({ rule: "r3", computer: "c2", tool: "left_click" }),
    ]);
    expect(legacy.map((item) => item.kind)).toEqual(["single", "single", "single"]);
  });
});

describe("groupRulesForDisplay app family", () => {
  it("folds every rule for one app Computer, including a single one", () => {
    const items = groupRulesForDisplay([
      rule({ rule: "r1", tool: "app_click", app_computer: "c1" }),
      rule({ rule: "r2", tool: "app_type", app_computer: "c1" }),
      rule({ rule: "r3", tool: "app_click", app_computer: "c2" }),
    ]);
    expect(items.map((item) => item.kind)).toEqual(["app_family", "app_family"]);
    expect(items.map((item) => item.ruleIds)).toEqual([["r1", "r2"], ["r3"]]);
  });

  it("keeps app families apart across users, effects, and bots", () => {
    const items = groupRulesForDisplay([
      rule({ rule: "r1", tool: "app_click", app_computer: "c1" }),
      rule({ rule: "r2", tool: "app_click", app_computer: "c1", user: "u2" }),
      rule({ rule: "r3", tool: "app_click", app_computer: "c1", effect: "ask" }),
      rule({ rule: "r4", tool: "app_click", app_computer: "c1", bot: "b2" }),
    ]);
    expect(items.map((item) => item.kind)).toEqual(Array.from({ length: 4 }, () => "app_family"));
    expect(items.map((item) => item.ruleIds)).toEqual([["r1"], ["r2"], ["r3"], ["r4"]]);
  });
});

describe("groupRulesForDisplay single rules", () => {
  it("keeps other rules single and preserves first-occurrence order", () => {
    const items = groupRulesForDisplay([
      rule({ rule: "r1", tool: "automation_create" }),
      rule({ rule: "r2", tool: "screenshot", screen: true }),
      rule({ rule: "r3", tool: "app_click", app_computer: "c1" }),
      rule({ rule: "r4", tool: "automation_update" }),
      rule({ rule: "r5", tool: "screenshot", screen: true }),
    ]);
    expect(items.map((item) => item.kind)).toEqual([
      "single",
      "screen_family",
      "app_family",
      "single",
    ]);
    expect(items.map((item) => item.ruleIds)).toEqual([["r1"], ["r2", "r5"], ["r3"], ["r4"]]);
  });
});

describe("presentRuleItem", () => {
  const context: RulePresentationContext = {
    bots: [bot()],
    computers: [
      computer(),
      computer({ id: "c2", name: "My MacBook" }),
      computer({ id: "c3", name: "Build Box", kind: "ssh" }),
    ],
    users: [user(), user({ id: "u2", display_name: "Grace", role: "admin" })],
    accountId: "u1",
  };

  function present(rules: Rule[], overrides: Partial<RulePresentationContext> = {}) {
    const [item] = groupRulesForDisplay(rules);
    if (!item) throw new Error("no displayed item");
    return presentRuleItem(item, { ...context, ...overrides });
  }

  it("names a full tool rule without the old every-action line", () => {
    const shown = present([rule({ tool: "automation_create" })]);
    expect(shown.label).toBe("Create automation");
    expect(shown.label).not.toContain("Every");
  });

  it("joins scopes with the tool, server, or skill name", () => {
    expect(present([rule({ tool: "shell", command_prefix: "git" })]).label).toBe(
      "Shell command · git",
    );
    expect(present([rule({ tool: "write_file", path_prefix: "/data" })]).label).toBe(
      "Write file · /data",
    );
    expect(
      present([
        rule({
          tool: "send_email",
          server: "s1",
          server_name: "Gmail",
        }),
      ]).label,
    ).toBe("Gmail · send_email");
    expect(
      present([
        rule({
          tool: "run_skill_script",
          skill: "k1",
          skill_name: "Weekly report",
          script: "report.sh",
        }),
      ]).label,
    ).toBe("Weekly report · report.sh");
  });

  it("names the screen and app families", () => {
    expect(present([rule({ tool: "screenshot", screen: true })]).label).toBe("Screen control");
    expect(present([rule({ tool: "app_click", app_computer: "c1" })]).label).toBe("App control");
  });

  it("notes only a non-Home Computer, and never for MCP tools", () => {
    expect(present([rule({ tool: "shell", computer: "c1" })]).label).toBe("Shell command");
    expect(present([rule({ tool: "shell", computer: "c2" })]).label).toBe(
      "Shell command · My MacBook",
    );
    expect(present([rule({ tool: "left_click", computer: "c2" })]).label).toBe(
      "Left click · My MacBook",
    );
    expect(present([rule({ tool: "shell", computer: "c2" })], { computers: [] }).label).toBe(
      "Shell command",
    );
    expect(present([rule({ tool: "shell", computer: "c9" })]).label).toBe(
      "Shell command · Removed Computer",
    );
    expect(
      present([
        rule({
          tool: "send_email",
          server: "s1",
          server_name: "Gmail",
          computer: "c2",
        }),
      ]).label,
    ).toBe("Gmail · send_email");
    expect(present([rule({ tool: "space_create_bot", computer: "c2" })]).label).toBe("Create Bot");
  });

  it("names the maker only when another account made the rule", () => {
    expect(present([rule({ user: "u2" })]).author).toBe("Grace");
    expect(present([rule({ user: "u1" })]).author).toBeNull();
    expect(present([rule({ user: "u2" })], { accountId: null }).author).toBeNull();
  });

  it("names removal for a family, server, skill, and scoped command", () => {
    expect(
      present([rule({ tool: "left_click" }), rule({ rule: "r2", tool: "double_click" })]),
    ).toMatchObject({ removeLabel: "Remove the rules for Screen control" });
    expect(present([rule({ tool: "app_click", app_computer: "c1" })]).removeLabel).toBe(
      "Remove the rules for App control",
    );
    expect(
      present([
        rule({
          tool: "send_email",
          server: "s1",
          server_name: "Gmail",
        }),
      ]).removeLabel,
    ).toBe('Remove the rule for tool "send_email" on server "Gmail"');
    expect(
      present([
        rule({
          tool: "run_skill_script",
          skill: "k1",
          skill_name: "Weekly report",
          script: "report.sh",
        }),
      ]).removeLabel,
    ).toBe('Remove the rule for script "report.sh" in skill "Weekly report"');
    expect(
      present([rule({ tool: "shell", command_prefix: "git", computer: "c2" })]).removeLabel,
    ).toBe("Remove the rule for Shell command · git · My MacBook");
  });

  it("speaks the reader's language", () => {
    flush(() => setLocale("zh-CN"));
    expect(present([rule({ tool: "screenshot", screen: true })]).label).toBe("屏幕控制");
    expect(present([rule({ tool: "app_click", app_computer: "c1" })]).label).toBe("应用控制");
    expect(present([rule({ tool: "shell", command_prefix: "git" })]).label).toBe("终端命令 · git");
  });
});
