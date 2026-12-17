import { describe, expect, it } from "vitest";

import { declValue, findRules, readAllSheets } from "@/test/cssAudit";

const PAGE_CSS = "pages/vault/ui/VaultPage.css";
const FORM_CSS = "pages/vault/ui/VaultForm.css";

describe("the Vault's flat Settings layout", () => {
  it("leaves the Settings pane padding to the pane and keeps lists flat", () => {
    expect(findRules(/settings__pane.*vault/)).toEqual([]);
    for (const selector of [".vault-rows", ".vault-detail__group", ".vault-detail__actions"]) {
      const rule = findRules(selector, { path: PAGE_CSS })[0];
      if (!rule) throw new Error(`no ${selector} rule`);
      expect(declValue(rule, "border-radius"), selector).toBeUndefined();
      expect(declValue(rule, "border"), selector).toBeUndefined();
      expect(declValue(rule, "box-shadow"), selector).toBeUndefined();
    }
    // The Vault no longer overrides the shared add menu or uses the old pill.
    expect(findRules(".vault-add__pop", { path: PAGE_CSS })).toEqual([]);
    expect(findRules(".vault__add", { path: PAGE_CSS })).toEqual([]);
    expect(
      readAllSheets()
        .filter((sheet) => sheet.path.startsWith("pages/vault/"))
        .some((sheet) => sheet.css.includes("--r-pill")),
    ).toBe(false);
  });

  it("gives a two-column field row four subgrid tracks for label, control, hint, and error", () => {
    const row = findRules(".vault-form .field-row", { path: FORM_CSS })[0];
    expect(row && declValue(row, "grid-template-rows")).toBe("repeat(4, auto)");
    const field = findRules(".vault-form .field-row > .field", { path: FORM_CSS })[0];
    expect(field && declValue(field, "grid-row")).toBe("span 4");
  });
});
