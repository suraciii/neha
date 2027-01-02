// The theme's stylesheet contract and the script that applies it before the
// client paints. Both palettes stand behind one set of semantic tokens: no
// component carries a raw colour, every pair that carries text, a boundary, a
// focus ring meets its contrast target, the Bot picture palette is pinned to
// the desktop's measured values, and the pre-paint script answers exactly as
// the client module does.
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import {
  DARK_THEME_COLOR,
  LIGHT_THEME_COLOR,
  parseThemePreference,
  resolveTheme,
  THEME_MEDIA_QUERY,
  THEME_STORAGE_KEY,
} from "@/shared/lib/interaction";
import {
  DARK_FALLBACK,
  DARK_SERIES,
  LIGHT_FALLBACK,
  LIGHT_SERIES,
  vegaLiteThemeConfig,
} from "@/shared/ui/Markdown/visualTheme";
import {
  customProps,
  declValue,
  findRules,
  flatten,
  parseSheet,
  readAllSheets,
} from "@/test/cssAudit";
import {
  type AstNode,
  evaluateFragments,
  jsxElements,
  objectProperties,
  parseFile,
  readProduction,
  stringPieces,
  type TsxFile,
} from "@/test/tsxAudit";

const ui = process.cwd();

function uiFile(...parts: string[]): string {
  return resolve(ui, ...parts);
}

function read(...parts: string[]): string {
  return readFileSync(uiFile(...parts), "utf8");
}

// The desktop and Android shells' sources sit beside the UI, not under it.
function readDesktop(...parts: string[]): string {
  return readFileSync(resolve(ui, "..", "apps", "desktop", ...parts), "utf8");
}

function readAndroid(...parts: string[]): string {
  return readFileSync(resolve(ui, "..", "apps", "android", ...parts), "utf8");
}

function sheetCustomProps(
  sheetPath: string,
  css: string,
  selector: string,
  media?: string,
): Record<string, string> {
  const entries = flatten(parseSheet(sheetPath, css)).filter((entry) => {
    if (!entry.selectors.includes(selector)) return false;
    if (media === undefined) return entry.media.length === 0;
    return entry.media.includes(media);
  });
  expect(entries.length, `${sheetPath} has ${selector} (${media ?? "base"})`).toBeGreaterThan(0);
  const props: Record<string, string> = {};
  for (const entry of entries) {
    for (const declaration of entry.declarations) {
      if (declaration.prop.startsWith("--")) props[declaration.prop] = declaration.value.trim();
    }
  }
  return props;
}

const allSheets = readAllSheets();
const productionTsx = readProduction(".tsx");
const TOKENS = "shared/styles/tokens.css";

function tokenRule(selector: string) {
  const rule = findRules(selector, { path: TOKENS })[0];
  if (!rule) throw new Error(`tokens.css has no ${selector} block`);
  return rule;
}

// The complete CSS Color Level 4 named colour vocabulary (including
// rebeccapurple and the grey/gray spellings). `transparent`, `currentColor`,
// and `inherit` are roles, not palette values, and stay out of this list.
const NAMED_COLOURS = [
  "aliceblue",
  "antiquewhite",
  "aqua",
  "aquamarine",
  "azure",
  "beige",
  "bisque",
  "black",
  "blanchedalmond",
  "blue",
  "blueviolet",
  "brown",
  "burlywood",
  "cadetblue",
  "chartreuse",
  "chocolate",
  "coral",
  "cornflowerblue",
  "cornsilk",
  "crimson",
  "cyan",
  "darkblue",
  "darkcyan",
  "darkgoldenrod",
  "darkgray",
  "darkgreen",
  "darkgrey",
  "darkkhaki",
  "darkmagenta",
  "darkolivegreen",
  "darkorange",
  "darkorchid",
  "darkred",
  "darksalmon",
  "darkseagreen",
  "darkslateblue",
  "darkslategray",
  "darkslategrey",
  "darkturquoise",
  "darkviolet",
  "deeppink",
  "deepskyblue",
  "dimgray",
  "dimgrey",
  "dodgerblue",
  "firebrick",
  "floralwhite",
  "forestgreen",
  "fuchsia",
  "gainsboro",
  "ghostwhite",
  "gold",
  "goldenrod",
  "gray",
  "green",
  "greenyellow",
  "grey",
  "honeydew",
  "hotpink",
  "indianred",
  "indigo",
  "ivory",
  "khaki",
  "lavender",
  "lavenderblush",
  "lawngreen",
  "lemonchiffon",
  "lightblue",
  "lightcoral",
  "lightcyan",
  "lightgoldenrodyellow",
  "lightgray",
  "lightgreen",
  "lightgrey",
  "lightpink",
  "lightsalmon",
  "lightseagreen",
  "lightskyblue",
  "lightslategray",
  "lightslategrey",
  "lightsteelblue",
  "lightyellow",
  "lime",
  "limegreen",
  "linen",
  "magenta",
  "maroon",
  "mediumaquamarine",
  "mediumblue",
  "mediumorchid",
  "mediumpurple",
  "mediumseagreen",
  "mediumslateblue",
  "mediumspringgreen",
  "mediumturquoise",
  "mediumvioletred",
  "midnightblue",
  "mintcream",
  "mistyrose",
  "moccasin",
  "navajowhite",
  "navy",
  "oldlace",
  "olive",
  "olivedrab",
  "orange",
  "orangered",
  "orchid",
  "palegoldenrod",
  "palegreen",
  "paleturquoise",
  "palevioletred",
  "papayawhip",
  "peachpuff",
  "peru",
  "pink",
  "plum",
  "powderblue",
  "purple",
  "rebeccapurple",
  "red",
  "rosybrown",
  "royalblue",
  "saddlebrown",
  "salmon",
  "sandybrown",
  "seagreen",
  "seashell",
  "sienna",
  "silver",
  "skyblue",
  "slateblue",
  "slategray",
  "slategrey",
  "snow",
  "springgreen",
  "steelblue",
  "tan",
  "teal",
  "thistle",
  "tomato",
  "turquoise",
  "violet",
  "wheat",
  "white",
  "whitesmoke",
  "yellow",
  "yellowgreen",
];
const NAMED_COLOUR = new RegExp(`(?<![-\\w])(?:${NAMED_COLOURS.join("|")})(?![-\\w])`, "i");

// A token carries a colour when its value holds any colour literal: a plain
// colour, or one inside a shadow or overlay shorthand (`--elev-popover`,
// `--scrim`, `--ink-hover`). Every such token has a dark counterpart.
const COLOR_VALUE =
  /#[0-9a-fA-F]{3,8}\b|\brgba?\(|\bhsla?\(|\b(?:oklch|oklab|lab|lch|hwb|color|light-dark)\(/i;

// Raw colour spellings outside the palette: hex, the functional colour syntaxes
// the browser can parse directly, and the named colours checked per property.
const RAW_COLOUR =
  /#[0-9a-fA-F]{3,8}\b|\brgba?\(|\bhsla?\(|\b(?:oklch|oklab|lab|lch|hwb|color|light-dark)\(/i;

// The legal colour roles a declaration may name without a token.
const COLOUR_ROLE = /^(?:transparent|currentColor|inherit)$/i;

// Fixed-colour optical/screen assets that must keep their exact literal value
// in both themes. Each entry is exact to one file, attribute, and value.
const TSX_COLOR_ALLOWLIST = new Set([
  // The remote-screen cursor draws a white pointer with a black outline over
  // any screen picture; the values match --screen-ink/--screen-ground.
  "pages/chat/ui/ScreenOverlays.tsx|fill=#ffffff",
  "pages/chat/ui/ScreenOverlays.tsx|stroke=#000000",
  // A QR code's canvas optics are fixed in both themes; the values match
  // --qr-ground/--qr-modules and canvas cannot inherit CSS variables.
  "shared/account/QrCode.tsx|fillStyle=#ffffff",
  "shared/account/QrCode.tsx|fillStyle=#000000",
]);

