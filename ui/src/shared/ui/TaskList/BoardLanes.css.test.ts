import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import type { AtRule, Root, Rule } from "postcss";
import { describe, expect, it } from "vitest";
import { parseSheet } from "@/test/cssAudit";

const path = "shared/ui/TaskList/BoardLanes.css";
const sheet = parseSheet(path, readFileSync(resolve(process.cwd(), "src", path), "utf8"));

function declarationsOf(rule: Rule): Map<string, string> {
  return new Map(
    (rule.nodes ?? [])
      .filter((node) => node.type === "decl")
      .map((node) => [node.prop, node.value.trim()]),
  );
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
