import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import type { AtRule, Root, Rule } from "postcss";
import { describe, expect, it } from "vitest";
import { parseSheet } from "@/test/cssAudit";

const path = "pages/boards/ui/BoardLanes.css";
const sheet = parseSheet(path, readFileSync(resolve(process.cwd(), "src", path), "utf8"));

function declarationsOf(rule: Rule): Map<string, string> {
  return new Map(
    (rule.nodes ?? [])
      .filter((node) => node.type === "decl")
      .map((node) => [node.prop, node.value.trim()]),
  );
}

function baseRules(): Rule[] {
  const layer = (sheet.root.nodes ?? []).find(
    (node): node is AtRule => node.type === "atrule" && node.name === "layer",
  );
  return (layer?.nodes ?? []).filter((node): node is Rule => node.type === "rule");
}

function rulesIn(parent: { walkRules: (callback: (rule: Rule) => void) => void }): Rule[] {
  const rules: Rule[] = [];
  parent.walkRules((rule) => rules.push(rule));
  return rules;
}

function ruleFor(rules: Rule[], selector: string): Rule {
  const rule = rules.find((known) => known.selectors.includes(selector));
  if (!rule) throw new Error(`missing CSS rule ${selector}`);
  return rule;
}

function stackedContainer(): AtRule {
  const stacked: AtRule[] = [];
  sheet.root.walkAtRules("container", (atRule) => {
    if (atRule.params.includes("board-lanes") && atRule.params.includes("width < 880px")) {
      stacked.push(atRule);
    }
  });
  expect(stacked).toHaveLength(1);
  const [container] = stacked;
  if (!container) throw new Error("missing stacked container");
  return container;
}

function mediaRule(name: string): AtRule {
  let found: AtRule | undefined;
  sheet.root.walkAtRules("media", (atRule) => {
    if (atRule.params.trim() === name) found = atRule;
  });
  if (!found) throw new Error(`missing @media ${name}`);
  return found;
}

function labelRules(scope: AtRule | Rule | Root): Rule[] {
  const rules: Rule[] = [];
  scope.walkRules((rule) => {
    if (rule.selectors.some((selector) => /(?:^|\s)\.board-lanes__labels$/.test(selector.trim()))) {
      rules.push(rule);
    }
  });
  return rules;
}

