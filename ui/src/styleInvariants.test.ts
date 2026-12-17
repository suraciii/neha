// The structural invariants the design system promises, checked against the
// CSS AST rather than a browser: one token table behind every var(), one
// elevation choice per selector, the type floor, one set of primitive heights,
// and one declared layer for every top-level rule.
import type { Declaration } from "postcss";
import { describe, expect, it } from "vitest";

import {
  customProps,
  type FlatRule,
  findRules,
  flatten,
  parseSheet,
  readAllSheets,
  type Sheet,
} from "@/test/cssAudit";

const sheets = readAllSheets();
const flat: FlatRule[] = sheets.flatMap((sheet) => flatten(sheet));

const VAR_READ = /var\(\s*(--[\w-]+)\s*([,)])/g;

// Only the two base token blocks declare a value the whole client may read.
const GLOBAL_SCOPES = new Set([":root", ':root[data-theme="dark"]']);

// Properties set outside the token table by the runtime or by a parent
// surface: the viewport observer writes --viewport-height on the document
// element; ChatView sets --chat-gutter on .chat for the stream's descendants;
// the avatar's cut-out ring is shared between Roster and ChatView contexts.
const SHARED_CUSTOM_PROPS = new Set([
  "--chat-gutter",
  "--dot-cutout",
  "--viewport-height",
  "--viewport-top",
]);

// The one order reset.css declares; a top-level block may only open one of
// these tiers.
const DECLARED_LAYERS = new Set(["reset", "tokens", "primitives", "shell", "pages", "overrides"]);

// S1 relationship steps: each name owns one gap between kinds of content and
// resolves through the shared four-pixel scale. Keep the order from attached
// details up to separate sections.
const RELATION_TOKENS = [
  { name: "--gap-detail", source: "--sp-1", px: 4 },
  { name: "--gap-cluster", source: "--sp-2", px: 8 },
  { name: "--gap-item", source: "--sp-3", px: 12 },
  { name: "--gap-group", source: "--sp-4", px: 16 },
  { name: "--gap-section", source: "--sp-6", px: 24 },
] as const;

// S2 container insets: the menu's own padding and the one horizontal track
// shared by a standard dialog's head, body, and foot. The dialog tightens at
// the phone breakpoint without changing its base value on wider screens.
const INSET_TOKENS: readonly { name: string; px: number; phonePx?: number }[] = [
  { name: "--inset-menu", px: 4 },
  { name: "--inset-dialog-inline", px: 20, phonePx: 16 },
];

// S4 page gutter: the one horizontal safety slot around management pages,
// chat columns, and their direct consumers.
const GUTTER_TOKENS: readonly { name: string; px: number; phonePx?: number }[] = [
  { name: "--gutter-page", px: 24, phonePx: 16 },
];

const SPACING_PROPERTY =
  /^(?:gap|row-gap|column-gap|margin(?:-(?:top|right|bottom|left|block|block-start|block-end|inline|inline-start|inline-end))?|padding(?:-(?:top|right|bottom|left|block|block-start|block-end|inline|inline-start|inline-end))?)$/;

const RELATION_NAMES = new Set<string>(RELATION_TOKENS.map((relation) => relation.name));
const INSET_NAMES = new Set<string>(INSET_TOKENS.map((inset) => inset.name));
const GUTTER_NAMES = new Set<string>(GUTTER_TOKENS.map((gutter) => gutter.name));

// Split a shorthand on whitespace outside parentheses, so a safe-area calc()
// stays one component instead of masquerading as three padding values.
function cssValueParts(value: string): string[] {
  const parts: string[] = [];
  let current = "";
  let depth = 0;
  for (const char of value.trim()) {
    if (char === "(") depth += 1;
    if (char === ")") depth = Math.max(0, depth - 1);
    if (/\s/.test(char) && depth === 0) {
      if (current !== "") parts.push(current);
      current = "";
      continue;
    }
    current += char;
  }
  if (current !== "") parts.push(current);
  return parts;
}

function spacingValueIsTokenized(value: string, property: string): boolean {
  const parts = cssValueParts(value);
  return (
    parts.length > 0 &&
    parts.every((part) => {
      if (part === "0" || part === "0px") return true;
      const reference = part.match(/^var\(\s*(--[\w-]+)\s*\)$/);
      if (!reference) return false;
      const name = reference[1] ?? "";
      if (RELATION_NAMES.has(name)) return true;
      return property.startsWith("padding") && (INSET_NAMES.has(name) || /^--sp-\d+$/.test(name));
    })
  );
}

type TokenResolution = { ok: true; value: string } | { ok: false; reason: string };

function resolveTokenValue(
  value: string,
  tokens: Record<string, string>,
  trail: string[] = [],
): TokenResolution {
  const trimmed = value.trim();
  const reference = trimmed.match(/^var\(\s*(--[\w-]+)\s*\)$/);
  if (!reference) return { ok: true, value: trimmed };
  const name = reference[1] ?? "";
  if (trail.includes(name)) {
    return { ok: false, reason: `alias cycle: ${[...trail, name].join(" → ")}` };
  }
  const next = tokens[name];
  if (next === undefined) return { ok: false, reason: `unknown token ${name}` };
  return resolveTokenValue(next, tokens, [...trail, name]);
}

function rootTokenContexts(
  entries: FlatRule[],
): { label: string; tokens: Record<string, string> }[] {
  const scoped = entries.filter((entry) =>
    entry.selectors.some((selector) => selector.trim() === ":root"),
  );
  const base: Record<string, string> = {};
  for (const entry of scoped) {
    if (entry.media.length > 0) continue;
    for (const declaration of entry.declarations) {
      if (declaration.prop.startsWith("--")) base[declaration.prop] = declaration.value;
    }
  }
  const contexts = [{ label: "base", tokens: base }];
  for (const query of new Set(scoped.flatMap((entry) => entry.media))) {
    const tokens = { ...base };
    for (const entry of scoped) {
      if (!entry.media.includes(query)) continue;
      for (const declaration of entry.declarations) {
        if (declaration.prop.startsWith("--")) tokens[declaration.prop] = declaration.value;
      }
    }
    contexts.push({ label: query, tokens });
  }
  return contexts;
}

function gutterTokenFindings(entries: FlatRule[]): string[] {
  const findings: string[] = [];
  for (const { label, tokens } of rootTokenContexts(entries)) {
    for (const name of Object.keys(tokens)) {
      if (name.startsWith("--gutter-") && !GUTTER_NAMES.has(name)) {
        findings.push(`${label}: unknown gutter token ${name}`);
      }
    }
    for (const gutter of GUTTER_TOKENS) {
      const raw = tokens[gutter.name];
      if (raw === undefined) {
        findings.push(`${label}: missing ${gutter.name}`);
        continue;
      }
      const resolution = resolveTokenValue(raw, tokens);
      if (!resolution.ok) {
        findings.push(`${label}: ${gutter.name}: ${resolution.reason}`);
        continue;
      }
      const px = resolution.value.match(/^(\d+(?:\.\d+)?)px$/);
      if (!px) {
        findings.push(`${label}: ${gutter.name} resolves to ${resolution.value}, not px`);
        continue;
      }
      const value = Number(px[1]);
      const phone = /max-width:\s*900px/.test(label);
      const expected = phone && gutter.phonePx !== undefined ? gutter.phonePx : gutter.px;
      if (value !== expected) {
        findings.push(`${label}: ${gutter.name} must resolve to ${expected}px, got ${value}px`);
      }
      if (value <= 0 || value % 4 !== 0) {
        findings.push(`${label}: ${gutter.name} must stay on the four-pixel grid, got ${value}px`);
      }
    }
  }
  return findings;
}

