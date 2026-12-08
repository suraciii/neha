import { describe, expect, it } from "vitest";

import {
  declValue,
  findDeclarations,
  findFlatRules,
  findRules,
  mediaQueries,
  parseSheet,
} from "./cssAudit";

// The audit reads the client's own sheets, which are flat today. The native
// nesting Step 1 introduces must resolve against its parents and its nested
// media blocks, so a fixture pins both forms.
const fixture = parseSheet(
  "fixture.css",
  `@layer pages {
    .probe {
      color: blue;
      @media (max-width: 900px) {
        font-size: 9px;
      }
      & .child {
        color: red;
      }
      .nested {
        padding: 4px;
      }
    }
    @media (max-width: 900px) {
      .phone {
        font-size: 16px;
      }
    }
  }`,
);

function values(selector: string, media?: string): string[] {
  return findDeclarations(selector, media ? { media } : {}, [fixture]).map(
    (declaration) => `${declaration.prop}:${declaration.value}`,
  );
}

describe("the stylesheet audit", () => {
  it("resolves a nested selector against its parent", () => {
    expect(values(".probe .child")).toEqual(["color:red"]);
    expect(values(".probe .nested")).toEqual(["padding:4px"]);
    expect(findFlatRules(".probe", {}, [fixture])[0]?.selectors).toContain(".probe");
  });

  it("keeps a declaration inside a nested media block under that media", () => {
    expect(values(".probe", "(max-width: 900px)")).toEqual(["font-size:9px"]);
    expect(values(".probe")).toEqual(["color:blue"]);
    expect(values(".phone", "(max-width: 900px)")).toEqual(["font-size:16px"]);
  });
});

describe("the audit's media-scoped rule results", () => {
  it("hands the media context back through the public API", () => {
    const phone = findRules(".probe", { media: "(max-width: 900px)" }, [fixture])[0];
    if (!phone) throw new Error("no phone rule");
    expect(declValue(phone, "font-size")).toBe("9px");
    expect(mediaQueries(phone)).toEqual(["(max-width: 900px)"]);
    const base = findRules(".probe", {}, [fixture]).filter(
      (rule) => mediaQueries(rule).length === 0,
    )[0];
    if (!base) throw new Error("no base rule");
    expect(declValue(base, "color")).toBe("blue");
  });

  it("catches a roster hidden inside a nested phone block", () => {
    // The same shape the App.manage roster gate asks about: a nested media
    // block inside the selector's rule, not a separate top-level rule.
    const sheet = parseSheet(
      "roster.css",
      `@layer shell {
        .roster { display: flex; }
        .roster { @media (max-width: 560px) { display: none; } }
      }`,
    );
    const hidden = findRules(".roster", {}, [sheet]).filter(
      (rule) =>
        declValue(rule, "display") === "none" &&
        mediaQueries(rule).some((query) => /\(max-width: (?:900|560|360)px\)/.test(query)),
    );
    expect(hidden).toHaveLength(1);
  });
});
