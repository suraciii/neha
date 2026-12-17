// The Board lanes stack from their own content width: the same 880px size
// container decides both the lane order and every stacked visual, so a wide
// window with a docked Thread cannot switch card styles at the 900px viewport
// breakpoint. The <=560px viewport keeps its two-column jump grid.
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import type { AtRule, Rule } from "postcss";
import { describe, expect, it } from "vitest";
import { parseSheet } from "@/test/cssAudit";

const path = "shared/ui/TaskList/BoardLanes.css";
const sheet = parseSheet(path, readFileSync(resolve(process.cwd(), "src", path), "utf8"));

function rulesIn(parent: { walkRules: (callback: (rule: Rule) => void) => void }): Rule[] {
  const rules: Rule[] = [];
  parent.walkRules((rule) => rules.push(rule));
  return rules;
}

function declarationsOf(rule: Rule): Map<string, string> {
  return new Map(
    (rule.nodes ?? [])
      .filter((node) => node.type === "decl")
      .map((node) => [node.prop, node.value.trim()]),
  );
}

function findRule(rules: Rule[], selector: string): Rule | undefined {
  return rules.find((rule) => rule.selectors.includes(selector));
}

function ruleFor(rules: Rule[], selector: string): Rule {
  const rule = findRule(rules, selector);
  if (!rule) throw new Error(`missing CSS rule ${selector}`);
  return rule;
}

describe("BoardLanes stylesheet", () => {
  it("uses one primitives layer and one content-size container for stacked visuals", () => {
    const layers = (sheet.root.nodes ?? []).filter(
      (node) => node.type === "atrule" && node.name === "layer",
    );
    expect(layers.map((layer) => (layer as AtRule).params.trim())).toEqual(["primitives"]);

    const layer = layers[0] as AtRule;
    const baseRules = (layer.nodes ?? []).filter((node): node is Rule => node.type === "rule");
    const container = declarationsOf(ruleFor(baseRules, ".board-lanes"));
    expect(container.get("container-type")).toBe("inline-size");
    expect(container.get("container-name")).toBe("board-lanes");

    // The base jump grid is hidden; only the narrow container opens it.
    expect(declarationsOf(ruleFor(baseRules, ".board-lanes__jump")).get("display")).toBe("none");

    const stacked: AtRule[] = [];
    sheet.root.walkAtRules("container", (atRule) => {
      if (atRule.params.includes("board-lanes") && atRule.params.includes("width < 880px")) {
        stacked.push(atRule);
      }
    });
    expect(stacked).toHaveLength(1);
    const [stackedContainer] = stacked;
    if (!stackedContainer) throw new Error("missing stacked container");
    const stackedRules = rulesIn(stackedContainer);
    const card = declarationsOf(ruleFor(stackedRules, ".board-lanes__card"));
    expect(card.get("display")).toBe("grid");
    expect(card.get("gap")).toBe("0 var(--gap-cluster)");
    expect(card.get("padding")).toBe("var(--sp-3) var(--sp-4)");
    // Every gap declaration any stacked card rule makes is that token pair: a
    // later row-gap/column-gap override cannot quietly replace the S1 spacing.
    const cardGaps = stackedRules
      .filter((rule) =>
        rule.selectors.some((selector) => /\.board-lanes__card(?![\w-])/.test(selector)),
      )
      .flatMap((rule) =>
        ["gap", "row-gap", "column-gap"].flatMap((prop) => {
          const value = declarationsOf(rule).get(prop);
          return value === undefined ? [] : [`${prop}:${value}`];
        }),
      );
    expect(cardGaps).toEqual(["gap:0 var(--gap-cluster)"]);
    expect(card.get("border-radius")).toBe("var(--r-card-phone)");
    expect(declarationsOf(ruleFor(stackedRules, ".board-lanes__lanes")).get("gap")).toBe(
      "var(--gap-section)",
    );
    expect(declarationsOf(ruleFor(stackedRules, ".board-lanes__jump")).get("display")).toBe("flex");
    const meta = declarationsOf(ruleFor(stackedRules, ".board-lanes__card-meta"));
    expect(meta.get("gap")).toBe("var(--gap-cluster)");
    expect(meta.get("margin-top")).toBe("var(--gap-cluster)");
    expect(
      stackedRules.some(
        (rule) =>
          rule.selectors.includes(".board-lanes__why") &&
          rule.selectors.includes(".board-lanes__attachment") &&
          declarationsOf(rule).get("margin-top") === "var(--gap-detail)",
      ),
    ).toBe(true);

    // The 900px viewport block may only size the filter field: the old split
    // restyled stacked cards there and caused the docked-Thread jump.
    sheet.root.walkAtRules("media", (media) => {
      if (!/max-width:\s*900px/.test(media.params)) return;
      const viewportRules = rulesIn(media);
      expect(
        viewportRules.filter((rule) =>
          rule.selectors.some((selector) => selector.includes(".board-lanes__card")),
        ),
      ).toEqual([]);
    });
    expect(sheet.css).not.toContain(".board-lanes--stacked");
  });

  it("keeps the two-column jump grid on the <=560px viewport", () => {
    const narrow = [...(sheet.root.nodes ?? [])]
      .filter((node): node is AtRule => node.type === "atrule" && node.name === "layer")
      .flatMap((layer) =>
        (layer.nodes ?? []).filter((node): node is AtRule => node.type === "atrule"),
      )
      .find((atRule) => atRule.name === "media" && /max-width:\s*560px/.test(atRule.params));
    expect(narrow).toBeTruthy();
    if (!narrow) throw new Error("missing narrow viewport block");
    const rules = rulesIn(narrow);
    const jump = declarationsOf(ruleFor(rules, ".board-lanes__jump"));
    expect(jump.get("display")).toBe("grid");
    expect(jump.get("grid-template-columns")).toBe("repeat(2, minmax(0, 1fr))");
    expect(jump.get("gap")).toBe("0 var(--gap-cluster)");
    const jumpButton = rules.find((rule) =>
      rule.selectors.some((selector) => /\.board-lanes__jump button$/.test(selector)),
    );
    if (!jumpButton) throw new Error("missing jump button rule");
    expect(declarationsOf(jumpButton).get("justify-content")).toBe("flex-start");
  });
});