function relationshipTokenFindings(entries: FlatRule[]): string[] {
  const findings: string[] = [];
  for (const { label, tokens } of rootTokenContexts(entries)) {
    for (const name of Object.keys(tokens)) {
      if (name.startsWith("--gap-") && !RELATION_NAMES.has(name)) {
        findings.push(`${label}: unknown relationship token ${name}`);
      }
    }
    const values: number[] = [];
    for (const relation of RELATION_TOKENS) {
      const raw = tokens[relation.name];
      if (raw === undefined) {
        findings.push(`${label}: missing ${relation.name}`);
        continue;
      }
      const resolution = resolveTokenValue(raw, tokens);
      if (!resolution.ok) {
        findings.push(`${label}: ${relation.name}: ${resolution.reason}`);
        continue;
      }
      if (!new RegExp(`^var\\(\\s*${relation.source}\\s*\\)$`).test(raw.trim())) {
        findings.push(`${label}: ${relation.name} must read ${relation.source}, got ${raw}`);
      }
      const px = resolution.value.match(/^(\d+(?:\.\d+)?)px$/);
      if (!px) {
        findings.push(`${label}: ${relation.name} resolves to ${resolution.value}, not px`);
        continue;
      }
      const value = Number(px[1]);
      if (value !== relation.px) {
        findings.push(
          `${label}: ${relation.name} must resolve to ${relation.px}px, got ${value}px`,
        );
      }
      values.push(value);
    }
    for (let index = 1; index < values.length; index += 1) {
      const current = values[index];
      const previous = values[index - 1];
      if (current !== undefined && previous !== undefined && current <= previous) {
        findings.push(
          `${label}: relationship steps must increase strictly (${values.join(" < ")})`,
        );
      }
    }
  }
  return findings;
}

function insetTokenFindings(entries: FlatRule[]): string[] {
  const findings: string[] = [];
  for (const { label, tokens } of rootTokenContexts(entries)) {
    for (const name of Object.keys(tokens)) {
      if (name.startsWith("--inset-") && !INSET_NAMES.has(name)) {
        findings.push(`${label}: unknown inset token ${name}`);
      }
    }
    for (const inset of INSET_TOKENS) {
      const raw = tokens[inset.name];
      if (raw === undefined) {
        findings.push(`${label}: missing ${inset.name}`);
        continue;
      }
      if (!/^var\(\s*--sp-\d+\s*\)$/.test(raw.trim())) {
        findings.push(`${label}: ${inset.name} must read --sp-*, got ${raw}`);
      }
      const resolution = resolveTokenValue(raw, tokens);
      if (!resolution.ok) {
        findings.push(`${label}: ${inset.name}: ${resolution.reason}`);
        continue;
      }
      const px = resolution.value.match(/^(\d+(?:\.\d+)?)px$/);
      if (!px) {
        findings.push(`${label}: ${inset.name} resolves to ${resolution.value}, not px`);
        continue;
      }
      const value = Number(px[1]);
      const phone = /max-width:\s*900px/.test(label);
      const expected = phone && inset.phonePx !== undefined ? inset.phonePx : inset.px;
      if (value !== expected) {
        findings.push(`${label}: ${inset.name} must resolve to ${expected}px, got ${value}px`);
      }
      if (value <= 0 || value % 4 !== 0) {
        findings.push(`${label}: ${inset.name} must stay on the four-pixel grid, got ${value}px`);
      }
    }
  }
  return findings;
}

function fixtureEntries(css: string): FlatRule[] {
  const sheet: Sheet = parseSheet("fixture.css", css);
  return flatten(sheet);
}

// The standard page header and its error/note lines spend the page gutter
// horizontally; the inline header variant and PageViewer's own chrome are
// exempt. Widths (`.page__body`) are verified in the browser, not here.
const PAGE_HEAD_CUSTOM_CHROME = new Set([
  "automations-page__head",
  "board-view__head",
  "run-details__head",
  "bot-panel__head",
]);
const PAGE_HEAD_OWN_CHROME = new Set(["page-viewer__head"]);

function pageGutterFindings(entries: FlatRule[]): string[] {
  const findings: string[] = [];
  const exactGutter = /^var\(\s*--gutter-page\s*\)$/;
  // A selector is in the docked pane only when `--docked` is on the selector
  // path itself, not inside `:not(...)`. The non-docked BoardThread head joins
  // the pane's gutter with `0` on desktop and `var(--gutter-page)` on phones.
  const dockedPane = (selector: string): boolean =>
    normalizedSelector(selector)
      .replace(/:not\([^)]*\)/g, "")
      .includes(".board-view__detailpane--docked");
  const nonDockedPane = (selector: string): boolean =>
    normalizedSelector(selector).includes(
      ".board-view__detailpane:not(.board-view__detailpane--docked)",
    );
  for (const entry of entries) {
    const head = entry.selectors.some(
      (selector) =>
        targetsRole(selector, "page__head") &&
        !targetClasses(selector).includes("page__head--inline") &&
        !dockedPane(selector),
    );
    const nonDockedHead = entry.selectors.some(
      (selector) => targetsRole(selector, "page__head") && nonDockedPane(selector),
    );
    const customHead = entry.selectors.some(
      (selector) =>
        [...PAGE_HEAD_CUSTOM_CHROME].some((name) => targetClasses(selector).includes(name)) &&
        !targetClasses(selector).some((name) => PAGE_HEAD_OWN_CHROME.has(name)),
    );
    const notice = entry.selectors.some(
      (selector) => targetsRole(selector, "page__error") || targetsRole(selector, "page__note"),
    );
    if (!head && !customHead && !notice) continue;
    for (const declaration of entry.declarations) {
      let values: string[] = [];
      if (head || customHead) {
        if (declaration.prop === "padding") values = horizontalBoxValues(declaration.value);
        else if (
          declaration.prop === "padding-inline" ||
          declaration.prop === "padding-inline-start" ||
          declaration.prop === "padding-inline-end" ||
          declaration.prop === "padding-left" ||
          declaration.prop === "padding-right"
        ) {
          values = cssValueParts(declaration.value);
        }
      }
      if (notice) {
        if (declaration.prop === "margin") values = horizontalBoxValues(declaration.value);
        else if (
          declaration.prop === "margin-inline" ||
          declaration.prop === "margin-inline-start" ||
          declaration.prop === "margin-inline-end" ||
          declaration.prop === "margin-left" ||
          declaration.prop === "margin-right"
        ) {
          values = cssValueParts(declaration.value);
        }
      }
      for (const value of values) {
        if ((head || notice) && exactGutter.test(value)) continue;
        if (nonDockedHead && value === "0") continue;
        if (customHead && !head && !notice && value.includes("--gutter-page")) continue;
        findings.push(
          `${entry.path}: ${entry.selectors.join(", ")} ${declaration.prop}: ${declaration.value}`,
        );
        break;
      }
    }
  }
  return findings;
}

