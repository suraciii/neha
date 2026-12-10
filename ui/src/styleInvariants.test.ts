// The structural invariants the design system promises, checked against the
// CSS AST rather than a browser: one token table behind every var(), one
// elevation choice per selector, the type floor, one set of primitive heights,
// and one declared layer for every top-level rule.
import type { Declaration } from "postcss";
import { describe, expect, it } from "vitest";

import {
  customProps,
  declValue,
  type FlatRule,
  findRules,
  flatten,
  readAllSheets,
} from "@/test/cssAudit";

const sheets = readAllSheets();
const flat: FlatRule[] = sheets.flatMap((sheet) => flatten(sheet));

const VAR_READ = /var\(\s*(--[\w-]+)\s*([,)])/g;

// Only the two base token blocks declare a value the whole client may read.
const GLOBAL_SCOPES = new Set([":root", ':root[data-theme="dark"]']);

// Properties set outside the token table by the runtime or by a parent
// surface: the viewport observer writes --viewport-height on the document
// element; ChatView sets --chat-gutter on .chat for GroupBoard's descendants;
// the avatar's cut-out ring is shared between Roster and ChatView contexts.
const SHARED_CUSTOM_PROPS = new Set(["--chat-gutter", "--dot-cutout", "--viewport-height"]);

// The one order reset.css declares; a top-level block may only open one of
// these tiers.
const DECLARED_LAYERS = new Set(["reset", "tokens", "primitives", "shell", "pages", "overrides"]);

function allDeclarations(): Declaration[] {
  const declarations: Declaration[] = [];
  for (const sheet of sheets) {
    sheet.root.walkDecls((node) => {
      declarations.push(node);
    });
  }
  return declarations;
}

