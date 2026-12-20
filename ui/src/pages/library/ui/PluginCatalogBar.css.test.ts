import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import type { Rule } from "postcss";
import { describe, expect, it } from "vitest";
import { parseSheet } from "@/test/cssAudit";

const path = "pages/library/ui/PluginCatalogBar.css";
const sheet = parseSheet(path, readFileSync(resolve(process.cwd(), "src", path), "utf8"));

function declarationsOf(rule: Rule): Map<string, string> {
  return new Map(
    (rule.nodes ?? [])
      .filter((node) => node.type === "decl")
      .map((node) => [node.prop, node.value.trim()]),
  );
}

function ruleFor(selector: string): Rule {
  let found: Rule | undefined;
  sheet.root.walkRules((rule) => {
    if (found === undefined && rule.selectors.includes(selector)) found = rule;
  });
  if (found === undefined) throw new Error(`missing CSS rule ${selector}`);
  return found;
}

describe("PluginCatalogBar stylesheet", () => {
  it("keeps the tabs and filter on one 320px line by shrinking the filter label", () => {
    // The tabs keep their intrinsic width; the filter takes what is left and
    // its label ellipsizes instead of pushing the row past the viewport.
    expect(declarationsOf(ruleFor(".catalog__tabs")).get("min-width")).toBe("0");
    expect(declarationsOf(ruleFor(".catalog__tab-bar")).get("flex")).toBe("0 0 auto");
    const filter = declarationsOf(ruleFor(".browse__filter"));
    expect(filter.get("flex")).toBe("0 1 auto");
    expect(filter.get("min-width")).toBe("0");
    expect(filter.get("white-space")).toBe("nowrap");
    const label = declarationsOf(ruleFor(".browse__filter > span"));
    expect(label.get("min-width")).toBe("0");
    expect(label.get("overflow")).toBe("hidden");
    expect(label.get("text-overflow")).toBe("ellipsis");
  });
});
