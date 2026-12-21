// The Workspace entry's own stylesheet contract: the parts of the design a
// component test in jsdom cannot see, read from the sheet that paints them.
import type { Declaration } from "postcss";
import { describe, expect, it } from "vitest";

import { type FlatRule, findFlatRules } from "@/test/cssAudit";

const sheet = { path: "app/shell/Roster.css" };
const PHONE = "(max-width: 900px)";
const RAIL = "(width > 900px)";
const ROW = ".roster__launcher .action-menu__item";

// Every rule that names this selector, in the base sheet or inside the query.
function rulesWith(selector: string | RegExp, media?: string): FlatRule[] {
  return findFlatRules(selector, { ...sheet, media }).filter((entry) =>
    entry.selectors.some((one) =>
      selector instanceof RegExp ? selector.test(one) : one === selector,
    ),
  );
}

// The declarations of the one rule that is exactly this selector.
function ownRule(selector: string, media?: string): Declaration[] {
  const found = rulesWith(selector, media).find(
    (entry) => entry.selectors.length === 1 && entry.selectors[0] === selector,
  );
  if (!found) throw new Error(`Roster.css has no rule ${selector}${media ? ` in ${media}` : ""}`);
  return found.declarations;
}

// The last value a rule gives a property, as the cascade applies it.
function value(declarations: Declaration[], prop: string): string | undefined {
  return declarations
    .filter((each) => each.prop === prop)
    .at(-1)
    ?.value.trim();
}

describe("the roster's Workspace entry", () => {
  it("labels Workspace on desktop and leaves just its layers mark on a phone", () => {
    const entry = ownRule(".roster__apps");
    // The account button's own row height and inset, from the height table.
    expect(value(entry, "min-height")).toBe("var(--h-composer)");
    expect(value(entry, "padding-inline")).toBe("var(--sp-2)");
    expect(value(entry, "border-radius")).toBe("var(--r-md)");
    expect(value(entry, "gap")).toBe("var(--gap-cluster)");
    // No pill of its own any more: the name, not a border, sets it apart.
    for (const prop of ["border", "width", "height", "background"]) {
      expect(value(entry, prop), prop).toBeUndefined();
    }
    // The view on screen keeps a light selected ground; focus stays the
    // client's one ring, which the entry never paints over.
    expect(value(ownRule(".roster__apps.is-active"), "background")).toBe("var(--accent-soft)");
    expect(value(entry, "outline")).toBeUndefined();
    expect(value(entry, "box-shadow")).toBeUndefined();
    // The mark reads at 18px on the desktop and 22px in the phone footer.
    expect(value(ownRule(".roster__apps-mark"), "width")).toBe("18px");
    expect(value(rulesWith(".roster__apps-mark", PHONE)[0]?.declarations ?? [], "width")).toBe(
      "22px",
    );
    for (const part of [".roster__apps-label", ".roster__apps-caret"]) {
      expect(value(rulesWith(part, PHONE)[0]?.declarations ?? [], "display")).toBe("none");
    }
  });

  it("lists the Workspace menu as one column of whole rows", () => {
    // A 36px row on the desktop and the 44px phone row, both from the height
    // table, with the navigation icon at 18px and the phone's 20px.
    expect(value(ownRule(ROW), "min-height")).toBe("var(--h-ctl-md)");
    expect(value(ownRule(ROW, PHONE), "min-height")).toBe("var(--h-ctl-lg)");
    const icon = `${ROW} > .icon`;
    expect(value(ownRule(icon), "width")).toBe("18px");
    expect(value(rulesWith(icon, PHONE)[0]?.declarations ?? [], "width")).toBe("20px");

    // The row on screen keeps a light selected ground of its own.
    expect(value(ownRule(`${ROW}.is-active`), "background")).toBe("var(--accent-soft)");
    // The roster never turns the menu back into a grid or paints over the
    // shared menu ring, and the 2×2 launcher's tiles are gone.
    const menuRules = rulesWith(/\.roster__launcher/);
    expect(menuRules.length).toBeGreaterThan(0);
    for (const entry of menuRules) {
      for (const prop of ["grid-template-columns", "outline", "box-shadow"]) {
        expect(
          value(entry.declarations, prop),
          `${entry.selectors.join(", ")} ${prop}`,
        ).toBeUndefined();
      }
    }
    expect(rulesWith(/\.roster__work\b|\.roster__plugins\b/)).toEqual([]);
  });

  it("folds the entry to its mark alone in the avatar rail", () => {
    const folded = (selector: string) => rulesWith(selector, RAIL)[0]?.declarations ?? [];
    expect(value(folded(".roster--collapsed .roster__apps-label"), "display")).toBe("none");
    expect(value(folded(".roster--collapsed .roster__apps-caret"), "display")).toBe("none");
    expect(rulesWith(/\.roster--collapsed .roster__apps-mark/)).toEqual([]);
  });
});
