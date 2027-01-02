// The structural invariants the design system promises, checked against the
// CSS AST rather than a browser: one token table behind every var(), one
// elevation choice per selector, the type floor, one set of primitive heights,
// and one declared layer for every top-level rule.
import type { AtRule, Declaration, Node as PostcssNode } from "postcss";
import { describe, expect, it } from "vitest";
import {
  WELCOME_DIE_SPRITE_PX,
  WELCOME_DIE_TOP_REACH,
} from "@/pages/desktop-launcher/ui/welcomeMotion";
import {
  customProps,
  declValue,
  type FlatRule,
  findFlatRules,
  findRules,
  flatten,
  parseSheet,
  readAllSheets,
  type Sheet,
} from "@/test/cssAudit";
import {
  evaluate,
  evaluateFragments,
  type JsxElement,
  jsxElements,
  objectProperties,
  readProduction,
  stringPieces,
  type TsxFile,
  UNKNOWN_TEXT,
} from "@/test/tsxAudit";

const sheets = readAllSheets();
const flat: FlatRule[] = sheets.flatMap((sheet) => flatten(sheet));

const VAR_READ = /var\(\s*(--[\w-]+)\s*([,)])/g;

// Only the two base token blocks declare a value the whole client may read.
const GLOBAL_SCOPES = new Set([":root", ':root[data-theme="dark"]']);

// Properties set outside the token table by the runtime or by a parent
// surface: the viewport observer writes --viewport-height on the document
// element; ChatView sets --chat-gutter and --chat-read on .chat for the
// stream's descendants;
// the avatar's cut-out ring is shared between Roster and ChatView contexts.
const SHARED_CUSTOM_PROPS = new Set([
  "--bot-row-mark",
  "--chat-gap",
  "--chat-gutter",
  "--chat-read",
  "--dot-cutout",
  "--md-ref-bot-ink",
  "--viewport-height",
  "--viewport-top",
  "--workspace-pane-width",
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

function fixtureEntries(css: string, path = "fixture.css"): FlatRule[] {
  const sheet: Sheet = parseSheet(path, css);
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
  "automation__status",
  "automation__outcome",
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
  "shared/ui/Badge/Badge.css",
  "shared/ui/FilterChip/FilterChip.css",
  "shared/ui/TabBar/TabBar.css",
]);

// Every box-shadow is no shadow, one elevation token, the shared focus ring,
// or one of the explicitly whitelisted graphic/inset rings below.
const ELEVATION_SHADOW = /^var\((--elev-[\w-]+)\)$/;
const FOCUS_RING_SHADOW = /^var\(--focus-ring\)$/;

// Graphic rings that are not surface lift: the Screen picture's own edge
// highlight and pressed control shadow, the avatar cutout ring, and the
// member/colour selection rings. Each entry names the owning sheet, the exact
// selector, and the one allowed value, so a ring cannot be borrowed by another
// sheet or grow an extra layer.
const GRAPHIC_SHADOWS: readonly { path: string; selector: string; value: RegExp }[] = [
  {
    path: "pages/chat/ui/ScreenPanel.css",
    selector: ".screen__edge-scroll::after",
    value: /^0 0 0 1px color-mix\(in srgb, var\(--screen-ground\) 55%, transparent\)$/,
  },
  {
    path: "pages/chat/ui/ScreenPanel.css",
    selector: ".screen__mode-btn--on",
    value: /^0 1px 2px color-mix\(in srgb, var\(--ink\) 14%, transparent\)$/,
  },
  {
    path: "entities/bot/ui/BotAvatar/BotAvatar.css",
    selector: ".bav__dot",
    value: /^0 0 0 2px var\(--dot-cutout, var\(--sidebar\)\)$/,
  },
  {
    path: "entities/bot/ui/BotAvatar/BotAvatar.css",
    selector: ".bpe__colour.is-selected",
    value: /^0 0 0 2px var\(--raised\), 0 0 0 3\.5px var\(--ink\)$/,
  },
  {
    path: "entities/bot/ui/MemberPictures/MemberPictures.css",
    selector: ".member-pictures--pair > *",
    value: /^0 0 0 2px var\(--mp-ground\)$/,
  },
  {
    path: "pages/chat/ui/chat/MessageTimeline.css",
    selector:
      ".chat__stream--group .msg-links--root .group-thread-root.is-unread .group-thread-root__reply:has(.group-thread-root__avatar) .group-thread-root__dot--unread",
    value: /^0 0 0 1\.5px var\(--bg\)$/,
  },
  {
    path: "app/shell/Roster.css",
    selector: ".roster__solo-entry",
    value: /^0 0 0 1px var\(--solo-edge\), var\(--elev-composer\)$/,
  },
  {
    path: "widgets/message-files/ui/MessageFiles.css",
    selector: ".message-images__stack-leaf--cover",
    value: /^0 1px 3px color-mix\(in srgb, var\(--screen-ground\) 12%, transparent\)$/,
  },
];

// Elevation tokens the token table declares. A shadow may name one of these
// and nothing else: the guard is about the token table, not the prefix.
const ELEVATION_TOKENS = new Set(
  Object.keys(customProps(":root")).filter((name) => name.startsWith("--elev-")),
);

// A keyboard focus stop may stack the shared blue ring over its own focus
// elevation so the control keeps the lift without losing the keyboard cue.
const FOCUS_ELEVATION_SHADOWS: readonly { path: string; selector: string; value: RegExp }[] = [
  {
    path: "app/shell/Roster.css",
    selector: ".roster__solo-entry:focus-visible",
    value: /^var\(--focus-ring\), var\(--elev-composer-focus\)$/,
  },
];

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
  {
    path: "pages/chat/ui/ChatView.css",
    selector: ".chat__quota-banner",
    value: /^inset 0 0 0 1px var\(--control-line\)$/,
  },
  {
    path: "pages/chat/ui/ChatView.css",
    selector: ".chat__quota-banner.banner--warning",
    value: /^inset 0 0 0 1px var\(--warning-bar\)$/,
  },
  {
    path: "app/shell/Roster.css",
    selector: ".roster__solo-setup",
    value: /^inset 0 0 0 1px var\(--solo-edge\)$/,
  },
  {
    path: "pages/chat/ui/chat/MessageTimeline.css",
    selector: ".chat--single .chat__bubble[data-holding]",
    value: /^inset 0 0 0 9999px var\(--ink-hover\)$/,
  },
  {
    path: "pages/chat/ui/chat/MessageTimeline.css",
    selector: ".chat--single .chat__bubble--user[data-holding]",
    value: /^inset 0 0 0 9999px color-mix\(in srgb, var\(--bg\) 12%, transparent\)$/,
  },
  {
    path: "pages/chat/ui/chat/MessageTimeline.css",
    selector: ".chat__stream--group .chat__bubble[data-holding]",
    value: /^inset 0 0 0 9999px var\(--ink-hover\)$/,
  },
];

const KEYBOARD_MODALITY_GATE = ':where(html:not([data-input-modality="pointer"]))';

// The modality gate is a zero-specificity :where() wrapper around the root
// attribute, so the rest of the selector keeps its own weight and its own
// target comparisons. Strip only that known prefix.
function stripModalityGate(selector: string): string {
  const normalized = selector.trim().replace(/\s+/g, " ");
  if (normalized.startsWith(`${KEYBOARD_MODALITY_GATE} `)) {
    return normalized.slice(KEYBOARD_MODALITY_GATE.length + 1);
  }
  return normalized;
}

function shadowFindings(entries: FlatRule[]): string[] {
  const findings: string[] = [];
  for (const entry of entries) {
    // Every selector arm is judged on its own. A grouped rule such as
    // `.base, .base:focus-visible { box-shadow: var(--focus-ring) }` paints
    // the resting `.base` with the ring too, so the focus exemption belongs to
    // the focus arm only, never to the whole declaration.
    for (const selector of entry.selectors) {
      const bareSelector = stripModalityGate(selector);
      // A keyboard focus stop is the one place the shared ring may stack on a
      // bordered field; a focus-within field and a pointer-focus elevation are
      // not focus stops and keep their own surface rules.
      const focusStop = /:focus-visible|:focus-within/.test(selector);
      for (const declaration of entry.declarations) {
        if (declaration.prop !== "box-shadow") continue;
        const value = declaration.value.replace(/\s+/g, " ").trim();
        const where = `${entry.path}: ${selector} box-shadow: ${value}`;
        if (value === "none") continue;
        if (focusStop) {
          // A keyboard stop draws the shared ring, never an elevation lift and
          // never an inset picture edge.
          if (value !== "var(--focus-ring)") {
            const paired = FOCUS_ELEVATION_SHADOWS.some(
              (allowed) =>
                entry.path === allowed.path &&
                bareSelector === allowed.selector &&
                allowed.value.test(value),
            );
            if (!paired) findings.push(where);
          }
          continue;
        }
        const elevation = value.match(ELEVATION_SHADOW);
        if (elevation && ELEVATION_TOKENS.has(elevation[1] ?? "")) continue;
        // The focus ring is for a keyboard focus stop, never a resting surface.
        if (FOCUS_RING_SHADOW.test(value)) {
          findings.push(where);
          continue;
        }
        if (
          GRAPHIC_SHADOWS.some(
            (allowed) =>
              entry.path === allowed.path &&
              bareSelector === allowed.selector &&
              allowed.value.test(value),
          )
        ) {
          continue;
        }
        if (
          INSET_SHADOWS.some(
            (allowed) =>
              entry.path === allowed.path &&
              bareSelector === allowed.selector &&
              allowed.value.test(value),
          )
        ) {
          continue;
        }
        findings.push(where);
      }
    }
  }
  return findings;
}

// A resting box-shadow in a layer above reset wins over reset's
// :focus-visible ring on the same control. The focus ring must survive that
// shadow: the control (or the surface that frames its focus) keeps a
// :focus-visible box-shadow rule in the same or a higher layer. This is the
// regression that let page-level `box-shadow: none` and selection rings erase
// the keyboard stop; pointer and focus state rules are checked elsewhere.
const FOCUS_SURFACE_EXCEPTIONS: readonly {
  path: string;
  selector: string;
  reason: string;
}[] = [
  {
    path: "pages/chat/ui/BotPanel.css",
    selector: ".bot-settings__instructions",
    reason: "the inline edit surface shows focus with its raised border on the wrapper",
  },
];

const STATE_PSEUDO = /:(?:hover|active|focus|focus-visible|focus-within)\b/;
const FOCUS_RING_VALUE = /^var\(--focus-ring\)$/;

