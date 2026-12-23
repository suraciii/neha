// The roster's stylesheet guards, read from the sheet that paints them: a
// component test in jsdom cannot see the phone label fold or a painted-over
// focus ring.
import { describe, expect, it } from "vitest";

import { type FlatRule, findFlatRules } from "@/test/cssAudit";

const sheet = { path: "app/shell/Roster.css" };
const PHONE = "(max-width: 900px)";
const ROW = ".roster__launcher .action-menu__item";

function rulesWith(selector: string | RegExp, media?: string): FlatRule[] {
  return findFlatRules(selector, { ...sheet, media }).filter((entry) =>
    entry.selectors.some((one) =>
      selector instanceof RegExp ? selector.test(one) : one === selector,
    ),
  );
}

function declarationsFor(selector: string, media?: string): Map<string, string> {
  const found =
    media === ""
      ? rulesWith(selector).filter((rule) => rule.media.length === 0)
      : rulesWith(selector, media);
  const declarations = new Map<string, string>();
  for (const rule of found) {
    for (const declaration of rule.declarations) {
      declarations.set(declaration.prop, declaration.value.trim());
    }
  }
  return declarations;
}

describe("the roster's Workspace entry", () => {
  it("stays icon-only on desktop and pairs a visible label with the touch floor on a phone", () => {
    const desktop = declarationsFor(".roster__apps", "");
    expect(desktop.get("width")).toBe("var(--h-composer)");
    expect(desktop.get("height")).toBe("var(--h-composer)");
    expect(declarationsFor(".roster__apps-label", "").get("display")).toBe("none");
    const phone = declarationsFor(".roster__apps", PHONE);
    expect(phone.get("width")).toBe("auto");
    expect(phone.get("min-width")).toBe("var(--h-ctl-lg)");
    expect(phone.get("height")).toBe("var(--h-ctl-lg)");
    expect(declarationsFor(".roster__apps-label", PHONE).get("display")).toBe("inline");
  });

  it("never paints over the shared focus ring", () => {
    const entry = declarationsFor(".roster__apps");
    expect(entry.get("outline")).toBeUndefined();
    expect(entry.get("box-shadow")).toBeUndefined();
    const menuRules = rulesWith(/\.roster__launcher/);
    expect(menuRules.length).toBeGreaterThan(0);
    for (const rule of menuRules) {
      for (const prop of ["outline", "box-shadow"]) {
        const declarations = new Map(rule.declarations.map((d) => [d.prop, d.value.trim()]));
        expect(declarations.get(prop), `${rule.selectors.join(", ")} ${prop}`).toBeUndefined();
      }
    }
    expect(declarationsFor(`${ROW}.is-active`).get("outline")).toBeUndefined();
    expect(declarationsFor(`${ROW}.is-active`).get("box-shadow")).toBeUndefined();
  });
});
