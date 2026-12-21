import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import type { Rule } from "postcss";
import { describe, expect, it } from "vitest";
import { parseSheet } from "@/test/cssAudit";

const path = "pages/chat/ui/BotModelPicker.css";
const sheet = parseSheet(path, readFileSync(resolve(process.cwd(), "src", path), "utf8"));

function declarationsOf(rule: Rule): Map<string, string> {
  return new Map(
    (rule.nodes ?? [])
      .filter((node) => node.type === "decl")
      .map((node) => [node.prop, node.value.trim()]),
  );
}

const normalize = (selector: string) => selector.replace(/\s+/g, " ").trim();

function rulesFor(selector: string): Rule[] {
  const rules: Rule[] = [];
  sheet.root.walkRules((rule) => {
    if (rule.selectors.some((candidate) => normalize(candidate) === normalize(selector))) {
      rules.push(rule);
    }
  });
  return rules;
}

function ruleFor(selector: string): Rule {
  const [rule] = rulesFor(selector);
  if (!rule) throw new Error(`missing CSS rule ${selector}`);
  return rule;
}

describe("BotModelPicker stylesheet", () => {
  it("keeps the focus ring unclipped in the scrolling Model results", () => {
    const results = declarationsOf(ruleFor(".bot-model__results"));
    expect(results.get("overflow-y")).toBe("auto");
    // --sp-1 is 4px, one spare pixel beyond the shared ring's 3.5px spread.
    expect((results.get("padding") ?? "").split(/\s+/)[0]).toBe("var(--sp-1)");
  });

  it("leaves the hidden native radio's shape to the shared .sr-only class", () => {
    expect(rulesFor(".bot-model__radio")).toEqual([]);
  });

  it("keeps the trigger inline and its Model name on one line", () => {
    const trigger = declarationsOf(ruleFor(".bot-model__trigger"));
    expect(trigger.get("display")).toBe("inline-flex");
    const label = declarationsOf(ruleFor(".bot-model__trigger > span"));
    expect(label.get("white-space")).toBe("nowrap");
    expect(label.get("overflow")).toBe("hidden");
    expect(label.get("text-overflow")).toBe("ellipsis");
  });

  it("folds a composer capsule to its glyph on a phone while keeping Choose model worded", () => {
    const selectors: string[] = [];
    sheet.root.walkAtRules("media", (media) => {
      if (!/max-width:\s*560px/.test(media.params)) return;
      media.walkRules((rule) => {
        for (const selector of rule.selectors) {
          if (selector.includes(".bot-model__trigger--capsule")) selectors.push(selector);
        }
      });
    });
    expect(selectors).toContain(".bot-model__trigger--capsule.bot-model__trigger--choose");
    expect(selectors).toContain(
      ".composer .bot-model__trigger--capsule:not(.bot-model__trigger--choose)",
    );
    for (const selector of selectors) {
      expect(selector, selector).toMatch(/--choose/);
    }
    const folded = declarationsOf(
      ruleFor(".composer .bot-model__trigger--capsule:not(.bot-model__trigger--choose)"),
    );
    expect(folded.get("width")).toBe("var(--h-ctl-md)");
    expect(folded.get("justify-content")).toBe("center");
    expect(folded.get("padding")).toBe("0");
    expect(
      declarationsOf(
        ruleFor(
          ".chat--single .composer .bot-model__trigger--capsule:not(.bot-model__trigger--choose)",
        ),
      ).get("width"),
    ).toBe("var(--h-ctl-lg)");
    const label = declarationsOf(
      ruleFor(".composer .bot-model__trigger--capsule:not(.bot-model__trigger--choose) > span"),
    );
    expect(label.get("display")).toBe("none");
    const chevron = declarationsOf(
      ruleFor(
        ".composer .bot-model__trigger--capsule:not(.bot-model__trigger--choose) > .icon:last-child",
      ),
    );
    expect(chevron.get("display")).toBe("none");
    const icon = declarationsOf(
      ruleFor(
        ".composer .bot-model__trigger--capsule:not(.bot-model__trigger--choose) .bot-model__compact-icon",
      ),
    );
    expect(icon.get("display")).toBe("block");
    expect(icon.get("width")).toBe("18px");
    expect(icon.get("height")).toBe("18px");
  });

  it("ships with the component instead of a lazy sibling", () => {
    const component = readFileSync(
      resolve(process.cwd(), "src/pages/chat/ui/BotModelPicker.tsx"),
      "utf8",
    );
    expect(component).toContain('import "./BotModelPicker.css";');
  });
});