function approxSpecificity(selector: string): number {
  // The guard compares a control rule against its own focus rule; counting
  // classes, attributes, pseudo-classes, ids, and elements is exact enough
  // for the same-file pairs it protects, and errs toward the focus rule.
  const withoutWhere = selector.replace(/:where\([^)]*\)/g, "");
  const ids = [...withoutWhere.matchAll(/#[\w-]+/g)].length;
  const classes = [...withoutWhere.matchAll(/\.[\w-]+/g)].length;
  const attributes = [...withoutWhere.matchAll(/\[[^\]]*\]/g)].length;
  const pseudoElements = [...withoutWhere.matchAll(/::[\w-]+/g)].length;
  const pseudoClasses = [...withoutWhere.replace(/::[\w-]+/g, "").matchAll(/:[\w-]+/g)].length;
  const elements = [
    ...withoutWhere
      .replace(/(?:#[\w-]+|\.[\w-]+|\[[^\]]*\]|::?[\w-]+(?:\([^)]*\))?)/g, " ")
      .matchAll(/\b[a-z][\w-]*\b/gi),
  ].length;
  return ids * 1000 + (classes + attributes + pseudoClasses) * 10 + pseudoElements + elements;
}

function focusVisibleTargetClasses(selector: string): string[] {
  const bare = stripModalityGate(selector);
  const at = bare.indexOf(":focus-visible");
  if (at < 0) return [];
  const before = bare.slice(0, at);
  const compound =
    before
      .split(/[\s>+~(,]+/)
      .filter(Boolean)
      .at(-1) ?? "";
  return [...compound.matchAll(/\.([\w-]+)/g)].map((match) => match[1] ?? "");
}

// The focus pseudo-class sits on the final compound for a rule that paints
// the control itself (`:focus-visible` followed only by `:not(...)`); a rule
// that paints a wrapper, sibling, or child carries the focused control inside
// `:has(...)` or before a combinator and is matched by its focused class.
function isSameElementFocusRule(selector: string): boolean {
  const at = selector.indexOf(":focus-visible");
  if (at < 0) return false;
  const rest = selector.slice(at + ":focus-visible".length);
  return rest.replace(/:not\([^()]*\)/g, "") === "";
}

function withoutFocusVisible(selector: string): string {
  return stripModalityGate(
    selector
      .replace(/:focus-visible/g, "")
      .replace(/\s+/g, " ")
      .trim(),
  );
}

function isFocusableControl(selector: string): boolean {
  if (selector.includes("::")) return false;
  if (isControlArm(selector)) return true;
  return targetClasses(selector).some((name) => {
    for (const control of CONTROL_CLASSES) {
      if (name === control || name.startsWith(`${control}--`)) return true;
    }
    return false;
  });
}

function focusRingFindings(entries: FlatRule[]): string[] {
  type Provider = {
    selector: string;
    path: string;
    layer: number;
    specificity: number;
    order: number;
    classes: string[];
  };
  const providers: Provider[] = [];
  entries.forEach((entry, order) => {
    for (const selector of entry.selectors) {
      if (!selector.includes(":focus-visible")) continue;
      const drawsRing = entry.declarations.some((declaration) => {
        if (declaration.prop !== "box-shadow") return false;
        const value = declaration.value.trim();
        return (
          FOCUS_RING_VALUE.test(value) ||
          FOCUS_ELEVATION_SHADOWS.some(
            (allowed) =>
              entry.path === allowed.path &&
              stripModalityGate(selector) === allowed.selector &&
              allowed.value.test(value),
          )
        );
      });
      if (!drawsRing) continue;
      providers.push({
        selector,
        path: entry.path,
        layer: layerRank(entry) ?? -1,
        specificity: approxSpecificity(selector),
        order,
        classes: focusVisibleTargetClasses(selector),
      });
    }
  });

  const findings: string[] = [];
  entries.forEach((entry, order) => {
    const layer = layerRank(entry) ?? -1;
    for (const selector of entry.selectors) {
      if (STATE_PSEUDO.test(selector)) continue;
      if (!isFocusableControl(selector)) continue;
      const shadows = entry.declarations.filter((declaration) => declaration.prop === "box-shadow");
      if (shadows.length === 0) continue;
      if (
        FOCUS_SURFACE_EXCEPTIONS.some(
          (allowed) => allowed.path === entry.path && allowed.selector === selector,
        )
      ) {
        continue;
      }
      const target = targetClasses(selector);
      const focusSpecificity = approxSpecificity(selector);
      const kept = providers.some((provider) => {
        if (!provider.classes.some((name) => target.includes(name))) return false;
        if (
          isSameElementFocusRule(provider.selector) &&
          withoutFocusVisible(provider.selector) !== normalizedSelector(selector)
        ) {
          return false;
        }
        if (provider.layer > layer) return true;
        if (provider.layer < layer) return false;
        if (provider.specificity > focusSpecificity) return true;
        return (
          provider.specificity === focusSpecificity &&
          provider.path === entry.path &&
          provider.order > order
        );
      });
      if (!kept) {
        findings.push(
          `${entry.path}: ${selector} box-shadow: ${shadows.map((declaration) => declaration.value.trim()).join(" | ")}`,
        );
      }
    }
  });
  return findings;
}

function normalizedSelector(selector: string): string {
  return stripModalityGate(selector);
}

// Every normal-color focus stop that paints the app focus ring must name the
// keyboard modality on the root, inside @media (forced-colors: none); forced
// colors keep their native Highlight outline. Pointer-only activation rules
// (for example the composer's elevation lift) do not paint the ring and are
// checked by the composer layout tests instead.
function focusModalityFindings(entries: FlatRule[]): string[] {
  const findings: string[] = [];
  const drawsRing = (entry: FlatRule): boolean =>
    entry.declarations.some((declaration) => {
      const value = declaration.value.trim();
      if (declaration.prop === "box-shadow") {
        return value.includes("var(--focus-ring)") || value.includes("var(--focus)");
      }
      if (
        declaration.prop === "outline" ||
        declaration.prop === "outline-color" ||
        declaration.prop === "border" ||
        declaration.prop === "border-color"
      ) {
        return value.includes("var(--focus)");
      }
      return false;
    });
  for (const entry of entries) {
    if (!drawsRing(entry)) continue;
    const inForcedColorsNone = entry.media.some((query) => /forced-colors\s*:\s*none/.test(query));
    const inForcedColorsActive = entry.media.some((query) =>
      /forced-colors\s*:\s*active/.test(query),
    );
    for (const selector of entry.selectors) {
      if (!/:focus\b/.test(selector)) continue;
      if (inForcedColorsActive) {
        findings.push(`${entry.path}: ${selector} paints the app focus ring under forced-colors`);
        continue;
      }
      const normalized = selector.trim().replace(/\s+/g, " ");
      if (!normalized.startsWith(`${KEYBOARD_MODALITY_GATE} `)) {
        if (selector.includes("data-input-modality")) {
          findings.push(
            `${entry.path}: ${selector} must gate focus rings only through ${KEYBOARD_MODALITY_GATE} on html`,
          );
        } else {
          findings.push(`${entry.path}: ${selector} paints a focus ring without the keyboard gate`);
        }
        continue;
      }
      if (!inForcedColorsNone) {
        findings.push(
          `${entry.path}: ${selector} gates a focus ring outside @media (forced-colors: none)`,
        );
      }
    }
  }
  return findings;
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
  // Special shells (auth's compact form, settings' own dialog chrome) stay
  // outside this list. Custom DialogShell body overrides (such as
  // `.credential-dialog__body`, a secure credential form with its own 14px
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

// ---------------------------------------------------------------------------
// Interactive controls: the raw interactive elements, the classes production
// TSX puts on them, and the shared control components' own roots. The height
// and touch-floor guards read the same vocabulary the markup writes, so a new
// page control cannot quietly invent a pixel height outside the token table.
// ---------------------------------------------------------------------------

const productionTsx = readProduction(".tsx");

// Shared primitive roots that a component renders without a literal class
// prop in TSX (or with a dynamic class template the TSX scan cannot read), so
// the TSX scan below cannot see them.
const SHARED_CONTROL_CLASSES = [
  "btn",
  "icon-btn",
  "input",
  "tab-pill",
  "segmented__item",
  "disclosure__trigger",
  "switch",
  "check",
  "radio",
  "locale-switch",
  "locale-switch__select",
  "password-input__toggle",
  "copy-button",
  "action-menu__item",
  "combobox__option",
  "dialog__close",
  "page__back",
  "search-input__clear",
  "search-input__field",
  "bpe__colour",
  "screen__mode-btn",
  "screen__tool",
  "screen__fit",
  "screen__mode",
  "screen__action",
  "screen__close",
  "screen__retry",
  "screen__back",
  "screen__key",
  "model-config__preset",
  "question__option",
  "file-card__download",
  "spacelist__open",
  "spacelist__action",
  "spacelist__rename-input",
];

// Primitive modifiers belong to the same control family: `.input--sm`,
// `.btn--danger`, and `.icon-btn--circle` are the same control.
const CONTROL_CLASS_PATTERN =
  /^(?:btn|icon-btn|input|tab-pill|segmented__item|disclosure__trigger|switch|check|radio|locale-switch|password-input__toggle|copy-button|action-menu__item|combobox__option|dialog__close|page__back|search-input__(?:field|clear))(?:--|$)|^(?:chip--button|switch__input|locale-switch__select)$/;

// A plain `.chip` or `.row` can be a static badge or a list row; the classes
// that make them interactive are the `--button`/specific role classes above.
const NON_CONTROL_CLASSES = new Set(["chip", "row"]);

const CONTROL_ELEMENTS = new Set(["button", "a", "summary", "input", "select", "textarea"]);
const CONTROL_COMPONENTS = new Set([
  "Button",
  "IconButton",
  "CopyButton",
  "PasswordInput",
  "SearchInput",
  "Switch",
  "Checkbox",
  "Radio",
  "SegmentedControl",
  "Disclosure",
  "Combobox",
  "MenuPanel",
  "MenuItem",
  "InlineConfirm",
  "SwitchRow",
  "Tab",
  "FilterChip",
  "Input",
  "Textarea",
  "Select",
  "ConfirmDialog",
  "SubpageFormFoot",
]);

// A native box whose label or wrapper is the touch target: its own 1px/16px
// box is paint, not the hit area.
const VISUAL_INPUT_CLASSES = new Set([
  "md-task-box",
  "bot-model__radio",
  "vault-field__file-input",
  "board-library__input",
  "switch__input",
]);

// Every class-like token a JSX element's `class`, `className`, or `classList`
// attribute names, resolved through the Oxc AST so generic tags such as
// `<SegmentedControl<T> class="...">` and same-file constants stay visible
// while comments and non-string expressions never leak tokens.
function addClassTokens(tokens: Set<string>, text: string, expression: boolean): void {
  for (const token of text.split(/[\s"'`{}()?+:;=!&|.,$]+/)) {
    if (!/^[a-zA-Z_][\w-]*$/.test(token)) continue;
    if (expression && !/[-_]/.test(token)) continue;
    tokens.add(token);
  }
}

function elementClassTokens(file: TsxFile, element: JsxElement): string[] {
  const tokens = new Set<string>();
  for (const attribute of element.attributes) {
    if ("spread" in attribute) continue;
    if (attribute.name === "class" || attribute.name === "className") {
      if (attribute.value.kind === "string") {
        addClassTokens(tokens, attribute.value.value, false);
      } else if (attribute.value.kind === "expression") {
        for (const piece of stringPieces(evaluateFragments(file, attribute.value.node))) {
          addClassTokens(tokens, piece, true);
        }
      }
    } else if (attribute.name === "classList" && attribute.value.kind === "expression") {
      for (const key of objectProperties(evaluate(file, attribute.value.node)).props.keys()) {
        for (const piece of key.split(UNKNOWN_TEXT)) {
          addClassTokens(tokens, piece, true);
        }
      }
    }
  }
  return [...tokens];
}

const CONTROL_TAGS = new Set([...CONTROL_ELEMENTS, "label", ...CONTROL_COMPONENTS]);

function controlClasses(): Set<string> {
  const classes = new Set(SHARED_CONTROL_CLASSES);
  for (const file of productionTsx) {
    for (const element of jsxElements(file)) {
      if (!CONTROL_TAGS.has(element.tag)) continue;
      for (const token of elementClassTokens(file, element)) {
        if (!NON_CONTROL_CLASSES.has(token)) classes.add(token);
      }
    }
  }
  return classes;
}

const CONTROL_CLASSES = controlClasses();

// Text-entry controls: the elements and classes production markup puts on an
// input, textarea, or select. Used only by the mobile 16px font-size scan.
const SHARED_TEXT_ENTRY_CLASSES = [
  "input",
  "search-input__field",
  "locale-switch__select",
  "composer__input",
];

function textEntryClasses(): Set<string> {
  const classes = new Set(SHARED_TEXT_ENTRY_CLASSES);
  const tags = new Set([
    "input",
    "select",
    "textarea",
    "Input",
    "Textarea",
    "Select",
    "SearchInput",
    "PasswordInput",
  ]);
  for (const file of productionTsx) {
    for (const element of jsxElements(file)) {
      if (!tags.has(element.tag)) continue;
      for (const token of elementClassTokens(file, element)) {
        if (NON_CONTROL_CLASSES.has(token) || VISUAL_INPUT_CLASSES.has(token)) continue;
        classes.add(token);
      }
    }
  }
  return classes;
}

const TEXT_ENTRY_CLASSES = textEntryClasses();

function lastCompound(selector: string): string {
  const parts = selector
    .trim()
    .replace(/\s*[>+~]\s*/g, " ")
    .split(/\s+/);
  return (parts.at(-1) ?? "").replace(/\([^()]*\)/g, "").replace(/\[[^\]]*\]/g, "");
}

function isVisualNativeInput(selector: string, element: string, classes: string[]): boolean {
  if (classes.some((name) => VISUAL_INPUT_CLASSES.has(name))) return true;
  if (element !== "input") return false;
  if (selector.includes(".check ") || selector.includes(".radio ")) return true;
  if (
    selector.includes('[type="checkbox"]') ||
    selector.includes('[type="radio"]') ||
    selector.includes('[type="file"]') ||
    selector.includes('[type="hidden"]')
  ) {
    return true;
  }
  return classes.some((name) => VISUAL_INPUT_CLASSES.has(name));
}

function isControlArm(selector: string): boolean {
  if (selector.includes("::")) return false;
  const compound = lastCompound(selector);
  const classes = [...compound.matchAll(/\.([\w-]+)/g)].map((match) => match[1] ?? "");
  const element = (compound.match(/^([a-z][\w-]*)/i)?.[1] ?? "").toLowerCase();
  if (isVisualNativeInput(selector, element, classes)) return false;
  return (
    CONTROL_ELEMENTS.has(element) ||
    classes.some((name) => CONTROL_CLASSES.has(name) || CONTROL_CLASS_PATTERN.test(name))
  );
}

function controlArms(entry: FlatRule): string[] {
  return entry.selectors.filter(isControlArm);
}

function isTextEntrySelector(selector: string): boolean {
  if (selector.includes("::")) return false;
  const compound = lastCompound(selector);
  const classes = [...compound.matchAll(/\.([\w-]+)/g)].map((match) => match[1] ?? "");
  const element = (compound.match(/^([a-z][\w-]*)/i)?.[1] ?? "").toLowerCase();
  if (isVisualNativeInput(selector, element, classes)) return false;
  if (element === "input" || element === "select" || element === "textarea") return true;
  return classes.some((name) => TEXT_ENTRY_CLASSES.has(name) || /^input(?:--|$)/.test(name));
}

function tokenSet(prefix: string): Set<string> {
  return new Set(Object.keys(customProps(":root")).filter((name) => name.startsWith(prefix)));
}

// The local radii a control may still spell directly: the circle, the 32%
// brand mark, and the 2-6px hairline steps that have no role token. Anything
// larger or rounder names a `--r-*` token.
const LOCAL_RADII = new Set(["0", "50%", "32%", "2px", "3px", "4px", "5px", "6px", "inherit"]);

// Local paint order stays inside the tier below the sticky tier: 0/1/2 are
// local layers, -1 punches a decorative pseudo-element behind its parent, and
// `auto` removes a stale stacking context. Any higher value names --z-*.
const LOCAL_Z = new Set(["-1", "0", "1", "2", "auto"]);

type HeightException = {
  path: string;
  selector: string;
  prop: string;
  value: string;
  // The exact @media scopes this exception applies to: "" is the base sheet.
  // A phone-only value may not excuse the same declaration on desktop.
  media: readonly string[];
  reason: string;
};

// Exact exceptions to the height-token rule. Two families are deliberately
// outside the control-height scale: multi-line text areas whose min-height is a
// content measure, and large list/card/row hit areas that are layout geometry
// rather than a single-line control. Compact inline actions (24/26px) and the
// expanded screen bar also keep their documented geometry; every exception is
// exact to one sheet, selector, property, and value.
const HEIGHT_EXCEPTIONS: readonly HeightException[] = [
  // Multi-line inputs: min-height sizes the writing area, not a control step.
  {
    path: "pages/chat/ui/BotPanel.css",
    selector: ".bot-settings__instructions",
    prop: "min-height",
    value: "49px",
    media: [""],
    reason: "multi-line Bot instructions textarea",
  },
  {
    path: "pages/chat/ui/BotPanel.css",
    selector: ".bot-settings__instructions",
    prop: "max-height",
    value: "320px",
    media: [""],
    reason: "multi-line Bot instructions textarea growth cap",
  },
  {
    path: "pages/chat/ui/chat/Composer.css",
    selector: ".composer__input",
    prop: "min-height",
    value: "24px",
    media: [""],
    reason: "composer textarea grows with its content inside the 44/48px pill",
  },
  {
    path: "pages/chat/ui/chat/Composer.css",
    selector: ".composer__input",
    prop: "max-height",
    value: "132px",
    media: [""],
    reason: "composer textarea growth cap",
  },
  {
    path: "pages/boards/ui/BoardCanvas.css",
    selector: ".board-canvas__textarea",
    prop: "min-height",
    value: "360px",
    media: [""],
    reason: "multi-line Board editor textarea",
  },
  {
    path: "pages/library/ui/LibraryPage.css",
    selector: "textarea.library__textarea",
    prop: "min-height",
    value: "132px",
    media: [""],
    reason: "multi-line Skill instructions textarea",
  },
  {
    path: "pages/library/ui/LibraryPage.css",
    selector: "textarea.library__script__content",
    prop: "min-height",
    value: "88px",
    media: [""],
    reason: "multi-line Skill script textarea",
  },
  {
    path: "pages/chat/ui/QuestionDock.css",
    selector: ".question-dock .question__text",
    prop: "min-height",
    value: "44px",
    media: [""],
    reason: "multi-line Question answer textarea",
  },
  {
    path: "pages/chat/ui/QuestionDock.css",
    selector: ".question-dock .question__text",
    prop: "max-height",
    value: "120px",
    media: [""],
    reason: "multi-line Question answer textarea growth cap",
  },
  {
    path: "widgets/answer-cards/ui/ApprovalCard.css",
    selector: ".question__text",
    prop: "min-height",
    value: "88px",
    media: [""],
    reason: "multi-line Question answer textarea",
  },
  {
    path: "shared/ui/Field/Field.css",
    selector: "textarea.input",
    prop: "min-height",
    value: "88px",
    media: [""],
    reason: "multi-line textarea field",
  },
  {
    path: "shared/ui/Field/Field.css",
    selector: ".input--multiline",
    prop: "min-height",
    value: "88px",
    media: [""],
    reason: "multi-line textarea field",
  },
  {
    path: "pages/chat/ui/GroupCanvas/GroupCanvas.css",
    selector: ".group-canvas__textarea",
    prop: "min-height",
    value: "220px",
    media: [""],
    reason: "multi-line group canvas textarea",
  },
  {
    path: "widgets/provider-connect/ui/ProviderConnectForm.css",
    selector: ".provider-manual__input",
    prop: "min-height",
    value: "44px",
    media: [""],
    reason: "multi-line manual model input",
  },
  {
    path: "widgets/task-form-sheet/ui/TaskFormSheet.css",
    selector: ".task-form__text",
    prop: "min-height",
    value: "104px",
    media: [""],
    reason: "multi-line task description textarea",
  },
  // Large list/card/row hit areas: layout geometry, already above the 40px
  // touch floor on every viewport.
  {
    path: "pages/chat/ui/BotPanel.css",
    selector: ".bot-settings__row",
    prop: "min-height",
    value: "56px",
    media: [""],
    reason: "settings row hit area",
  },
  {
    path: "pages/chat/ui/chat/MessageTimeline.css",
    selector: ".chat__suggestion",
    prop: "min-height",
    value: "56px",
    media: [""],
    reason: "two-line suggestion row hit area",
  },
  {
    path: "pages/library/ui/LibraryPage.css",
    selector: ".plugin-bot",
    prop: "min-height",
    value: "48px",
    media: [""],
    reason: "plugin Bot row hit area",
  },
  {
    path: "pages/library/ui/PluginBrowseView.css",
    selector: ".browse__open",
    prop: "min-height",
    value: "60px",
    media: [""],
    reason: "browse list card hit area",
  },
  {
    path: "pages/settings/ui/settings/ComputersSection.css",
    selector: ".computer-device__permission",
    prop: "min-height",
    value: "48px",
    media: [""],
    reason: "permission row hit area",
  },
  {
    path: "pages/settings/ui/settings/ComputersSection.css",
    selector: ".computer-bot__row",
    prop: "min-height",
    value: "48px",
    media: ["(max-width: 900px)"],
    reason: "Bot row hit area",
  },
  {
    path: "pages/settings/ui/settings/ComputersSection.css",
    selector: ".computers-row",
    prop: "min-height",
    value: "64px",
    media: [""],
    reason: "computer list row hit area",
  },
  {
    path: "pages/settings/ui/settings/ComputersSection.css",
    selector: ".computers-row",
    prop: "min-height",
    value: "60px",
    media: ["(max-width: 560px)"],
    reason: "computer list row hit area on a phone",
  },
  {
    path: "pages/vault/ui/VaultPage.css",
    selector: ".vault-entry__button",
    prop: "min-height",
    value: "56px",
    media: [""],
    reason: "Vault entry row hit area",
  },
  {
    path: "pages/vault/ui/VaultPage.css",
    selector: ".vault-entry__button",
    prop: "min-height",
    value: "64px",
    media: ["(max-width: 900px)"],
    reason: "Vault entry row hit area on a phone",
  },
  {
    path: "pages/vault/ui/VaultPage.css",
    selector: ".vault-detail__action",
    prop: "min-height",
    value: "52px",
    media: [""],
    reason: "Vault detail action row hit area",
  },
  {
    path: "widgets/answer-cards/ui/ApprovalCard.css",
    selector: ".question__option",
    prop: "min-height",
    value: "48px",
    media: [""],
    reason: "Question choice row hit area",
  },
  {
    path: "widgets/space-switcher/ui/SpaceList/SpaceList.css",
    selector: ".spacelist__open",
    prop: "min-height",
    value: "48px",
    media: [""],
    reason: "space list row hit area",
  },
  {
    path: "widgets/task-lanes/ui/BoardLanes.css",
    selector: ".board-lanes__card",
    prop: "min-height",
    value: "44px",
    media: [""],
    reason: "lane card hit area",
  },
  {
    path: "widgets/task-lanes/ui/BoardLanes.css",
    selector: ".board-lanes--sparse .board-lanes__card",
    prop: "min-height",
    value: "132px",
    media: [""],
    reason: "sparse lane card hit area",
  },
  {
    path: "app/shell/Roster.css",
    selector: ".roster__row:not(.roster__row--primary)",
    prop: "min-height",
    value: "64px",
    media: ["(max-width: 900px)"],
    reason: "roster row hit area",
  },
  {
    path: "app/shell/Roster.css",
    selector: ".roster__row--primary",
    prop: "min-height",
    value: "96px",
    media: [""],
    reason: "primary roster row with preview hit area",
  },
  {
    path: "pages/chat/ui/ScreenPanel.css",
    selector: ".screen__handle",
    prop: "height",
    value: "44px",
    media: [""],
    reason: "screen drag handle keeps its 44px round target",
  },
  {
    path: "pages/settings/ui/SettingsDialog.css",
    selector: ".settings__item, .settings__nav-link",
    prop: "min-height",
    value: "48px",
    media: ["(max-width: 900px)"],
    reason: "settings section row and mobile navigation link hit area on a phone",
  },
  // Compact inline actions and visual swatches with their own larger hit area.
  {
    path: "pages/chat/ui/chat/Composer.css",
    selector: ".attachment__remove",
    prop: "height",
    value: "24px",
    media: [""],
    reason: "compact attachment remove; phone rule raises it to --h-ctl-md",
  },
  {
    path: "pages/chat/ui/chat/MessageTimeline.css",
    selector: ".chat__reply",
    prop: "height",
    value: "26px",
    media: [""],
    reason: "compact inline reply; phone rule raises it to --h-ctl-md",
  },
  {
    path: "pages/chat/ui/chat/MessageTimeline.css",
    selector: ".chat__reply",
    prop: "min-height",
    value: "26px",
    media: [""],
    reason: "compact inline reply; phone rule raises it to --h-ctl-md",
  },
  {
    path: "shared/ui/SearchInput/SearchInput.css",
    selector: ".search-input__clear",
    prop: "height",
    value: "24px",
    media: [""],
    reason: "24px clear icon; ::after expands the hit area to 40px",
  },
  {
    path: "entities/bot/ui/BotAvatar/BotAvatar.css",
    selector: ".bpe__colour",
    prop: "height",
    value: "22px",
    media: [""],
    reason: "colour swatch dot; ::before expands the hit area",
  },
  {
    path: "entities/bot/ui/BotAvatar/BotAvatar.css",
    selector: ".bpe__colour",
    prop: "height",
    value: "28px",
    media: ["(max-width: 900px)"],
    reason: "phone colour swatch dot; ::before expands the hit area to 40px",
  },
];

// Keyframe loops keep their own timing: the motion duration scale covers
// state transitions (--dur-fast/--dur-base) and repeated ambient loops
// (--dur-spin/--dur-pulse), while these remaining one-shot or custom graphics
// stay listed explicitly so a new raw duration cannot land silently.
const ANIMATION_WHITELIST: readonly {
  path: string;
  selector: string;
  prop: string;
  value: string;
}[] = [
  {
    path: "pages/chat/ui/ActivityCard.css",
    selector: ".activity--working .activity__title",
    prop: "animation",
    value: "activity-sweep 2.4s ease-in-out infinite",
  },
  {
    path: "pages/chat/ui/ChatView.css",
    selector: "::view-transition-group(group-conversation), ::view-transition-group(group-thread)",
    prop: "animation-duration",
    value: "235ms",
  },
  {
    path: "pages/chat/ui/ScreenPanel.css",
    selector: ".screen__ripple-ring",
    prop: "animation",
    value: "screen-ripple 600ms ease-out forwards",
  },
  {
    path: "pages/chat/ui/ScreenPanel.css",
    selector: ".screen__intent-ring",
    prop: "animation",
    value: "screen-intent 600ms ease-out forwards",
  },
  {
    path: "pages/chat/ui/ScreenPanel.css",
    selector: ".screen__control-notice",
    prop: "animation",
    value: "screen-takeover 2500ms var(--ease-soft) forwards",
  },
  {
    path: "shared/styles/reset.css",
    selector: "*, *::before, *::after",
    prop: "animation-duration",
    value: "0.01ms !important",
  },
];

const H_TOKENS = tokenSet("--h-");
const SP_TOKENS = tokenSet("--sp-");
const R_TOKENS = tokenSet("--r-");
const Z_TOKENS = tokenSet("--z-");

type WidthPredicate = (width: number) => boolean;

const WIDTH_EPSILON = 0.001;

// Find the matching ")" for the "(" at start, respecting quotes and nesting.
function matchingParenEnd(text: string, start: number): number {
  let depth = 0;
  let quote: string | null = null;
  for (let index = start; index < text.length; index += 1) {
    const char = text[index] ?? "";
    if (quote !== null) {
      if (char === "\\") index += 1;
      else if (char === quote) quote = null;
      continue;
    }
    if (char === '"' || char === "'" || char === "`") {
      quote = char;
      continue;
    }
    if (char === "(") depth += 1;
    else if (char === ")") {
      depth -= 1;
      if (depth === 0) return index + 1;
    }
  }
  return -1;
}

function splitTopLevelCommas(text: string): string[] {
  const pieces: string[] = [];
  let start = 0;
  let depth = 0;
  let quote: string | null = null;
  for (let index = 0; index < text.length; index += 1) {
    const char = text[index] ?? "";
    if (quote !== null) {
      if (char === "\\") index += 1;
      else if (char === quote) quote = null;
      continue;
    }
    if (char === '"' || char === "'" || char === "`") {
      quote = char;
      continue;
    }
    if (char === "(") depth += 1;
    else if (char === ")") depth -= 1;
    else if (char === "," && depth === 0) {
      pieces.push(text.slice(start, index));
      start = index + 1;
    }
  }
  pieces.push(text.slice(start));
  return pieces;
}

type ConditionToken = { kind: "group"; inner: string } | { kind: "word"; word: string };

// Tokenize a media/container condition body into parenthesized groups and
// logical keywords. Anything else is a syntax error instead of being skipped.
function tokenizeCondition(text: string, query: string): ConditionToken[] {
  const tokens: ConditionToken[] = [];
  let index = 0;
  while (index < text.length) {
    while (index < text.length && /\s/.test(text[index] ?? "")) index += 1;
    if (index >= text.length) break;
    const char = text[index] ?? "";
    if (char === "(") {
      const end = matchingParenEnd(text, index);
      if (end < 0) throw new Error(`Unparsed media condition "${text}" in "${query}"`);
      tokens.push({ kind: "group", inner: text.slice(index + 1, end - 1) });
      index = end;
      continue;
    }
    const wordMatch = text.slice(index).match(/^[A-Za-z][\w-]*/);
    if (wordMatch !== null) {
      tokens.push({ kind: "word", word: wordMatch[0] });
      index += wordMatch[0].length;
      continue;
    }
    throw new Error(`Unparsed media condition "${text}" in "${query}"`);
  }
  return tokens;
}

function hasTopLevelConditionOperator(text: string): boolean {
  let depth = 0;
  let quote: string | null = null;
  let index = 0;
  while (index < text.length) {
    const char = text[index] ?? "";
    if (quote !== null) {
      if (char === "\\") index += 1;
      else if (char === quote) quote = null;
      index += 1;
      continue;
    }
    if (char === '"' || char === "'" || char === "`") {
      quote = char;
      index += 1;
      continue;
    }
    if (char === "(") {
      depth += 1;
      index += 1;
      continue;
    }
    if (char === ")") {
      depth -= 1;
      index += 1;
      continue;
    }
    const wordStart = index;
    if (/[A-Za-z]/.test(char)) {
      while (index < text.length && /[\w-]/.test(text[index] ?? "")) index += 1;
      if (depth === 0) {
        const word = text.slice(wordStart, index).toLowerCase();
        if (word === "and" || word === "or" || word === "not") return true;
      }
      continue;
    }
    index += 1;
  }
  return false;
}

function widthFeaturePredicate(feature: string, query: string): WidthPredicate {
  const text = feature.trim();
  // Non-width features (height, pointer, colour scheme, orientation, …) do
  // not constrain the width; they are treated as potentially matching.
  if (!/\bwidth\b/i.test(text)) return () => true;
  let min: number | undefined;
  let max: number | undefined;
  const setMin = (value: number) => {
    min = min === undefined ? value : Math.max(min, value);
  };
  const setMax = (value: number) => {
    max = max === undefined ? value : Math.min(max, value);
  };
  const boundsMatches = (): WidthPredicate => (width) =>
    (min === undefined || width >= min) && (max === undefined || width <= max);
  // `left op width`: both operands are numbers in px, for example 400px <= width.
  const applyLeftComparison = (value: number, op: string) => {
    if (op === "<=") setMin(value);
    else if (op === "<") setMin(value + WIDTH_EPSILON);
    else if (op === ">=") setMax(value);
    else if (op === ">") setMax(value - WIDTH_EPSILON);
    else if (op === "=") {
      setMin(value);
      setMax(value);
    } else throw new Error(`Unparsed width feature "${text}" in "${query}"`);
  };
  // `width op value`.
  const applyRightComparison = (op: string, value: number) => {
    if (op === "<=") setMax(value);
    else if (op === "<") setMax(value - WIDTH_EPSILON);
    else if (op === ">=") setMin(value);
    else if (op === ">") setMin(value + WIDTH_EPSILON);
    else if (op === "=") {
      setMin(value);
      setMax(value);
    } else throw new Error(`Unparsed width feature "${text}" in "${query}"`);
  };
  const fixedMax = text.match(/^max-width\s*:\s*(\d+(?:\.\d+)?)px$/i);
  if (fixedMax !== null) {
    setMax(Number(fixedMax[1]));
    return boundsMatches();
  }
  const fixedMin = text.match(/^min-width\s*:\s*(\d+(?:\.\d+)?)px$/i);
  if (fixedMin !== null) {
    setMin(Number(fixedMin[1]));
    return boundsMatches();
  }
  const chained = text.match(
    /^(\d+(?:\.\d+)?)px\s*(<=|>=|<|>|=)\s*width\s*(<=|>=|<|>|=)\s*(\d+(?:\.\d+)?)px$/i,
  );
  if (chained !== null) {
    const leftValue = Number(chained[1]);
    const leftOp = chained[2] ?? "";
    const rightOp = chained[3] ?? "";
    const rightValue = Number(chained[4]);
    const leftDirection = leftOp.startsWith("<") ? "<" : leftOp.startsWith(">") ? ">" : "=";
    const rightDirection = rightOp.startsWith("<") ? "<" : rightOp.startsWith(">") ? ">" : "=";
    if (leftDirection === "=" || rightDirection === "=" || leftDirection !== rightDirection) {
      throw new Error(`Unparsed chained width range "${text}" in "${query}"`);
    }
    applyLeftComparison(leftValue, leftOp);
    applyRightComparison(rightOp, rightValue);
    return boundsMatches();
  }
  const rangeRight = text.match(/^width\s*(<=|>=|<|>|=)\s*(\d+(?:\.\d+)?)px$/i);
  if (rangeRight !== null) {
    applyRightComparison(rangeRight[1] ?? "", Number(rangeRight[2]));
    return boundsMatches();
  }
  const rangeLeft = text.match(/^(\d+(?:\.\d+)?)px\s*(<=|>=|<|>|=)\s*width$/i);
  if (rangeLeft !== null) {
    applyLeftComparison(Number(rangeLeft[1]), rangeLeft[2] ?? "");
    return boundsMatches();
  }
  throw new Error(`Unparsed width feature "${text}" in "${query}"`);
}

function parseGroupInner(inner: string, query: string): WidthPredicate {
  const text = inner.trim();
  if (text === "") throw new Error(`Unparsed empty media feature in "${query}"`);
  // A nested condition starts with another group, `not`, or a top-level
  // logical keyword. Otherwise the group holds one media feature.
  if (text.startsWith("(") || /^not\b/i.test(text) || hasTopLevelConditionOperator(text)) {
    return parseConditionText(text, query);
  }
  return widthFeaturePredicate(text, query);
}

// Parse a media/container condition with `not` > `and` > `or` precedence.
// Mixing `and` and `or` without parentheses is accepted permissively; unknown
// tokens or operators fail closed.
function parseConditionText(text: string, query: string): WidthPredicate {
  const tokens = tokenizeCondition(text, query);
  let index = 0;
  const parsePrimary = (): WidthPredicate => {
    const token = tokens[index];
    if (token === undefined) throw new Error(`Unparsed media condition "${text}" in "${query}"`);
    if (token.kind !== "group") {
      throw new Error(`Unparsed media condition "${text}" in "${query}"`);
    }
    index += 1;
    return parseGroupInner(token.inner, query);
  };
  const parseNot = (): WidthPredicate => {
    const token = tokens[index];
    if (token !== undefined && token.kind === "word" && token.word.toLowerCase() === "not") {
      index += 1;
      const inner = parseNot();
      return (width) => !inner(width);
    }
    return parsePrimary();
  };
  const parseAnd = (): WidthPredicate => {
    let predicate = parseNot();
    while (true) {
      const token = tokens[index];
      if (token === undefined || token.kind !== "word" || token.word.toLowerCase() !== "and") {
        break;
      }
      index += 1;
      const left = predicate;
      const right = parseNot();
      predicate = (width) => left(width) && right(width);
    }
    return predicate;
  };
  const parseOr = (): WidthPredicate => {
    let predicate = parseAnd();
    while (true) {
      const token = tokens[index];
      if (token === undefined || token.kind !== "word" || token.word.toLowerCase() !== "or") {
        break;
      }
      index += 1;
      const left = predicate;
      const right = parseAnd();
      predicate = (width) => left(width) || right(width);
    }
    return predicate;
  };
  const predicate = parseOr();
  if (index < tokens.length) throw new Error(`Unparsed media condition "${text}" in "${query}"`);
  return predicate;
}

function parseQueryBranch(
  rawBranch: string,
  kind: "media" | "container",
  query: string,
): WidthPredicate {
  let text = rawBranch.trim();
  if (text === "") throw new Error(`Unparsed empty media query in "${query}"`);
  let negated = false;
  if (/^not\b/i.test(text)) {
    negated = true;
    text = text.slice(3).trim();
  } else if (/^only\b/i.test(text)) {
    text = text.slice(4).trim();
  }
  let base: WidthPredicate = () => true;
  if (kind === "media") {
    if (!text.startsWith("(")) {
      const typeMatch = text.match(/^[A-Za-z][\w-]*/);
      if (typeMatch === null) throw new Error(`Unparsed media query "${query}"`);
      const mediaType = typeMatch[0].toLowerCase();
      if (mediaType === "screen" || mediaType === "all") base = () => true;
      else if (mediaType === "print" || mediaType === "speech") base = () => false;
      else throw new Error(`Unparsed media type "${typeMatch[0]}" in "${query}"`);
      text = text.slice(typeMatch[0].length).trim();
      if (text !== "") {
        if (!/^and\b/i.test(text)) throw new Error(`Unparsed media query "${query}"`);
        text = text.slice(3).trim();
        if (text === "") throw new Error(`Unparsed media query "${query}"`);
      }
    }
  } else {
    // @container may name a container before its condition.
    if (!text.startsWith("(")) {
      const nameMatch = text.match(/^[A-Za-z_][\w-]*/);
      if (nameMatch === null) throw new Error(`Unparsed container query "${query}"`);
      text = text.slice(nameMatch[0].length).trim();
      if (text === "") throw new Error(`Unparsed container query "${query}"`);
    }
  }
  const condition: WidthPredicate = text === "" ? () => true : parseConditionText(text, query);
  const combined: WidthPredicate = (width) => base(width) && condition(width);
  return negated ? (width) => !combined(width) : combined;
}

// Evaluate a media/container query list at a viewport width. A top-level comma
// is OR (any branch matching applies); `not` negates its whole branch, including
// a named media type. Chained ranges (`400px <= width <= 800px`) are evaluated
// as both comparisons. A width feature the parser cannot read throws instead of
// silently contributing no bound.
function queryAppliesAt(
  query: string,
  width: number,
  kind: "media" | "container" = "media",
): boolean {
  // Parse every branch before evaluating so a malformed later branch cannot
  // hide behind an earlier match.
  const branches = splitTopLevelCommas(query).map((branch) =>
    parseQueryBranch(branch, kind, query),
  );
  return branches.some((predicate) => predicate(width));
}

// A rule applies at a viewport width when every @media width condition matches
// and every enclosing @container width condition matches. Container queries in
// the component sheets are evaluated against the tested viewport width as the
// available content width: the guard cannot know the live container geometry,
// so it never lets a container override hide a small control from the floor.
function entryAppliesAt(entry: FlatRule, width: number): boolean {
  if (!entry.media.every((query) => queryAppliesAt(query, width, "media"))) return false;
  for (let parent: PostcssNode | undefined = entry.rule.parent; parent; parent = parent.parent) {
    if (parent.type === "atrule") {
      const atRule = parent as AtRule;
      if (atRule.name === "container" && !queryAppliesAt(atRule.params, width, "container")) {
        return false;
      }
    }
  }
  return true;
}

// The effective global token table at one viewport width. Every applicable
// :root declaration (base, media, container, and any fixture layer) competes
// with the same cascade as a normal style rule: !important, then layer order,
// then source order. Folding tokens in source order alone would let a reversed
// @layer or an !important token declaration be read at the wrong value.
function tokenTableAt(width: number, entries: FlatRule[] = flat): Record<string, string> {
  const candidates = entries === flat ? flat : [...flat, ...entries];
  const winners = new Map<string, { item: ScopedDeclaration; order: number }>();
  let order = 0;
  for (const entry of candidates) {
    if (!entry.selectors.includes(":root")) continue;
    if (!entryAppliesAt(entry, width)) continue;
    for (const declaration of entry.declarations) {
      if (!declaration.prop.startsWith("--")) continue;
      order += 1;
      const item: ScopedDeclaration = { entry, declaration };
      const current = winners.get(declaration.prop);
      if (current === undefined || cascadeWins(item, order, current.item, current.order)) {
        winners.set(declaration.prop, { item, order });
      }
    }
  }
  const tokens: Record<string, string> = {};
  for (const [prop, winner] of winners) tokens[prop] = winner.item.declaration.value;
  return tokens;
}

function expandTokens(value: string, tokens: Record<string, string>, depth = 0): string {
  if (depth > 8) return value;
  return value.replace(
    /var\(\s*(--[\w-]+)\s*(?:,\s*([^)]*))?\)/g,
    (_match, name: string, fallback: string | undefined) => {
      const token = tokens[name];
      if (token !== undefined) return expandTokens(token, tokens, depth + 1);
      return fallback ?? `var(${name})`;
    },
  );
}

// A limited length resolver for the guard's own measurements: px values and a
// two-term calc() over token-resolved px values. Anything else stays unknown
// (the guard never guesses a layout it cannot read).
function resolveLength(value: string, tokens: Record<string, string>): number | null {
  const expanded = expandTokens(value.trim(), tokens).trim();
  const px = expanded.match(/^(\d+(?:\.\d+)?)px$/);
  if (px) return Number(px[1]);
  const calc = expanded.match(/^calc\(\s*(\d+(?:\.\d+)?)px\s*([+-])\s*(\d+(?:\.\d+)?)px\s*\)$/);
  if (calc) {
    const left = Number(calc[1]);
    const right = Number(calc[3]);
    return calc[2] === "-" ? left - right : left + right;
  }
  return null;
}

function heightValueAllowed(value: string): boolean {
  const trimmed = value.trim();
  if (
    /^(?:0|auto|none|100%|100dvh|100vh|inherit|initial|unset|fit-content|min-content|max-content)$/.test(
      trimmed,
    )
  ) {
    return true;
  }
  if (!/var\(--h-/.test(trimmed)) return false;
  const stripped = trimmed.replace(/var\(\s*(--[\w-]+)\s*\)/g, (_match, name: string) => {
    if (H_TOKENS.has(name) || SP_TOKENS.has(name)) return "0";
    return "BAD";
  });
  if (stripped.includes("BAD")) return false;
  return !/\d+(?:\.\d+)?(?:px|rem|em|%|vh|dvh|vw)/.test(stripped);
}

// A pointer state sits on top of the element a selector otherwise names. The
// resting identity is what decides whether two rules paint the same box, so
// `:hover`, `:active`, and the `:not(...)` conditions that narrow them are
// stripped before the selector is compared with its base. A state wrapped in
// `:where(...)` / `:is(...)` leaves that wrapper empty and drops with it,
// including a list whose every arm was a pointer state.
function restingSelector(selector: string): string {
  let result = "";
  let index = 0;
  while (index < selector.length) {
    if (selector.startsWith(":not(", index)) {
      let depth = 1;
      index += 5;
      while (index < selector.length && depth > 0) {
        const char = selector[index];
        if (char === "(") depth += 1;
        else if (char === ")") depth -= 1;
        index += 1;
      }
      continue;
    }
    result += selector[index];
    index += 1;
  }
  return result
    .replace(/:(?:hover|active)\b/g, "")
    .replace(/:(?:where|is)\(\s*\)/g, "")
    .replace(/:(?:where|is)\(\s*(?:,\s*)*\)/g, "")
    .replace(/\s+/g, " ")
    .trim();
}

function borderShadowFindings(entries: FlatRule[]): string[] {
  const isBorder = (declaration: Declaration): boolean =>
    declaration.prop.startsWith("border") &&
    !declaration.prop.includes("radius") &&
    !["0", "none", "transparent"].includes(declaration.value.trim());
  const isShadow = (declaration: Declaration): boolean =>
    declaration.prop === "box-shadow" && declaration.value !== "none";
  // Two rules split across a base block and a media block still land on one
  // element, so the choice is aggregated per selector within a file. One
  // element may be styled by several rules, and a comma list names several
  // elements: aggregate per (file, resting selector arm) so a border on the
  // resting element and a shadow on its hover/active state cannot slip past,
  // and a border on one arm and a shadow on another arm of the same list
  // cannot either.
  const bySelector = new Map<string, { path: string; selector: string; entries: FlatRule[] }>();
  for (const entry of entries) {
    for (const arm of entry.selectors) {
      const resting = restingSelector(arm);
      // A keyboard focus stop is the one place the shared ring stacks over a
      // bordered field; nothing else mixes the two surfaces.
      if (/:focus-visible|:focus-within/.test(resting)) continue;
      const key = `${entry.path}\u0000${resting}`;
      const known = bySelector.get(key);
      if (known) known.entries.push(entry);
      else bySelector.set(key, { path: entry.path, selector: resting, entries: [entry] });
    }
  }
  const findings: string[] = [];
  for (const { path, selector, entries: scoped } of bySelector.values()) {
    const border = scoped.some((entry) => entry.declarations.some(isBorder));
    const shadow = scoped.some((entry) => entry.declarations.some(isShadow));
    if (border && shadow) findings.push(`${path} :: ${selector}`);
  }
  // Descendant/modifier rules that add an elevation shadow onto a subject whose
  // base class in the same file declares a border must explicitly clear that
  // border in the same (or unconditional) media scope (for example
  // `.thread-view` + `.chat--thread-wide .thread-view`).
  const isBorderClear = (declaration: Declaration, prop: string): boolean => {
    const value = declaration.value.trim();
    if (!["0", "none", "transparent"].includes(value)) return false;
    return declaration.prop === "border" || declaration.prop === prop;
  };
  const stripBalanced = (input: string): string => {
    let result = "";
    let paren = 0;
    let bracket = 0;
    for (const ch of input) {
      if (ch === "[") {
        bracket++;
        continue;
      }
      if (ch === "]") {
        if (bracket > 0) bracket--;
        continue;
      }
      if (bracket > 0) continue;
      if (ch === "(") {
        paren++;
        continue;
      }
      if (ch === ")") {
        if (paren > 0) paren--;
        continue;
      }
      if (paren === 0) result += ch;
    }
    return result;
  };
  const mediaKey = (media: readonly string[]): string => media.join("\u0000");
  const baseBordersByFile = new Map<
    string,
    Map<string, { prop: string; media: readonly string[] }[]>
  >();
  for (const { path, selector, entries: scoped } of bySelector.values()) {
    if (!/^\.[a-zA-Z0-9_-]+$/.test(selector)) continue;
    const decls: { prop: string; media: readonly string[] }[] = [];
    for (const entry of scoped) {
      for (const declaration of entry.declarations) {
        if (isBorder(declaration)) decls.push({ prop: declaration.prop, media: entry.media });
      }
    }
    if (decls.length === 0) continue;
    let fileMap = baseBordersByFile.get(path);
    if (!fileMap) {
      fileMap = new Map();
      baseBordersByFile.set(path, fileMap);
    }
    fileMap.set(selector, decls);
  }
  for (const { path, selector, entries: scoped } of bySelector.values()) {
    if (/^\.[a-zA-Z0-9_-]+$/.test(selector)) continue;
    const shadowEntries = scoped.filter((entry) =>
      entry.declarations.some(
        (d) => d.prop === "box-shadow" && d.value.trim().startsWith("var(--elev-"),
      ),
    );
    if (shadowEntries.length === 0) continue;
    const fileMap = baseBordersByFile.get(path);
    if (!fileMap) continue;
    const stripped = stripBalanced(selector);
    const tail = stripped.split(/[\s>+~]+/).pop() ?? "";
    if (tail.includes("::")) continue;
    const subjectClasses = tail.match(/\.[a-zA-Z0-9_-]+/g) ?? [];
    for (const cls of subjectClasses) {
      const inherited = fileMap.get(cls);
      if (!inherited) continue;
      const uncleared = new Set<string>();
      for (const shadowEntry of shadowEntries) {
        const sMedia = mediaKey(shadowEntry.media);
        const activeBaseProps = new Set(
          inherited
            .filter((b) => b.media.length === 0 || mediaKey(b.media) === sMedia)
            .map((b) => b.prop),
        );
        for (const prop of activeBaseProps) {
          const cleared = scoped.some(
            (clearEntry) =>
              (clearEntry.media.length === 0 || mediaKey(clearEntry.media) === sMedia) &&
              clearEntry.declarations.some((d) => isBorderClear(d, prop)),
          );
          if (!cleared) uncleared.add(prop);
        }
      }
      if (uncleared.size > 0) {
        findings.push(`${path} :: ${selector} inherits ${[...uncleared].join(", ")} from ${cls}`);
      }
    }
  }
  // The portaled surface draws a shadow only; a border would add a second
  // edge on top of the shadow the primitive already owns.
  for (const entry of entries) {
    if (!entry.selectors.some((selector) => targetsClass(selector, "popover"))) continue;
    for (const declaration of entry.declarations) {
      if (isBorder(declaration)) {
        findings.push(`${entry.path} :: ${entry.selectors.join(", ")} adds ${declaration.prop}`);
      }
    }
  }
  return findings;
}

// Every mobile contract band plus the narrower phone probes: 900 (tablet /
// phone band edge), 560 and 360 (contract steps), 390 (common phone) and 320
// (narrowest supported phone). A token override at any of these widths must be
// evaluated with that width's own token table and cascade.
// A literal letter-spacing is allowed only on the exact monospace code classes
// that the reader compares glyph by glyph. Each selector arm is judged on its
// own: a grouped rule cannot lend the code exemption to a page class.
const MONO_CODE_CLASSES = new Set([
  "phone-connect__code",
  "connect__code",
  "terminal-approval__code",
  "terminal-approval__input",
  "verification-code__value",
  "host__code",
]);

function trackingFindings(entries: FlatRule[]): string[] {
  const findings: string[] = [];
  for (const entry of entries) {
    for (const selector of entry.selectors) {
      const codeArm = targetClasses(selector).some((name) => MONO_CODE_CLASSES.has(name));
      for (const declaration of entry.declarations) {
        if (declaration.prop !== "letter-spacing") continue;
        const value = declaration.value.trim();
        if (/^(?:0|normal|inherit)$/.test(value)) continue;
        if (/^var\(--tracking-(?:tight|heading|display|label)\)$/.test(value)) continue;
        if (codeArm) continue;
        findings.push(`${entry.path}: ${selector} letter-spacing: ${value}`);
      }
    }
  }
  return findings;
}

const TOUCH_FLOOR_WIDTHS = [900, 560, 390, 360, 320];
const FLOOR_PROPS = new Set([
  "height",
  "min-height",
  "max-height",
  "width",
  "min-width",
  "max-width",
]);

const LAYER_ORDER = ["reset", "tokens", "primitives", "shell", "pages", "overrides"];

type FloorException = {
  path: string;
  selector: string;
  prop: string;
  value: string;
  media: readonly string[];
  reason: string;
};

// Exact documented exceptions to the 40px phone touch floor. They are
// deliberately few and each names the reason the hit area is 40px even when
// the element box is smaller.
const TOUCH_FLOOR_EXCEPTIONS: readonly FloorException[] = [
  {
    path: "shared/ui/SearchInput/SearchInput.css",
    selector: ".search-input__clear",
    prop: "width",
    value: "24px",
    media: [""],
    reason: "24px clear glyph; ::after expands the hit area to 40px",
  },
  {
    path: "shared/ui/SearchInput/SearchInput.css",
    selector: ".search-input__clear",
    prop: "height",
    value: "24px",
    media: [""],
    reason: "24px clear glyph; ::after expands the hit area to 40px",
  },
  {
    path: "entities/bot/ui/BotAvatar/BotAvatar.css",
    selector: ".bpe__colour",
    prop: "width",
    value: "28px",
    media: ["(max-width: 900px)"],
    reason: "28px colour dot; ::before expands the hit area to 40px",
  },
  {
    path: "entities/bot/ui/BotAvatar/BotAvatar.css",
    selector: ".bpe__colour",
    prop: "height",
    value: "28px",
    media: ["(max-width: 900px)"],
    reason: "28px colour dot; ::before expands the hit area to 40px",
  },
  {
    path: "pages/chat/ui/chat/Composer.css",
    selector: ".composer__input",
    prop: "min-height",
    value: "24px",
    media: [""],
    reason: "composer textarea sits inside the 44/48px pill and grows with content",
  },
  {
    path: "pages/chat/ui/ScreenPanel.css",
    selector: ".screen__edge-scroll",
    prop: "width",
    value: "24px",
    media: [""],
    reason: "24px direct-touch gesture strip, documented as not a control",
  },
  {
    path: "pages/chat/ui/ActivityCard.css",
    selector: ".activity__row-btn",
    prop: "min-height",
    value: "var(--h-row-compact)",
    media: [""],
    reason:
      "fine-pointer desktop inline process row; coarse/touch renders read-only .activity__row without a button",
  },
];

type ScopedDeclaration = { entry: FlatRule; declaration: Declaration };

function groupedPhoneDeclarations(
  entries: FlatRule[],
  property: (prop: string) => boolean,
  target: (selector: string) => boolean,
): Map<string, { path: string; selector: string; prop: string; items: ScopedDeclaration[] }> {
  const groups = new Map<
    string,
    { path: string; selector: string; prop: string; items: ScopedDeclaration[] }
  >();
  for (const entry of entries) {
    for (const selector of entry.selectors) {
      if (!target(selector)) continue;
      for (const declaration of entry.declarations) {
        if (!property(declaration.prop)) continue;
        const key = `${entry.path}\u0000${selector}\u0000${declaration.prop}`;
        const known = groups.get(key);
        if (known) known.items.push({ entry, declaration });
        else
          groups.set(key, {
            path: entry.path,
            selector,
            prop: declaration.prop,
            items: [{ entry, declaration }],
          });
      }
    }
  }
  return groups;
}

function layerRank(entry: FlatRule): number | undefined {
  if (entry.layer === undefined) return undefined;
  const index = LAYER_ORDER.indexOf(entry.layer);
  return index >= 0 ? index : undefined;
}

// Cascade for two declarations that target the same selector arm, property,
// and sheet: !important wins, then early layers win for important declarations
// and later layers win for normal ones; unlayered normal beats layered normal
// while unlayered important loses to layered important. Within one layer the
// later source declaration wins.
function cascadeWins(
  candidate: ScopedDeclaration,
  candidateIndex: number,
  current: ScopedDeclaration,
  currentIndex: number,
): boolean {
  const candidateImportant = candidate.declaration.important === true;
  const currentImportant = current.declaration.important === true;
  if (candidateImportant !== currentImportant) return candidateImportant;
  const candidateLayer = layerRank(candidate.entry);
  const currentLayer = layerRank(current.entry);
  if (candidateLayer !== currentLayer) {
    if (candidateImportant) {
      if (candidateLayer === undefined) return false;
      if (currentLayer === undefined) return true;
      return candidateLayer < currentLayer;
    }
    if (candidateLayer === undefined) return true;
    if (currentLayer === undefined) return false;
    return candidateLayer > currentLayer;
  }
  return candidateIndex > currentIndex;
}

function effectiveAt(items: ScopedDeclaration[], width: number): ScopedDeclaration | null {
  let effective: ScopedDeclaration | null = null;
  let effectiveIndex = -1;
  for (let index = 0; index < items.length; index += 1) {
    const item = items[index];
    if (item === undefined || !entryAppliesAt(item.entry, width)) continue;
    if (effective === null || cascadeWins(item, index, effective, effectiveIndex)) {
      effective = item;
      effectiveIndex = index;
    }
  }
  return effective;
}

function touchFloorFindings(entries: FlatRule[]): string[] {
  const findings = new Set<string>();
  const groups = groupedPhoneDeclarations(entries, (prop) => FLOOR_PROPS.has(prop), isControlArm);
  for (const width of TOUCH_FLOOR_WIDTHS) {
    const tokens = tokenTableAt(width, entries);
    for (const group of groups.values()) {
      const effective = effectiveAt(group.items, width);
      if (effective === null) continue;
      const value = effective.declaration.value.trim();
      const px = resolveLength(value, tokens);
      if (px === null || px >= 40) continue;
      const exception = TOUCH_FLOOR_EXCEPTIONS.find(
        (allowed) =>
          allowed.path === group.path &&
          allowed.selector === group.selector &&
          allowed.prop === group.prop &&
          allowed.value === value &&
          allowed.media.includes(effective.entry.media.join(" | ")),
      );
      if (exception) continue;
      findings.add(
        `${group.path}: ${group.selector} ${group.prop}: ${value} (${px}px at ${width})`,
      );
    }
  }
  return [...findings];
}

function inputFontFindings(entries: FlatRule[]): string[] {
  const findings = new Set<string>();
  const groups = groupedPhoneDeclarations(
    entries,
    (prop) => prop === "font-size",
    isTextEntrySelector,
  );
  for (const width of TOUCH_FLOOR_WIDTHS) {
    const tokens = tokenTableAt(width, entries);
    for (const group of groups.values()) {
      const effective = effectiveAt(group.items, width);
      if (effective === null) continue;
      const value = effective.declaration.value.trim();
      const px = resolveLength(value, tokens);
      if (px === null || px >= 16) continue;
      findings.add(`${group.path}: ${group.selector} font-size: ${value} (${px}px at ${width})`);
    }
  }
  return [...findings];
}

function heightTokenFindings(entries: FlatRule[]): string[] {
  const findings: string[] = [];
  for (const entry of entries) {
    const arms = controlArms(entry);
    if (arms.length === 0) continue;
    for (const declaration of entry.declarations) {
      if (!/^(?:min-|max-)?height$/.test(declaration.prop)) continue;
      if (heightValueAllowed(declaration.value)) continue;
      const selector = arms.join(", ");
      const exception = HEIGHT_EXCEPTIONS.find(
        (allowed) =>
          allowed.path === entry.path &&
          allowed.selector === selector &&
          allowed.prop === declaration.prop &&
          allowed.value === declaration.value.trim() &&
          allowed.media.includes(entry.media.join(" | ")),
      );
      if (exception) continue;
      findings.push(`${entry.path}: ${arms.join(", ")} ${declaration.prop}: ${declaration.value}`);
    }
  }
  return findings;
}

// The compact read-only row token belongs only to the fine-pointer desktop
// process-row button and its read-only coarse fallback row. Any other control
// consuming it, including through an alias or fallback, would silently break
// the touch floor, so the allowlist is exact and deliberately tiny.
const COMPACT_ROW_CONTROLS = new Set([
  "pages/chat/ui/ActivityCard.css\u0000.activity__row",
  "pages/chat/ui/ActivityCard.css\u0000.activity__row-btn",
]);

function compactRowTokenFindings(entries: FlatRule[]): string[] {
  const findings: string[] = [];
  for (const entry of entries) {
    for (const declaration of entry.declarations) {
      if (!/\bvar\(\s*--h-row-compact\s*[,)]/.test(declaration.value)) continue;
      for (const selector of entry.selectors) {
        if (COMPACT_ROW_CONTROLS.has(`${entry.path}\u0000${selector}`)) continue;
        findings.push(`${entry.path}: ${selector} ${declaration.prop}: ${declaration.value}`);
      }
    }
  }
  return findings;
}

function bareHoverFindings(entries: FlatRule[], path: string): string[] {
  const findings: string[] = [];
  for (const entry of entries) {
    if (entry.path !== path) continue;
    const hoverGated = entry.media.some((query) =>
      query.split(",").every((branch) => {
        const trimmed = branch.trim();
        return !/^not\b/i.test(trimmed) && /\(hover\s*:\s*hover\)/.test(trimmed);
      }),
    );
    if (hoverGated) continue;
    for (const selector of entry.selectors) {
      if (/:hover\b/.test(selector)) findings.push(`${entry.path}: ${selector}`);
    }
  }
  return findings;
}

function radiusFindings(entries: FlatRule[]): string[] {
  const findings: string[] = [];
  for (const entry of entries) {
    for (const declaration of entry.declarations) {
      if (!/^border(?:-[a-z]+)*-radius$/.test(declaration.prop)) continue;
      const parts = declaration.value
        .replace(/\//g, " ")
        .trim()
        .split(/\s+/)
        .filter((part) => part.length > 0);
      const valid =
        parts.length > 0 &&
        parts.every((part) => {
          if (LOCAL_RADII.has(part)) return true;
          const reference = part.match(/^var\(\s*(--r-[\w-]+)\s*\)$/);
          return reference !== null && R_TOKENS.has(reference[1] ?? "");
        });
      if (!valid) {
        findings.push(
          `${entry.path}: ${entry.selectors.join(", ")} ${declaration.prop}: ${declaration.value}`,
        );
      }
    }
  }
  return findings;
}

function zIndexFindings(target: Sheet[] = sheets): string[] {
  const findings: string[] = [];
  for (const sheet of target) {
    sheet.root.walkDecls("z-index", (declaration) => {
      const value = declaration.value.trim();
      if (LOCAL_Z.has(value)) return;
      const reference = value.match(/^var\(\s*(--z-[\w-]+)\s*\)$/);
      if (reference !== null && Z_TOKENS.has(reference[1] ?? "")) return;
      findings.push(`${sheet.path}: z-index ${value}`);
    });
  }
  return findings;
}

function animationFindings(entries: FlatRule[]): string[] {
  const findings: string[] = [];
  for (const entry of entries) {
    for (const declaration of entry.declarations) {
      if (!/^animation(?:-duration)?$/.test(declaration.prop)) continue;
      const raw = declaration.value.replace(/\s+/g, " ").trim();
      const value = declaration.important ? `${raw} !important` : raw;
      if (value === "none") continue;
      if (
        ANIMATION_WHITELIST.some(
          (allowed) =>
            allowed.path === entry.path &&
            allowed.selector === entry.selectors.join(", ") &&
            allowed.prop === declaration.prop &&
            allowed.value === value,
        )
      ) {
        continue;
      }
      // An animation that takes its timing from the motion tokens is already
      // on the scale; a raw duration must be whitelisted above.
      const tokenized = value.replace(/var\(\s*--dur-(?:fast|base|spin|pulse)\s*\)/g, "");
      if (
        /var\(\s*--dur-(?:fast|base|spin|pulse)\s*\)/.test(value) &&
        !/var\(\s*--dur-(?!(?:fast|base|spin|pulse)\s*\))/.test(value) &&
        !/\d+(?:\.\d+)?m?s\b/.test(tokenized)
      ) {
        continue;
      }
      findings.push(`${entry.path}: ${entry.selectors.join(", ")} ${declaration.prop}: ${value}`);
    }
  }
  return findings;
}

const ALLOWED_FONT_WEIGHTS = new Set(["400", "500", "600", "inherit"]);

function fontWeightFindings(entries: FlatRule[]): string[] {
  const findings: string[] = [];
  for (const entry of entries) {
    for (const declaration of entry.declarations) {
      if (declaration.prop !== "font-weight") continue;
      const value = declaration.value.trim();
      if (!ALLOWED_FONT_WEIGHTS.has(value)) {
        findings.push(`${entry.path}: ${entry.selectors.join(", ")} font-weight: ${value}`);
      }
    }
  }
  return findings;
}

const RAW_KEYWORD_EASING = /(?<![-\w])(?:ease(?:-in|-out|-in-out)?|linear)(?![-\w])/i;

function transitionEasingFindings(target: Sheet[] = sheets): string[] {
  const findings: string[] = [];
  for (const sheet of target) {
    sheet.root.walkDecls((declaration) => {
      if (!/^(?:transition|transition-timing-function)$/.test(declaration.prop)) return;
      const value = declaration.value.replace(/\s+/g, " ").trim();
      if (declaration.prop === "transition" && value === "none") return;
      for (const arm of splitTopLevelCommas(value)) {
        const part = arm.trim();
        const withoutToken = part.replace(/var\(\s*--ease-soft\s*\)/g, "");
        if (
          RAW_KEYWORD_EASING.test(withoutToken) ||
          /\bcubic-bezier\(/i.test(withoutToken) ||
          !/var\(\s*--ease-soft\s*\)/.test(part)
        ) {
          findings.push(`${sheet.path}: ${declaration.prop}: ${value}`);
          break;
        }
      }
    });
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
    expect(borderShadowFindings(flat)).toEqual([]);

    const fixture = fixtureEntries(`
      @layer primitives {
        .probe-mix { border: 1px solid var(--line); box-shadow: var(--elev-card); }
        .probe-focus { border: 1px solid var(--line); }
        .probe-focus:focus-visible { border-color: var(--ink); box-shadow: var(--focus-ring); }
        .probe-ok { border: 1px solid var(--line); }
        .probe-popover { box-shadow: var(--elev-popover); }
        .probe-focus-pair, .probe-focus-pair:focus-visible {
          border: 1px solid var(--line);
          box-shadow: var(--focus-ring);
        }
        .probe-hover { border: 1px solid var(--line); }
        .probe-hover:hover { box-shadow: var(--elev-card); }
        .probe-hover-not { border: 1px solid var(--line); }
        .probe-hover-not:hover:not(:disabled) { box-shadow: var(--elev-card); }
        .probe-active { border: 1px solid var(--line); }
        .probe-active:active { box-shadow: var(--elev-card); }
        .probe-where-hover { border: 1px solid var(--line); }
        .probe-where-hover:where(:hover) { box-shadow: var(--elev-card); }
        .probe-is-hover { border: 1px solid var(--line); }
        .probe-is-hover:is(:hover, :active) { box-shadow: var(--elev-card); }
        .probe-not-focus { border: 1px solid var(--line); }
        .probe-not-focus:hover:not(:focus-visible) { box-shadow: var(--elev-card); }
        .probe-hover-border { border: 1px solid var(--line); }
        .probe-hover-border:hover { border-color: var(--line-strong); }
        .probe-hover-focus { border: 1px solid var(--line); }
        .probe-hover-focus:hover:focus-visible { box-shadow: var(--focus-ring); }
        .probe-pane { border-left: 1px solid var(--line); }
        .probe-wide .probe-pane { box-shadow: var(--elev-popover); }
        .probe-cleared .probe-pane { border-left: 0; box-shadow: var(--elev-popover); }
        .probe-media .probe-pane { box-shadow: var(--elev-popover); }
        .probe-pane::after { box-shadow: var(--elev-popover); }
        .probe-has:has(.probe-pane) { box-shadow: var(--elev-popover); }
        @media (max-width: 900px) {
          .probe-media .probe-pane { border-left: 0; box-shadow: none; }
        }
      }
      @layer primitives {
        .probe-popover { border: 1px solid var(--line); }
      }
    `);
    expect(borderShadowFindings(fixture)).toEqual([
      "fixture.css :: .probe-mix",
      "fixture.css :: .probe-popover",
      "fixture.css :: .probe-focus-pair",
      "fixture.css :: .probe-hover",
      "fixture.css :: .probe-hover-not",
      "fixture.css :: .probe-active",
      "fixture.css :: .probe-where-hover",
      "fixture.css :: .probe-is-hover",
      "fixture.css :: .probe-not-focus",
      "fixture.css :: .probe-wide .probe-pane inherits border-left from .probe-pane",
      "fixture.css :: .probe-media .probe-pane inherits border-left from .probe-pane",
    ]);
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
        .probe-focus-within:focus-within { box-shadow: var(--focus-ring); }
        .probe-elevation { box-shadow: var(--elev-card); }
        .probe-multi { box-shadow: var(--elev-card), 0 0 0 1px red; }
        .probe-arbitrary { box-shadow: 0 0 10px red; }
        .probe-rest-ring { box-shadow: var(--focus-ring); }
        .probe-unknown-elevation { box-shadow: var(--elev-bogus); }
        .bav__dot { box-shadow: 0 0 0 2px var(--dot-cutout, var(--sidebar)); }
        .probe-grouped, .probe-grouped:focus-visible { box-shadow: var(--focus-ring); }
        .probe-grouped-border, .probe-grouped-border:focus-visible {
          border: 1px solid var(--line);
          box-shadow: var(--focus-ring);
        }
      }
    `);
    expect(shadowFindings(fixture)).toEqual([
      "fixture.css: .probe-inset box-shadow: inset 0 0 10px red",
      "fixture.css: .probe-focus-inset:focus-visible box-shadow: inset 0 0 10px red",
      "fixture.css: .probe-focus-elevation:focus-visible box-shadow: var(--elev-card)",
      "fixture.css: .probe-multi box-shadow: var(--elev-card), 0 0 0 1px red",
      "fixture.css: .probe-arbitrary box-shadow: 0 0 10px red",
      "fixture.css: .probe-rest-ring box-shadow: var(--focus-ring)",
      "fixture.css: .probe-unknown-elevation box-shadow: var(--elev-bogus)",
      "fixture.css: .bav__dot box-shadow: 0 0 0 2px var(--dot-cutout, var(--sidebar))",
      "fixture.css: .probe-grouped box-shadow: var(--focus-ring)",
      "fixture.css: .probe-grouped-border box-shadow: var(--focus-ring)",
    ]);
    expect(borderShadowFindings(fixture)).toEqual(["fixture.css :: .probe-grouped-border"]);
  });

  it("keeps the keyboard focus ring alive under a higher-layer control shadow", () => {
    expect(focusRingFindings(flat)).toEqual([]);

    const fixture = fixtureEntries(`
      @layer primitives {
        .file-card { box-shadow: var(--elev-card); }
        .file-card:focus-visible { box-shadow: var(--focus-ring); }
        .bpe__colour.is-selected {
          box-shadow: 0 0 0 2px var(--raised), 0 0 0 3.5px var(--ink);
        }
        .bpe__colour.is-selected:focus-visible { box-shadow: var(--focus-ring); }
        .search-input__field { box-shadow: none; }
        .search-input:has(.search-input__field:focus-visible) {
          box-shadow: var(--focus-ring);
        }
      }
      @layer pages {
        .probe-page .file-card { box-shadow: none; }
        .probe-page .bpe__colour.is-selected { box-shadow: none; }
        .probe-page .screen__mode-btn--on { box-shadow: 0 1px 2px black; }
        .probe-fixed .file-card { box-shadow: none; }
        .probe-fixed .file-card:focus-visible { box-shadow: var(--focus-ring); }
      }
    `);
    expect(focusRingFindings(fixture)).toEqual([
      "fixture.css: .probe-page .file-card box-shadow: none",
      "fixture.css: .probe-page .bpe__colour.is-selected box-shadow: none",
      "fixture.css: .probe-page .screen__mode-btn--on box-shadow: 0 1px 2px black",
    ]);
  });

  it("gates every normal-color focus ring provider to keyboard modality and forced-colors: none", () => {
    expect(focusModalityFindings(flat)).toEqual([]);

    const fixture = fixtureEntries(`
      @layer primitives {
        @media (forced-colors: none) {
          :where(html:not([data-input-modality="pointer"])) .probe-gated:focus-visible {
            box-shadow: var(--focus-ring);
          }
          :where(html:not([data-input-modality="pointer"])) .probe-gated-outline:focus-visible {
            outline: 2px solid var(--focus);
          }
        }
        .probe-ungated:focus-visible { box-shadow: var(--focus-ring); }
        .probe-plain-focus:focus { box-shadow: var(--focus-ring); }
        .probe-border-focus:focus-visible { border: 2px solid var(--focus); }
        .probe-shadow-focus:focus-visible { box-shadow: 0 0 0 2px var(--focus); }
        .probe-wrong-parent[data-input-modality="pointer"]:focus-visible {
          box-shadow: var(--focus-ring);
        }
        :where(body:not([data-input-modality="pointer"])) .probe-body:focus-visible {
          box-shadow: var(--focus-ring);
        }
        :where(html[data-input-modality="pointer"]) .probe-pointer-gate:focus-visible {
          box-shadow: var(--focus-ring);
        }
        :where(html:not([data-input-modality="pointer"])) .probe-no-forced:focus-visible {
          box-shadow: var(--focus-ring);
        }
        @media (forced-colors: active) {
          .probe-forced:focus-visible { outline: 2px solid Highlight; }
          .probe-forced-app:focus-visible { outline: 2px solid var(--focus); }
        }
      }
    `);
    expect(focusModalityFindings(fixture)).toEqual([
      "fixture.css: .probe-ungated:focus-visible paints a focus ring without the keyboard gate",
      "fixture.css: .probe-plain-focus:focus paints a focus ring without the keyboard gate",
      "fixture.css: .probe-border-focus:focus-visible paints a focus ring without the keyboard gate",
      "fixture.css: .probe-shadow-focus:focus-visible paints a focus ring without the keyboard gate",
      'fixture.css: .probe-wrong-parent[data-input-modality="pointer"]:focus-visible must gate focus rings only through :where(html:not([data-input-modality="pointer"])) on html',
      'fixture.css: :where(body:not([data-input-modality="pointer"])) .probe-body:focus-visible must gate focus rings only through :where(html:not([data-input-modality="pointer"])) on html',
      'fixture.css: :where(html[data-input-modality="pointer"]) .probe-pointer-gate:focus-visible must gate focus rings only through :where(html:not([data-input-modality="pointer"])) on html',
      'fixture.css: :where(html:not([data-input-modality="pointer"])) .probe-no-forced:focus-visible gates a focus ring outside @media (forced-colors: none)',
      "fixture.css: .probe-forced-app:focus-visible paints the app focus ring under forced-colors",
    ]);

    const gated = fixtureEntries(`
      @layer primitives {
        .probe-kept { box-shadow: var(--elev-card); }
        @media (forced-colors: none) {
          :where(html:not([data-input-modality="pointer"])) .probe-kept:focus-visible {
            box-shadow: var(--focus-ring);
          }
        }
      }
    `);
    expect(focusRingFindings(gated)).toEqual([]);
  });

  it("clears both outline and box-shadow for every pointer-return focus stop in normal colors", () => {
    const violations: string[] = [];
    const cleared = new Map<string, Set<string>>();
    for (const entry of flat) {
      for (const selector of entry.selectors) {
        if (!/\[data-pointer-return\]:focus-visible/.test(selector)) continue;
        if (!entry.media.some((query) => /forced-colors\s*:\s*none/.test(query))) {
          violations.push(`${entry.path}: ${selector} is outside @media (forced-colors: none)`);
        }
        const key = `${entry.path} :: ${selector}`;
        const props = cleared.get(key) ?? new Set<string>();
        cleared.set(key, props);
        for (const declaration of entry.declarations) {
          if (declaration.prop !== "outline" && declaration.prop !== "box-shadow") continue;
          if (declaration.value.trim() !== "none") {
            violations.push(
              `${entry.path}: ${selector} sets ${declaration.prop}: ${declaration.value.trim()}`,
            );
            continue;
          }
          props.add(declaration.prop);
        }
      }
    }
    expect(cleared.size).toBeGreaterThan(0);
    for (const [key, props] of cleared) {
      if (!props.has("outline")) violations.push(`${key} never clears outline`);
      if (!props.has("box-shadow")) violations.push(`${key} never clears box-shadow`);
    }
    expect(violations).toEqual([]);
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

  it("eases every transition through var(--ease-soft), never raw keyword easings", () => {
    expect(transitionEasingFindings(sheets)).toEqual([]);

    const fixture = parseSheet(
      "fixture.css",
      `
      @layer primitives {
        .ok { transition: opacity var(--dur-fast) var(--ease-soft), color var(--dur-base) var(--ease-soft); }
        .ok-none { transition: none; }
        .ok-fn { transition-timing-function: var(--ease-soft); }
        .ok-spin { animation: spin var(--dur-spin) linear infinite; }
        .bad-ease { transition: opacity var(--dur-fast) ease; }
        .bad-ease-in { transition: opacity var(--dur-fast) ease-in; }
        .bad-ease-out { transition: opacity var(--dur-fast) ease-out; }
        .bad-ease-in-out { transition: opacity var(--dur-fast) ease-in-out; }
        .bad-implicit { transition: opacity var(--dur-fast); }
        .bad-fn { transition-timing-function: ease-out; }
      }
    `,
    );
    expect(transitionEasingFindings([fixture])).toEqual([
      "fixture.css: transition: opacity var(--dur-fast) ease",
      "fixture.css: transition: opacity var(--dur-fast) ease-in",
      "fixture.css: transition: opacity var(--dur-fast) ease-out",
      "fixture.css: transition: opacity var(--dur-fast) ease-in-out",
      "fixture.css: transition: opacity var(--dur-fast)",
      "fixture.css: transition-timing-function: ease-out",
    ]);
  });

  it("takes letter spacing from the tracking scale except mono code display", () => {
    // The four tracking tokens close to zero in Chinese, so a literal would
    // escape that override. Only monospace verification codes keep their
    // spacing: the reader compares their glyphs one at a time.
    expect(trackingFindings(flat)).toEqual([]);

    // A grouped rule may not lend the code display exemption to a page class:
    // the non-code arm keeps the literal spacing and is reported on its own.
    const fixture = fixtureEntries(`
      @layer primitives {
        .host__code, .page-prose { letter-spacing: 0.16em; }
      }
    `);
    expect(trackingFindings(fixture)).toEqual(["fixture.css: .page-prose letter-spacing: 0.16em"]);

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
    // The bundled Chinese face carries 400, 500, and 600; intermediate or
    // synthetic weights blur the hierarchy, so every style rule stays on the
    // strict {400, 500, 600, inherit} allowlist (excluding @font-face rules).
    expect(fontWeightFindings(flat)).toEqual([]);

    const fixture = fixtureEntries(`
      @layer tokens {
        @font-face {
          font-family: "Inter";
          font-weight: 400 700;
        }
      }
      @layer primitives {
        .ok-400 { font-weight: 400; }
        .ok-500 { font-weight: 500; }
        .ok-600 { font-weight: 600; }
        .ok-inherit { font-weight: inherit; }
        .bad-450 { font-weight: 450; }
        .bad-540 { font-weight: 540; }
        .bad-550 { font-weight: 550; }
        .bad-700 { font-weight: 700; }
        .bad-bold { font-weight: bold; }
        .bad-normal { font-weight: normal; }
      }
    `);
    expect(fontWeightFindings(fixture)).toEqual([
      "fixture.css: .bad-450 font-weight: 450",
      "fixture.css: .bad-540 font-weight: 540",
      "fixture.css: .bad-550 font-weight: 550",
      "fixture.css: .bad-700 font-weight: 700",
      "fixture.css: .bad-bold font-weight: bold",
      "fixture.css: .bad-normal font-weight: normal",
    ]);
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

  it("keeps every shared/ui stylesheet strictly inside @layer primitives", () => {
    const sharedUiLayerFindings = (list = sheets): string[] => {
      const findings: string[] = [];
      for (const sheet of list) {
        if (!sheet.path.startsWith("shared/ui/")) continue;
        let sawPrimitives = false;
        sheet.root.walkAtRules("layer", (atRule) => {
          const name = atRule.params.trim();
          const opensBlock = atRule.nodes !== undefined && atRule.nodes !== null;
          const atTopLevel = atRule.parent === sheet.root;
          if (name === "primitives" && opensBlock && atTopLevel) {
            sawPrimitives = true;
          } else if (!atTopLevel) {
            findings.push(`${sheet.path}: nested @layer ${name || "(anonymous)"}`);
          } else if (!opensBlock) {
            findings.push(`${sheet.path}: statement @layer ${name || "(anonymous)"}`);
          } else {
            findings.push(`${sheet.path}: @layer ${name || "(anonymous)"}`);
          }
        });
        sheet.root.walkAtRules("import", (atRule) => {
          const layerMatch = atRule.params.match(/\blayer\s*\(([^)]*)\)/i);
          if (layerMatch && layerMatch[1]?.trim() !== "primitives") {
            findings.push(
              `${sheet.path}: @import layer(${layerMatch[1]?.trim() || "(anonymous)"})`,
            );
          } else if (/\blayer\b(?!\s*\()/i.test(atRule.params)) {
            findings.push(`${sheet.path}: @import anonymous layer`);
          }
        });
        if (!sawPrimitives) {
          findings.push(`${sheet.path}: missing @layer primitives`);
        }
      }
      return findings;
    };

    const sharedUiSheets = sheets.filter((sheet) => sheet.path.startsWith("shared/ui/"));
    expect(sharedUiSheets.length).toBeGreaterThan(0);
    expect(sharedUiLayerFindings()).toEqual([]);

    const fixtures = [
      parseSheet("shared/ui/Ok/Ok.css", "@layer primitives { .ok { color: var(--ink); } }"),
      parseSheet("shared/ui/Pages/Pages.css", "@layer pages { .bad { color: var(--ink); } }"),
      parseSheet("shared/ui/Multi/Multi.css", "@layer primitives { .a {} } @layer pages { .b {} }"),
      parseSheet("shared/ui/Anon/Anon.css", "@layer { .bad {} }"),
      parseSheet(
        "shared/ui/Nested/Nested.css",
        "@layer primitives { @layer primitives { .bad {} } }",
      ),
      parseSheet("shared/ui/Stmt/Stmt.css", "@layer primitives;"),
      parseSheet(
        "shared/ui/Import/Import.css",
        '@import "./x.css" layer(pages); @layer primitives { .ok {} }',
      ),
      parseSheet("shared/ui/Bare/Bare.css", ".bare { color: var(--ink); }"),
    ];
    expect(sharedUiLayerFindings(fixtures)).toEqual([
      "shared/ui/Pages/Pages.css: @layer pages",
      "shared/ui/Pages/Pages.css: missing @layer primitives",
      "shared/ui/Multi/Multi.css: @layer pages",
      "shared/ui/Anon/Anon.css: @layer (anonymous)",
      "shared/ui/Anon/Anon.css: missing @layer primitives",
      "shared/ui/Nested/Nested.css: nested @layer primitives",
      "shared/ui/Stmt/Stmt.css: statement @layer primitives",
      "shared/ui/Stmt/Stmt.css: missing @layer primitives",
      "shared/ui/Import/Import.css: @import layer(pages)",
      "shared/ui/Bare/Bare.css: missing @layer primitives",
    ]);
  });

  it("stacks through the four z tokens, never a bare tier number", () => {
    // -1/0/1/2 are local paint order (with -1 punching behind the parent and
    // auto clearing a stale context); anything above them names the tier it
    // belongs to, or two overlays collide by source order.
    expect(zIndexFindings()).toEqual([]);
    const fixture = [
      parseSheet(
        "fixture.css",
        `
      @layer primitives {
        .z-zero { z-index: 0; }
        .z-one { z-index: 1; }
        .z-two { z-index: 2; }
        .z-back { z-index: -1; }
        .z-auto { z-index: auto; }
        .z-tier { z-index: var(--z-overlay); }
        .z-four { z-index: 4; }
        .z-ten { z-index: 10; }
        .z-negative { z-index: -2; }
        .z-bogus { z-index: var(--z-bogus); }
      }
    `,
      ),
    ];
    expect(zIndexFindings(fixture)).toEqual([
      "fixture.css: z-index 4",
      "fixture.css: z-index 10",
      "fixture.css: z-index -2",
      "fixture.css: z-index var(--z-bogus)",
    ]);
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

  it("keeps every border radius on the radius token scale or a local step", () => {
    expect(radiusFindings(flat)).toEqual([]);
    const fixture = fixtureEntries(`
      @layer primitives {
        .r-token { border-radius: var(--r-sm); }
        .r-shorthand { border-radius: var(--r-sheet) var(--r-sheet) 0 0; }
        .r-dot { border-radius: 50%; }
        .r-local { border-radius: 2px; }
        .r-bogus { border-radius: 12px; }
        .r-raw-pill { border-radius: 999px; }
        .r-unknown-token { border-radius: var(--r-bogus); }
        .r-spacing { border-radius: var(--sp-2); }
        .r-calc { border-radius: calc(var(--h-composer) / 2); }
      }
    `);
    expect(radiusFindings(fixture)).toEqual([
      "fixture.css: .r-bogus border-radius: 12px",
      "fixture.css: .r-raw-pill border-radius: 999px",
      "fixture.css: .r-unknown-token border-radius: var(--r-bogus)",
      "fixture.css: .r-spacing border-radius: var(--sp-2)",
      "fixture.css: .r-calc border-radius: calc(var(--h-composer) / 2)",
    ]);
  });

  it("keeps every interactive control height on the height token scale", () => {
    expect(heightTokenFindings(flat)).toEqual([]);
    const fixture = fixtureEntries(`
      @layer primitives {
        .btn { min-height: var(--h-ctl-md); }
        .btn--raw { min-height: 40px; }
        .input { height: var(--h-ctl-sm); }
        .input--bare { height: 32px; }
        button { min-height: 44px; }
        .check { min-height: 40px; }
        .btn--cap { max-height: 24px; }
      }
    `);
    expect(heightTokenFindings(fixture)).toEqual([
      "fixture.css: .btn--raw min-height: 40px",
      "fixture.css: .input--bare height: 32px",
      "fixture.css: button min-height: 44px",
      "fixture.css: .check min-height: 40px",
      "fixture.css: .btn--cap max-height: 24px",
    ]);
  });

  it("keeps the compact row token on the fine-pointer process row button only", () => {
    expect(compactRowTokenFindings(flat)).toEqual([]);
    const fixture = fixtureEntries(
      `
        :root {
          --compact-alias: var(--h-row-compact);
        }
        @layer primitives {
          .btn { min-height: var(--h-row-compact, 28px); }
          .input { height: calc(var(--h-row-compact) + 2px); }
          .activity__row { min-height: var(--h-row-compact); }
        }
      `,
      "pages/chat/ui/ActivityCard.css",
    );
    expect(compactRowTokenFindings(fixture)).toEqual([
      "pages/chat/ui/ActivityCard.css: :root --compact-alias: var(--h-row-compact)",
      "pages/chat/ui/ActivityCard.css: .btn min-height: var(--h-row-compact, 28px)",
      "pages/chat/ui/ActivityCard.css: .input height: calc(var(--h-row-compact) + 2px)",
    ]);
  });

  it("keeps every ActivityCard hover behind hover: hover", () => {
    expect(bareHoverFindings(flat, "pages/chat/ui/ActivityCard.css")).toEqual([]);
    const fixture = fixtureEntries(`
      @layer pages {
        .activity__row-btn:hover { color: var(--ink); }
        @media not (hover: hover) {
          .activity__row-btn:hover .activity__row-chev { opacity: 1; }
        }
        @media (hover: hover), (max-width: 900px) {
          .activity__head:hover { background: var(--ink-hover-soft); }
        }
        @media (hover: hover) {
          .activity__details:hover { color: var(--ink); }
        }
      }
    `);
    expect(bareHoverFindings(fixture, "fixture.css")).toEqual([
      "fixture.css: .activity__row-btn:hover",
      "fixture.css: .activity__row-btn:hover .activity__row-chev",
      "fixture.css: .activity__head:hover",
    ]);
  });

  it("keeps the shared ghost hover behind hover: hover", () => {
    const ghost = flat.filter(
      (entry) =>
        entry.path === "shared/ui/Button/Button.css" &&
        entry.selectors.some((selector) => /\.btn--ghost(?:-danger)?:hover/.test(selector)),
    );
    expect(ghost.length).toBeGreaterThan(0);
    expect(bareHoverFindings(ghost, "shared/ui/Button/Button.css")).toEqual([]);
  });

  it("times every animation through the motion tokens or the exact keyframe whitelist", () => {
    expect(animationFindings(flat)).toEqual([]);
    const fixture = fixtureEntries(`
      @layer primitives {
        .probe-token { animation: fade var(--dur-fast) linear; }
        .probe-spin { animation: spin var(--dur-spin) linear infinite; }
        .probe-pulse { animation: pulse var(--dur-pulse) var(--ease-soft) infinite; }
        .probe-none { animation: none; }
        .probe-raw { animation: spin 500ms linear infinite; }
        .probe-raw-duration { animation-duration: 250ms; }
        .probe-unknown-dur { animation: fade var(--dur-bogus) linear; }
        .probe-transition { transition: opacity 120ms linear; }
        .probe-transition-token { transition: opacity var(--dur-fast) linear; }
      }
    `);
    expect(animationFindings(fixture)).toEqual([
      "fixture.css: .probe-raw animation: spin 500ms linear infinite",
      "fixture.css: .probe-raw-duration animation-duration: 250ms",
      "fixture.css: .probe-unknown-dur animation: fade var(--dur-bogus) linear",
    ]);
  });

  it("keeps the tracking scale closed to its four tokens and one Chinese close", () => {
    const base = customProps(":root");
    const tracking = Object.keys(base)
      .filter((name) => name.startsWith("--tracking-"))
      .sort();
    expect(tracking).toEqual([
      "--tracking-display",
      "--tracking-heading",
      "--tracking-label",
      "--tracking-tight",
    ]);
    expect(
      Object.keys(customProps(':root[data-theme="dark"]')).filter((name) =>
        name.startsWith("--tracking-"),
      ),
    ).toEqual([]);
    const findings: string[] = [];
    for (const entry of flat) {
      const baseScale =
        entry.path === "shared/styles/tokens.css" &&
        entry.layer === "tokens" &&
        entry.media.length === 0 &&
        entry.selectors.includes(":root");
      const chineseClose =
        entry.path === "shared/styles/overrides.css" &&
        entry.layer === "overrides" &&
        entry.selectors.includes('html[lang="zh-CN"]');
      for (const declaration of entry.declarations) {
        if (!declaration.prop.startsWith("--tracking-")) continue;
        if (baseScale || chineseClose) continue;
        findings.push(
          `${entry.path}: ${entry.selectors.join(", ")} ${declaration.prop}: ${declaration.value}`,
        );
      }
    }
    expect(findings).toEqual([]);
  });

  it("keeps phone controls on the 40px touch floor and inputs at 16px", () => {
    expect(touchFloorFindings(flat)).toEqual([]);
    expect(inputFontFindings(flat)).toEqual([]);

    const widths = [900, 560, 390, 360, 320];

    // Static px values and a mobile override are resolved per width; the
    // smaller desktop value still follows the width cascade.
    const fixture = fixtureEntries(`
      @layer primitives {
        button { min-height: 32px; }
        .input { font-size: 14px; }
        .input--bare { font-size: 13px; }
        .btn { min-width: 24px; }
        .icon-btn { width: 30px; }
        @media (max-width: 900px) {
          .input { font-size: 16px; }
          .btn { min-height: var(--h-ctl-md); min-width: var(--h-ctl-md); }
        }
        @media (min-width: 360px) {
          .icon-btn { width: 40px; }
        }
      }
    `);
    expect(touchFloorFindings(fixture)).toEqual([
      ...widths.map((width) => `fixture.css: button min-height: 32px (32px at ${width})`),
      "fixture.css: .icon-btn width: 30px (30px at 320)",
    ]);
    expect(inputFontFindings(fixture)).toEqual(
      widths.map((width) => `fixture.css: .input--bare font-size: 13px (13px at ${width})`),
    );

    // A token that shrinks at a narrow breakpoint must be read from that
    // width's token table, not from the 390px table: 360 and 320 fail while
    // 900/560/390 keep the wider 40px value.
    const shrinking = fixtureEntries(`
      @layer tokens {
        @media (width <= 360px) {
          :root { --h-ctl-md: 32px; }
        }
      }
      @layer primitives {
        .btn { min-height: var(--h-ctl-md); }
        .check { max-height: var(--h-ctl-md); }
      }
    `);
    expect(touchFloorFindings(shrinking)).toEqual([
      "fixture.css: .btn min-height: var(--h-ctl-md) (32px at 360)",
      "fixture.css: .check max-height: var(--h-ctl-md) (32px at 360)",
      "fixture.css: .btn min-height: var(--h-ctl-md) (32px at 320)",
      "fixture.css: .check max-height: var(--h-ctl-md) (32px at 320)",
    ]);

    // max-height and max-width are caps and must meet the floor too.
    const capped = fixtureEntries(`
      @layer primitives {
        .btn { max-height: 24px; }
        .icon-btn { max-width: 20px; }
      }
    `);
    expect(touchFloorFindings(capped)).toEqual(
      widths.flatMap((width) => [
        `fixture.css: .btn max-height: 24px (24px at ${width})`,
        `fixture.css: .icon-btn max-width: 20px (20px at ${width})`,
      ]),
    );

    // Layer order and !important decide the effective declaration, not source
    // order or the last matching rule.
    const layered = fixtureEntries(`
      @layer pages {
        .btn { min-height: 32px; }
      }
      @layer primitives {
        .btn { min-height: 48px; }
      }
    `);
    expect(touchFloorFindings(layered)).toEqual(
      widths.map((width) => `fixture.css: .btn min-height: 32px (32px at ${width})`),
    );
    const important = fixtureEntries(`
      @layer primitives {
        .btn { min-height: 32px !important; }
      }
      @layer pages {
        .btn { min-height: 48px; }
      }
    `);
    expect(touchFloorFindings(important)).toEqual(
      widths.map((width) => `fixture.css: .btn min-height: 32px (32px at ${width})`),
    );

    // A @container override is evaluated at the tested width too: the narrow
    // container rule applies at 390/360/320, not at 900/560.
    const container = fixtureEntries(`
      @layer primitives {
        .btn { min-height: 48px; }
        @container (max-width: 440px) {
          .btn { min-height: 32px; }
        }
      }
    `);
    expect(touchFloorFindings(container)).toEqual(
      widths
        .filter((width) => width <= 440)
        .map((width) => `fixture.css: .btn min-height: 32px (32px at ${width})`),
    );

    // Token values follow the same cascade as style rules. In a reversed layer
    // order pages (32px) is declared before primitives (40px); pages still wins
    // because it is the later layer. A source-order fold would read 40px and
    // miss the 360/320 shrink.
    const reversedLayers = fixtureEntries(`
      @layer pages {
        @media (width <= 360px) {
          :root { --h-ctl-md: 32px; }
        }
      }
      @layer primitives {
        @media (width <= 360px) {
          :root { --h-ctl-md: 40px; }
        }
      }
      @layer primitives { .btn { min-height: var(--h-ctl-md); } }
    `);
    expect(touchFloorFindings(reversedLayers)).toEqual([
      "fixture.css: .btn min-height: var(--h-ctl-md) (32px at 360)",
      "fixture.css: .btn min-height: var(--h-ctl-md) (32px at 320)",
    ]);

    // An !important token in the earlier primitives layer beats the later
    // pages layer's normal 40px even when the pages declaration comes last.
    const importantToken = fixtureEntries(`
      @layer primitives {
        @media (width <= 360px) {
          :root { --h-ctl-md: 32px !important; }
        }
      }
      @layer pages {
        @media (width <= 360px) {
          :root { --h-ctl-md: 40px; }
        }
      }
      @layer primitives { .btn { min-height: var(--h-ctl-md); } }
    `);
    expect(touchFloorFindings(importantToken)).toEqual([
      "fixture.css: .btn min-height: var(--h-ctl-md) (32px at 360)",
      "fixture.css: .btn min-height: var(--h-ctl-md) (32px at 320)",
    ]);

    // Comma-separated OR branches, chained ranges, and not() in token
    // overrides are read at the right widths.
    const commaToken = fixtureEntries(`
      @layer tokens {
        @media (max-width: 360px), (min-width: 1400px) {
          :root { --h-ctl-md: 32px; }
        }
      }
      @layer primitives { .btn { min-height: var(--h-ctl-md); } }
    `);
    expect(touchFloorFindings(commaToken)).toEqual([
      "fixture.css: .btn min-height: var(--h-ctl-md) (32px at 360)",
      "fixture.css: .btn min-height: var(--h-ctl-md) (32px at 320)",
    ]);
    const chainedToken = fixtureEntries(`
      @layer tokens {
        @media (300px <= width <= 360px) {
          :root { --h-ctl-md: 32px; }
        }
      }
      @layer primitives { .btn { min-height: var(--h-ctl-md); } }
    `);
    expect(touchFloorFindings(chainedToken)).toEqual([
      "fixture.css: .btn min-height: var(--h-ctl-md) (32px at 360)",
      "fixture.css: .btn min-height: var(--h-ctl-md) (32px at 320)",
    ]);
    const notToken = fixtureEntries(`
      @layer tokens {
        @media not (min-width: 361px) {
          :root { --h-ctl-md: 32px; }
        }
      }
      @layer primitives { .btn { min-height: var(--h-ctl-md); } }
    `);
    expect(touchFloorFindings(notToken)).toEqual([
      "fixture.css: .btn min-height: var(--h-ctl-md) (32px at 360)",
      "fixture.css: .btn min-height: var(--h-ctl-md) (32px at 320)",
    ]);

    // The real token values at each breakpoint are read from that width's own
    // table: desktop 36px, tablet/phone 40px; small control 32px vs 40px.
    expect(tokenTableAt(1280)["--h-ctl-md"]).toBe("36px");
    expect(tokenTableAt(1080)["--h-ctl-md"]).toBe("36px");
    expect(tokenTableAt(900)["--h-ctl-md"]).toBe("40px");
    expect(tokenTableAt(560)["--h-ctl-md"]).toBe("40px");
    expect(tokenTableAt(390)["--h-ctl-md"]).toBe("40px");
    expect(tokenTableAt(360)["--h-ctl-md"]).toBe("40px");
    expect(tokenTableAt(320)["--h-ctl-md"]).toBe("40px");
    expect(tokenTableAt(1080)["--h-ctl-sm"]).toBe("32px");
    expect(tokenTableAt(900)["--h-ctl-sm"]).toBe("40px");
  });

  it("evaluates chained width ranges, not, comma branches, and media types; unknown width features fail closed", () => {
    // Chained ranges and both operand orders.
    expect(queryAppliesAt("(300px <= width <= 560px)", 560)).toBe(true);
    expect(queryAppliesAt("(300px <= width <= 560px)", 300)).toBe(true);
    expect(queryAppliesAt("(300px <= width <= 560px)", 299)).toBe(false);
    expect(queryAppliesAt("(300px <= width <= 560px)", 561)).toBe(false);
    expect(queryAppliesAt("(560px >= width >= 300px)", 390)).toBe(true);
    expect(queryAppliesAt("(width > 320px) and (width <= 560px)", 390)).toBe(true);
    expect(queryAppliesAt("(width > 320px) and (width <= 560px)", 320)).toBe(false);
    expect(queryAppliesAt("(width > 320px) and (width < 360px)", 360)).toBe(false);

    // `not` negates a whole branch, including a media type.
    expect(queryAppliesAt("not (max-width: 560px)", 900)).toBe(true);
    expect(queryAppliesAt("not (max-width: 560px)", 390)).toBe(false);
    expect(queryAppliesAt("not screen and (max-width: 560px)", 900)).toBe(true);
    expect(queryAppliesAt("not screen and (max-width: 560px)", 390)).toBe(false);
    expect(queryAppliesAt("print and (max-width: 560px)", 390)).toBe(false);
    expect(queryAppliesAt("not print and (max-width: 560px)", 900)).toBe(true);

    // Comma-separated branches are OR, not an intersection.
    expect(queryAppliesAt("(max-width: 360px), (min-width: 900px)", 320)).toBe(true);
    expect(queryAppliesAt("(max-width: 360px), (min-width: 900px)", 900)).toBe(true);
    expect(queryAppliesAt("(max-width: 360px), (min-width: 900px)", 560)).toBe(false);
    expect(queryAppliesAt("not (max-width: 360px), (min-width: 900px)", 320)).toBe(false);
    expect(queryAppliesAt("not (max-width: 360px), (min-width: 900px)", 900)).toBe(true);

    // Parenthesised or/and nesting and non-width conditions.
    expect(queryAppliesAt("((max-width: 360px) or (min-width: 900px))", 320)).toBe(true);
    expect(queryAppliesAt("((max-width: 360px) or (min-width: 900px))", 560)).toBe(false);
    expect(queryAppliesAt("screen and (max-width: 900px)", 900)).toBe(true);
    expect(queryAppliesAt("print", 900)).toBe(false);
    expect(queryAppliesAt("(hover: hover) and (pointer: fine)", 900)).toBe(true);

    // Container names are stripped before the condition.
    expect(queryAppliesAt("board-lanes (min-width: 880px)", 900, "container")).toBe(true);
    expect(queryAppliesAt("board-lanes (width < 880px)", 390, "container")).toBe(true);

    // Unknown width syntax must throw instead of silently contributing no bound.
    expect(() => queryAppliesAt("(width > 40em)", 900)).toThrow(/Unparsed width feature/);
    expect(() => queryAppliesAt("(min-width: 40rem)", 900)).toThrow(/Unparsed width feature/);
    expect(() => queryAppliesAt("(width: 600px)", 600)).toThrow(/Unparsed width feature/);
    expect(() => queryAppliesAt("(400px < width > 800px)", 560)).toThrow(/chained width range/);
    expect(() => queryAppliesAt("(max-width: 900px), ", 900)).toThrow(/empty media query/);
  });

  it("keeps a shorter desktop window's welcome stage inside the die's entrance band", () => {
    // WelcomeDie plays the calibrated entrance only while the band between the
    // page header and the welcome title holds the motion's reach; otherwise it
    // renders a still, disabled die. The reach is the tap's, measured from the
    // die's centre, so at the reference size the band above the die's own top
    // edge must cover it. A tall window balances the group with a deep foot
    // inset, and that same inset in a shorter window lifts the stage until the
    // tap would clip the page header. This guard re-derives the whole ladder
    // from the stylesheets and the token table — the stage's composition, the
    // header's worst case, and each range's own bound — and checks the tightest
    // height of every range, so a range that opens too early fails here.
    const stage = ".launcher__body:has(.launcher__stage)";
    const sheet = "pages/desktop-launcher/ui/DesktopLauncher.css";
    // The desktop shell allows the window down to 720px wide, which lands in the
    // phone token table: every measurement that grows there uses that table.
    const narrowTokens = tokenTableAt(720);
    // The device safe area is an env() no guard can read; a zero inset is the
    // case every desktop window hits, and both insets grow by it equally.
    const tokens = { ...customProps(":root"), "--safe-bottom": "0px", "--safe-top": "0px" };
    // Every measurement below is the desktop base value, so it picks the rule
    // no media query scopes rather than whichever rule came last in the file.
    // A selector may own several unscoped rules — a transition list before the
    // box itself — so the caller names the declaration it needs and gets the
    // rule that carries it.
    const baseRuleIn = (selector: string, path: string, property: string): FlatRule => {
      const rule = findFlatRules(selector, { path }).find(
        (one) =>
          one.media.length === 0 &&
          one.declarations.some((declaration) => declaration.prop === property),
      );
      if (!rule) throw new Error(`no unscoped ${selector} rule with ${property} in ${path}`);
      return rule;
    };
    const baseRule = (selector: string, property = "width"): FlatRule =>
      baseRuleIn(selector, sheet, property);
    const declaredValue = (rule: FlatRule, property: string): string => {
      const found = rule.declarations.filter((one) => one.prop === property).at(-1)?.value;
      if (found === undefined) throw new Error(`no ${property} on ${rule.selectors.join(", ")}`);
      return found;
    };
    const length = (value: string): number => {
      const resolved = resolveLength(value, tokens);
      if (resolved === null) throw new Error(`not a px length: ${value}`);
      return resolved;
    };
    // A shorthand falls back to the edge the caller asks for, so a rule that
    // writes `margin: 34px auto 0` still answers for its top edge.
    const edge = (rule: FlatRule, box: string, side: string, index: number): number => {
      const longhand = rule.declarations.filter((one) => one.prop === `${box}-${side}`).at(-1);
      if (longhand) return length(longhand.value);
      const parts = cssValueParts(declaredValue(rule, box));
      const picked = parts.length === 1 ? parts[0] : parts[index];
      if (picked === undefined)
        throw new Error(`no ${side} ${box} on ${rule.selectors.join(", ")}`);
      return length(picked);
    };

    const die = baseRule(".launcher__die", "width");
    const title = baseRule(".launcher__welcome-title", "font-size");
    const choices = baseRule(".launcher__choices", "margin");
    const dieWidth = length(declaredValue(die, "width"));
    // The reach table is calibrated for the reference sprite; a resize changes
    // the scale, so the band has to be measured at the size the die draws at.
    expect(dieWidth, "the welcome die draws at its reference size").toBe(WELCOME_DIE_SPRITE_PX);
    const stageHeight =
      dieWidth +
      edge(die, "margin", "bottom", 2) +
      length(declaredValue(title, "font-size")) * Number(declaredValue(title, "line-height")) +
      edge(choices, "margin", "top", 0) +
      length(declaredValue(choices, "gap")) +
      ["--h-ctl-lg", "--h-ctl-md"].reduce((total, name) => {
        // The shell's narrowest window takes the phone token table, where both
        // controls grow to the touch floor; measure that case, not the roomy
        // desktop one.
        const value = narrowTokens[name];
        if (value === undefined) throw new Error(`${name} does not resolve`);
        return total + length(value);
      }, 0);
    expect(Number.isFinite(stageHeight), "the welcome stage's height resolves").toBe(true);

    // The page header is a minimum height plus its padding and border, and its
    // tallest child is the language switch, which the narrow token table raises
    // to the touch floor. Take the taller of the two: the shell's narrowest
    // window is the case that must still fit.
    const headRule = baseRuleIn(".page__head", "shared/ui/PageHeader/PageHeader.css", "padding");
    const headPad = length(cssValueParts(declaredValue(headRule, "padding"))[0] ?? "");
    const headBorder = length(cssValueParts(declaredValue(headRule, "border-bottom"))[0] ?? "");
    const switchRule = baseRuleIn(
      ".locale-switch",
      "shared/ui/LocaleSwitch/LocaleSwitch.css",
      "height",
    );
    const switchHeight =
      narrowTokens[/^var\(\s*(--[\w-]+)/.exec(declaredValue(switchRule, "height"))?.[1] ?? ""];
    if (switchHeight === undefined)
      throw new Error("the language switch's height does not resolve");
    const headToken = narrowTokens["--h-head-page"];
    if (headToken === undefined) throw new Error("--h-head-page does not resolve");
    const headerBottom = Math.max(
      length(headToken),
      headPad * 2 + length(switchHeight) + headBorder,
    );
    const needed = WELCOME_DIE_TOP_REACH - dieWidth / 2;

    // Every height-scoped rule owns the range up to its own bound, and the base
    // rule owns whatever is taller than the highest of them. The band grows
    // with the window, so each range's tightest point is its lower edge.
    const insetsOf = (rule: FlatRule) => {
      const parts = cssValueParts(declaredValue(rule, "padding-block"));
      if (parts.length !== 2) throw new Error(`padding-block is not a pair: "${parts.join(" ")}"`);
      return { head: length(parts[0] ?? ""), foot: length(parts[1] ?? "") };
    };
    const heightBound = (rule: FlatRule): number | null => {
      const heights = rule.media.filter((query) =>
        /(?:^|\()\s*(?:max-|min-)?height\s*[:<>=]/.test(query),
      );
      const limits = heights.flatMap((query) => [...query.matchAll(/(\d+(?:\.\d+)?)px/g)]);
      return limits.length === 0 ? null : Math.max(...limits.map((match) => Number(match[1])));
    };
    const scoped = findFlatRules(stage, { path: sheet })
      .map((rule) => ({ rule, bound: heightBound(rule) }))
      .filter((entry): entry is { rule: FlatRule; bound: number } => entry.bound !== null)
      .map((entry) => ({ bound: entry.bound, insets: insetsOf(entry.rule) }))
      .sort((left, right) => left.bound - right.bound);
    if (scoped.length === 0) throw new Error(`no height-scoped ${stage} rule`);
    const base = {
      insets: insetsOf(baseRule(stage, "padding-block")),
      bound: Number.POSITIVE_INFINITY,
    };
    const ladder = [...scoped, base];
    // Below some height the stylesheet also hands the die its smaller size, and
    // the composition above is the reference one: that hand-off is the floor.
    const dieFloor = findFlatRules(/launcher__die/, { path: sheet })
      .flatMap((rule) =>
        rule.declarations.some((one) => one.prop === "width") ? [heightBound(rule) ?? 0] : [],
      )
      .reduce((high, one) => Math.max(high, one), 0);
    for (const [index, entry] of ladder.entries()) {
      const from = index === 0 ? 0 : (ladder[index - 1]?.bound ?? 0) + 1;
      const height = Math.max(from, dieFloor + 1);
      if (height > entry.bound) continue;
      const band =
        entry.insets.head +
        (height - headerBottom - entry.insets.head - entry.insets.foot - stageHeight) / 2;
      expect(
        band,
        `the die's entrance band from ${height}px to ${entry.bound === Number.POSITIVE_INFINITY ? "∞" : `${entry.bound}px`}`,
      ).toBeGreaterThanOrEqual(needed);
    }
  });
});

describe("the Bot overview's identity head", () => {
  // The gear, close, and Back controls are the head's own children and leave
  // the flow to sit in its corners. The name's pencil is a descendant inside
  // the identity row: a descendant selector that absolutely positions icon
  // buttons lifts it over the header and pulls the name off centre. This gate
  // keeps the corner rule on direct children only.
  it("positions only the head's own corner buttons, never the name row's pencil", () => {
    const sheet = "pages/chat/ui/ComputerPanel.css";
    const rules = flat.filter((entry) => entry.path === sheet);
    const headIconButton = (selector: string) =>
      /\.icon-btn\b/.test(selector) && /computer__head--identity/.test(selector);
    const positioned: { selector: string; position?: string }[] = [];
    for (const entry of rules) {
      const matches = entry.selectors.filter(headIconButton);
      if (matches.length === 0) continue;
      const position = entry.declarations.find((decl) => decl.prop === "position")?.value;
      for (const selector of matches) positioned.push({ selector, position });
    }
    expect(positioned.length).toBeGreaterThan(0);
    for (const { selector, position } of positioned) {
      if (position !== "absolute") continue;
      expect(selector).toMatch(
        /^\.computer__head--identity\s*>\s*\.icon-btn(?::[a-z-]+(?:\([^)]*\))?)*$/,
      );
    }
    // The row's own pencil keeps its explicit 40px target (44 on touch) and a
    // 16px mark, the same width as its mirror spacer.
    const edit = rules
      .filter((entry) => entry.selectors.includes(".computer__name-edit"))
      .flatMap((entry) => entry.declarations);
    expect(edit.find((decl) => decl.prop === "width")?.value).toBe("var(--h-ctl-lg)");
    expect(edit.find((decl) => decl.prop === "height")?.value).toBe("var(--h-ctl-lg)");
    const mark = rules
      .filter((entry) =>
        entry.selectors.some((selector) => /\.computer__name-edit\s+\.icon\b/.test(selector)),
      )
      .flatMap((entry) => entry.declarations);
    expect(mark.find((decl) => decl.prop === "width")?.value).toBe("16px");
    const spacer = rules
      .filter((entry) => entry.selectors.includes(".computer__name-space"))
      .flatMap((entry) => entry.declarations);
    expect(spacer.find((decl) => decl.prop === "width")?.value).toBe("var(--h-ctl-lg)");

    // Touch screens have no hover, so the avatar edit mark must explicitly
    // raise opacity back to 1 under `(hover: none)`.
    const touchVeil = rules
      .filter(
        (entry) =>
          entry.media.includes("(hover: none)") &&
          entry.selectors.includes(".computer__avatar-veil"),
      )
      .flatMap((entry) => entry.declarations);
    expect(touchVeil.find((decl) => decl.prop === "opacity")?.value).toBe("1");
  });

  it("keeps Bot settings pencil target, mobile share circle, and touch avatar mark consistent", () => {
    const botPanelTsx = productionTsx.find(
      (f) => f.path === "pages/chat/ui/botPanel/BotInfoTab.tsx",
    );
    expect(botPanelTsx).toBeTruthy();
    const pencilButton = botPanelTsx
      ? jsxElements(botPanelTsx).find(
          (el) =>
            el.tag === "IconButton" &&
            el.attributes.some(
              (a) =>
                !("spread" in a) &&
                a.name === "class" &&
                a.value.kind === "string" &&
                a.value.value.includes("bot-settings__identity-toggle"),
            ),
        )
      : undefined;
    expect(pencilButton).toBeTruthy();
    const pencilSize = pencilButton?.attributes.find((a) => !("spread" in a) && a.name === "size");
    expect(
      pencilSize && !("spread" in pencilSize) && pencilSize.value.kind === "string"
        ? pencilSize.value.value
        : undefined,
    ).toBe("lg");

    const rules = flat.filter((entry) => entry.path === "pages/chat/ui/BotPanel.css");
    const touchVeil = rules
      .filter(
        (entry) =>
          entry.media.includes("(hover: none)") &&
          entry.selectors.includes(".bot-settings__avatar-veil"),
      )
      .flatMap((entry) => entry.declarations);
    expect(touchVeil.find((decl) => decl.prop === "opacity")?.value).toBe("1");
    const mobileShare = rules
      .filter(
        (entry) =>
          entry.media.includes("(max-width: 900px)") &&
          entry.selectors.includes(".bot-settings__share"),
      )
      .flatMap((entry) => entry.declarations);
    expect(mobileShare.find((decl) => decl.prop === "width")?.value).toBe("var(--h-ctl-lg)");
    expect(mobileShare.find((decl) => decl.prop === "height")?.value).toBe("var(--h-ctl-lg)");
  });

  it("never double-pads the Computer execution policy fold body", () => {
    const rules = flat.filter(
      (entry) => entry.path === "pages/settings/ui/settings/ComputersSection.css",
    );
    const contentPads = rules
      .filter((entry) =>
        entry.selectors.some((selector) =>
          /\.computer-policy\s*>\s*\.disclosure__content$/.test(selector),
        ),
      )
      .flatMap((entry) => entry.declarations)
      .filter((decl) => decl.prop === "padding-inline");
    expect(contentPads).toHaveLength(0);
  });
});

describe("design-system convergence invariants", () => {
  it("keeps Button and IconButton aligned on the same control height and radius steps", () => {
    const readDecls = (path: string, selector: string): Map<string, string> => {
      const decls = new Map<string, string>();
      for (const entry of findFlatRules(selector, { path })) {
        if (entry.media.length > 0) continue;
        for (const decl of entry.declarations) decls.set(decl.prop, decl.value.trim());
      }
      return decls;
    };

    const btnMd = readDecls("shared/ui/Button/Button.css", ".btn");
    const btnSm = readDecls("shared/ui/Button/Button.css", ".btn--sm");
    const btnLg = readDecls("shared/ui/Button/Button.css", ".btn--lg");

    const iconXs = readDecls("shared/ui/IconButton/IconButton.css", ".icon-btn--xs");
    const iconSm = readDecls("shared/ui/IconButton/IconButton.css", ".icon-btn--sm");
    const iconMd = readDecls("shared/ui/IconButton/IconButton.css", ".icon-btn--md");
    const iconLg = readDecls("shared/ui/IconButton/IconButton.css", ".icon-btn--lg");

    expect(iconXs.get("height")).toBe("var(--h-pill-bar)");
    expect(iconSm.get("height")).toBe(btnSm.get("min-height"));
    expect(iconSm.get("border-radius")).toBe(btnSm.get("border-radius"));
    expect(iconMd.get("height")).toBe(btnMd.get("min-height"));
    expect(iconMd.get("border-radius")).toBe(btnMd.get("border-radius"));
    expect(iconLg.get("height")).toBe(btnLg.get("min-height"));
    expect(iconLg.get("border-radius")).toBe(btnMd.get("border-radius"));
  });

  it("remaps internal hairline, sunken, and wash tokens on every --card-surface container", () => {
    const LEAF_CARD_SURFACE = new Set<string>();
    const violations: string[] = [];
    for (const entry of flat) {
      if (entry.media.length > 0) continue;
      const bg = entry.declarations.find(
        (decl) => decl.prop === "background" || decl.prop === "background-color",
      );
      if (!bg || bg.value.trim() !== "var(--card-surface)") continue;
      const key = `${entry.path} :: ${entry.selectors.join(", ")}`;
      if (LEAF_CARD_SURFACE.has(key)) continue;

      const decls = new Map<string, string>();
      for (const same of flat) {
        if (same.path !== entry.path || same.media.length > 0) continue;
        if (same.selectors.join(", ") !== entry.selectors.join(", ")) continue;
        for (const decl of same.declarations) decls.set(decl.prop, decl.value.trim());
      }
      if (decls.get("--line") !== "var(--card-line)") {
        violations.push(`${key}: missing --line: var(--card-line)`);
      }
      if (decls.get("--line-strong") !== "var(--control-line)") {
        violations.push(`${key}: missing --line-strong: var(--control-line)`);
      }
      if (decls.get("--sunken") !== "var(--card-surface-subtle)") {
        violations.push(`${key}: missing --sunken: var(--card-surface-subtle)`);
      }
      if (decls.get("--accent-wash") !== "var(--card-surface-subtle)") {
        violations.push(`${key}: missing --accent-wash: var(--card-surface-subtle)`);
      }
    }
    expect(violations).toEqual([]);
  });

  it("never overrides --focus-ring or :focus-visible outline to a non-blue focus colour or drops forced-colors focus", () => {
    // Selectors that explicitly delegate the forced-colors Highlight outline
    // to a parent or child element while clearing the default outline here.
    const DELEGATED_FORCED_COLORS_FOCUS = new Set([
      "pages/boards/ui/TaskDialog.css :: .task-dialog__input:focus-visible",
      "pages/chat/ui/botPanel/BotShare.css :: .bot-share__face:focus-visible",
      "widgets/page-viewer/ui/PageViewer.css :: .file-card--preview:has(> .file-card__preview:focus-visible:not([data-pointer-return])) > .file-card__preview",
      "widgets/space-switcher/ui/SpaceList/SpaceList.css :: .spacelist--compact .spacelist__open:focus-visible",
    ]);
    const violations: string[] = [];
    for (const entry of flat) {
      for (const decl of entry.declarations) {
        if (decl.prop === "--focus-ring" && !decl.value.includes("var(--focus)")) {
          violations.push(
            `${entry.path}: ${entry.selectors.join(", ")} ${decl.prop}: ${decl.value}`,
          );
        }
        if (decl.prop !== "outline" && decl.prop !== "outline-color") continue;
        // Strip `:not(...)` so `:focus:not(:focus-visible)` is not treated as `:focus-visible`.
        const isFocusVisible = entry.selectors.some((sel) =>
          sel.replace(/:not\([^)]*\)/g, "").includes(":focus-visible"),
        );
        if (!isFocusVisible) continue;
        const val = decl.value.trim();
        const isClear = decl.prop === "outline" && (val === "none" || val === "0" || val === "0px");
        const inForcedColorsNone = entry.media.some((m) => /forced-colors\s*:\s*none/.test(m));
        const inForcedColorsActive = entry.media.some((m) => /forced-colors\s*:\s*active/.test(m));
        const isPointerSuppress = entry.selectors.every((s) => /data-pointer|--pointer/.test(s));
        const key = `${entry.path} :: ${entry.selectors.join(", ")}`;
        if (isClear) {
          if (
            entry.layer !== "reset" &&
            !inForcedColorsNone &&
            !isPointerSuppress &&
            !DELEGATED_FORCED_COLORS_FOCUS.has(key)
          ) {
            violations.push(
              `${entry.path}: ${entry.selectors.join(", ")} clears outline on :focus-visible in @layer ${entry.layer ?? "unlayered"} without @media (forced-colors: none)`,
            );
          }
          continue;
        }
        if (inForcedColorsActive && /\b(?:Highlight|CanvasText)\b/.test(val)) continue;
        if (!val.includes("var(--focus)")) {
          violations.push(
            `${entry.path}: ${entry.selectors.join(", ")} ${decl.prop}: ${val} must use var(--focus)`,
          );
        }
      }
    }
    expect(violations).toEqual([]);
  });

  it("gives every --elev-* floating surface a @media (forced-colors: active) outline", () => {
    const CLEAR_VAL = /^(?:none|0(?:px)?)$/;
    const leafClassOf = (selector: string): string | undefined => {
      const stripped = selector.replace(/:(?:has|not|is|where)\([^)]*\)/g, "");
      return stripped.match(/\.[a-zA-Z0-9_-]+/g)?.at(-1);
    };
    const forcedByPath = new Map<string, Set<string>>();
    const forcedGlobal = new Set<string>();
    for (const entry of flat) {
      if (!entry.media.some((m) => /forced-colors\s*:\s*active/.test(m))) continue;
      const paintsBoundary = entry.declarations.some(
        (d) => (d.prop === "outline" || d.prop === "border") && !CLEAR_VAL.test(d.value.trim()),
      );
      if (!paintsBoundary) continue;
      let set = forcedByPath.get(entry.path);
      if (!set) {
        set = new Set<string>();
        forcedByPath.set(entry.path, set);
      }
      for (const sel of entry.selectors) {
        const leaf = leafClassOf(sel);
        if (!leaf) continue;
        set.add(leaf);
        if (entry.layer === "primitives") forcedGlobal.add(leaf);
      }
    }
    const violations: string[] = [];
    for (const entry of flat) {
      if (entry.media.length > 0) continue;
      const shadow = entry.declarations.find((d) => d.prop === "box-shadow");
      if (!shadow || !/var\(--elev-(?:card|popover|dialog|composer)\)/.test(shadow.value)) continue;
      const covered = forcedByPath.get(entry.path);
      for (const sel of entry.selectors) {
        // Pseudo-element/focus/hover-only shadows do not define a resting surface.
        if (/:focus|:hover|::/.test(sel)) continue;
        const stripped = sel.replace(/:(?:has|not|is|where)\([^)]*\)/g, "");
        const classes = stripped.match(/\.[a-zA-Z0-9_-]+/g) ?? [];
        const leaf = classes.at(-1);
        if (!leaf) continue;
        const hasSharedPrimitiveCoverage = classes.some((cls) => forcedGlobal.has(cls));
        if (!hasSharedPrimitiveCoverage && !covered?.has(leaf)) {
          violations.push(`${entry.path}: ${sel} missing forced-colors outline`);
        }
      }
    }
    expect(violations).toEqual([]);
  });

  it("keeps the phone wait capsule bordered under forced colors", () => {
    const sheet = sheets.find((candidate) => candidate.path === "pages/chat/ui/chat/WaitJump.css");
    if (!sheet) throw new Error("no WaitJump.css");
    const entries = flat.filter((entry) => entry.path === sheet.path);
    const phone = entries.find(
      (entry) =>
        entry.media.some((query) => /width\s*<=\s*900px/.test(query)) &&
        entry.selectors.includes(".wait-slot .wait-jump") &&
        entry.declarations.some((decl) => decl.prop === "border" && decl.value.trim() === "0"),
    );
    if (!phone) throw new Error("no phone wait capsule border reset");
    const phoneLine = phone.rule.source?.start?.line ?? 0;
    const specificity = (selector: string) => selector.match(/\.[\w-]+/g)?.length ?? 0;
    const forced = entries.find(
      (entry) =>
        entry.media.some((query) => /forced-colors\s*:\s*active/.test(query)) &&
        entry.selectors.some(
          (selector) =>
            selector.endsWith(".wait-jump") &&
            selector.includes(".wait-slot") &&
            specificity(selector) >= specificity(".wait-slot .wait-jump"),
        ) &&
        entry.declarations.some(
          (decl) => decl.prop === "border" && decl.value.trim() === "1px solid ButtonText",
        ) &&
        (entry.rule.source?.start?.line ?? 0) > phoneLine,
    );
    expect(forced).toBeTruthy();
  });

  it("keeps the phone Thread WaitJump capsule raised and pointer-scoped to the button", () => {
    const path = "pages/chat/ui/ThreadView.css";
    const mobile = /max-width\s*:\s*900px/;
    const slot = findFlatRules(".thread-view > .dock > .chat__offscreen-threads.wait-slot", {
      path,
      media: mobile,
    }).flatMap((entry) => entry.declarations);
    expect(slot.find((decl) => decl.prop === "min-height")?.value.trim()).toBe("auto");
    expect(slot.find((decl) => decl.prop === "padding")?.value.trim()).toBe("0");
    expect(slot.find((decl) => decl.prop === "pointer-events")?.value.trim()).toBe("none");
    const jump = findFlatRules(
      ".thread-view > .dock > .chat__offscreen-threads.wait-slot .wait-jump",
      { path, media: mobile },
    ).flatMap((entry) => entry.declarations);
    expect(jump.find((decl) => decl.prop === "pointer-events")?.value.trim()).toBe("auto");
    expect(jump.find((decl) => decl.prop === "background")?.value.trim()).toBe("var(--raised)");
    expect(jump.find((decl) => decl.prop === "box-shadow")?.value.trim()).toBe(
      "var(--elev-composer)",
    );
  });

  it('requires an explicit variant on every <Button type="submit">', () => {
    const violations: string[] = [];
    for (const file of productionTsx) {
      for (const element of jsxElements(file)) {
        if (element.tag !== "Button") continue;
        const attrs = element.attributes.filter(
          (attr): attr is Exclude<typeof attr, { spread: true }> => !("spread" in attr),
        );
        const typeAttr = attrs.find((a) => a.name === "type");
        if (!typeAttr || typeAttr.value.kind !== "string" || typeAttr.value.value !== "submit") {
          continue;
        }
        if (!attrs.some((a) => a.name === "variant")) {
          violations.push(`${file.path}: <Button type="submit"> omits explicit variant prop`);
        }
      }
    }
    expect(violations).toEqual([]);
  });

  it("keeps mobile bottom sheets flush without double safe-bottom and SegmentedControl at >= 40px inner height", () => {
    const dialogLayerMobile = findFlatRules(".dialog-layer", {
      path: "shared/ui/DialogShell/DialogShell.css",
      media: /max-width:\s*900px/,
    }).flatMap((entry) => entry.declarations);
    const padding = dialogLayerMobile.find((decl) => decl.prop === "padding")?.value.trim() ?? "";
    expect(padding).not.toContain("--safe-bottom");

    const segmentedMobile = findFlatRules(".segmented", {
      path: "shared/ui/SegmentedControl/SegmentedControl.css",
      media: /max-width:\s*900px/,
    }).flatMap((entry) => entry.declarations);
    expect(segmentedMobile.find((decl) => decl.prop === "height")?.value.trim()).toBe(
      "var(--h-ctl-lg)",
    );
  });

  it("keeps every .icon size declaration on the four-step even icon scale (14/16/18/24px)", () => {
    const ALLOWED_ICON_SIZES = new Set(["14px", "16px", "18px", "24px", "var(--sp-4)"]);
    const ICON_SIZE_EXCEPTIONS = new Set([
      // Prose link globe follows surrounding body copy size.
      "shared/ui/Markdown/Markdown.css|.icon.md-link__icon|0.9em",
      // Large device illustration glyph in Computer settings.
      "pages/settings/ui/settings/ComputersSection.css|.computer-device__icon .icon|56px",
      "pages/settings/ui/settings/ComputersSection.css|.computer-device__icon .icon|44px",
      // The solo home entry's send glyph mirrors the composer's 20px arrow.
      "app/shell/Roster.css|.roster__solo-entry .icon|20px",
    ]);
    const violations: string[] = [];
    for (const entry of flat) {
      const iconSelectors = entry.selectors.filter((selector) =>
        targetClasses(selector).some((cls) => cls === "icon" || cls.startsWith("icon--")),
      );
      if (iconSelectors.length === 0) continue;
      for (const declaration of entry.declarations) {
        if (declaration.prop !== "width" && declaration.prop !== "height") continue;
        const value = declaration.value.trim();
        if (ALLOWED_ICON_SIZES.has(value)) continue;
        for (const selector of iconSelectors) {
          const key = `${entry.path}|${selector}|${value}`;
          if (!ICON_SIZE_EXCEPTIONS.has(key)) {
            violations.push(`${entry.path}: ${selector} ${declaration.prop}: ${value}`);
          }
        }
      }
    }
    expect(violations).toEqual([]);
  });

  it("keeps Group thread interaction states paint-only", () => {
    const PAINT_ONLY = new Set([
      "background",
      "background-color",
      "box-shadow",
      "color",
      "outline",
      "outline-color",
      "outline-offset",
      "outline-style",
      "outline-width",
    ]);
    const ROOT = /(?:^|[^a-zA-Z0-9_-])\.group-thread-root(?![a-zA-Z0-9_-])/;
    const STATE = /:(?:hover|focus-visible|active)(?![a-zA-Z0-9_-])/;
    const findings = (entries: FlatRule[]): string[] => {
      const violations: string[] = [];
      for (const entry of entries) {
        for (const selector of entry.selectors) {
          if (!ROOT.test(selector) || !STATE.test(selector)) continue;
          for (const declaration of entry.declarations) {
            if (PAINT_ONLY.has(declaration.prop)) continue;
            violations.push(`${entry.path}: ${selector} ${declaration.prop}: ${declaration.value}`);
          }
        }
      }
      return violations;
    };

    expect(findings(flat)).toEqual([]);

    const fixture = fixtureEntries(`
      .group-thread-root:hover { display: inline-block; }
      .group-thread-root:focus-visible { outline: 2px solid Highlight; color: var(--ink); }
      .group-thread-root:active { padding: 0 8px; }
      .group-thread-root:hover .group-thread-root__preview {
        display: inline-block;
        border: 1px solid red;
      }
    `);
    expect(findings(fixture)).toEqual([
      "fixture.css: .group-thread-root:hover display: inline-block",
      "fixture.css: .group-thread-root:active padding: 0 8px",
      "fixture.css: .group-thread-root:hover .group-thread-root__preview display: inline-block",
      "fixture.css: .group-thread-root:hover .group-thread-root__preview border: 1px solid red",
    ]);
  });

  it("clears the Point-and-Chat SVG scrim fill and highlights picker frames under forced-colors", () => {
    const forcedScrim = findFlatRules(".companion-picker__scrim-path", {
      path: "pages/companion-picker/ui/CompanionPicker.css",
      media: /forced-colors\s*:\s*active/,
    }).flatMap((entry) => entry.declarations);
    expect(forcedScrim.find((decl) => decl.prop === "fill")?.value.trim()).toBe("none");

    for (const selector of [".companion-picker__highlight", ".companion-picker__drag"]) {
      const forcedFrame = findFlatRules(selector, {
        path: "pages/companion-picker/ui/CompanionPicker.css",
        media: /forced-colors\s*:\s*active/,
      }).flatMap((entry) => entry.declarations);
      expect(forcedFrame.find((decl) => decl.prop === "border-color")?.value.trim()).toBe(
        "Highlight",
      );
    }
  });
});

