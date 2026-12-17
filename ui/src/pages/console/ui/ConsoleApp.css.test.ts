import { describe, expect, it } from "vitest";

import { declValue, findDeclarations, findRules } from "@/test/cssAudit";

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
});