function relationshipSpacingFindings(
  entries: FlatRule[],
  target: (selector: string, media: string[]) => boolean,
): string[] {
  const findings: string[] = [];
  for (const entry of entries) {
    if (!entry.selectors.some((selector) => target(selector, entry.media))) continue;
    for (const declaration of entry.declarations) {
      if (!SPACING_PROPERTY.test(declaration.prop)) continue;
      if (!spacingValueIsTokenized(declaration.value, declaration.prop)) {
        findings.push(
          `${entry.path}: ${entry.selectors.join(", ")} ${declaration.prop}: ${declaration.value}`,
        );
      }
    }
  }
  return findings;
}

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

// A role also owns its `--modifier` surfaces: a rule on
// `.action-menu__item--danger` or `.field-row--action` still spends the
// spacing of that role, even when it omits the base class from the selector.
function targetsRole(selector: string, name: string): boolean {
  return targetClasses(selector).some(
    (candidate) => candidate === name || candidate.startsWith(`${name}--`),
  );
}

// A compound names a badge/chip family member when badge/status/state/tag/pill/chip
// is a whole class-name segment, anywhere in the last compound: `.badge`,
// `.status-pill`, `.tag-count`, `.filter-chip` and `.badge--accent` all match,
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

// The only sheets that own the shared badge/chip/status/tab-pill shell and may
// declare its height or pill shape. Co-located primitive sheets are not a
// blanket exemption: a page-shaped shared component may not clone the pill.
const BADGE_SHELL_OWNERS = new Set([
  "shared/styles/primitives.css",
  "shared/ui/Badge/Badge.css",
  "shared/ui/FilterChip/FilterChip.css",
  "shared/ui/StatePill/StatePill.css",
  "shared/ui/TabBar/TabBar.css",
]);

// Every box-shadow is no shadow, one elevation token, the shared focus ring,
// or one of the explicitly whitelisted graphic/inset rings below.
const ELEVATION_SHADOW = /^var\(--elev-[\w-]+\)$/;
const FOCUS_RING_SHADOW = /^var\(--focus-ring\)$/;

// Graphic rings that are not surface lift: the Screen picture's own edge
// highlight and pressed control shadow, plus the avatar and member
// cutout/selection rings.
const GRAPHIC_SHADOWS = new Map<string, RegExp>([
  [
    ".screen__edge-scroll::after",
    /^0 0 0 1px color-mix\(in srgb, var\(--screen-ground\) 55%, transparent\)$/,
  ],
  [".screen__mode-btn--on", /^0 1px 2px color-mix\(in srgb, var\(--ink\) 14%, transparent\)$/],
  [".bav__dot", /^0 0 0 2px var\(--dot-cutout, var\(--sidebar\)\)$/],
  [".bpe__colour.is-selected", /^0 0 0 2px var\(--raised\), 0 0 0 3\.5px var\(--ink\)$/],
  [".member-pictures--pair > *", /^0 0 0 2px var\(--mp-ground\)$/],
]);

// Inset shadows are paint inside a picture, never surface lift: the Screen's
// inner picture edge (resting and held), and the phone keyboard row's inner
// top hairline. Each entry names the owning sheet, the exact selector, and the
// one allowed value, so no new inset shadow can pass by borrowing a selector.
const INSET_SHADOWS: readonly { path: string; selector: string; value: RegExp }[] = [
  {
    path: "pages/chat/ui/ScreenPanel.css",
    selector: ".screen__viewport",
    value: /^inset 0 0 0 1px color-mix\(in srgb, var\(--screen-ink\) 10%, transparent\)$/,
  },
  {
    path: "pages/chat/ui/ScreenPanel.css",
    selector: ".screen__viewport--active",
    value: /^inset 0 0 0 1px color-mix\(in srgb, var\(--screen-ink\) 30%, transparent\)$/,
  },
  {
    path: "pages/chat/ui/ScreenPanel.css",
    selector: ".screen__keys",
    value: /^inset 0 1px 0 var\(--line\)$/,
  },
];

function shadowFindings(entries: FlatRule[]): string[] {
  const findings: string[] = [];
  for (const entry of entries) {
    const focusVisible = entry.selectors.some((selector) => selector.includes(":focus-visible"));
    for (const declaration of entry.declarations) {
      if (declaration.prop !== "box-shadow") continue;
      const value = declaration.value.replace(/\s+/g, " ").trim();
      const where = `${entry.path}: ${entry.selectors.join(", ")} box-shadow: ${value}`;
      if (value === "none") continue;
      if (focusVisible) {
        // A keyboard stop draws the shared ring, never an elevation lift and
        // never an inset picture edge.
        if (value !== "var(--focus-ring)") findings.push(where);
        continue;
      }
      if (ELEVATION_SHADOW.test(value) || FOCUS_RING_SHADOW.test(value)) continue;
      if (
        entry.selectors.every((selector) => GRAPHIC_SHADOWS.get(selector)?.test(value) ?? false)
      ) {
        continue;
      }
      if (
        INSET_SHADOWS.some(
          (allowed) =>
            entry.path === allowed.path &&
            entry.selectors.every((selector) => selector === allowed.selector) &&
            allowed.value.test(value),
        )
      ) {
        continue;
      }
      findings.push(where);
    }
  }
  return findings;
}

function normalizedSelector(selector: string): string {
  return selector.trim().replace(/\s+/g, " ");
}

const S1_SPACING_TARGETS: {
  label: string;
  matches: (selector: string, media: string[]) => boolean;
  props: RegExp;
}[] = [
  // Only the board and preferences roles migrated in S1 are protected here;
  // untouched card padding and the legacy canceled spacing stay out of scope.
  {
    label: "board lane",
    matches: (selector) => targetsClass(selector, "board-lanes__lane"),
    props: /^gap$/,
  },
  {
    label: "board lanes",
    matches: (selector) => targetsClass(selector, "board-lanes__lanes"),
    props: /^gap$/,
  },
  {
    label: "board stack",
    matches: (selector) =>
      targetsClass(selector, "board-lanes__stack") &&
      !normalizedSelector(selector).includes(".board-lanes__canceled"),
    props: /^gap$/,
  },
  {
    label: "board card copy",
    matches: (selector) => targetsClass(selector, "board-lanes__card-copy"),
    props: /^gap$/,
  },
  {
    label: "board why and attachment margin",
    matches: (selector) =>
      targetsClass(selector, "board-lanes__why") ||
      targetsClass(selector, "board-lanes__attachment"),
    props: /^margin-top$/,
  },
  {
    label: "board card meta",
    matches: (selector) => targetsClass(selector, "board-lanes__card-meta"),
    props: /^(?:gap|margin-top)$/,
  },
  {
    label: "board lane title inset",
    matches: (selector) => targetsClass(selector, "board-lanes__lane-title"),
    props: /^padding(?:-.*)?$/,
  },
  {
    label: "board jump",
    matches: (selector) => targetsClass(selector, "board-lanes__jump"),
    props: /^(?:gap|padding(?:-.*)?)$/,
  },
  {
    label: "board jump button",
    matches: (selector) => {
      const normalized = normalizedSelector(selector);
      return (
        normalized.includes(".board-lanes__jump ") && /(?:^|\s)button(?::[^\s]+)?$/.test(normalized)
      );
    },
    props: /^(?:gap|padding(?:-.*)?)$/,
  },
  {
    label: "board stacked phone card gap",
    matches: (selector, media) =>
      normalizedSelector(selector).includes(".board-lanes--stacked") &&
      targetsClass(selector, "board-lanes__card") &&
      media.some((query) => /\(max-width:\s*900px\)/.test(query)),
    props: /^(?:gap|row-gap|column-gap)$/,
  },
  {
    label: "preferences stack",
    matches: (selector) => targetsClass(selector, "settings-section--preferences"),
    props: /^(?:gap|row-gap)$/,
  },
  {
    label: "preferences group boundary",
    matches: (selector) =>
      normalizedSelector(selector).includes(".settings-section--preferences") &&
      targetsClass(selector, "settings-group") &&
      normalizedSelector(selector).includes("+"),
    props: /^(?:margin-top|padding-top)$/,
  },
  {
    label: "preferences group copy",
    matches: (selector) =>
      normalizedSelector(selector).includes(".settings-section--preferences") &&
      (targetsClass(selector, "settings-group__title") ||
        targetsClass(selector, "settings-group__note")),
    props: /^margin(?:-(?:top|bottom))?$/,
  },
  {
    label: "settings nav",
    matches: (selector) => targetsClass(selector, "settings__nav"),
    props: /^(?:gap|row-gap|column-gap)$/,
  },
  {
    label: "settings nav group",
    matches: (selector) => targetsClass(selector, "settings__group"),
    props: /^(?:gap|margin-top)$/,
  },
  {
    label: "settings item inset",
    matches: (selector) => targetsClass(selector, "settings__item"),
    props: /^padding(?:-.*)?$/,
  },
];