function resolved(value: string, tokens: Record<string, string>): string {
  const seen = new Set<string>();
  let current = value.trim();
  while (current.startsWith("var(") && !seen.has(current)) {
    seen.add(current);
    const name = current.match(/^var\(\s*(--[\w-]+)/)?.[1];
    if (!name || tokens[name] === undefined) return current;
    current = tokens[name].trim();
  }
  return current;
}

function belowTypeFloor(actual: string): string | null {
  const px = actual.match(/^(\d*\.?\d+)px$/);
  if (px && Number(px[1]) < 13) return actual;
  const rem = actual.match(/^(\d*\.?\d+)rem$/);
  if (rem && Number(rem[1]) < 0.8125) return actual;
  const pt = actual.match(/^(\d*\.?\d+)pt$/);
  if (pt && Number(pt[1]) < 9.75) return actual;
  const em = actual.match(/^(\d*\.?\d+)em$/);
  if (em && Number(em[1]) < 0.93) return actual;
  const pct = actual.match(/^(\d*\.?\d+)%$/);
  if (pct && Number(pct[1]) < 93) return actual;
  return null;
}

function sizeBelowFloor(value: string, tokens: Record<string, string>): string | null {
  return belowTypeFloor(resolved(value, tokens));
}

// `font:` carries its size in the shorthand: before the optional `/` line
// height, and usually after a weight or style keyword. A size token resolves
// through the token table when the size itself is a var().
function fontShorthandBelowFloor(value: string, tokens: Record<string, string>): string | null {
  const expanded = value.replace(
    /var\(\s*(--[\w-]+)\s*\)/g,
    (match, name: string) => tokens[name] ?? match,
  );
  const beforeLineHeight = expanded.split("/")[0] ?? "";
  const found = [...beforeLineHeight.matchAll(/(\d*\.?\d+)(px|rem|pt|em|%)/g)].at(-1);
  if (!found) return null;
  return belowTypeFloor(`${found[1]}${found[2]}`);
}

// The final compound of a selector is the element the rule styles; its class
// list is what "a badge selector" means. Pseudo-class arguments are stripped
// so `.foo:not(.foo__badge)` is not mistaken for a private badge.
function targetClasses(selector: string): string[] {
  const parts = selector
    .trim()
    .replace(/\s*[>+~]\s*/g, " ")
    .split(/\s+/);
  const compound = (parts.at(-1) ?? "").replace(/\([^()]*\)/g, "");
  return [...compound.matchAll(/\.([\w-]+)/g)]
    .map((match) => match[1] ?? "")
    .filter((name): name is string => name.length > 0);
}

function targetsClass(selector: string, name: string): boolean {
  return targetClasses(selector).includes(name);
}

// A compound names a badge/chip family member when badge/status/state/tag/pill/chip
// is a whole class-name segment, anywhere in the last compound: `.badge`,
// `.status-pill`, `.tag-count`, `.filter-chip` and `.badge--default` all match,
// while `.statusland` and `.spacechip` do not.
const BADGE_NAME = /(?:^|[-_])(?:badge|status|state|tag|pill|chip)(?:$|[-_])/i;

// The private badge classes Step 1 unified. They stay listed by name so a
// component that cannot rename them today still cannot re-invent their size.
const PRIVATE_BADGE_NAMES = new Set([
  "host__badge",
  "standing-work__status",
  "standing-work__outcome",
  "task-card__state",
  "task-card__tag",
  "task-list__tag",
  "screen__state",
  "roster__badge",
]);

// The chat header's control family is not a badge: the audit keeps these
// controls on the 28px pill bar (`--h-pill-bar`) and raises them to the 40px
// control step (`--h-ctl-md`) on a phone. They may declare their control
// geometry; anything else matching the badge family may not.
const CONTROL_SELECTORS = new Set([
  // The chat header's status and action pills (28px -> 40px on a phone).
  "chat__attention",
  "chat__state",
  "chat__stop",
  "chat__screen",
  // The composer's field shell: a container around the input, not a label.
  "composer__pill",
]);

function badgeTargets(selector: string): string[] {
  return targetClasses(selector).filter(
    (name) =>
      (BADGE_NAME.test(name) || PRIVATE_BADGE_NAMES.has(name)) && !CONTROL_SELECTORS.has(name),
  );
}

// Visually hidden copy and pure state dots are not badge shapes: the audit's
// anti-clone rule is about a surface drawing its own pill around a label.
function hasVisuallyHiddenShape(declarations: Declaration[]): boolean {
  const value = (property: string): string | undefined =>
    declarations.find((declaration) => declaration.prop === property)?.value;
  const clipped = (value("clip") ?? "").replace(/\s+/g, "").startsWith("rect(0,0,0,0)");
  const clippedPath = (value("clip-path") ?? "").includes("inset(50%)");
  const onePixel =
    value("position") === "absolute" && value("width") === "1px" && value("height") === "1px";
  return clipped || clippedPath || onePixel;
}

function isDotShape(declarations: Declaration[]): boolean {
  const read = (property: string): string | undefined =>
    declarations.find((declaration) => declaration.prop === property)?.value;
  const width = read("width");
  const height = read("height");
  if (width === undefined || height === undefined) return false;
  const small = (value: string | undefined): boolean => {
    const px = value?.match(/^(\d*\.?\d+)px$/);
    return px !== null && px !== undefined && Number(px[1]) < 13;
  };
  // A min-height above the dot line, or a horizontal padding that widens the
  // box into a label, makes the shape a pill whatever its width says. A
  // flex-basis is not a height: it sets the track the dot sits in.
  const minHeight = read("min-height");
  const padded = declarations.some(
    (declaration) =>
      /^(?:padding|padding-inline|padding-left|padding-right)$/.test(declaration.prop) &&
      declaration.value.trim() !== "0",
  );
  if (minHeight !== undefined && !small(minHeight)) return false;
  return small(width) && small(height) && !padded;
}

describe("the stylesheet invariants", () => {
  it("reads a custom property from the global table or the same file", () => {
    // A token is global only when it lives in a :root block; a component's
    // private property is readable only where it is declared, so a typo cannot
    // silently pick up another file's value.
    const global = new Set<string>();
    const local = new Map<string, Set<string>>();
    for (const sheet of sheets) {
      const names = new Set<string>();
      sheet.root.walkRules((rule) => {
        const props: string[] = [];
        for (const node of rule.nodes ?? []) {
          if (node.type === "decl" && node.prop.startsWith("--")) props.push(node.prop);
        }
        if (rule.selectors.every((selector) => GLOBAL_SCOPES.has(selector.trim()))) {
          for (const prop of props) global.add(prop);
        } else {
          for (const prop of props) names.add(prop);
        }
      });
      local.set(sheet.path, names);
    }
    const findings: string[] = [];
    for (const sheet of sheets) {
      const own = local.get(sheet.path) ?? new Set<string>();
      sheet.root.walkDecls((declaration) => {
        for (const match of declaration.value.matchAll(VAR_READ)) {
          const name = match[1] ?? "";
          if (global.has(name) || own.has(name) || SHARED_CUSTOM_PROPS.has(name)) continue;
          const elsewhere = [...local.entries()]
            .filter(([path, names]) => path !== sheet.path && names.has(name))
            .map(([path]) => path);
          if (elsewhere.length > 0) {
            findings.push(
              `${sheet.path}: ${declaration.prop} reads ${name} declared only in ${elsewhere.join(", ")}`,
            );
          } else if (match[2] === ")") {
            findings.push(
              `${sheet.path}: ${declaration.prop} reads ${name} without a declaration or fallback`,
            );
          }
        }
      });
    }
    expect(findings).toEqual([]);
  });

  it("uses a border or a shadow on a selector, never both", () => {
    const isBorder = (declaration: Declaration): boolean =>
      declaration.prop.startsWith("border") &&
      !declaration.prop.includes("radius") &&
      !["0", "none", "transparent"].includes(declaration.value.trim());
    const isShadow = (declaration: Declaration): boolean =>
      declaration.prop === "box-shadow" && declaration.value !== "none";
    // Two rules split across a base block and a media block still land on one
    // element, so the choice is aggregated per selector within a file.
    // One element may be styled by several rules, and a comma list names
    // several elements: aggregate per (file, selector arm) so a border on
    // one arm and a shadow on another arm of the same list cannot slip past.
    const bySelector = new Map<string, { path: string; selector: string; entries: FlatRule[] }>();
    for (const entry of flat) {
      for (const arm of entry.selectors) {
        const key = `${entry.path}\u0000${arm}`;
        const known = bySelector.get(key);
        if (known) known.entries.push(entry);
        else bySelector.set(key, { path: entry.path, selector: arm, entries: [entry] });
      }
    }
    const findings: string[] = [];
    for (const { path, selector, entries } of bySelector.values()) {
      const first = entries[0];
      if (!first) continue;
      // The arm itself is the subject: a focus ring or the dot cutout is
      // exempt only for the arms that name them.
      if (/:focus-visible/.test(selector) || selector.includes(".bav__dot")) continue;
      // Only the declarations of rules that actually carry this arm count.
      const own = entries.filter((entry) => entry.selectors.includes(selector));
      const border = own.some((entry) => entry.declarations.some(isBorder));
      const shadow = own.some((entry) => entry.declarations.some(isShadow));
      if (border && shadow) findings.push(`${path} :: ${selector}`);
    }
    // The portaled surface draws a shadow only; a border would add a second
    // edge on top of the shadow the primitive already owns.
    for (const entry of flat) {
      if (!entry.selectors.some((selector) => targetsClass(selector, "popover"))) continue;
      for (const declaration of entry.declarations) {
        if (isBorder(declaration)) {
          findings.push(`${entry.path} :: ${entry.selectors.join(", ")} adds ${declaration.prop}`);
        }
      }
    }
    expect(findings).toEqual([]);
  });

  it("keeps every functional font size at the 13px floor", () => {
    // The floor is one length, whichever unit spells it: 13px, 0.8125rem,
    // 9.75pt, or the size slot of a `font:` shorthand.
    const tokens = customProps(":root");
    const findings: string[] = [];
    for (const declaration of allDeclarations()) {
      const file = declaration.source?.input.file ?? "?";
      if (declaration.prop === "font-size") {
        const below = sizeBelowFloor(declaration.value, tokens);
        if (below) findings.push(`${file} :: font-size ${below}`);
      } else if (declaration.prop === "font") {
        const below = fontShorthandBelowFloor(declaration.value, tokens);
        if (below) findings.push(`${file} :: font ${declaration.value} (${below})`);
      }
    }
    expect(findings).toEqual([]);
  });

  it("keeps the primitive dimensions to one token table", () => {
    const tokens = customProps(":root");
    expect(tokens["--h-badge"]).toBe("24px");
    expect(tokens["--h-pill-bar"]).toBe("28px");
    expect(tokens["--h-ctl-sm"]).toBe("32px");
    expect(tokens["--h-tab"]).toBe("34px");
    expect(tokens["--h-ctl-md"]).toBe("40px");
    expect(tokens["--h-ctl-lg"]).toBe("44px");
    expect(tokens["--h-head-chat"]).toBe("52px");
    expect(tokens["--h-head-page"]).toBe("56px");

    // A private badge or status pill may not invent its own size or clone the
    // primitive's shell: that is how thirteen chip shapes grew back after the
    // last pass. Only primitives.css owns the shell; controls that are not
    // badges (the chat header's pills, the composer's field) are listed above.
    const findings: string[] = [];
    for (const entry of flat) {
      if (entry.path === "shared/styles/primitives.css") continue;
      const arms = entry.selectors.filter((one) => badgeTargets(one).length > 0);
      if (arms.length === 0) continue;
      if (hasVisuallyHiddenShape(entry.declarations)) continue;
      if (isDotShape(entry.declarations)) continue;
      const selector = arms.join(", ");
      for (const declaration of entry.declarations) {
        if (/^(?:min-)?height$/.test(declaration.prop)) {
          findings.push(`${entry.path} :: ${selector} ${declaration.prop}`);
        }
      }
      const padding = entry.declarations.find(
        (declaration) => declaration.prop.startsWith("padding") && declaration.value.trim() !== "0",
      );
      const pillRadius = entry.declarations.find(
        (declaration) =>
          declaration.prop === "border-radius" && resolved(declaration.value, tokens) === "999px",
      );
      if (padding && pillRadius) {
        findings.push(`${entry.path} :: ${selector} clones the badge shell`);
      }
    }
    expect(findings).toEqual([]);
  });

  it("keeps the status pill on the badge height token", () => {
    const pill = findRules(".state-pill", { path: "shared/styles/primitives.css" });
    expect(pill.length).toBeGreaterThan(0);
    for (const rule of pill) expect(declValue(rule, "height")).toBe("var(--h-badge)");
  });

  it("closes Bot Markdown heading tracking under Chinese", () => {
    const overrides = findRules(/html\[lang="zh-CN"\]/, {
      path: "shared/styles/overrides.css",
    });
    const tracked = overrides.filter(
      (rule) =>
        rule.selectors.join(", ").includes(".md-heading") &&
        declValue(rule, "letter-spacing") === "0",
    );
    expect(tracked.length).toBeGreaterThan(0);
  });

  it("keeps a link-button free of the anchor underline", () => {
    const links = findRules(/^a\.btn$/, { path: "shared/styles/reset.css" });
    expect(links.length).toBeGreaterThan(0);
    expect(links.some((rule) => declValue(rule, "text-decoration") === "none")).toBe(true);
  });

  it("puts every top-level rule inside a declared layer", () => {
    // The layer order is the architecture: a top-level @media/@container rule
    // escapes it and wins or loses by source order instead of by tier.
    const findings: string[] = [];
    for (const sheet of sheets) {
      for (const node of sheet.root.nodes ?? []) {
        if (node.type === "comment") continue;
        if (node.type === "atrule" && (node.name === "charset" || node.name === "import")) {
          continue;
        }
        if (node.type === "atrule" && node.name === "layer") {
          const names = node.params
            .split(",")
            .map((part) => part.trim())
            .filter((name) => name.length > 0);
          const opensBlock = node.nodes !== undefined && node.nodes !== null;
          if (opensBlock && names.length !== 1) {
            // An anonymous or multi-name block creates tiers outside the six.
            findings.push(`${sheet.path}: @layer ${node.params || "(anonymous)"} {`);
          } else {
            for (const name of names) {
              if (!DECLARED_LAYERS.has(name)) findings.push(`${sheet.path}: @layer ${name}`);
            }
          }
          continue;
        }
        const where =
          node.type === "rule"
            ? `rule ${node.selector}`
            : node.type === "atrule"
              ? `@${node.name} ${node.params}`
              : `top-level ${node.type}`;
        findings.push(`${sheet.path}: ${where}`);
      }
    }
    expect(findings).toEqual([]);
  });

  it("stacks through the four z tokens, never a bare tier number", () => {
    // 0/1/2 are local paint order; anything at or above the sticky tier has to
    // name the tier it belongs to, or two overlays collide by source order.
    const findings: string[] = [];
    for (const sheet of sheets) {
      sheet.root.walkDecls("z-index", (declaration) => {
        const value = declaration.value.trim();
        if (value.startsWith("var(")) return;
        const number = Number(value);
        if (Number.isInteger(number) && number >= 10) {
          findings.push(`${sheet.path}: z-index ${value}`);
        }
      });
    }
    expect(findings).toEqual([]);
  });
});

describe("the phone layout outcomes the retired literal suites covered", () => {
  const PHONE = "(max-width: 900px)";

  function phoneDeclarations(path: string, selector: string): Map<string, string> {
    const rule = findRules(selector, { path, media: PHONE }).find(
      (candidate) => candidate.selector.trim().replace(/\s+/g, " ") === selector,
    );
    if (!rule) throw new Error(`no ${selector} in ${path} at the phone breakpoint`);
    return new Map(
      rule.nodes
        .filter((node): node is Declaration => node.type === "decl")
        .map((node) => [node.prop, node.value]),
    );
  }

  it("keeps the form's room on a short phone", () => {
    // A short phone hides the decorative bands entirely; without this the
    // picture layer would take room the sign-in form needs.
    const rule = findRules(".auth__decor", {
      path: "shared/authentication/auth.css",
      media: "(max-width: 900px) and (max-height: 820px)",
    }).find((candidate) => candidate.selector.trim() === ".auth__decor");
    if (!rule) throw new Error("no .auth__decor rule for a short phone");
    const display = rule.nodes.find(
      (node): node is Declaration => node.type === "decl" && node.prop === "display",
    );
    expect(display?.value).toBe("none");
  });

  it("keeps the sign-in decoration in its own bands away from the form", () => {
    // The decoration is a picture layer behind the page: it owns a stacking
    // context under the content and two fixed bands, so no picture can rise
    // over the entry bar or cover the form's action on a short phone.
    const page = phoneDeclarations("shared/styles/primitives.css", ".auth");
    expect(page.get("isolation")).toBe("isolate");
    const top = phoneDeclarations("shared/authentication/auth.css", ".auth__decor");
    expect(top.get("display")).toBe("block");
    expect(top.get("position")).toBe("relative");
    expect(top.get("flex")).toBe("none");
    expect(top.get("pointer-events")).toBe("none");
    expect(top.get("height")).toBe("76px");
    expect(top.get("z-index")).toBe("-1");
    expect(
      phoneDeclarations("shared/authentication/auth.css", ".auth__decor--bottom").get("height"),
    ).toBe("74px");
    expect(
      phoneDeclarations("shared/authentication/auth.css", ".auth__decor .auth__shape").get(
        "position",
      ),
    ).toBe("absolute");
  });

  it("never animates a long Chat's first scroll", () => {
    // Smooth scrolling animates the assignment that lands on the newest Message,
    // so opening a long Chat would visibly run from its first Message down.
    for (const rule of findRules(".chat__stream")) {
      const declarations = new Map(
        rule.nodes
          .filter((node): node is Declaration => node.type === "decl")
          .map((node) => [node.prop, node.value]),
      );
      expect(declarations.get("scroll-behavior") ?? "").not.toBe("smooth");
    }
  });
});
