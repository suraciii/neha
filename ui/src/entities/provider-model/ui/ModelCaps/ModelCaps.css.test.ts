import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import type { Rule } from "postcss";
import { describe, expect, it } from "vitest";
import { parseSheet } from "@/test/cssAudit";

const path = "entities/provider-model/ui/ModelCaps/ModelCaps.css";
const sheet = parseSheet(path, readFileSync(resolve(process.cwd(), "src", path), "utf8"));

function declarationsOf(rule: Rule): Map<string, string> {
  return new Map(
    (rule.nodes ?? [])
      .filter((node) => node.type === "decl")
      .map((node) => [node.prop, node.value.trim()]),
  );
}

describe("ModelCaps stylesheet", () => {
  it("keeps the Tooltip anchor from shrinking in a narrow row", () => {
    const rules: Rule[] = [];
    sheet.root.walkRules((rule) => {
      if (rule.selectors.includes(".model-caps > .tooltip-anchor")) rules.push(rule);
    });
    expect(rules).toHaveLength(1);
    const rule = rules[0];
    if (!rule) throw new Error("missing tooltip anchor rule");
    // The anchor is the flex item; without flex: none it compresses the 200K
    // text and capability marks into the non-shrinking rate beside them.
    expect(declarationsOf(rule).get("flex")).toBe("none");
  });
});