const S2_GAP_PROPS = /^(?:gap|row-gap|column-gap)$/;

const S2_SPACING_TARGETS: {
  label: string;
  matches: (selector: string, media: string[]) => boolean;
  props: RegExp;
}[] = [
  // S2 migrates the linear menu, standard fields/forms, and the dialog gaps.
  // Special shells (the roster launcher, auth's compact form, settings' own
  // dialog chrome) stay outside this list. DialogShell body overrides
  // `.process-dialog__body` (dense terminal chrome) and
  // `.credential-dialog__body` (a secure credential form with its own 14px
  // rhythm) are explicit opt-outs, not accidental gaps; `.dialog__stack` is a
  // standard stacked body and stays in scope.
  {
    label: "action menu",
    matches: (selector) => targetsRole(selector, "action-menu"),
    props: /^(?:gap|row-gap|column-gap|padding(?:-.*)?)$/,
  },
  {
    label: "action menu head",
    matches: (selector) => targetsRole(selector, "action-menu__head"),
    props: /^(?:gap|row-gap|column-gap|margin-bottom|padding(?:-.*)?)$/,
  },
  {
    label: "action menu separator",
    matches: (selector) => targetsRole(selector, "action-menu__sep"),
    props: /^margin(?:-.*)?$/,
  },
  {
    label: "action menu item",
    matches: (selector) => targetsRole(selector, "action-menu__item"),
    props: /^(?:gap|row-gap|column-gap|padding(?:-.*)?)$/,
  },
  {
    label: "field",
    matches: (selector) =>
      targetsRole(selector, "field") && !/\.auth(?:\b|[-_])/.test(normalizedSelector(selector)),
    props: S2_GAP_PROPS,
  },
  {
    label: "form",
    matches: (selector) =>
      targetsRole(selector, "form") && !/\.auth(?:\b|[-_])/.test(normalizedSelector(selector)),
    props: S2_GAP_PROPS,
  },
  {
    label: "panel form",
    matches: (selector) => targetsRole(selector, "panel__form"),
    props: S2_GAP_PROPS,
  },
  {
    label: "field row",
    matches: (selector) => targetsRole(selector, "field-row"),
    props: S2_GAP_PROPS,
  },
  {
    label: "vault fieldset",
    matches: (selector) =>
      targetsClass(selector, "vault-bots") || targetsClass(selector, "vault-replace__optional"),
    props: S2_GAP_PROPS,
  },
  {
    label: "dialog stack body",
    matches: (selector) => targetsRole(selector, "dialog__stack"),
    props: S2_GAP_PROPS,
  },
  {
    label: "dialog body gap",
    matches: (selector) => targetsRole(selector, "dialog__body"),
    props: S2_GAP_PROPS,
  },
  {
    label: "dialog head gap",
    matches: (selector) => targetsRole(selector, "dialog__head") && !selector.includes(".settings"),
    props: S2_GAP_PROPS,
  },
  {
    label: "dialog foot gap",
    matches: (selector) => targetsRole(selector, "dialog__foot"),
    props: S2_GAP_PROPS,
  },
];

const S3_SPACING_TARGETS: {
  label: string;
  matches: (selector: string, media: string[]) => boolean;
  props: RegExp;
}[] = [
  // S3 owns the conversation stream, its time groups, bubbles, and the
  // composer rows; card internals, author-line actions, Thread width, and
  // Markdown typography stay outside these roles.
  {
    label: "chat row",
    matches: (selector) => targetsRole(selector, "chat-row"),
    props: /^margin-top$/,
  },
  {
    label: "chat approval",
    matches: (selector) => targetsRole(selector, "approval") && selector.includes(".chat__stream"),
    props: /^margin-top$/,
  },
  {
    label: "chat activity",
    matches: (selector) =>
      targetsRole(selector, "activity") &&
      (selector.includes(".chat__stream") || selector.includes(".chat-row--bot")),
    props: /^margin-top$/,
  },
  {
    label: "chat turn",
    matches: (selector) => targetsRole(selector, "chat__turn"),
    props: S2_GAP_PROPS,
  },
  {
    label: "chat body",
    matches: (selector) => targetsRole(selector, "chat__body"),
    props: S2_GAP_PROPS,
  },
  {
    label: "chat bubble row",
    matches: (selector) => targetsRole(selector, "chat__bubble-row"),
    props: S2_GAP_PROPS,
  },
  {
    label: "chat bubble",
    matches: (selector) => targetsRole(selector, "chat__bubble"),
    props: /^padding(?:-.*)?$/,
  },
  {
    label: "chat day and time",
    matches: (selector) =>
      targetsRole(selector, "chat__day") || targetsRole(selector, "chat__time"),
    props: /^margin(?:-.*)?$/,
  },
  {
    label: "composer reply",
    matches: (selector) => targetsRole(selector, "composer__reply"),
    props: /^(?:gap|row-gap|column-gap|margin(?:-.*)?)$/,
  },
  {
    label: "attachment",
    matches: (selector) => targetsRole(selector, "attachment"),
    props: /^(?:gap|row-gap|column-gap|margin(?:-.*)?)$/,
  },
  {
    label: "composer status",
    matches: (selector) => targetsRole(selector, "composer__status"),
    props: /^(?:gap|row-gap|column-gap|margin(?:-.*)?)$/,
  },
  {
    label: "composer queue and pending",
    matches: (selector) =>
      targetsRole(selector, "composer__queue") || targetsRole(selector, "composer__pending"),
    props: /^margin(?:-.*)?$/,
  },
  {
    label: "composer pill",
    matches: (selector) => targetsRole(selector, "composer__pill"),
    props: S2_GAP_PROPS,
  },
  {
    label: "composer field",
    matches: (selector) => targetsRole(selector, "composer__field"),
    props: S2_GAP_PROPS,
  },
];