// The arguments of every color-mix() that are not token references, keyword
// roles, or another token-only color-mix. A raw literal (hex, rgb(), oklch(),
// a named colour) is reported instead.
function colorMixRawArguments(value: string): string[] {
  const found: string[] = [];
  const pattern = /color-mix\(/gi;
  let match = pattern.exec(value);
  while (match !== null) {
    const start = match.index + match[0].length;
    let depth = 1;
    let index = start;
    for (; index < value.length && depth > 0; index += 1) {
      const char = value[index] ?? "";
      if (char === "(") depth += 1;
      else if (char === ")") depth -= 1;
    }
    const body = value.slice(start, index - 1);
    const args: string[] = [];
    let current = "";
    let parentheses = 0;
    for (const char of body) {
      if (char === "(") parentheses += 1;
      if (char === ")") parentheses -= 1;
      if (char === "," && parentheses === 0) {
        args.push(current);
        current = "";
        continue;
      }
      current += char;
    }
    if (current.trim() !== "") args.push(current);
    // The first argument is the interpolation method (`in srgb`, `in oklch`, …).
    for (const arg of args.slice(1)) {
      const colour = arg
        .trim()
        .replace(/\s+\d+(?:\.\d+)?%$/, "")
        .trim();
      if (/^(?:var\(\s*--[\w-]+\s*\)|transparent|currentColor|inherit)$/i.test(colour)) continue;
      if (/^color-mix\(/i.test(colour)) {
        for (const nested of colorMixRawArguments(colour)) found.push(nested);
        continue;
      }
      found.push(colour);
    }
    match = pattern.exec(value);
  }
  return found;
}

// Every raw colour literal inside a CSS declaration, including custom
// properties, named colours, and the arguments of color-mix(). A component
// custom property such as `--brand: red`, `--tone: #ff0000`, or
// `--paint: oklch(...)` is a colour too, even though the property name is not a
// standard colour property. Token definitions in the two tokens.css palette
// blocks are stripped before this runs.
const RAW_PAINT = /\bcolor-mix\(/i;

function rawColourLiterals(property: string, value: string): string[] {
  const found: string[] = [];
  if (value.trim() === "" || COLOUR_ROLE.test(value.trim())) return found;
  if (property.startsWith("--")) {
    // Custom properties in component CSS may carry colours; allow only
    // token references, roles, and non-colour values (sizes, layout, numbers,
    // calc/clamp, etc.). color-mix() is rejected here rather than letting a
    // mixed literal slip through as a variable.
    if (RAW_PAINT.test(value)) found.push(value);
    if (RAW_COLOUR.test(value)) found.push(value);
    if (NAMED_COLOUR.test(value)) found.push(value);
    return found;
  }
  if (RAW_COLOUR.test(value)) found.push(value);
  if (COLOUR_PROPERTY.test(property) && NAMED_COLOUR.test(value)) found.push(value);
  for (const arg of colorMixRawArguments(value)) found.push(arg);
  return found;
}

// The raw colour findings in one stylesheet. Only the two palette blocks in
// tokens.css may spell colour values; the rest of tokens.css, the shared
// foundation sheets, and every component sheet source colours from tokens.
function sheetColourFindings(path: string, source: string): string[] {
  let css = source;
  if (path === TOKENS) {
    css = css
      .replace(/:root \{[\s\S]*?\n\s*\}/, "")
      .replace(/:root\[data-theme="dark"\] \{[\s\S]*?\n\s*\}/, "");
  }
  const findings: string[] = [];
  if (/#[0-9a-fA-F]{3,8}\b/.test(css)) findings.push(`${path} spells a raw hex colour`);
  if (/\brgba?\(/i.test(css)) findings.push(`${path} spells a raw rgb() colour`);
  if (/\bhsla?\(/i.test(css)) findings.push(`${path} spells a raw hsl() colour`);
  if (/\b(?:oklch|oklab|lab|lch|hwb|color|light-dark)\(/i.test(css)) {
    findings.push(`${path} spells a raw colour function`);
  }
  for (const { property, value } of declarations(stripComments(css))) {
    for (const literal of rawColourLiterals(property, value)) {
      findings.push(`${path}: ${property} names a raw colour (${literal})`);
    }
  }
  return findings;
}

function colorTokens(tokens: Record<string, string>): Record<string, string> {
  return Object.fromEntries(Object.entries(tokens).filter(([, value]) => COLOR_VALUE.test(value)));
}

function luminance(color: string): number {
  if (!/^#[0-9a-fA-F]{6}$/.test(color)) throw new Error(`not a six-digit hex colour: ${color}`);
  const channels = [0, 2, 4].map((start) => {
    const value = Number.parseInt(color.slice(1 + start, 3 + start), 16) / 255;
    return value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * channels[0]! + 0.7152 * channels[1]! + 0.0722 * channels[2]!;
}

// WCAG 2.1 relative luminance and contrast ratio, the method design-system.md
// names for both palettes.
function contrast(first: string, second: string): number {
  const [high, low] = [luminance(first), luminance(second)].sort((a, b) => b - a);
  return (high! + 0.05) / (low! + 0.05);
}

const light = colorTokens(customProps(":root"));
const dark = colorTokens(customProps(':root[data-theme="dark"]'));

// The eleven theme-aware text inks paired with the picture colours for Bot
// entity links. They are chromatic token roles, not chrome.
const BOT_INK_COLORS = [
  "--bav-ink-black",
  "--bav-ink-blue",
  "--bav-ink-brown",
  "--bav-ink-cyan",
  "--bav-ink-gray",
  "--bav-ink-green",
  "--bav-ink-magenta",
  "--bav-ink-orange",
  "--bav-ink-red",
  "--bav-ink-violet",
  "--bav-ink-yellow",
] as const;

// Every pair a component draws as text or machine data. 4.5:1 is the floor
// design-system.md gives body text, secondary text, and placeholders.
const TEXT_PAIRS: [string, string][] = [
  ["--ink", "--bg"],
  ["--ink", "--raised"],
  ["--ink", "--sunken"],
  ["--ink", "--sidebar"],
  ["--ink", "--ground"],
  ["--ink-2", "--bg"],
  ["--ink-2", "--raised"],
  ["--ink-3", "--bg"],
  ["--ink-3", "--raised"],
  ["--ink-3", "--sunken"],
  ["--ink-4", "--bg"],
  ["--ink-4", "--raised"],
  ["--ink-4", "--sunken"],
  // Cards use a lighter sheet than other raised surfaces in dark mode.
  ["--ink", "--card-surface"],
  ["--ink-2", "--card-surface"],
  ["--ink-3", "--card-surface"],
  ["--ink-4", "--card-surface"],
  ["--warning", "--card-surface"],
  ["--danger", "--card-surface"],
  ["--success", "--card-surface"],
  ["--ink", "--card-pill-active"],
  ["--ink-2", "--card-pill-active"],
  ["--ink-3", "--card-pill-active"],
  ["--ink-2", "--card-surface-subtle"],
  ["--ink-3", "--card-surface-subtle"],
  ["--ink", "--card-surface-subtle"],
  ["--success", "--card-surface-subtle"],
  ["--warning", "--card-surface-subtle"],
  ["--danger", "--card-surface-subtle"],
  // The quiet time and day label: the lightest grey that keeps the text floor
  // on the Chat ground, lighter than quaternary ink.
  ["--ink-time", "--bg"],
  ["--ink-time", "--ground"],
  ["--accent", "--bg"],
  ["--accent", "--raised"],
  ["--accent", "--accent-soft"],
  ["--accent", "--accent-wash"],
  ["--accent-2", "--bg"],
  ["--accent-2", "--raised"],
  ["--accent-2", "--sunken"],
  ["--attention", "--attention-soft"],
  ["--attention", "--bg"],
  ["--warning", "--warning-soft"],
  ["--warning", "--bg"],
  ["--warning", "--raised"],
  ["--warning", "--sidebar"],
  ["--danger", "--danger-soft"],
  ["--danger", "--bg"],
  ["--success", "--success-soft"],
  ["--success", "--bg"],
  // The primary button draws the ground on the ink, and a selection draws the
  // ink on the accent's wash.
  ["--bg", "--ink"],
  ["--ink", "--accent-soft"],
  // The selected roster row fills with the accent's soft step, and the row
  // draws its name, state, and meta text on it: every one of those roles keeps
  // the floor on the selected fill too.
  ["--ink-2", "--accent-soft"],
  ["--ink-3", "--accent-soft"],
  ["--ink-4", "--accent-soft"],
  ["--accent-2", "--accent-soft"],
  // The quiet surfaces the light palette adds: the sidebar, the sunken field,
  // and the accent's wash all carry the same text roles.
  ["--ink-3", "--sidebar"],
  ["--ink-4", "--sidebar"],
  ["--ink-2", "--desk"],
  ["--ink-3", "--desk"],
  ["--ink-4", "--desk"],
  ["--ink-2", "--sheet"],
  ["--ink-3", "--sheet"],
  ["--ink-4", "--sheet"],
  ["--ink-2", "--sunken"],
  ["--ink-3", "--accent-wash"],
  ["--ink-4", "--accent-wash"],
  ["--attention-ink", "--attention"],
  // The screen's dark picture is the same surface in both palettes: its note,
  // error, and retry text draw on it, and the live badge draws the ground on
  // the accent instead of the screen's white ink.
  ["--screen-note", "--screen-ground"],
  ["--screen-note", "--screen-control"],
  ["--bg", "--accent"],
  // Bot ink links draw one of eleven theme inks on chat prose, roster rows,
  // and raised cards. Each ink is guarded against all three surfaces.
  ...BOT_INK_COLORS.flatMap((ink): [string, string][] => [
    [ink, "--bg"],
    [ink, "--sidebar"],
    [ink, "--card-surface"],
  ]),
];

// A boundary or a focus ring: 3:1 is the floor.
const BOUNDARY_PAIRS: [string, string][] = [
  ["--focus", "--raised"],
  ["--focus", "--sidebar"],
  ["--focus", "--accent-soft"],
  ["--control-line", "--raised"],
  ["--control-line", "--bg"],
  ["--accent", "--bg"],
  ["--attention", "--raised"],
  ["--attention", "--card-surface"],
  ["--warning-bar", "--bg"],
  ["--warning-bar", "--raised"],
  ["--warning-bar", "--line"],
  ["--warning-bar", "--sunken"],
  ["--warning-bar", "--warning-soft"],
  ["--warning-bar", "--card-line"],
];

// The product's eleven picture colours stand on the ground.
const PICTURE_COLORS = [
  "--bav-c-black",
  "--bav-c-blue",
  "--bav-c-brown",
  "--bav-c-cyan",
  "--bav-c-gray",
  "--bav-c-green",
  "--bav-c-magenta",
  "--bav-c-orange",
  "--bav-c-red",
  "--bav-c-violet",
  "--bav-c-yellow",
  ...BOT_INK_COLORS,
];

// The eight ink-first categorical chart colours: steps 1 and 2 stay neutral
// monochrome ink; steps 3–8 carry AA-contrast hues for multi-series charts.
const CHART_COLORS = [
  "--chart-1",
  "--chart-2",
  "--chart-3",
  "--chart-4",
  "--chart-5",
  "--chart-6",
  "--chart-7",
  "--chart-8",
] as const;

const CHROMATIC_CHART_COLORS = CHART_COLORS.slice(2);

// The semantic roles that carry no hue, so the chrome stays one neutral grey
// family in both themes.
const NEUTRAL_TOKENS = [
  "--ground",
  "--bg",
  "--raised",
  "--sunken",
  "--sidebar",
  "--desk",
  "--sheet",
  "--ink",
  "--ink-2",
  "--ink-3",
  "--ink-4",
  "--ink-time",
  "--line",
  "--line-soft",
  "--line-strong",
  "--control-line",
  "--accent",
  "--accent-2",
  "--accent-soft",
  "--accent-line",
  "--accent-wash",
  "--attention",
  "--attention-soft",
  "--attention-line",
  "--attention-ink",
];

// Every colour literal a token value spells: a plain colour, or the colour
// inside an overlay or shadow shorthand.
function colourLevels(value: string): [number, number, number][] {
  const levels: [number, number, number][] = [];
  for (const match of value.matchAll(
    /#([0-9a-fA-F]{6})\b|rgba?\(\s*(\d+)[,\s]+(\d+)[,\s]+(\d+)/g,
  )) {
    if (match[1]) {
      levels.push([
        Number.parseInt(match[1].slice(0, 2), 16),
        Number.parseInt(match[1].slice(2, 4), 16),
        Number.parseInt(match[1].slice(4, 6), 16),
      ]);
    } else {
      levels.push([Number(match[2]), Number(match[3]), Number(match[4])]);
    }
  }
  return levels;
}

const palettes: [string, Record<string, string>][] = [
  ["light", light],
  ["dark", dark],
];

describe("the theme's palette", () => {
  it("keeps both themes behind the same semantic colour tokens", () => {
    // The dark palette is the light palette's role list, values swapped: a
    // component never needs a second, hand-written dark rule.
    expect(Object.keys(dark).sort()).toEqual(Object.keys(light).sort());
    expect(light["--bg"]).toBe(LIGHT_THEME_COLOR);
    expect(dark["--bg"]).toBe(DARK_THEME_COLOR);
    // `color-scheme` makes the browser draw native controls and scrollbars in
    // the theme, and each palette states its own.
    expect(declValue(tokenRule(":root"), "color-scheme")).toBe("light");
    expect(declValue(tokenRule(':root[data-theme="dark"]'), "color-scheme")).toBe("dark");
  });

  it("declares the tracking scale and motion durations once on the base palette", () => {
    // Chinese zeroes the four tracking tokens in the overrides layer, and the
    // motion scale keeps every transition and ambient loop on shared steps;
    // neither is a colour, so neither is repeated in the dark palette.
    const base = customProps(":root");
    expect(base["--tracking-tight"]).toBe("-0.01em");
    expect(base["--tracking-heading"]).toBe("-0.015em");
    expect(base["--tracking-display"]).toBe("-0.02em");
    expect(base["--tracking-label"]).toBe("0.02em");
    expect(base["--dur-fast"]).toBe("140ms");
    expect(base["--dur-base"]).toBe("200ms");
    expect(base["--dur-spin"]).toBe("800ms");
    expect(base["--dur-pulse"]).toBe("1400ms");
    const dark = customProps(':root[data-theme="dark"]');
    expect(Object.keys(dark).filter((name) => /^--(?:tracking-|dur-)/.test(name))).toEqual([]);
  });

  it("meets 4.5:1 for every pair that carries text", () => {
    for (const [name, palette] of palettes) {
      for (const [foreground, background] of TEXT_PAIRS) {
        expect(
          contrast(palette[foreground]!, palette[background]!),
          `${name}: ${foreground} on ${background}`,
        ).toBeGreaterThanOrEqual(4.5);
      }
    }
  });

  it("meets 3:1 for a field boundary and a focus ring", () => {
    for (const [name, palette] of palettes) {
      for (const [foreground, background] of BOUNDARY_PAIRS) {
        expect(
          contrast(palette[foreground]!, palette[background]!),
          `${name}: ${foreground} on ${background}`,
        ).toBeGreaterThanOrEqual(3);
      }
    }
  });

  it("keeps the installed client's launch colours on the white ground", () => {
    // The launch colour shows before the client paints: the HTML documents,
    // the pre-paint script's runtime meta, the manifest, and the desktop
    // shell's window. A stale value flashes the old cream on every launch.
    const manifest = JSON.parse(read("public", "manifest.webmanifest")) as {
      background_color: string;
      theme_color: string;
    };
    expect(manifest.background_color).toBe(LIGHT_THEME_COLOR);
    expect(manifest.theme_color).toBe(LIGHT_THEME_COLOR);
    for (const page of [
      "index.html",
      "desktop.html",
      "spaces.html",
      "console.html",
      "companion-bar.html",
      "companion-orb.html",
      "companion-picker.html",
    ]) {
      const html = read(page);
      expect(html, `${page} carries the launch colour`).toContain(
        `<meta name="theme-color" content="${LIGHT_THEME_COLOR}" />`,
      );
      const launch = LIGHT_THEME_COLOR.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
      expect(html, `${page} carries no other theme-color`).not.toMatch(
        new RegExp(`name="theme-color" content="(?!${launch}")`),
      );
    }
    // The desktop shell paints its window before the page does, in the same
    // launch colours: the OS theme picks the light or dark ground. The window
    // lives in the shell's window module; main.js composes it.
    const desktopPolicies = readDesktop("src", "windows", "policies.js");
    const desktopShell = readDesktop("src", "windows", "shell.js");
    expect(desktopPolicies).toContain(`const LIGHT_WINDOW_GROUND = "${light["--ground"]}";`);
    expect(desktopPolicies).toContain(`const DARK_WINDOW_GROUND = "${dark["--ground"]}";`);
    expect(desktopShell).toContain(
      "backgroundColor: nativeTheme?.shouldUseDarkColors ? DARK_WINDOW_GROUND : LIGHT_WINDOW_GROUND",
    );
  });

  it("draws the screen's picture on the same surface in both themes", () => {
    // The screen is a picture of a desktop, so its frame, grid, and ink do not
    // follow the theme: a theme-specific rule would repaint the picture.
    const screenTokens = Object.keys(light).filter((name) => name.startsWith("--screen-"));
    expect(screenTokens.length).toBeGreaterThan(0);
    for (const name of screenTokens) {
      expect(dark[name], name).toBe(light[name]);
    }
  });

  it("keeps the QR optics fixed in both themes", () => {
    // A QR code is optical data: a scanner needs the same dark modules on a
    // white ground in either palette, including the quiet zone.
    const qrTokens = Object.keys(light)
      .filter((name) => name.startsWith("--qr-"))
      .sort();
    expect(qrTokens).toEqual(["--qr-ground", "--qr-modules"]);
    expect(
      Object.keys(dark)
        .filter((name) => name.startsWith("--qr-"))
        .sort(),
    ).toEqual(qrTokens);
    const QR: Record<string, string> = {
      "--qr-ground": "#fff",
      "--qr-modules": "#0a0a0a",
    };
    for (const [name, palette] of palettes) {
      for (const [token, value] of Object.entries(QR)) {
        expect(palette[token], `${name}: ${token}`).toBe(value);
      }
    }
  });

  it("keeps visualTheme.ts fallbacks and chart palettes in sync with tokens.css", () => {
    for (const [name, palette, fallback, series] of [
      ["light", light, LIGHT_FALLBACK, LIGHT_SERIES],
      ["dark", dark, DARK_FALLBACK, DARK_SERIES],
    ] as const) {
      expect(fallback, `${name} fallback tokens`).toEqual({
        ground: palette["--ground"],
        raised: palette["--raised"],
        sunken: palette["--sunken"],
        ink: palette["--ink"],
        ink2: palette["--ink-2"],
        ink3: palette["--ink-3"],
        line: palette["--line"],
        lineStrong: palette["--line-strong"],
      });

      const tokenSeries = CHART_COLORS.map((token) => palette[token]);
      expect([...series], `${name} chart fallback series`).toEqual(tokenSeries);

      const config = vegaLiteThemeConfig(name) as {
        range: { category: string[]; ordinal: string[] };
      };
      expect(config.range.category, `${name} Vega-Lite category range`).toEqual(tokenSeries);
      expect(config.range.ordinal, `${name} Vega-Lite ordinal range`).toEqual(tokenSeries);

      for (const token of CHART_COLORS) {
        const foreground = palette[token];
        expect(foreground, `${name}: ${token} exists`).toBeTruthy();
        for (const surface of ["--raised", "--card-surface"] as const) {
          const background = palette[surface];
          expect(background, `${name}: ${surface} exists`).toBeTruthy();
          expect(
            contrast(foreground ?? "", background ?? ""),
            `${name}: ${token} on ${surface}`,
          ).toBeGreaterThanOrEqual(4.5);
        }
      }
    }
  });

  it("keeps public/boot.css ground and ink tokens aligned with tokens.css", () => {
    const bootCss = read("public", "boot.css");
    const pairs: readonly [string, string][] = [
      ["--boot-ground", "--bg"],
      ["--boot-ink", "--ink"],
      ["--boot-muted", "--ink-3"],
      ["--boot-quiet", "--ink-time"],
      ["--boot-line", "--line"],
      ["--boot-retry-line", "--line-strong"],
      ["--boot-retry-fill", "--accent-wash"],
    ];

    const bootLight = sheetCustomProps("public/boot.css", bootCss, ":root");
    const bootDarkAttr = sheetCustomProps("public/boot.css", bootCss, ':root[data-theme="dark"]');
    const bootDarkMedia = sheetCustomProps(
      "public/boot.css",
      bootCss,
      ':root:not([data-theme="light"])',
      "(prefers-color-scheme: dark)",
    );

    for (const [bootToken, themeToken] of pairs) {
      expect(bootLight[bootToken], `boot.css light ${bootToken}`).toBe(light[themeToken]);
      expect(bootDarkAttr[bootToken], `boot.css dark [data-theme] ${bootToken}`).toBe(
        dark[themeToken],
      );
      expect(bootDarkMedia[bootToken], `boot.css dark media ${bootToken}`).toBe(dark[themeToken]);
    }
  });

  it("keeps Android shell palette, focus, geometry, and typography aligned with tokens.css", () => {
    const androidCss = readAndroid("www", "styles.css");
    const pairs: readonly [string, string][] = [
      ["--ground", "--ground"],
      ["--ink", "--ink"],
      ["--muted", "--ink-3"],
      ["--line", "--line"],
      ["--line-strong", "--line-strong"],
      ["--control-line", "--control-line"],
      ["--ink-4", "--ink-4"],
      ["--focus", "--focus"],
      ["--accent-soft", "--accent-soft"],
      ["--warning", "--warning"],
      ["--warning-soft", "--warning-soft"],
      ["--warning-line", "--warning-line"],
      ["--danger", "--danger"],
      ["--danger-soft", "--danger-soft"],
      ["--danger-line", "--danger-line"],
      ["--sunken", "--sunken"],
    ];

    const androidLight = sheetCustomProps("apps/android/www/styles.css", androidCss, ":root");
    const androidDark = sheetCustomProps(
      "apps/android/www/styles.css",
      androidCss,
      ":root",
      "(prefers-color-scheme: dark)",
    );

    for (const [androidToken, themeToken] of pairs) {
      expect(androidLight[androidToken], `android light ${androidToken}`).toBe(light[themeToken]);
      expect(androidDark[androidToken], `android dark ${androidToken}`).toBe(dark[themeToken]);
    }
    const rootTokens = sheetCustomProps(
      TOKENS,
      read("src", "shared", "styles", "tokens.css"),
      ":root",
    );
    expect(androidLight["--r-sm"]).toBe(rootTokens["--r-sm"]);
    expect(androidLight["--r-md"]).toBe(rootTokens["--r-md"]);
    expect(androidLight["--r-sheet"]).toBe(rootTokens["--r-sheet"]);
    expect(androidLight["--r-pill"]).toBe(rootTokens["--r-pill"]);
    expect(androidLight["--lh-cjk"]).toBe("1.6");
    expect(androidLight["--lh-cjk"]).toBe(rootTokens["--lh-cjk"]);

    const sheet = parseSheet("apps/android/www/styles.css", androidCss);
    const flat = flatten(sheet);
    const propOf = (decls: readonly { prop: string; value: string }[], prop: string) =>
      decls
        .filter((d) => d.prop === prop)
        .at(-1)
        ?.value.trim();
    // Every keyboard focus outline in the Android shell uses blue --focus,
    // except forced-colors mode which switches to system Highlight.
    const focusRules = flat.filter((entry) =>
      entry.selectors.some((selector) => selector.includes(":focus-visible")),
    );
    const standardFocusRules = focusRules.filter(
      (entry) => !entry.media.includes("(forced-colors: active)"),
    );
    const forcedFocusRules = focusRules.filter((entry) =>
      entry.media.includes("(forced-colors: active)"),
    );
    expect(standardFocusRules.length).toBeGreaterThan(0);
    for (const entry of standardFocusRules) {
      const outline = propOf(entry.declarations, "outline");
      expect(outline, `${entry.selectors.join(", ")} uses blue --focus`).toContain("var(--focus)");
    }
    expect(forcedFocusRules.length).toBeGreaterThan(0);
    for (const entry of forcedFocusRules) {
      const outline = propOf(entry.declarations, "outline");
      expect(outline, `${entry.selectors.join(", ")} uses Highlight in forced-colors`).toContain(
        "Highlight",
      );
    }

    // Text selection uses soft neutral --accent-soft, matching reset.css.
    const selection = flat.filter((entry) => entry.selectors.includes("::selection"));
    expect(selection).toHaveLength(1);
    expect(propOf(selection[0]?.declarations ?? [], "background")).toBe("var(--accent-soft)");
    expect(propOf(selection[0]?.declarations ?? [], "color")).toBe("var(--ink)");

    // Scanning now shares the full-width action style. The address input
    // sits inside the field that owns its border and clear control. A minimum
    // height, not a fixed height, lets large text and wrapped labels grow.
    expect(androidLight["--control"]).toBe("52px");
    const short = sheetCustomProps(
      "apps/android/www/styles.css",
      androidCss,
      ":root",
      "(max-height: 645px)",
    );
    expect(short["--control"]).toBe("48px");
    expect(readAndroid("www", "index.html")).toMatch(
      /<button\b(?=[^>]*\bid="scan")(?=[^>]*\bclass="[^"]*\baction\b[^"]*")/,
    );
    for (const [selector, minHeight, radius] of [
      [".field", "var(--control)", "var(--r-md)"],
      [".action", "44px", "var(--r-md)"],
    ] as const) {
      const rules = flat.filter((entry) => entry.selectors.includes(selector));
      expect(rules.length, `${selector} rule`).toBeGreaterThan(0);
      const decls = rules.flatMap((entry) => entry.declarations);
      expect(propOf(decls, "min-height"), `${selector} height`).toBe(minHeight);
      expect(propOf(decls, "border-radius"), `${selector} radius`).toBe(radius);
    }
    for (const [selector, prop] of [
      [".field .input", "min-height"],
      [".field .clear", "height"],
      [".icon", "height"],
    ] as const) {
      const decls = flat
        .filter((entry) => entry.selectors.includes(selector))
        .flatMap((entry) => entry.declarations);
      const size = propOf(decls, prop);
      expect(size, `${selector} height`).toMatch(/^\d+px$/);
      expect(Number.parseInt(size ?? "", 10)).toBeGreaterThanOrEqual(44);
    }

    // Chinese typography closes display tracking and raises body line-height.
    const zhBody = flat.find((entry) => entry.selectors.includes('html[lang="zh-CN"] body'));
    expect(propOf(zhBody?.declarations ?? [], "line-height")).toBe("var(--lh-cjk)");
    for (const heading of [
      'html[lang="zh-CN"] .wordmark',
      'html[lang="zh-CN"] .screen--message .title',
    ]) {
      const zhHeading = flat.find((entry) => entry.selectors.includes(heading));
      expect(propOf(zhHeading?.declarations ?? [], "letter-spacing"), heading).toBe("0");
    }

    // Launcher adaptive icon background stays on the dark --ground neutral.
    const iconBg = readAndroid(
      "android",
      "app",
      "src",
      "main",
      "res",
      "values",
      "ic_launcher_background.xml",
    );
    expect(iconBg.toLowerCase()).toContain(dark["--ground"]);
  });

  it("keeps the light chrome white-neutral and the dark chrome neutral", () => {
    // The light ground is white, so every light chrome role is a neutral grey:
    // its three channels match within the one level browser antialiasing can
    // add. A warm tint has to spread the channels further than that (the old
    // cream ground #f8f7f5 spends 3, the warm sidebar #f3f1ec spends 2), so no
    // surface, line, or text role can turn the chrome cream again. The dark
    // chrome keeps the product's neutral near-black ground, so its channels
    // match within the two antialiasing levels.
    const NEUTRAL = [
      ...NEUTRAL_TOKENS,
      "--ink-hover",
      "--ink-hover-soft",
      "--scrim",
      "--picker-scrim",
      "--picker-hit-shield",
      "--elev-card",
      "--elev-composer",
      "--elev-composer-focus",
      "--elev-popover",
      "--elev-dialog",
    ];
    // The white ground holds every hue out of the chrome; the dark roles keep
    // their product ground. Both exist for every light chrome role.
    expect(light["--ground"]).toBe("#ffffff");
    for (const [name, palette] of palettes) {
      for (const token of NEUTRAL) {
        const value = palette[token];
        expect(value, `${name}: ${token} is a colour`).toBeTruthy();
        const levels = colourLevels(value!);
        expect(levels.length, `${name}: ${token} spells a colour`).toBeGreaterThan(0);
        for (const [red, green, blue] of levels) {
          const spread = Math.max(red, green, blue) - Math.min(red, green, blue);
          expect(spread, `${name}: ${token} is neutral (${value})`).toBeLessThanOrEqual(
            name === "light" ? 1 : 2,
          );
        }
      }
    }
  });

  it("reserves blue for keyboard focus, not the selected or resting control", () => {
    expect(customProps(":root")["--focus-ring"]).toContain("var(--focus)");
    for (const [name, palette] of palettes) {
      const [r, g, b] = colourLevels(palette["--focus"]!)[0]!;
      expect(b, `${name} focus is blue`).toBeGreaterThan(Math.max(r, g));
    }
  });

  it("keeps the inverted User bubble's mixed inks at AA contrast in both themes", () => {
    const blend = (foreground: string, alpha: number, background: string): string => {
      const parse = (hex: string) =>
        [1, 3, 5].map((start) => Number.parseInt(hex.slice(start, start + 2), 16));
      const front = parse(foreground);
      const back = parse(background);
      const mixed = back.map((channel, index) =>
        Math.round((front[index] ?? 0) * alpha + channel * (1 - alpha)),
      );
      return `#${mixed.map((channel) => channel.toString(16).padStart(2, "0")).join("")}`;
    };
    for (const [name, palette] of palettes) {
      const bubble = palette["--ink"]!;
      const ground = palette["--bg"]!;
      expect(contrast(ground, bubble), `${name}: bubble text`).toBeGreaterThanOrEqual(4.5);
      expect(
        contrast(blend(ground, 0.68, bubble), bubble),
        `${name}: bubble hash/icon`,
      ).toBeGreaterThanOrEqual(4.5);
      expect(
        contrast(blend(ground, 0.62, bubble), bubble),
        `${name}: bubble pending/unavailable`,
      ).toBeGreaterThanOrEqual(4.5);
      const hover = blend(ground, 0.14, bubble);
      expect(contrast(ground, hover), `${name}: bubble hover text`).toBeGreaterThanOrEqual(4.5);
      expect(
        contrast(blend(ground, 0.48, hover), hover),
        `${name}: bubble hover underline`,
      ).toBeGreaterThanOrEqual(3);
      expect(
        contrast(ground, blend(ground, 0.22, bubble)),
        `${name}: bubble active text`,
      ).toBeGreaterThanOrEqual(4.5);
    }
    // Dark focus blue needs the --bg backing on the light ink bubble; on the
    // dark ink bubble the plain blue ring already clears the text floor.
    expect(contrast(dark["--focus"]!, dark["--bg"]!)).toBeGreaterThanOrEqual(4.5);
    expect(contrast(dark["--focus"]!, dark["--ink"]!)).toBeLessThan(4.5);
    expect(contrast(light["--focus"]!, light["--ink"]!)).toBeGreaterThanOrEqual(4.5);
    expect(customProps(":root")["--focus-inverted-backing"]).toBe("transparent");
    expect(customProps(':root[data-theme="dark"]')["--focus-inverted-backing"]).toBe("var(--bg)");
  });

  it("keeps saturated colour for pictures, keyboard focus and semantic marks", () => {
    // Pictures, multi-series charts, focus, and the warning/danger/success marks
    // are the only chromatic values: the accent, the neutral attention state,
    // every surface, and every line stay neutral in both themes. A tinted token
    // cannot land without failing here, and neither can the old palette: its
    // paper ground and forest accent are listed as forbidden.
    const CHROMATIC = new Set([
      ...PICTURE_COLORS,
      ...CHROMATIC_CHART_COLORS,
      "--focus",
      "--warning",
      "--warning-soft",
      "--warning-line",
      "--warning-bar",
      "--danger",
      "--danger-soft",
      "--danger-line",
      "--success",
      "--success-soft",
      "--success-line",
    ]);
    const OLD_NEHA: [number, number, number][] = [
      [233, 234, 227], // paper ground
      [29, 74, 59], // forest accent
      [42, 99, 80], // forest accent-2
    ];
    for (const [name, palette] of palettes) {
      for (const [token, value] of Object.entries(palette)) {
        for (const levels of colourLevels(value)) {
          const [red, green, blue] = levels;
          expect(
            OLD_NEHA.some(([r, g, b]) => r === red && g === green && b === blue),
            `${name}: ${token} keeps out the old Neha palette (${value})`,
          ).toBe(false);
          if (CHROMATIC.has(token)) continue;
          const spread = Math.max(red, green, blue) - Math.min(red, green, blue);
          expect(
            spread,
            `${name}: ${token} keeps the chrome neutral (${value})`,
          ).toBeLessThanOrEqual(name === "light" ? 1 : 2);
        }
      }
    }
  });

  it("leaves no raw colour in a component's stylesheet", () => {
    // Every colour a component paints comes from a token, so the dark palette
    // covers it. Only the two palette blocks in tokens.css may spell a colour
    // value; the rest of tokens.css, the shared foundation styles, and every
    // business sheet source colours from variables. Custom properties count:
    // `--brand: red` in component CSS is a raw colour too.
    expect(allSheets.length).toBeGreaterThan(0);
    for (const { path, css: source } of allSheets) {
      expect(sheetColourFindings(path, source), path).toEqual([]);
    }

    // A component custom property with a raw colour is rejected; token
    // references, roles, and non-colour layout values pass; the palette root
    // stays the one legal place for raw colours.
    expect(sheetColourFindings("probe.css", ".x { --brand: red; }")).not.toEqual([]);
    expect(sheetColourFindings("probe.css", ".x { --tone: #ff0000; }")).not.toEqual([]);
    expect(sheetColourFindings("probe.css", ".x { --paint: RGB(0 0 0); }")).not.toEqual([]);
    expect(sheetColourFindings("probe.css", ".x { --paint: oklch(0.5 0 0); }")).not.toEqual([]);
    expect(
      sheetColourFindings(
        "probe.css",
        ".x { --paint: color-mix(in srgb, var(--ink) 50%, transparent); }",
      ),
    ).not.toEqual([]);
    expect(sheetColourFindings("probe.css", ".x { --paint: rebeccapurple; }")).not.toEqual([]);
    expect(
      sheetColourFindings(
        "probe.css",
        ".x { --tone: var(--ink); --size: 24px; --layout: calc(var(--sp-2) * 2); --state: transparent; --ring: currentColor; --inherit: inherit; }",
      ),
    ).toEqual([]);
    expect(sheetColourFindings("probe.css", ".x { border: 1px solid rebeccapurple; }")).not.toEqual(
      [],
    );
    expect(
      sheetColourFindings(
        "probe.css",
        ".x { border: 1px solid transparent; outline: 2px solid currentColor; }",
      ),
    ).toEqual([]);

    const palette = `:root {\n  --ink: #0a0a0a;\n  --accent: red;\n}\n:root[data-theme="dark"] {\n  --ink: #ffffff;\n}\n`;
    expect(sheetColourFindings(TOKENS, palette)).toEqual([]);
  });

  it("names every colour in an inline TSX style or SVG attribute", () => {
    // No production component should hand a raw colour to a style prop, an SVG
    // paint attribute, or a canvas style; the exact optical-asset exceptions
    // above are the only literal values that survive in both themes.
    const findings: string[] = [];
    for (const file of productionTsx) findings.push(...tsxColourFindings(file));
    expect(findings).toEqual([]);

    const probe = (source: string, path = "probe.tsx") =>
      tsxColourFindings(parseFile(path, source));

    const fixture = `
      const a = <div style={{ color: "#fff" }} />;
      const b = <svg><path fill="white" /></svg>;
      ctx.fillStyle = "#000000";
      const ok = <div style={{ color: "var(--ink)", transform: "translateX(2px)" }} />;
      const swatch = <button style={\`--swatch: var(--bav-c-red)\`} />;
    `;
    expect(probe(fixture)).toHaveLength(3);

    // Same-file const colours resolve through style values, logical branches,
    // and template declarations: the old raw-text scan missed them.
    expect(
      probe(`
        const C = "#ff0000";
        const a = <div style={{ "--x": dyn() ?? C }} />;
      `),
    ).toHaveLength(1);
    expect(
      probe(`
        const C = "#ff0000";
        const a = <div style={\`--x: \${dyn() ?? C}\`} />;
      `),
    ).toHaveLength(1);
    expect(
      probe(`
        const C = "var(--ink)";
        const a = <div style={{ "--x": dyn() ?? C }} />;
      `),
    ).toEqual([]);

    const attributeFixture = `
      <svg>
        <path fill='red' />
        <path fill={'blue'} />
        <path fill={cond ? "tomato" : "var(--ink)"} />
        <path stroke={ok ? 'var(--ink)' : "currentColor"} />
      </svg>
    `;
    expect(probe(attributeFixture)).toHaveLength(3);

    // Literal spread, same-file const reference in an attribute, and same-file
    // const in a canvas assignment all resolve.
    const constSpreads = [
      "const C = 'red';",
      "const a = <>",
      "  <path {...{ fill: 'red' }} />",
      "  <path fill={C} />",
      "</>;",
      "ctx.fillStyle = C;",
    ].join("\n");
    expect(probe(constSpreads)).toHaveLength(3);

    // Typed constants, objects, arrays, member access, ternary, template, and
    // spread all resolve against the same file.
    const resolvedConstants = `
      const C: string = 'red';
      const COLORS: Record<string, string> = { fill: 'red', stroke: '#000000' } as const;
      const ARR = ['red', 'blue'] as const;
      const PALETTE = { color: ARR[0] };
      const SHADE = \`#\${'fff'}\`;
      <svg>
        <path {...{ stroke: 'red' }} />
        <path {...COLORS} />
        <path fill={C} />
        <path fill={COLORS.fill} />
        <path fill={ARR[0]} />
        <path fill={PALETTE.color} />
        <path fill={SHADE} />
        <path fill={cond ? 'red' : 'blue'} />
        <path fill={cond ? COLORS.fill : C} />
      </svg>
    `;
    expect(probe(resolvedConstants)).toHaveLength(11);

    const canvasExpressions = [
      "const C = 'red';",
      "ctx.fillStyle = C;",
      "ctx.strokeStyle = cond ? 'red' : 'blue';",
      "ctx.fillStyle = 'var(--ink)';",
      "ctx.fillStyle = cond ? 'currentColor' : 'var(--ink)';",
    ].join("\n");
    expect(probe(canvasExpressions)).toHaveLength(3);

    // Even when the outer expression cannot be evaluated as a whole, static
    // colour literals in templates, logical branches, and calls are audited.
    const partialExpressions = `
      const a = <path fill={\`red\${suffix}\`} />;
      ctx.fillStyle = \`red\${suffix}\`;
      const b = <path fill={unknown ?? "red"} />;
    `;
    expect(probe(partialExpressions)).toHaveLength(3);
    const partialSafe = `
      const a = <path fill={\`var(--ink)\${suffix}\`} />;
      ctx.fillStyle = \`var(--ink)\${suffix}\`;
      const b = <path fill={unknown ?? "var(--ink)"} />;
      const c = <path fill={cond ? "currentColor" : "none"} />;
      const d = <path fill={unknown && "none"} />;
    `;
    expect(probe(partialSafe)).toEqual([]);
    const nestedPartial = [
      'const C = unknown ?? "red";',
      "const a = <path fill={C} />;",
      'const b = <path fill={fn("red")} />;',
      'ctx.fillStyle = String(cond ? "red" : "blue");',
    ].join("\n");
    expect(probe(nestedPartial)).toHaveLength(4);
    const nestedSafe = [
      'const C = unknown ?? "var(--ink)";',
      "const a = <path fill={C} />;",
      'const b = <path fill={fn("currentColor", "none")} />;',
      'ctx.fillStyle = String(cond ? "var(--ink)" : "currentColor");',
    ].join("\n");
    expect(probe(nestedSafe)).toEqual([]);
    // Call arguments and nested same-file constants stay visible to the colour
    // guard without making the general evaluator treat calls as their args.
    const callFragments = [
      'const a = <path fill={fn("#ff0000")} />;',
      'const b = <div style={fn("#ff0000")} />;',
      'const C = "#ff0000";',
      "const c = <path fill={fn(C)} />;",
      'ctx.fillStyle = String(cond ? "red" : "blue");',
    ].join("\n");
    expect(probe(callFragments)).toHaveLength(5);
    const callFragmentsSafe = [
      'const a = <path fill={fn("var(--ink)")} />;',
      'ctx.fillStyle = String(cond ? "var(--ink)" : "currentColor");',
    ].join("\n");
    expect(probe(callFragmentsSafe)).toEqual([]);
    const spreadPartial = `
      const a = <>
        <path {...{ fill: unknown ?? "red" }} />
        <path {...{ stroke: \`red\${suffix}\` }} />
        <path {...{ fill: unknown ?? "var(--ink)" }} />
      </>;
    `;
    expect(probe(spreadPartial)).toHaveLength(2);
    expect(probe('const a = <div {...{ style: { "--x": dyn() ?? "#ff0000" } }} />;')).toEqual([
      "probe.tsx: inline style carries a raw colour (#ff0000) (via spread)",
    ]);
    expect(probe('const a = <div {...{ style: { "--x": dyn() ?? "var(--ink)" } }} />;')).toEqual(
      [],
    );
    expect(probe('const a = <div {...{ style: { "--x": fn("#ff0000") } }} />;')).toHaveLength(1);
    expect(probe('const a = <path {...{ fill: fn("#ff0000") }} />;')).toHaveLength(1);
    // An unresolved computed key makes the spread unknown, so a paint element
    // cannot hide a colour behind `{ [k]: "red" }`.
    expect(probe('const a = <path {...{ [k]: "red" }} />;')).toHaveLength(1);
    const nestedTemplate = `
      const a = <path fill={\`\${unknown ?? "red"}\`} />;
      ctx.fillStyle = \`prefix \${fn("blue")}\`;
      const b = <path fill={\`\${unknown ?? "var(--ink)"}\`} />;
    `;
    expect(probe(nestedTemplate)).toHaveLength(2);

    // Resolved safe tokens pass; a spread that cannot be resolved on an SVG
    // paint element fails closed, while a non-SVG component spread is out of
    // this attribute guard's scope.
    const safeSpread = [
      "const TOKEN = 'var(--accent)';",
      "const SAFE = { fill: 'var(--ink)', stroke: 'currentColor', color: 'none' };",
      "const a = <>",
      "  <path {...SAFE} fill={TOKEN} stroke={cond ? 'currentColor' : 'var(--line)'} />",
      "  <path {...{ fill: 'var(--ink)', stroke: 'none' }} />",
      "</>;",
      "ctx.fillStyle = TOKEN;",
      "ctx.strokeStyle = cond ? 'var(--ink)' : 'currentColor';",
    ].join("\n");
    expect(probe(safeSpread)).toEqual([]);
    const unknownSpread = [
      "const a = <>",
      "  <svg>",
      "    <path {...props} />",
      "    <path {...{ ...props, fill: 'var(--ink)' }} />",
      "  </svg>",
      "  <div {...props} />",
      "</>;",
    ].join("\n");
    expect(probe(unknownSpread)).toHaveLength(2);

    // The optical-asset allowlist is exact to its file and value, including
    // when the value comes from a spread or a resolved constant.
    expect(
      probe('<path fill="#ffffff" stroke="#000000" />', "pages/chat/ui/ScreenOverlays.tsx"),
    ).toEqual([]);
    expect(probe('<path fill="#ffffff" />', "pages/chat/ui/Other.tsx")).toHaveLength(1);
    expect(probe('context.fillStyle = "#ffffff";', "shared/account/QrCode.tsx")).toEqual([]);
    expect(
      probe(
        '<path {...{ fill: "#ffffff", stroke: "#000000" }} />',
        "pages/chat/ui/ScreenOverlays.tsx",
      ),
    ).toEqual([]);
    expect(probe('<path {...{ fill: "#ffffff" }} />', "pages/chat/ui/Other.tsx")).not.toEqual([]);
    expect(
      probe("const WHITE = '#ffffff';\ncontext.fillStyle = WHITE;", "shared/account/QrCode.tsx"),
    ).toEqual([]);
    expect(
      probe("const WHITE = '#ffffff';\ncontext.fillStyle = WHITE;", "shared/account/Other.tsx"),
    ).not.toEqual([]);
  });

  it("rejects raw colour syntax in shorthands and color-mix arguments", () => {
    expect(rawColourLiterals("border", "1px solid var(--line)")).toEqual([]);
    expect(rawColourLiterals("outline", "2px solid currentColor")).toEqual([]);
    expect(rawColourLiterals("text-decoration", "underline var(--line-strong)")).toEqual([]);
    expect(
      rawColourLiterals("box-shadow", "0 0 0 1px color-mix(in srgb, var(--ink) 10%, transparent)"),
    ).toEqual([]);
    expect(rawColourLiterals("border", "1px solid white")).toHaveLength(1);
    expect(rawColourLiterals("outline", "2px solid #ffffff")).toHaveLength(1);
    expect(rawColourLiterals("color", "oklch(0.5 0 0)")).toHaveLength(1);
    expect(rawColourLiterals("color", "RGB(0 0 0)")).toHaveLength(1);
    expect(rawColourLiterals("color", "rebeccapurple")).toHaveLength(1);
    expect(rawColourLiterals("filter", "drop-shadow(0 0 2px red)")).toHaveLength(1);
    expect(rawColourLiterals("text-decoration", "underline oklab(0.5 0 0)")).toHaveLength(1);
    expect(rawColourLiterals("background", "color-mix(in oklab, red 50%, transparent)")).toContain(
      "red",
    );
    expect(
      rawColourLiterals("background", "color-mix(in srgb, var(--accent) 50%, #fff)"),
    ).toContain("#fff");
  });

  it("takes every placeholder colour from a token", () => {
    // A UA default placeholder is a raw light-only colour the palette never
    // sees. Every ::placeholder rule is audited; a rule that sets a colour must
    // ask the token list, and the standard field placeholders must exist.
    const placeholderSelectors = new Set<string>();
    for (const { path, root } of allSheets) {
      root.walkRules((rule) => {
        if (!rule.selector.includes("::placeholder")) return;
        for (const arm of rule.selectors) {
          if (arm.includes("::placeholder")) placeholderSelectors.add(arm);
        }
        for (const declaration of rule.nodes ?? []) {
          if (declaration.type !== "decl") continue;
          if (!COLOUR_PROPERTY.test(declaration.prop)) continue;
          expect(
            declaration.value,
            `${path}: ${rule.selector} ${declaration.prop} is not a token`,
          ).toMatch(/^var\(--[a-z0-9-]+\)$/);
        }
      });
    }
    for (const field of [
      ".input::placeholder",
      ".composer__input::placeholder",
      ".search-input__field::placeholder",
      ".bot-settings__instructions::placeholder",
    ]) {
      expect(placeholderSelectors.has(field), `${field} asks a token for its colour`).toBe(true);
      const rule = findRules(field)[0];
      expect(rule, `${field} exists`).toBeTruthy();
      expect(declValue(rule!, "color")).toMatch(/^var\(--[a-z0-9-]+\)$/);
    }
  });
});

const SVG_PAINT_ATTRIBUTES = new Set(["fill", "stroke", "stop-color", "color"]);
const SVG_PAINT_ELEMENTS = new Set(
  "svg path circle rect line polyline polygon ellipse g defs use symbol text tspan textPath linearGradient radialGradient stop mask clipPath pattern filter marker image foreignObject".split(
    " ",
  ),
);

function rawPaintColour(value: string): boolean {
  const colour = value.trim();
  if (colour === "") return false;
  if (/^(?:none|currentColor|inherit|var\(--[\w-]+\))$/i.test(colour)) return false;
  return RAW_COLOUR.test(colour) || NAMED_COLOUR.test(colour);
}

function paintFinding(
  path: string,
  attribute: string,
  colour: string,
  viaSpread: boolean,
): string | null {
  if (!rawPaintColour(colour)) return null;
  if (TSX_COLOR_ALLOWLIST.has(`${path}|${attribute}=${colour}`)) return null;
  return `${path}: ${attribute}="${colour}" is a raw colour${viaSpread ? " (via spread)" : ""}`;
}

function paintPieces(
  path: string,
  attribute: string,
  pieces: string[],
  viaSpread: boolean,
  findings: string[],
): void {
  for (const colour of pieces) {
    const finding = paintFinding(path, attribute, colour, viaSpread);
    if (finding !== null) findings.push(finding);
  }
}

function expressionText(file: TsxFile, node: AstNode): string {
  return file.source
    .slice(node.start ?? 0, node.end ?? 0)
    .replace(/\s+/g, " ")
    .trim();
}

function styleColourFindings(path: string, pieces: Iterable<string>, viaSpread: boolean): string[] {
  const findings: string[] = [];
  for (const colour of pieces) {
    if (!rawPaintColour(colour)) continue;
    findings.push(
      `${path}: inline style carries a raw colour (${colour})${viaSpread ? " (via spread)" : ""}`,
    );
  }
  return findings;
}

// Raw colour findings in one production TSX source: inline style values, SVG
// paint attributes (literal, expression, and spread), and canvas style
// assignments. Same-file constants and call arguments resolve through the
// shared Oxc AST fragment evaluator; unknown spreads on SVG paint elements stay
// fail-closed.
function tsxColourFindings(file: TsxFile): string[] {
  const findings: string[] = [];
  const { path } = file;
  for (const element of jsxElements(file)) {
    const hasPaintAttribute = element.attributes.some(
      (attribute) => !("spread" in attribute) && SVG_PAINT_ATTRIBUTES.has(attribute.name),
    );
    for (const attribute of element.attributes) {
      if ("spread" in attribute) {
        const spread = objectProperties(evaluateFragments(file, attribute.argument));
        for (const [key, value] of spread.props) {
          if (SVG_PAINT_ATTRIBUTES.has(key)) {
            paintPieces(path, key, stringPieces(value), true, findings);
            continue;
          }
          if (key === "style") {
            findings.push(...styleColourFindings(path, stringPieces(value), true));
          }
        }
        if (spread.unknown && (SVG_PAINT_ELEMENTS.has(element.tag) || hasPaintAttribute)) {
          findings.push(
            `${path}: <${element.tag}> has an unresolved spread that may carry an SVG paint colour (${expressionText(file, attribute.argument)})`,
          );
        }
        continue;
      }
      if (attribute.name === "style") {
        const pieces =
          attribute.value.kind === "string"
            ? [attribute.value.value]
            : attribute.value.kind === "expression"
              ? stringPieces(evaluateFragments(file, attribute.value.node))
              : [];
        findings.push(...styleColourFindings(path, pieces, false));
        continue;
      }
      if (!SVG_PAINT_ATTRIBUTES.has(attribute.name)) continue;
      if (attribute.value.kind === "string") {
        const finding = paintFinding(path, attribute.name, attribute.value.value, false);
        if (finding !== null) findings.push(finding);
      } else if (attribute.value.kind === "expression") {
        paintPieces(
          path,
          attribute.name,
          stringPieces(evaluateFragments(file, attribute.value.node)),
          false,
          findings,
        );
      }
    }
  }
  // Canvas style assignments: resolve constants, ternaries, and nested
  // literals in the right-hand expression.
  for (const node of file.assignments) {
    const left = node.left as AstNode | undefined;
    if (left?.type !== "MemberExpression" || left.computed === true) continue;
    const property = left.property as AstNode | undefined;
    if (property?.type !== "Identifier") continue;
    const name = property.name as string;
    if (name !== "fillStyle" && name !== "strokeStyle") continue;
    for (const colour of stringPieces(evaluateFragments(file, node.right as AstNode | undefined))) {
      if (!rawPaintColour(colour)) continue;
      if (TSX_COLOR_ALLOWLIST.has(`${path}|${name}=${colour}`)) continue;
      findings.push(`${path}: ${name} = "${colour}" is a raw colour`);
    }
  }
  return findings;
}

// The declarations inside style rules: selector text is not a declaration.
function declarations(css: string): { property: string; value: string }[] {
  const found: { property: string; value: string }[] = [];
  for (const block of css.matchAll(/\{([^{}]*)\}/g)) {
    for (const declaration of (block[1] ?? "").split(";")) {
      const colon = declaration.indexOf(":");
      if (colon < 0) continue;
      found.push({
        property: declaration.slice(0, colon).trim(),
        value: declaration.slice(colon + 1).trim(),
      });
    }
  }
  return found;
}

function stripComments(css: string): string {
  return css.replace(/\/\*[\s\S]*?\*\//g, "");
}

// Properties whose value can carry a colour, including the border, outline,
// and text-decoration shorthands. Tokens and shadow values are included so a
// raw literal inside them is caught even when it is not in a plain colour slot.
const COLOUR_PROPERTY =
  /^(?:color|background(?:-color|-image)?|border(?:-(?:top|right|bottom|left|block|inline|block-start|block-end|inline-start|inline-end))?(?:-color|-image)?|outline(?:-color)?|text-decoration(?:-color)?|text-emphasis(?:-color)?|text-shadow|box-shadow|fill|stroke|filter|caret-color|accent-color|scrollbar-color|column-rule(?:-color)?)$/;

// The source of the script the pages load before the module graph.
const bootSource = read("public", "theme-boot.js");

// What the script names when the browser holds `stored` and its device prefers
// the given scheme. It runs against the page's two real objects, so a change to
// the script's own words fails this test rather than a copy of them.
function prePaint(stored: string | null, prefersDark: boolean, storageBlocked = false) {
  const meta = {
    content: "",
    setAttribute(_name: string, value: string) {
      this.content = value;
    },
  };
  const documentElement = {
    dataset: {} as Record<string, string>,
    setAttribute(name: string, value: string) {
      if (name === "data-theme") this.dataset.theme = value;
    },
  };
  const readKeys: string[] = [];
  const window = {
    localStorage: {
      getItem: (key: string) => {
        readKeys.push(key);
        if (storageBlocked) throw new Error("storage is blocked");
        return stored;
      },
    },
    matchMedia: (query: string) => ({
      matches: query === THEME_MEDIA_QUERY && prefersDark,
    }),
  };
  const document = {
    documentElement,
    querySelector: (selector: string) => (selector === 'meta[name="theme-color"]' ? meta : null),
  };
  new Function("window", "document", bootSource)(window, document);
  return { theme: documentElement.dataset.theme, color: meta.content, readKeys };
}

describe("the theme before the first paint", () => {
  it("loads as a classic script before the module graph, on every page", () => {
    for (const page of [
      "index.html",
      "desktop.html",
      "spaces.html",
      "console.html",
      "companion-bar.html",
      "companion-orb.html",
      "companion-picker.html",
    ]) {
      const html = read(page);
      const boot = html.indexOf('<script src="/theme-boot.js">');
      expect(boot, `${page} loads the pre-paint script`).toBeGreaterThan(-1);
      // The script reads the address-bar colour, so the meta it moves is above.
      expect(html.indexOf('name="theme-color"')).toBeLessThan(boot);
      // It must run while the head parses, and before the app's module does.
      expect(html).not.toMatch(/<script[^>]*src="\/theme-boot\.js"[^>]*(defer|async)/);
      const module = html.indexOf('<script type="module"');
      if (module >= 0) expect(boot).toBeLessThan(module);
    }
  });

  it("names the same theme the client module resolves, for every choice", () => {
    for (const stored of [null, "system", "light", "dark", "blue"]) {
      for (const prefersDark of [false, true]) {
        const named = prePaint(stored, prefersDark);
        const expected = resolveTheme(parseThemePreference(stored), prefersDark);
        expect(
          named.theme,
          `stored ${String(stored)} with device dark ${String(prefersDark)}`,
        ).toBe(expected);
        expect(named.color).toBe(expected === "dark" ? DARK_THEME_COLOR : LIGHT_THEME_COLOR);
      }
    }
    // A browser that blocks storage follows the device, as System does.
    expect(prePaint("dark", true, true).theme).toBe("dark");
    expect(prePaint("dark", false, true).theme).toBe("light");
  });

  it('keeps [data-theme="dark"] overrides confined to shared/styles/tokens.css', () => {
    const violations: string[] = [];
    for (const { path, root } of readAllSheets()) {
      if (path === "shared/styles/tokens.css") continue;
      root.walkRules((rule) => {
        if (/\[data-theme\b/i.test(rule.selector)) {
          violations.push(`${path}: ${rule.selector}`);
        }
      });
    }
    expect(violations).toEqual([]);
  });

  it("reads the one storage key the client module exports", () => {
    // The script once may read a key the module never writes; the parity
    // comparison above would still pass when that key happens to hold a valid
    // value. This pins the key itself, and the fake above fails on any other.
    const quoted = THEME_STORAGE_KEY.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    expect(bootSource).toMatch(new RegExp(`getItem\\(\\s*"${quoted}"\\s*\\)`));
    for (const stored of [null, "light", "dark", "blue"]) {
      expect(prePaint(stored, false).readKeys, `stored ${String(stored)}`).toEqual([
        THEME_STORAGE_KEY,
      ]);
    }
  });
});