describe("BoardLanes navigation styles", () => {
  it("keeps four wide columns and sticky wide titles without current marks or lane shifts", () => {
    const rules = baseRules();
    const container = declarationsOf(ruleFor(rules, ".board-lanes"));
    expect(container.get("container-type")).toBe("inline-size");
    expect(container.get("container-name")).toBe("board-lanes");
    expect(container.get("width")).toBe("min(100%, 1380px)");
    expect(declarationsOf(ruleFor(rules, ".board-lanes__reading")).get("gap")).toBe("var(--sp-4)");
    expect(declarationsOf(ruleFor(rules, ".board-lanes__lanes")).get("grid-template-columns")).toBe(
      "repeat(4, minmax(0, 1fr))",
    );

    const title = declarationsOf(ruleFor(rules, ".board-lanes__lane-title"));
    expect(title.get("position")).toBe("sticky");
    expect(title.get("top")).toBe("0");
    expect(title.get("z-index")).toBe("2");
    expect(title.get("min-height")).toBe("48px");
    expect(title.get("background")).toBe("var(--accent-wash)");
    expect(title.get("padding")).toBe("0");
    expect(sheet.css).not.toContain("--board-lane-shift");
    expect(sheet.css).not.toContain(".is-current");
    const transforms: string[] = [];
    sheet.root.walkDecls("transform", (declaration) => {
      transforms.push(declaration.value);
    });
    expect(transforms).toEqual([]);
  });

  it("pins one 48px current bar while stacked titles stay in ordinary document flow", () => {
    const current = declarationsOf(ruleFor(baseRules(), ".board-lanes__current"));
    expect(current.get("position")).toBe("sticky");
    expect(current.get("top")).toBe("0");
    expect(current.get("z-index")).toBe("2");
    expect(current.get("height")).toBe("48px");
    expect(current.get("background")).toBe("var(--accent-wash)");
    expect(current.get("border-bottom")).toBe("1px solid var(--line)");
    expect(current.has("transform")).toBe(false);

    const stacked = rulesIn(stackedContainer());
    const title = declarationsOf(ruleFor(stacked, ".board-lanes__lane-title"));
    expect(title.get("position")).toBe("static");
    expect(title.get("z-index")).toBe("auto");
    expect(title.get("min-height")).toBe("52px");
    expect(title.get("font-size")).toBe("var(--text-title)");
    expect(title.has("transform")).toBe(false);

    for (const selector of [".board-lanes__lane", ".board-lanes__canceled"]) {
      expect(declarationsOf(ruleFor(stacked, selector)).get("scroll-margin-top")).toBe(
        "calc(48px + var(--sp-2))",
      );
    }
    const hiddenFirstTitle = declarationsOf(ruleFor(stacked, ".board-lanes__lane-title.sr-only"));
    expect(hiddenFirstTitle.get("position")).toBe("absolute");
    expect(hiddenFirstTitle.get("min-height")).toBe("0");
    expect(hiddenFirstTitle.get("clip-path")).toBe("inset(50%)");
  });

  it("retains the inset focus ring on compact completed and canceled rows", () => {
    const stacked = stackedContainer();
    const forcedColors: AtRule[] = [];
    stacked.walkAtRules("media", (media) => {
      if (media.params.trim() === "(forced-colors: none)") forcedColors.push(media);
    });
    expect(forcedColors).toHaveLength(1);
    const [scope] = forcedColors;
    if (!scope) throw new Error("missing compact focus scope");
    const compactFocus = rulesIn(scope).find((rule) =>
      rule.selectors.includes(
        '.board-lanes__lane[data-lane="done"] .board-lanes__card:focus-visible',
      ),
    );
    if (!compactFocus) throw new Error("missing compact completed-row focus ring");
    expect(compactFocus.selectors).toContain(
      ".board-lanes__canceled .board-lanes__card:focus-visible",
    );
    const compactRing = declarationsOf(compactFocus);
    expect(compactRing.get("--focus-ring")).toMatch(
      /^inset 0 0 0 1px var\(--ink\),\s*inset 0 0 0 4px var\(--ink-hover\)$/,
    );
    expect(compactRing.has("box-shadow")).toBe(false);
    expect(
      declarationsOf(ruleFor(rulesIn(sheet.root), ".board-lanes__card:focus-visible")).get(
        "box-shadow",
      ),
    ).toBe("var(--focus-ring)");

    const doneStack = declarationsOf(
      ruleFor(rulesIn(stacked), '.board-lanes__lane[data-lane="done"] .board-lanes__stack'),
    );
    expect(doneStack.get("display")).toBe("block");
    expect(doneStack.get("overflow")).toBe("hidden");
    expect(doneStack.get("border")).toBe("1px solid var(--line)");
  });
});

describe("BoardLanes phone labels", () => {
  it("keeps Task labels visible and wrapping at 560px instead of hiding them", () => {
    // The 560px phone band used to drop the labels entirely; it now lets them
    // wrap over the card meta row so the Task title above keeps its width.
    const media = mediaRule("(max-width: 560px)");
    const rules = labelRules(media);
    expect(rules.length).toBeGreaterThan(0);
    const declarations = new Map<string, string>();
    for (const rule of rules) {
      for (const [prop, value] of declarationsOf(rule)) declarations.set(prop, value);
    }
    expect(declarations.get("display")).not.toBe("none");
    expect(declarations.get("white-space")).toBe("normal");
    expect(declarations.get("max-width")).toBe("100%");
    // The 360px band must not shrink the labels back to a squeezed column.
    const narrow = mediaRule("(max-width: 360px)");
    for (const rule of labelRules(narrow)) {
      expect(declarationsOf(rule).get("max-width")).not.toBe("24%");
    }
  });

  it("never hides the labels through a display declaration on the base rule", () => {
    for (const rule of labelRules(sheet.root)) {
      expect(declarationsOf(rule).get("display")).not.toBe("none");
    }
  });
});