const MIGRATED_SPACING_TARGETS = [
  ...S1_SPACING_TARGETS,
  ...S2_SPACING_TARGETS,
  ...S3_SPACING_TARGETS,
];

function migratedSpacingFindings(entries: FlatRule[]): string[] {
  const findings = new Set<string>();
  for (const entry of entries) {
    for (const target of MIGRATED_SPACING_TARGETS) {
      if (!entry.selectors.some((selector) => target.matches(selector, entry.media))) continue;
      for (const declaration of entry.declarations) {
        if (!target.props.test(declaration.prop)) continue;
        if (spacingValueIsTokenized(declaration.value, declaration.prop)) continue;
        findings.add(
          `${entry.path}: ${entry.selectors.join(", ")} ${declaration.prop}: ${declaration.value}`,
        );
      }
    }
  }
  return [...findings];
}

function horizontalBoxValues(value: string): string[] {
  const parts = cssValueParts(value);
  if (parts.length === 1) return [parts[0] ?? ""];
  if (parts.length === 2 || parts.length === 3) return [parts[1] ?? ""];
  if (parts.length === 4) return [parts[1] ?? "", parts[3] ?? ""];
  return [];
}

// The standard dialog shares one horizontal inset token across head, body,
// and foot at both breakpoints; the roster create footer only tightens its
// horizontal padding to the same track. Settings owns its own dialog chrome.
function dialogInlineInsetFindings(entries: FlatRule[]): string[] {
  const findings: string[] = [];
  const exactInset = /^var\(\s*--inset-dialog-inline\s*\)$/;
  const surface = (selector: string): boolean =>
    !selector.includes(".settings") &&
    (targetsRole(selector, "dialog__head") ||
      targetsRole(selector, "dialog__body") ||
      targetsRole(selector, "dialog__foot") ||
      targetsClass(selector, "roster-create__foot"));
  for (const entry of entries) {
    if (!entry.selectors.some(surface)) continue;
    for (const declaration of entry.declarations) {
      let values: string[];
      if (declaration.prop === "padding") {
        values = horizontalBoxValues(declaration.value);
      } else if (
        declaration.prop === "padding-inline" ||
        declaration.prop === "padding-inline-start" ||
        declaration.prop === "padding-inline-end" ||
        declaration.prop === "padding-left" ||
        declaration.prop === "padding-right"
      ) {
        values = declaration.value.trim().split(/\s+/);
      } else {
        continue;
      }
      for (const value of values) {
        if (exactInset.test(value)) continue;
        findings.push(
          `${entry.path}: ${entry.selectors.join(", ")} ${declaration.prop}: ${declaration.value}`,
        );
        break;
      }
    }
  }
  return findings;
}

