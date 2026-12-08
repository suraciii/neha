import { describe, expect, it } from "vitest";

import { findDeclarations, findFlatRules, parseSheet } from "./cssAudit";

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
