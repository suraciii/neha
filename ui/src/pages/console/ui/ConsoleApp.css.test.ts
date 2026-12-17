import { describe, expect, it } from "vitest";

import { declarationsInMedia, declValue, findDeclarations, findRules } from "@/test/cssAudit";

const path = "pages/console/ui/ConsoleApp.css";

describe("the Console shell's main column", () => {
  it("only clears the Host's centred padding inside the sidebar shell", () => {
    // An unconditional .console__main rule also stripped the padding and
    // centring from the loading, join, sign-in, and signed-out entry pages.
    expect(findDeclarations(".console__main", { path })).toEqual([]);
    const chrome = findRules(".console__main--chrome", { path });
    expect(chrome).toHaveLength(1);
    const rule = chrome[0];
    if (!rule) throw new Error("no .console__main--chrome rule");
    expect(declValue(rule, "width")).toBe("100%");
    expect(declValue(rule, "margin")).toBe("0");
    expect(declValue(rule, "padding")).toBe("0");
  });

  it("lets the Console bar shrink to a phone without losing its actions", () => {
    const actions = findRules(".console__bar .page__actions", { path })[0];
    const barActions = findRules(".host__bar-actions", { path })[0];
    if (!actions || !barActions) throw new Error("no Console bar action rows");
    // Both rows may shrink inside the single-line rail.
    expect(declValue(actions, "flex")).toBe("0 1 auto");
    expect(declValue(barActions, "flex")).toBe("0 1 auto");

    const narrow = (selector: string) =>
      declarationsInMedia(selector, /max-width:\s*900px/, { path }).map(
        (declaration) => `${declaration.prop}:${declaration.value}`,
      );
    // Under 900px the account name and the long Back label fold away, leaving
    // one square glyph for Back; under 360px the brand name folds away too.
    expect(narrow(".console__bar .page__actions")).toContain("flex:1 1 auto");
    expect(narrow(".host__bar-actions")).toContain("flex:1 1 auto");
    expect(narrow(".console__bar .host__who")).toContain("display:none");
    expect(narrow(".console__back-label")).toContain("display:none");
    expect(narrow(".console__back-icon")).toContain("display:inline");
    expect(narrow(".console__back")).toContain("max-width:none");
    expect(narrow(".console__back")).toContain("flex:0 0 auto");
    expect(narrow(".console__back")).toContain("min-width:var(--h-ctl-md)");
    expect(narrow(".console__bar .host__brand")).toContain("min-width:var(--h-ctl-md)");
    expect(narrow(".console__bar .host__brand")).toContain("min-height:var(--h-ctl-md)");
    expect(
      declarationsInMedia(".console__brand-name", /max-width:\s*360px/, { path }).map(
        (declaration) => `${declaration.prop}:${declaration.value}`,
      ),
    ).toContain("display:none");
    expect(
      declarationsInMedia(".host__bar-actions", /max-width:\s*360px/, { path }).map(
        (declaration) => `${declaration.prop}:${declaration.value}`,
      ),
    ).toContain("gap:var(--sp-1)");
  });
});