describe("the stylesheet invariants", () => {
  it("keeps the relationship spacing scale on the shared four-pixel tokens", () => {
    expect(relationshipTokenFindings(flat)).toEqual([]);
  });

  it("keeps the S2 inset tokens on the four-pixel scale with a phone dialog override", () => {
    expect(insetTokenFindings(flat)).toEqual([]);
    const tokens = `
      @layer tokens {
        :root {
          --sp-1: 4px;
          --sp-2: 8px;
          --sp-4: 16px;
          --sp-5: 20px;
          --inset-menu: 6px;
          --inset-dialog-inline: var(--sp-4);
          --inset-bogus: var(--sp-2);
        }
        @media (max-width: 900px) {
          :root { --inset-dialog-inline: var(--sp-5); }
        }
      }
    `;
    const findings = insetTokenFindings(fixtureEntries(tokens));
    expect(findings.some((finding) => finding.includes("unknown inset token --inset-bogus"))).toBe(
      true,
    );
    expect(findings.some((finding) => finding.includes("--inset-menu must read --sp-*"))).toBe(
      true,
    );
    expect(
      findings.some((finding) => finding.includes("--inset-menu must resolve to 4px, got 6px")),
    ).toBe(true);
    expect(
      findings.some(
        (finding) =>
          finding.includes("(max-width: 900px)") &&
          finding.includes("--inset-dialog-inline must resolve to 16px, got 20px"),
      ),
    ).toBe(true);
  });

  it("rejects bare spacing, off-grid values, and relationship alias cycles", () => {
    const tokens = `
      @layer tokens {
        :root {
          --sp-1: 4px;
          --sp-2: 8px;
          --sp-3: 12px;
          --sp-4: 16px;
          --sp-6: 24px;
          --gap-bogus: var(--sp-3);
          --gap-detail: var(--gap-cluster);
          --gap-cluster: var(--gap-detail);
          --gap-item: var(--sp-3);
          --gap-group: var(--sp-4);
          --gap-section: var(--sp-6);
        }
        @media (max-width: 900px) {
          :root { --gap-section: 20px; }
        }
      }
    `;
    const tokenFindings = relationshipTokenFindings(fixtureEntries(tokens));
    expect(tokenFindings.some((finding) => finding.includes("alias cycle"))).toBe(true);
    expect(tokenFindings.some((finding) => finding.includes("(max-width: 900px)"))).toBe(true);
    expect(
      tokenFindings.some((finding) => finding.includes("unknown relationship token --gap-bogus")),
    ).toBe(true);

    const spacing = `
      @layer primitives {
        .board-lanes__lane { gap: 6px; }
        .board-lanes__card-copy { gap: 8px; }
        .board-lanes__card-meta { gap: var(--sp-2); margin-top: var(--gap-cluster); }
        .board-lanes__why { margin-top: var(--gap-bogus); }
      }
    `;
    const matchesFixture = (selector: string) =>
      /\.(?:board-lanes__lane|board-lanes__card-copy|board-lanes__card-meta|board-lanes__why)\b/.test(
        selector,
      );
    expect(relationshipSpacingFindings(fixtureEntries(spacing), matchesFixture)).toEqual([
      "fixture.css: .board-lanes__lane gap: 6px",
      "fixture.css: .board-lanes__card-copy gap: 8px",
      "fixture.css: .board-lanes__card-meta gap: var(--sp-2)",
      "fixture.css: .board-lanes__why margin-top: var(--gap-bogus)",
    ]);
  });

  it("keeps migrated S1 and S2 spacing roles tokenized and rejects off-grid values", () => {
    expect(migratedSpacingFindings(flat)).toEqual([]);
    const spacing = `
      @layer primitives {
        .action-menu { gap: 2px; column-gap: 2px; padding: 5px; }
        .action-menu__head { gap: var(--gap-detail); row-gap: 2px; padding: 8px 10px; margin-bottom: 4px; }
        .action-menu__item { gap: var(--gap-bogus); column-gap: 10px; padding: var(--sp-1) var(--inset-menu); }
        .field { gap: 6px; row-gap: 8px; }
        .field-row { gap: var(--gap-item); }
        .auth .field { gap: 6px; }
        .form--compact { gap: 6px; }
        .panel__form--dense { gap: 8px; }
        .action-menu__item--danger { padding: 4px 10px; }
        .field-row--action { column-gap: 10px; }
        .dialog__stack { gap: 2px; }
        .dialog__head { gap: var(--sp-4); }
        .auth .form { gap: var(--sp-3); }
        .roster__launcher { gap: 4px; padding: 6px; }
        .process-dialog__body { padding: 12px 16px 16px; gap: 8px; }
        .credential-dialog__body { gap: 14px; }
      }
    `;
    expect(migratedSpacingFindings(fixtureEntries(spacing))).toEqual([
      "fixture.css: .action-menu gap: 2px",
      "fixture.css: .action-menu column-gap: 2px",
      "fixture.css: .action-menu padding: 5px",
      "fixture.css: .action-menu__head row-gap: 2px",
      "fixture.css: .action-menu__head padding: 8px 10px",
      "fixture.css: .action-menu__head margin-bottom: 4px",
      "fixture.css: .action-menu__item gap: var(--gap-bogus)",
      "fixture.css: .action-menu__item column-gap: 10px",
      "fixture.css: .field gap: 6px",
      "fixture.css: .field row-gap: 8px",
      "fixture.css: .form--compact gap: 6px",
      "fixture.css: .panel__form--dense gap: 8px",
      "fixture.css: .action-menu__item--danger padding: 4px 10px",
      "fixture.css: .field-row--action column-gap: 10px",
      "fixture.css: .dialog__stack gap: 2px",
      "fixture.css: .dialog__head gap: var(--sp-4)",
    ]);
  });

  it("shares one inline dialog inset token across head, body, foot, and roster footer", () => {
    expect(dialogInlineInsetFindings(flat)).toEqual([]);
    const spacing = `
      @layer primitives {
        .dialog__head { padding: 8px var(--inset-dialog-inline); }
        .dialog__body { padding: 12px 16px; }
        .dialog__foot { padding-inline: 16px; }
        .dialog__head { padding-inline-start: 12px; }
        .dialog__foot { padding-inline-end: 16px; }
        .settings > .dialog__head { padding: 0 var(--sp-5); }
        .roster-create__foot { padding: var(--sp-3) var(--sp-5) calc(var(--sp-4) + var(--safe-bottom)); }
        .process-dialog__body { padding: 12px 16px 16px; }
      }
    `;
    expect(dialogInlineInsetFindings(fixtureEntries(spacing))).toEqual([
      "fixture.css: .dialog__body padding: 12px 16px",
      "fixture.css: .dialog__foot padding-inline: 16px",
      "fixture.css: .dialog__head padding-inline-start: 12px",
      "fixture.css: .dialog__foot padding-inline-end: 16px",
      "fixture.css: .roster-create__foot padding: var(--sp-3) var(--sp-5) calc(var(--sp-4) + var(--safe-bottom))",
    ]);
  });

  it("keeps S3 chat and composer spacing roles tokenized and rejects off-grid values", () => {
    expect(migratedSpacingFindings(flat)).toEqual([]);
    const spacing = `
      @layer primitives {
        .chat-row, .chat__stream > .approval { margin-top: 16px; }
        .chat__stream > .activity { margin-top: 12px; }
        .chat-row--bot + .activity { margin-top: 4px; }
        .chat-row--bot + .chat-row--bot { margin-top: 4px; }
        .chat-row--bot.chat-row--card + .chat-row--bot { margin-top: 12px; }
        .chat-row--bot + .chat-row--bot.chat-row--author-change { margin-top: var(--gap-group); }
        .chat__day, .chat__time { margin: 8px 0 6px; }
        .chat__bubble { padding: 10px 16px; }
        .chat__bubble-row { gap: 6px; }
        .chat__bubble-row { column-gap: 2px; }
        .chat__turn { gap: 2px; }
        .chat__body { gap: 8px; }
        @media (max-width: 900px) {
          .chat__bubble { padding: 9px 14px; }
        }
        .composer__reply { gap: var(--sp-2); margin: 0 var(--sp-1) var(--gap-cluster); }
        .composer__reply { row-gap: 2px; }
        .attachment { margin: 0 4px 6px; }
        .composer__status { margin: 0 6px 6px; gap: 8px; }
        .composer__status .composer__pending, .composer__queue { margin: 0 6px 6px; }
        .composer__pill { gap: 6px; }
        .composer__pill--wide { column-gap: 2px; }
        .composer__field { gap: 4px; }
      }
    `;
    expect(migratedSpacingFindings(fixtureEntries(spacing))).toEqual([
      "fixture.css: .chat-row, .chat__stream > .approval margin-top: 16px",
      "fixture.css: .chat__stream > .activity margin-top: 12px",
      "fixture.css: .chat-row--bot + .activity margin-top: 4px",
      "fixture.css: .chat-row--bot + .chat-row--bot margin-top: 4px",
      "fixture.css: .chat-row--bot.chat-row--card + .chat-row--bot margin-top: 12px",
      "fixture.css: .chat__day, .chat__time margin: 8px 0 6px",
      "fixture.css: .chat__bubble padding: 10px 16px",
      "fixture.css: .chat__bubble-row gap: 6px",
      "fixture.css: .chat__bubble-row column-gap: 2px",
      "fixture.css: .chat__turn gap: 2px",
      "fixture.css: .chat__body gap: 8px",
      "fixture.css: .chat__bubble padding: 9px 14px",
      "fixture.css: .composer__reply gap: var(--sp-2)",
      "fixture.css: .composer__reply margin: 0 var(--sp-1) var(--gap-cluster)",
      "fixture.css: .composer__reply row-gap: 2px",
      "fixture.css: .attachment margin: 0 4px 6px",
      "fixture.css: .composer__status margin: 0 6px 6px",
      "fixture.css: .composer__status gap: 8px",
      "fixture.css: .composer__status .composer__pending, .composer__queue margin: 0 6px 6px",
      "fixture.css: .composer__pill gap: 6px",
      "fixture.css: .composer__pill--wide column-gap: 2px",
      "fixture.css: .composer__field gap: 4px",
    ]);
  });

  it("keeps the page gutter at 24px desktop and 16px phone", () => {
    expect(gutterTokenFindings(flat)).toEqual([]);
    const tokens = `
      @layer tokens {
        :root {
          --gutter-page: 22px;
          --gutter-bogus: 12px;
        }
        @media (max-width: 900px) {
          :root { --gutter-page: 14px; }
        }
      }
    `;
    const findings = gutterTokenFindings(fixtureEntries(tokens));
    expect(
      findings.some((finding) => finding.includes("unknown gutter token --gutter-bogus")),
    ).toBe(true);
    expect(
      findings.some((finding) =>
        finding.includes("base: --gutter-page must resolve to 24px, got 22px"),
      ),
    ).toBe(true);
    expect(
      findings.some(
        (finding) =>
          finding.includes("(max-width: 900px)") &&
          finding.includes("--gutter-page must resolve to 16px, got 14px"),
      ),
    ).toBe(true);
  });

  it("keeps standard page headers and notices on the page gutter axis", () => {
    expect(pageGutterFindings(flat)).toEqual([]);
    const spacing = `
      @layer primitives {
        .page__head { padding: 8px var(--gutter-page); }
        .page__head { padding-inline: 20px; }
        .page__head--inline { padding: 0 0 var(--sp-3); }
        .page__error { margin: var(--sp-4) var(--gutter-page) 0; }
        .page__note { margin: 8px 14px 0; }
        @media (max-width: 900px) {
          .page__head:not(.page__head--inline) { padding-inline: 12px; }
        }
        .page__error { margin-inline-start: 22px; }
        .run-details__head { padding: 8px calc(var(--gutter-page) + var(--safe-right)) 8px calc(var(--gutter-page) + var(--safe-left)); }
        .bot-panel__head { padding: 0 max(var(--gutter-page), calc((100% - 642px) / 2)); }
        .automations-page__head { padding-block: 8px 6px; }
        .page-viewer__head { padding: 8px 20px; }
        .run-details__head { padding-inline: 14px; }
        .board-view__detailpane:not(.board-view__detailpane--docked) .board-thread .page__head { padding-inline: 0; }
        .board-view__detailpane--docked .board-thread .page__head { padding-inline: var(--sp-5); }
        .board-view__detailpane:not(.board-view__detailpane--docked) .board-thread .page__head { padding-inline: 20px; }
        @media (max-width: 900px) {
          .board-view__detailpane:not(.board-view__detailpane--docked) .board-thread .page__head { padding-inline: var(--gutter-page); }
          .board-view__detailpane:not(.board-view__detailpane--docked) .board-thread .page__head { padding-inline: var(--sp-4); }
        }
      }
    `;
    expect(pageGutterFindings(fixtureEntries(spacing))).toEqual([
      "fixture.css: .page__head padding-inline: 20px",
      "fixture.css: .page__note margin: 8px 14px 0",
      "fixture.css: .page__head:not(.page__head--inline) padding-inline: 12px",
      "fixture.css: .page__error margin-inline-start: 22px",
      "fixture.css: .run-details__head padding-inline: 14px",
      "fixture.css: .board-view__detailpane:not(.board-view__detailpane--docked) .board-thread .page__head padding-inline: 20px",
      "fixture.css: .board-view__detailpane:not(.board-view__detailpane--docked) .board-thread .page__head padding-inline: var(--sp-4)",
    ]);
  });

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

  it("draws every box-shadow from an elevation, focus ring, or whitelisted ring", () => {
    expect(shadowFindings(flat)).toEqual([]);

    // An arbitrary inset, a focus ring drawn as an inset, an elevation on a
    // focus stop, or an extra shadow layer must all be reported: the inset
    // whitelist is exact, not a prefix.
    const fixture = fixtureEntries(`
      @layer primitives {
        .probe-inset { box-shadow: inset 0 0 10px red; }
        .probe-focus-inset:focus-visible { box-shadow: inset 0 0 10px red; }
        .probe-focus-elevation:focus-visible { box-shadow: var(--elev-card); }
        .probe-focus-ring:focus-visible { box-shadow: var(--focus-ring); }
        .probe-focus-none:focus-visible { box-shadow: none; }
        .probe-elevation { box-shadow: var(--elev-card); }
        .probe-multi { box-shadow: var(--elev-card), 0 0 0 1px red; }
        .probe-arbitrary { box-shadow: 0 0 10px red; }
      }
    `);
    expect(shadowFindings(fixture)).toEqual([
      "fixture.css: .probe-inset box-shadow: inset 0 0 10px red",
      "fixture.css: .probe-focus-inset:focus-visible box-shadow: inset 0 0 10px red",
      "fixture.css: .probe-focus-elevation:focus-visible box-shadow: var(--elev-card)",
      "fixture.css: .probe-multi box-shadow: var(--elev-card), 0 0 0 1px red",
      "fixture.css: .probe-arbitrary box-shadow: 0 0 10px red",
    ]);
  });

  it("retires every shadow-named token", () => {
    for (const selector of [":root", ':root[data-theme="dark"]']) {
      const tokens = customProps(selector);
      const retired = Object.keys(tokens).filter((name) => name.includes("shadow"));
      expect(retired, selector).toEqual([]);
    }
    for (const sheet of sheets) {
      expect(sheet.css, `${sheet.path} names a retired shadow token`).not.toMatch(
        /--[a-z0-9-]*shadow[a-z0-9-]*/,
      );
    }
  });

  it("times every transition through the duration tokens", () => {
    // Animations keep their own timing; a transition uses the two-step motion
    // scale so hover and state changes feel the same everywhere.
    const findings: string[] = [];
    for (const sheet of sheets) {
      sheet.root.walkDecls((declaration) => {
        if (!/^(?:transition|transition-duration)$/.test(declaration.prop)) return;
        const value = declaration.value.trim();
        if (value === "none") return;
        // The reduced-motion stop in reset.css removes motion rather than
        // choosing a duration; it stays a literal.
        if (
          sheet.path === "shared/styles/reset.css" &&
          declaration.important &&
          value === "0.01ms"
        ) {
          return;
        }
        if (/\b\d*\.?\d+m?s\b/.test(value)) {
          findings.push(`${sheet.path}: ${declaration.prop}: ${declaration.value}`);
          return;
        }
        if (!/var\(--dur-(?:fast|base)\)/.test(value)) {
          findings.push(
            `${sheet.path}: ${declaration.prop}: ${declaration.value} (no duration token)`,
          );
          return;
        }
        for (const match of value.matchAll(/var\((--dur-[\w-]+)\)/g)) {
          if (!["--dur-fast", "--dur-base"].includes(match[1] ?? "")) {
            findings.push(
              `${sheet.path}: ${declaration.prop}: ${declaration.value} (unknown duration)`,
            );
          }
        }
      });
    }
    expect(findings).toEqual([]);
  });

  it("takes letter spacing from the tracking scale except mono code display", () => {
    // The four tracking tokens close to zero in Chinese, so a literal would
    // escape that override. Only monospace verification codes keep their
    // spacing: the reader compares their glyphs one at a time.
    const MONO_CODE_CLASSES = new Set([
      "phone-connect__code",
      "connect__code",
      "terminal-approval__code",
      "terminal-approval__input",
      "host__code",
    ]);
    const findings: string[] = [];
    for (const entry of flat) {
      const monoFamily = entry.declarations.some(
        (declaration) =>
          declaration.prop === "font-family" &&
          declaration.value.replace(/\s+/g, " ").trim() === "var(--font-mono)",
      );
      const codeSelector = entry.selectors.some((selector) =>
        targetClasses(selector).some((name) => MONO_CODE_CLASSES.has(name)),
      );
      for (const declaration of entry.declarations) {
        if (declaration.prop !== "letter-spacing") continue;
        const value = declaration.value.trim();
        if (/^(?:0|normal|inherit)$/.test(value)) continue;
        if (/^var\(--tracking-(?:tight|heading|display|label)\)$/.test(value)) continue;
        if (monoFamily || codeSelector) continue;
        findings.push(`${entry.path}: ${entry.selectors.join(", ")} letter-spacing: ${value}`);
      }
    }
    expect(findings).toEqual([]);

    // Chinese closes the whole scale in the last layer, so no page rule can
    // reopen the gaps without naming a tracking token.
    const chineseTracking = Object.fromEntries(
      flat
        .filter(
          (entry) =>
            entry.path === "shared/styles/overrides.css" &&
            entry.layer === "overrides" &&
            entry.selectors.includes('html[lang="zh-CN"]'),
        )
        .flatMap((entry) =>
          entry.declarations
            .filter((declaration) => declaration.prop.startsWith("--tracking-"))
            .map((declaration): [string, string] => [declaration.prop, declaration.value.trim()]),
        ),
    );
    expect(chineseTracking).toEqual({
      "--tracking-tight": "0",
      "--tracking-heading": "0",
      "--tracking-display": "0",
      "--tracking-label": "0",
    });
  });

  it("keeps font weight on the 400/500/600 scale", () => {
    // The bundled Chinese face carries 400; intermediate weights would be
    // synthesized by the browser and blur the hierarchy.
    const findings: string[] = [];
    for (const entry of flat) {
      for (const declaration of entry.declarations) {
        if (declaration.prop !== "font-weight") continue;
        const value = declaration.value.trim();
        if (value === "450" || value === "550") {
          findings.push(`${entry.path}: ${entry.selectors.join(", ")} font-weight: ${value}`);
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

    // A private badge or status pill may not invent its own size or clone the
    // primitive's shell: that is how thirteen chip shapes grew back after the
    // last pass. Only the sheets named in BADGE_SHELL_OWNERS own the shell;
    // controls that are not badges (the chat header's pills, the composer's
    // field) are listed above.
    const findings: string[] = [];
    for (const entry of flat) {
      if (BADGE_SHELL_OWNERS.has(entry.path)) continue;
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

  it("keeps mobile form inputs at >= 16px and phone primary controls at >= 40px", () => {
    // Phone viewports raise the control tokens inside their media block, so the
    // floor is read from the phone token table rather than the desktop one.
    const tokens = customProps(":root");
    const phoneTokens = { ...tokens };
    for (const entry of flat) {
      if (!entry.media.some((m) => /\(max-width:\s*(?:900|560|360)px\)/.test(m))) continue;
      if (!entry.selectors.includes(":root")) continue;
      for (const decl of entry.declarations) {
        if (decl.prop.startsWith("--")) phoneTokens[decl.prop] = decl.value;
      }
    }
    const parsePx = (value: string): number | null => {
      const match = resolved(value, phoneTokens).match(/^(\d*\.?\d+)px$/);
      return match ? Number(match[1]) : null;
    };
    const isMobileMedia = (rule: FlatRule): boolean =>
      rule.media.some((m) => /\(max-width:\s*(?:900|560|360)px\)/.test(m));

    // Check both that a mobile rule sets the floor AND that no mobile rule in
    // any stylesheet or higher @layer overrides it below the floor.
    for (const selector of [
      ".input",
      ".input.mono",
      ".input--sm",
      ".locale-switch__select",
      ".composer__input",
    ]) {
      const sizes: { where: string; px: number }[] = [];
      for (const entry of flat) {
        if (!isMobileMedia(entry) || !entry.selectors.includes(selector)) continue;
        for (const decl of entry.declarations) {
          if (decl.prop !== "font-size") continue;
          const px = parsePx(decl.value);
          if (px !== null) sizes.push({ where: `${entry.path} (${entry.layer ?? "none"})`, px });
        }
      }
      expect(sizes.length, `${selector} establishes a mobile font-size`).toBeGreaterThan(0);
      for (const { where, px } of sizes) {
        expect(px, `${selector} in ${where} prevents iOS focus zoom`).toBeGreaterThanOrEqual(16);
      }
    }

    for (const selector of [".btn", ".btn--icon-only", ".link-btn", ".locale-switch", ".switch"]) {
      const heights: { where: string; prop: string; px: number }[] = [];
      for (const entry of flat) {
        if (!isMobileMedia(entry) || !entry.selectors.includes(selector)) continue;
        for (const decl of entry.declarations) {
          if (decl.prop !== "min-height" && decl.prop !== "height") continue;
          const px = parsePx(decl.value);
          if (px !== null) {
            heights.push({
              where: `${entry.path} (${entry.layer ?? "none"})`,
              prop: decl.prop,
              px,
            });
          }
        }
      }
      expect(heights.length, `${selector} establishes a mobile touch height`).toBeGreaterThan(0);
      for (const { where, prop, px } of heights) {
        expect(px, `${selector} ${prop} in ${where} meets 40px touch floor`).toBeGreaterThanOrEqual(
          40,
        );
      }
    }

    // Square icon-only buttons must also meet the 40px horizontal touch floor.
    const iconWidths: { where: string; px: number }[] = [];
    for (const entry of flat) {
      if (!isMobileMedia(entry) || !entry.selectors.includes(".btn--icon-only")) continue;
      for (const decl of entry.declarations) {
        if (decl.prop !== "min-width" && decl.prop !== "width") continue;
        const px = parsePx(decl.value);
        if (px !== null) iconWidths.push({ where: `${entry.path} (${entry.layer ?? "none"})`, px });
      }
    }
    expect(iconWidths.length, ".btn--icon-only establishes mobile touch width").toBeGreaterThan(0);
    for (const { where, px } of iconWidths) {
      expect(px, `.btn--icon-only width in ${where} meets 40px touch floor`).toBeGreaterThanOrEqual(
        40,
      );
    }
  });

  it("keeps the room action, Bot picture edit, and launcher clear on the phone touch floor", () => {
    // These controls sit outside the shared primitives, so their own selectors
    // carry the phone floor: their base token declarations resolve through the
    // phone token table, and no later phone rule may shrink them again.
    const tokens = customProps(":root");
    const phoneTokens = { ...tokens };
    for (const entry of flat) {
      if (!entry.media.some((m) => /\(max-width:\s*(?:900|560|360)px\)/.test(m))) continue;
      if (!entry.selectors.includes(":root")) continue;
      for (const decl of entry.declarations) {
        if (decl.prop.startsWith("--")) phoneTokens[decl.prop] = decl.value;
      }
    }
    const parsePx = (value: string): number | null => {
      const match = resolved(value, phoneTokens).match(/^(\d*\.?\d+)px$/);
      return match ? Number(match[1]) : null;
    };
    const targets: {
      name: string;
      classes: string[];
      properties: RegExp;
      required: string[];
    }[] = [
      {
        name: ".bot-settings__edit-picture",
        classes: ["bot-settings__edit-picture"],
        properties: /^(?:min-|max-)?(?:width|height)$/,
        required: ["width", "height"],
      },
      {
        name: ".screen__action",
        classes: ["screen__action"],
        properties: /^(?:min-|max-)?height$/,
        required: ["min-height"],
      },
      {
        name: ".desktop__clear",
        classes: ["desktop__clear"],
        properties: /^(?:min-|max-)?(?:width|height)$/,
        required: ["width", "height"],
      },
    ];
    for (const target of targets) {
      const declarations: { where: string; prop: string; px: number }[] = [];
      for (const entry of flat) {
        if (
          !entry.selectors.some((selector) =>
            target.classes.some((name) => targetsClass(selector, name)),
          )
        ) {
          continue;
        }
        for (const decl of entry.declarations) {
          if (!target.properties.test(decl.prop)) continue;
          const px = parsePx(decl.value);
          if (px !== null) {
            declarations.push({
              where: `${entry.path} (${entry.layer ?? "none"})`,
              prop: decl.prop,
              px,
            });
          }
        }
      }
      for (const prop of target.required) {
        expect(
          declarations.some((decl) => decl.prop === prop),
          `${target.name} declares a phone ${prop}`,
        ).toBe(true);
      }
      for (const { where, prop, px } of declarations) {
        expect(
          px,
          `${target.name} ${prop} in ${where} meets the 40px touch floor`,
        ).toBeGreaterThanOrEqual(40);
      }
    }
  });
});