describe("the single Primary Bot home styles", () => {
  const rosterPath = "app/shell/Roster.css";

  function soloDecl(selector: string, prop: string, media?: RegExp): string | undefined {
    const entries = findFlatRules(selector, { path: rosterPath }).filter((entry) =>
      media === undefined
        ? entry.media.length === 0
        : entry.media.some((query) => media.test(query)),
    );
    return entries
      .flatMap((entry) => entry.declarations)
      .filter((declaration) => declaration.prop === prop)
      .at(-1)
      ?.value.replace(/\s+/g, " ")
      .trim();
  }

  it("anchors the stage at 40% on a phone and 44% in the desktop sidebar", () => {
    expect(soloDecl(".roster--solo-primary", "--solo-center")).toBe("40%");
    expect(soloDecl(".roster--solo-primary", "--solo-edge")).toBe("var(--ink-4)");
    expect(soloDecl(".roster--solo-primary", "--solo-center", /width\s*>\s*900px/)).toBe("44%");
    expect(soloDecl(".roster--solo-primary .roster__list", "display")).toBe("block");
    expect(soloDecl(".roster--solo-primary .roster__list", "padding")).toBe("0");
    expect(soloDecl(".roster--solo-primary .roster__list", "overflow-y")).toBe("auto");
    expect(soloDecl(".roster__solo-canvas", "position")).toBe("relative");
    expect(soloDecl(".roster__solo-canvas", "height")).toBe("100%");
    expect(soloDecl(".roster__solo-canvas", "min-height")).toBe("364px");
    expect(soloDecl(".roster__solo-lane", "display")).toBe("grid");
    expect(soloDecl(".roster__solo-lane", "place-items")).toBe("center");
    expect(soloDecl(".roster--solo-primary .roster__solo-lane", "height")).toBe(
      "calc(2 * var(--solo-center))",
    );
    expect(
      soloDecl(".roster--solo-with-containers .roster__solo-lane", "height", /width\s*<=\s*900px/),
    ).toBe("clamp(232px, 48%, 360px)");
    expect(
      soloDecl(".roster--solo-with-containers .roster__solo-lane", "flex", /width\s*<=\s*900px/),
    ).toBe("none");
  });

  it("keeps the dock entry a single lightweight button with the stage's own lift", () => {
    expect(soloDecl(".roster__solo-dock", "position")).toBe("absolute");
    expect(soloDecl(".roster__solo-dock", "inset")).toBe("auto var(--gutter-page) var(--sp-4)");
    expect(soloDecl(".roster__solo-entry", "display")).toBe("flex");
    expect(soloDecl(".roster__solo-entry", "align-items")).toBe("center");
    expect(soloDecl(".roster__solo-entry", "justify-content")).toBe("space-between");
    expect(soloDecl(".roster__solo-entry", "height")).toBe("var(--h-composer)");
    expect(soloDecl(".roster__solo-entry", "gap")).toBe("var(--sp-2)");
    expect(soloDecl(".roster__solo-entry", "padding")).toBe("0 var(--sp-4) 0 var(--sp-5)");
    expect(soloDecl(".roster__solo-entry", "border")).toBe("0");
    expect(soloDecl(".roster__solo-entry", "border-radius")).toBe("var(--r-pill)");
    expect(soloDecl(".roster__solo-entry", "background")).toBe("var(--card-surface)");
    expect(soloDecl(".roster__solo-entry", "color")).toBe("var(--ink-3)");
    expect(soloDecl(".roster__solo-entry", "font-size")).toBe("var(--text-md)");
    expect(soloDecl(".roster__solo-entry", "box-shadow")).toBe(
      "0 0 0 1px var(--solo-edge), var(--elev-composer)",
    );
    expect(
      soloDecl(
        ':where(html:not([data-input-modality="pointer"])) .roster__solo-entry:focus-visible',
        "box-shadow",
        /forced-colors\s*:\s*none/,
      ),
    ).toBe("var(--focus-ring), var(--elev-composer-focus)");
    expect(soloDecl(".roster__solo-entry .icon", "width")).toBe("20px");
    expect(soloDecl(".roster__solo-entry .icon", "height")).toBe("20px");
    expect(soloDecl(".roster__solo-setup", "min-height")).toBe("var(--h-composer)");
    expect(soloDecl(".roster__solo-setup", "padding")).toBe("0 var(--sp-6)");
    expect(soloDecl(".roster__solo-setup", "border-radius")).toBe("var(--r-pill)");
    expect(soloDecl(".roster__solo-setup", "box-shadow")).toBe("inset 0 0 0 1px var(--solo-edge)");
    expect(
      soloDecl(
        ':where(html:not([data-input-modality="pointer"])) .roster__solo-setup:focus-visible',
        "box-shadow",
        /forced-colors\s*:\s*none/,
      ),
    ).toBe("var(--focus-ring)");
  });

  it("sizes the stage portrait and name for phone 1a, phone 1b, and desktop 1a", () => {
    expect(
      soloDecl(".roster--solo-primary .roster__item--primary", "width", /width\s*<=\s*900px/),
    ).toBe("min(calc(100% - 16px), 304px)");
    expect(
      soloDecl(
        ".roster--solo-with-containers .roster__item--primary",
        "width",
        /width\s*<=\s*900px/,
      ),
    ).toBe("min(100%, 304px)");
    expect(
      soloDecl(".roster--solo-primary .roster__item--primary", "width", /width\s*>\s*900px/),
    ).toBe("calc(100% - 16px)");
    expect(soloDecl(".roster--solo-primary .roster__row--primary", "padding")).toBe(
      "var(--sp-4) var(--sp-3)",
    );
    expect(soloDecl(".roster--solo-primary .roster__row--primary", "background")).toBe(
      "transparent",
    );
    expect(soloDecl(".roster--solo-primary .roster__row--primary", "gap")).toBe("0");
    expect(soloDecl(".roster--solo-primary .roster__row--primary", "min-height")).toBe("0");
    expect(
      soloDecl(
        ".roster--solo-primary .roster__row--primary .bav",
        "--bav-size",
        /width\s*<=\s*900px/,
      ),
    ).toBe("128px");
    expect(
      soloDecl(
        ".roster--solo-with-containers .roster__row--primary .bav",
        "--bav-size",
        /width\s*<=\s*900px/,
      ),
    ).toBe("112px");
    expect(
      soloDecl(
        ".roster--solo-primary .roster__row--primary .bav",
        "--bav-size",
        /width\s*>\s*900px/,
      ),
    ).toBe("96px");
    expect(
      soloDecl(
        ".roster--solo-primary .roster__row--primary .bav",
        "--bav-ground",
        /width\s*>\s*900px/,
      ),
    ).toBe("var(--sidebar)");
    expect(
      soloDecl(
        ".roster--solo-primary .roster__row--primary .bav",
        "--dot-cutout",
        /width\s*>\s*900px/,
      ),
    ).toBe("var(--sidebar)");
    expect(soloDecl(".roster--solo-primary .roster__row--primary .bav", "--bav-dot")).toBe("12px");
    expect(soloDecl(".roster--solo-primary .roster__row--primary .bav__dot", "top")).toBe("auto");
    expect(soloDecl(".roster--solo-primary .roster__row--primary .bav__dot", "right")).toBe("10%");
    expect(soloDecl(".roster--solo-primary .roster__row--primary .bav__dot", "bottom")).toBe("12%");
    expect(
      soloDecl(".roster--solo-primary .roster__row--primary .roster__name", "font-family"),
    ).toBe("var(--font-sans)");
    expect(soloDecl(".roster--solo-primary .roster__row--primary .roster__name", "font-size")).toBe(
      "var(--text-display)",
    );
    expect(
      soloDecl(".roster--solo-primary .roster__row--primary .roster__name", "font-weight"),
    ).toBe("600");
    expect(
      soloDecl(".roster--solo-primary .roster__row--primary .roster__name", "line-height"),
    ).toBe("var(--lh-tight)");
    expect(
      soloDecl(".roster--solo-primary .roster__row--primary .roster__name", "letter-spacing"),
    ).toBe("var(--tracking-display)");
    expect(
      soloDecl(".roster--solo-primary .roster__row--primary .roster__name", "font-variant-numeric"),
    ).toBe("tabular-nums");
    expect(
      soloDecl(
        ".roster--solo-primary .roster__row--primary .roster__name",
        "font-size",
        /width\s*>\s*900px/,
      ),
    ).toBe("var(--text-title)");
    expect(
      soloDecl(
        ".roster--solo-primary .roster__row--primary .roster__name",
        "letter-spacing",
        /width\s*>\s*900px/,
      ),
    ).toBe("0");
  });

  it("keeps one restrained status line and the static running dot", () => {
    expect(
      soloDecl(".roster--solo-primary .roster__row--primary .roster__solo-status", "font-size"),
    ).toBe("var(--text-sm)");
    expect(
      soloDecl(".roster--solo-primary .roster__row--primary .roster__solo-status", "line-height"),
    ).toBe("20px");
    expect(
      soloDecl(".roster--solo-primary .roster__row--primary .roster__solo-status", "max-width"),
    ).toBe("280px");
    expect(
      soloDecl(".roster--solo-primary .roster__row--primary .roster__solo-status", "margin-top"),
    ).toBe("var(--sp-1)");
    expect(
      soloDecl(".roster--solo-primary .roster__row--primary .roster__solo-status", "gap"),
    ).toBe("var(--sp-2)");
    expect(
      soloDecl(".roster--solo-with-containers .roster__row--primary .roster__solo-status", "gap"),
    ).toBe("var(--sp-2)");
    expect(
      soloDecl(
        ".roster--solo-primary .roster__row--primary .roster__solo-status--waiting",
        "color",
      ),
    ).toBe("var(--warning)");
    expect(
      soloDecl(
        ".roster--solo-primary .roster__row--primary .roster__solo-status--waiting",
        "font-weight",
      ),
    ).toBe("500");
    expect(
      soloDecl(
        ".roster--solo-primary .roster__row--primary .roster__solo-status--waiting",
        "max-height",
      ),
    ).toBe("40px");
    expect(
      soloDecl(
        ".roster--solo-primary .roster__row--primary .roster__solo-status--waiting",
        "white-space",
      ),
    ).toBe("normal");
    expect(
      soloDecl(
        ".roster--solo-with-containers .roster__row--primary .roster__solo-status--waiting",
        "white-space",
      ),
    ).toBe("normal");
    expect(
      soloDecl(
        ".roster--solo-primary .roster__row--primary .roster__solo-status--waiting",
        "text-wrap",
      ),
    ).toBe("balance");
    expect(
      soloDecl(
        ".roster--solo-primary .roster__row--primary .roster__solo-status--model",
        "white-space",
      ),
    ).toBe("normal");
    expect(
      soloDecl(".roster--solo-primary .roster__row--primary .roster__solo-status--unread", "color"),
    ).toBe("var(--ink-2)");
    expect(
      soloDecl(
        ".roster--solo-primary .roster__row--primary .roster__solo-status--unread",
        "max-height",
      ),
    ).toBe("40px");
    expect(
      soloDecl(
        ".roster--solo-primary .roster__row--primary .roster__solo-status--unread .roster__time",
        "margin-left",
      ),
    ).toBe("var(--sp-2)");
    expect(
      soloDecl(
        ".roster--solo-primary .roster__row--primary .roster__solo-status--idle .roster__time",
        "display",
      ),
    ).toBe("inline-block");
    expect(
      soloDecl(
        ".roster--solo-with-containers .roster__row--primary .roster__solo-status--idle .roster__time",
        "display",
      ),
    ).toBe("inline-block");
    expect(
      soloDecl(
        ".roster--solo-primary .roster__row--primary .roster__solo-status--idle .roster__time",
        "margin-left",
      ),
    ).toBe("0");
    expect(
      soloDecl(".roster--solo-primary .roster__row--primary .roster__solo-status--running", "gap"),
    ).toBe("6px");
    expect(
      soloDecl(
        ".roster--solo-primary .roster__row--primary .roster__solo-status--running",
        "color",
      ),
    ).toBe("var(--ink-2)");
    expect(
      soloDecl(
        ".roster--solo-primary .roster__row--primary .roster__solo-status--running::before",
        "width",
      ),
    ).toBe("6px");
    expect(
      soloDecl(
        ".roster--solo-primary .roster__row--primary .roster__solo-status--running::before",
        "background",
      ),
    ).toBe("var(--success)");
    expect(
      soloDecl(
        ".roster--solo-primary .roster__row--primary .roster__solo-status--running::before",
        "animation",
      ),
    ).toBe("none");
    expect(
      soloDecl(".roster--solo-primary .roster__row--primary .roster__solo-status--offline", "gap"),
    ).toBe("var(--sp-1)");
    expect(
      soloDecl(
        ".roster--solo-primary .roster__row--primary .roster__solo-status--offline",
        "color",
      ),
    ).toBe("var(--ink-3)");
    expect(soloDecl(".roster__row.is-muted .roster__solo-status", "color")).toBe("var(--ink-4)");
  });

  it("keeps forced-colors boundaries and reduced-motion press behavior", () => {
    const forced = /forced-colors\s*:\s*active/;
    expect(soloDecl(".roster__solo-entry", "outline", forced)).toBe("1px solid ButtonText");
    expect(soloDecl(".roster__solo-entry", "outline-offset", forced)).toBe("-1px");
    expect(soloDecl(".roster__solo-entry", "box-shadow", forced)).toBe("none");
    expect(soloDecl(".roster__solo-entry:focus-visible", "outline", forced)).toBe(
      "2px solid Highlight",
    );
    expect(soloDecl(".roster__solo-entry:focus-visible", "outline-offset", forced)).toBe("-2px");
    expect(soloDecl(".roster__solo-entry:focus-visible", "box-shadow", forced)).toBe("none");
    expect(
      soloDecl(
        ".roster--solo-primary .roster__row--primary:active",
        "transform",
        /prefers-reduced-motion\s*:\s*no-preference/,
      ),
    ).toBe("scale(0.97)");
    expect(
      soloDecl(
        ".roster--solo-primary .roster__row--primary[data-touch-press]",
        "transform",
        /prefers-reduced-motion\s*:\s*reduce/,
      ),
    ).toBe("none");
  });
});

