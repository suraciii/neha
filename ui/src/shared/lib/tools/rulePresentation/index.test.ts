import { flush } from "solid-js";
import { beforeEach, describe, expect, it } from "vitest";
import type { Bot, Computer, Rule, User } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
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
  it("folds current screen rules into one item", () => {
    const items = groupRulesForDisplay([
      rule({ rule: "r1", tool: "screenshot", screen: true }),
      rule({ rule: "r2", tool: "screen_act", screen: true }),
      rule({ rule: "r3", tool: "left_click" }),
      rule({ rule: "r4", tool: "double_click" }),
    ]);
    expect(items.map((item) => item.kind)).toEqual(["screen_family", "single", "single"]);
    expect(items[0]?.ruleIds).toEqual(["r1", "r2"]);
  });

  it("folds a screen rule with no Computer into the Bot's Home screen family", () => {
    const rules = [
      rule({ rule: "r1", tool: "screenshot", screen: true, computer: null }),
      rule({ rule: "r2", tool: "screenshot", screen: true, computer: "c1" }),
    ];
    const apart = groupRulesForDisplay(rules);
    expect(apart.map((item) => item.kind)).toEqual(["screen_family", "screen_family"]);

    const merged = groupRulesForDisplay(rules, [bot()]);
    expect(merged).toHaveLength(1);
    expect(merged[0]?.kind).toBe("screen_family");
    expect(merged[0]?.ruleIds).toEqual(["r1", "r2"]);
  });

  it("leaves an untagged screen tool single and never folds scoped tools", () => {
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
      computer({ id: "c4", name: "Hosted", kind: "hosted" }),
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
    expect(shown.title).toBe("Create automation");
    expect(shown.title).not.toContain("Every");
    expect(shown.prefix).toBeNull();
    expect(shown.scope).toBeNull();
    expect(shown.removeLabel).toBe("Remove permission for Scout: Allow · Create automation");
  });

  it("returns the pure operation title and its prefix separately", () => {
    const shell = present([rule({ tool: "shell", command_prefix: "git" })]);
    expect(shell.title).toBe("Run commands");
    expect(shell.prefix).toBe("git");
    expect(shell.scope).toMatchObject({
      kind: "local",
      id: "c1",
      name: "Workstation",
      label: "Workstation",
    });
    const write = present([rule({ tool: "write_file", path_prefix: "/data" })]);
    expect(write.title).toBe("Write files");
    expect(write.prefix).toBe("/data");
    expect(
      present([
        rule({
          tool: "send_email",
          server: "s1",
          server_name: "Gmail",
        }),
      ]),
    ).toMatchObject({
      title: "Gmail · send_email",
      prefix: null,
      scope: null,
    });
    expect(
      present([
        rule({
          tool: "run_skill_script",
          skill: "k1",
          skill_name: "Weekly report",
          script: "report.sh",
        }),
      ]),
    ).toMatchObject({
      title: "Weekly report · report.sh",
      prefix: null,
      scope: {
        kind: "local",
        id: "c1",
        name: "Workstation",
        label: "Workstation · Local computer",
      },
    });
  });

  it("names the screen and app families with their explicit Computer scope", () => {
    expect(present([rule({ tool: "screenshot", screen: true })])).toMatchObject({
      title: "Screen control",
      prefix: null,
      scope: {
        kind: "local",
        id: "c1",
        name: "Workstation",
        label: "Workstation · Local computer",
      },
    });
    expect(present([rule({ tool: "app_click", app_computer: "c1" })])).toMatchObject({
      title: "App control",
      prefix: null,
      scope: {
        kind: "local",
        id: "c1",
        name: "Workstation",
        label: "Workstation · Local computer",
      },
    });
    expect(present([rule({ tool: "app_click", app_computer: "c3" })])).toMatchObject({
      scope: { kind: "ssh", name: "Build Box", label: "Build Box · SSH computer" },
    });
    expect(present([rule({ tool: "screenshot", screen: true, computer: "c4" })])).toMatchObject({
      scope: { kind: "hosted", label: "Hosted computer" },
    });
  });

  it("uses the Computer target for every rule kind and never guesses from a title", () => {
    expect(present([rule({ tool: "shell", computer: "c2" })])).toMatchObject({
      title: "Run commands",
      scope: { kind: "local", name: "My MacBook", label: "My MacBook" },
    });
    expect(present([rule({ tool: "left_click", computer: "c2" })])).toMatchObject({
      title: "Left click",
      scope: { kind: "local", name: "My MacBook", label: "My MacBook · Local computer" },
    });
    expect(present([rule({ tool: "shell", computer: "c2" })], { computers: [] }).scope).toBeNull();
    expect(present([rule({ tool: "shell", computer: "c9" })])).toMatchObject({
      title: "Run commands",
      scope: { kind: "gone", label: "Removed Computer" },
    });
    expect(
      present([
        rule({
          tool: "send_email",
          server: "s1",
          server_name: "Gmail",
          computer: "c2",
        }),
      ]).scope,
    ).toBeNull();
    expect(
      present([
        rule({
          tool: "run_skill_script",
          skill: "k1",
          skill_name: "Weekly report",
          script: "report.sh",
          computer: "c2",
        }),
      ]),
    ).toMatchObject({
      title: "Weekly report · report.sh",
      scope: {
        kind: "local",
        id: "c2",
        name: "My MacBook",
        label: "My MacBook · Local computer",
      },
    });
    expect(
      present([
        rule({
          tool: "run_skill_script",
          skill: "k1",
          skill_name: "Weekly report",
          script: "report.sh",
          computer: "c4",
        }),
      ]),
    ).toMatchObject({
      title: "Weekly report · report.sh",
      scope: {
        kind: "hosted",
        id: "c4",
        name: "Hosted",
        label: "Hosted computer",
      },
    });
    expect(
      present([
        rule({
          tool: "skill",
          skill: "k1",
          skill_name: "Weekly report",
          computer: "c2",
        }),
      ]),
    ).toMatchObject({
      title: "Weekly report",
      scope: null,
    });
    expect(present([rule({ tool: "space_create_bot", computer: "c2" })])).toMatchObject({
      title: "Create Bot",
      scope: null,
    });
  });

  it("names the maker only when another account made the rule", () => {
    expect(present([rule({ user: "u2" })]).author).toBe("Grace");
    expect(present([rule({ user: "u1" })]).author).toBeNull();
    expect(present([rule({ user: "u2" })], { accountId: null }).author).toBeNull();
  });

  it("names removal for a family, server, skill, and scoped command", () => {
    expect(
      present([
        rule({ tool: "left_click", screen: true }),
        rule({ rule: "r2", tool: "double_click", screen: true }),
      ]),
    ).toMatchObject({
      removeLabel:
        "Remove permission for Scout: Allow · Screen control · Workstation · Local computer",
    });
    expect(present([rule({ tool: "app_click", app_computer: "c1" })]).removeLabel).toBe(
      "Remove permission for Scout: Allow · App control · Workstation · Local computer",
    );
    expect(
      present([
        rule({
          tool: "send_email",
          server: "s1",
          server_name: "Gmail",
        }),
      ]).removeLabel,
    ).toBe("Remove permission for Scout: Allow · Gmail · send_email");
    expect(
      present([
        rule({
          tool: "run_skill_script",
          skill: "k1",
          skill_name: "Weekly report",
          script: "report.sh",
        }),
      ]).removeLabel,
    ).toBe(
      "Remove permission for Scout: Allow · Weekly report · report.sh · Workstation · Local computer",
    );
    expect(
      present([rule({ tool: "shell", command_prefix: "git", computer: "c2" })]).removeLabel,
    ).toBe("Remove permission for Scout: Allow · Run commands git · My MacBook");
  });

  it("picks the removal confirmation hint from the rule's effect", () => {
    expect(present([rule({ effect: "allow" })]).removeHint).toBe(
      "After removing, Scout will ask you again next time it tries this.",
    );
    expect(present([rule({ effect: "ask" })]).removeHint).toBe(
      "After removing, Scout may do this without asking you first.",
    );
  });

  it("speaks the reader's language", () => {
    flush(() => setLocale("zh-CN"));
    expect(present([rule({ tool: "screenshot", screen: true })])).toMatchObject({
      title: "屏幕控制",
      scope: { label: "Workstation · 本地电脑" },
    });
    expect(present([rule({ tool: "app_click", app_computer: "c1" })]).title).toBe("应用控制");
    expect(present([rule({ tool: "shell", command_prefix: "git" })])).toMatchObject({
      title: "运行命令",
      prefix: "git",
      removeHint: "移除后，Scout 再次执行这项操作时会重新向你确认。",
    });
    expect(present([rule({ effect: "ask" })]).removeHint).toBe(
      "移除后，Scout 再次执行这项操作时可能不再先向你确认。",
    );
  });
});