describe("phone sheets keep touch scrolling on the outer scroll container", () => {
  // A nested `overflow-y: auto` box with `overscroll-behavior: contain` stops
  // touch scroll chaining even when it has no scroll range of its own (a
  // short code block, or a pane that only lays out the real scroller), so the
  // phone sheet cannot be dragged from that area. Keep containment on the
  // modal shell and let inner scroll regions chain up to their page.
  function rulesFor(selector: string, path: string) {
    const rules = findRules(selector, { path });
    if (rules.length === 0) throw new Error(`${path} has no ${selector}`);
    return rules;
  }

  function firstRule(selector: string, path: string) {
    const [first] = rulesFor(selector, path);
    if (!first) throw new Error(`${path} has no ${selector}`);
    return first;
  }

  it("leaves the plugin detail with one touch scroll target and no nested containment", () => {
    const scroll = rulesFor(".library-scroll", "pages/library/ui/LibraryPage.css");
    expect(
      declValue(firstRule(".library-scroll", "pages/library/ui/LibraryPage.css"), "overflow-y"),
    ).toBe("auto");
    for (const rule of scroll) {
      expect(declValue(rule, "overscroll-behavior")).not.toBe("contain");
    }

    const pane = firstRule(
      ".settings__pane.settings__pane--plugins",
      "pages/settings/ui/SettingsDialog.css",
    );
    expect(declValue(pane, "overflow")).toBe("clip");

    const dialog = firstRule(".dialog", "shared/ui/DialogShell/DialogShell.css");
    expect(declValue(dialog, "overscroll-behavior")).toBe("contain");
  });

  it("lets nested code blocks, provider lists, and group sheets chain to their scroller", () => {
    const code = rulesFor(".code-block__pre", "shared/ui/CodeBlock/CodeBlock.css");
    expect(code.some((rule) => declValue(rule, "overflow") === "auto")).toBe(true);
    for (const rule of code) {
      expect(declValue(rule, "overscroll-behavior")).not.toBe("contain");
    }

    for (const selector of [
      ".provider-preview__list",
      ".provider-catalog__grid",
      ".provider-directory__rows",
    ]) {
      const rules = rulesFor(selector, "widgets/provider-connect/ui/ProviderConnectForm.css");
      expect(
        declValue(
          firstRule(selector, "widgets/provider-connect/ui/ProviderConnectForm.css"),
          "overflow-y",
        ),
      ).toBe("auto");
      for (const rule of rules) {
        expect(declValue(rule, "overscroll-behavior")).not.toBe("contain");
      }
    }

    const form = firstRule(".group-sheet__form", "app/shell/Groups.css");
    expect(declValue(form, "overflow-y")).toBeUndefined();
    expect(declValue(form, "overscroll-behavior")).toBeUndefined();
  });
});
