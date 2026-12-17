// The theme's stylesheet contract and the script that applies it before the
// client paints. Both palettes stand behind one set of semantic tokens: no
// component carries a raw colour, every pair that carries text, a boundary, a
// focus ring meets its contrast target, the Bot picture palette is pinned to
// the desktop's measured values, and the pre-paint script answers exactly as
// the client module does.
import { readdirSync, readFileSync } from "node:fs";
import { relative, resolve, sep } from "node:path";
import { describe, expect, it } from "vitest";
import {
  DARK_THEME_COLOR,
  LIGHT_THEME_COLOR,
  parseThemePreference,
  resolveTheme,
  THEME_MEDIA_QUERY,
  THEME_STORAGE_KEY,
} from "@/shared/lib/theme";
import { customProps, declValue, findRules, readAllSheets } from "@/test/cssAudit";

const ui = process.cwd();

function uiFile(...parts: string[]): string {
  return resolve(ui, ...parts);
}

function read(...parts: string[]): string {
  return readFileSync(uiFile(...parts), "utf8");
}

// The desktop shell's sources sit beside the UI, not under it.
function readDesktop(...parts: string[]): string {
  return readFileSync(resolve(ui, "..", "apps", "desktop", ...parts), "utf8");
}

const allSheets = readAllSheets();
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
// `--focus-ring`, `--scrim`, `--ink-hover`). Every such token has a dark counterpart.
const COLOR_VALUE =
  /#[0-9a-fA-F]{3,8}\b|\brgba?\(|\bhsla?\(|\b(?:oklch|oklab|lab|lch|hwb|color|light-dark)\(/i;

// Raw colour spellings outside the palette: hex, the functional colour syntaxes
// the browser can parse directly, and the named colours checked per property.
const RAW_COLOUR =
  /#[0-9a-fA-F]{3,8}\b|\brgba?\(|\bhsla?\(|\b(?:oklch|oklab|lab|lch|hwb|color|light-dark)\(/i;

// The legal colour roles a declaration may name without a token.
const COLOUR_ROLE = /^(?:transparent|currentColor|inherit)$/i;

const SRC_ROOT = resolve(ui, "src");
const TSX_TEST_FILE = /\.(?:test|spec)\.[cm]?[jt]sx?$/;

function productionTsx(dir: string): string[] {
  const files: string[] = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = resolve(dir, entry.name);
    if (entry.isDirectory()) files.push(...productionTsx(full));
    else if (entry.isFile() && entry.name.endsWith(".tsx") && !TSX_TEST_FILE.test(entry.name)) {
      files.push(full);
    }
  }
  return files;
}

function withoutComments(source: string): string {
  return source.replace(/\/\*[\s\S]*?\*\//g, "").replace(/(^|[^:\\])\/\/[^\n]*/g, "$1");
}

// The literal style expressions in a production TSX file: a quoted string or a
// brace-balanced JSX expression. A dynamic function call or geometry helper
// carries no literal colour of its own and is not expanded.
function styleExpressions(source: string): string[] {
  const found: string[] = [];
  const pattern = /\bstyle\s*=\s*/g;
  let match = pattern.exec(source);
  while (match !== null) {
    const start = pattern.lastIndex;
    const first = source[start] ?? "";
    if (first === '"' || first === "'") {
      const end = source.indexOf(first, start + 1);
      if (end >= 0) {
        found.push(source.slice(start + 1, end));
        pattern.lastIndex = end + 1;
      }
      match = pattern.exec(source);
      continue;
    }
    if (first === "{") {
      let index = start;
      let braces = 0;
      let quote: string | null = null;
      for (; index < source.length; index += 1) {
        const char = source[index] ?? "";
        if (quote !== null) {
          if (char === "\\") index += 1;
          else if (char === quote) quote = null;
          continue;
        }
        if (char === '"' || char === "'" || char === "`") {
          quote = char;
          continue;
        }
        if (char === "{") braces += 1;
        else if (char === "}") {
          braces -= 1;
          if (braces === 0) break;
        }
      }
      found.push(source.slice(start + 1, index));
      pattern.lastIndex = index + 1;
    }
    match = pattern.exec(source);
  }
  return found;
}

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
  ["--danger", "--card-surface"],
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
  ["--ink-2", "--sunken"],
  ["--ink-3", "--accent-wash"],
  ["--ink-4", "--accent-wash"],
  ["--attention-ink", "--attention"],
  // The screen's dark picture is the same surface in both palettes: its note,
  // error, and retry text draw on it, and the live badge draws the ground on
  // the accent instead of the screen's white ink.
  ["--screen-note", "--screen-ground"],
  ["--screen-note", "--screen-control"],
  ["--screen-error", "--screen-ground"],
  ["--bg", "--accent"],
];

// A boundary or a focus ring: 3:1 is the floor.
const BOUNDARY_PAIRS: [string, string][] = [
  ["--control-line", "--raised"],
  ["--control-line", "--bg"],
  ["--accent", "--bg"],
  ["--attention", "--raised"],
  ["--attention", "--card-surface"],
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
];

// The semantic roles that carry no hue, so the chrome stays one neutral grey
// family in both themes.
const NEUTRAL_TOKENS = [
  "--ground",
  "--bg",
  "--raised",
  "--sunken",
  "--sidebar",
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
    // motion scale keeps every transition on the same two steps; neither is a
    // colour, so neither is repeated in the dark palette.
    const base = customProps(":root");
    expect(base["--tracking-tight"]).toBe("-0.01em");
    expect(base["--tracking-heading"]).toBe("-0.015em");
    expect(base["--tracking-display"]).toBe("-0.02em");
    expect(base["--tracking-label"]).toBe("0.02em");
    expect(base["--dur-fast"]).toBe("140ms");
    expect(base["--dur-base"]).toBe("200ms");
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
    for (const page of ["index.html", "desktop.html", "spaces.html"]) {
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
    expect(readDesktop("src", "windows.js")).toContain(
      `backgroundColor: nativeTheme?.shouldUseDarkColors ? "${DARK_THEME_COLOR}" : "${LIGHT_THEME_COLOR}"`,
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
      "--elev-card",
      "--elev-composer",
      "--elev-composer-focus",
      "--elev-popover",
      "--elev-dialog",
      "--focus-ring",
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

  it("keeps saturated colour for the picture and the semantic marks only", () => {
    // A Bot's picture and the danger/success marks are the only chromatic
    // values: the accent, the attention state, every surface, and every line
    // are neutral in both themes. A tinted token cannot land without failing
    // here, and neither can the old palette: its paper ground and forest accent
    // are listed as forbidden.
    const CHROMATIC = new Set([
      ...PICTURE_COLORS,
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
    for (const file of productionTsx(SRC_ROOT)) {
      const path = relative(SRC_ROOT, file).split(sep).join("/");
      const source = withoutComments(readFileSync(file, "utf8"));
      findings.push(...tsxColourFindings(path, source));
    }
    expect(findings).toEqual([]);

    const fixture = `
      const a = <div style={{ color: "#fff" }} />;
      const b = <svg><path fill="white" /></svg>;
      ctx.fillStyle = "#000000";
      const ok = <div style={{ color: "var(--ink)", transform: "translateX(2px)" }} />;
      const swatch = <button style={\`--swatch: var(--bav-c-red)\`} />;
    `;
    expect(tsxColourFindings("probe.tsx", fixture)).toHaveLength(3);

    const attributeFixture = `
      <svg>
        <path fill='red' />
        <path fill={'blue'} />
        <path fill={cond ? "tomato" : "var(--ink)"} />
        <path stroke={ok ? 'var(--ink)' : "currentColor"} />
      </svg>
    `;
    expect(tsxColourFindings("probe.tsx", attributeFixture)).toHaveLength(3);

    // The reviewer's three unresolved cases: literal spread, same-file const
    // reference in an attribute, and same-file const in a canvas assignment.
    const constSpreads = [
      "const C = 'red';",
      "<path {...{ fill: 'red' }} />",
      "<path fill={C} />",
      "ctx.fillStyle = C;",
    ].join("\n");
    expect(tsxColourFindings("probe.tsx", constSpreads)).toHaveLength(3);

    // Typed constants, objects, arrays, member access, ternary, template, and
    // spread all resolve against the same file.
    const resolvedConstants = [
      "const C: string = 'red';",
      "const COLORS: Record<string, string> = { fill: 'red', stroke: '#000000' } as const;",
      "const ARR = ['red', 'blue'] as const;",
      "const PALETTE = { color: ARR[0] };",
      "const SHADE = `#" + "$" + "{'fff'}`;",
      "<svg>",
      "  <path {...{ stroke: 'red' }} />",
      "  <path {...COLORS} />",
      "  <path fill={C} />",
      "  <path fill={COLORS.fill} />",
      "  <path fill={ARR[0]} />",
      "  <path fill={PALETTE.color} />",
      "  <path fill={SHADE} />",
      "  <path fill={cond ? 'red' : 'blue'} />",
      "  <path fill={cond ? COLORS.fill : C} />",
      "</svg>",
    ].join("\n");
    expect(tsxColourFindings("probe.tsx", resolvedConstants)).toHaveLength(11);

    const canvasExpressions = [
      "const C = 'red';",
      "ctx.fillStyle = C;",
      "ctx.strokeStyle = cond ? 'red' : 'blue';",
      "ctx.fillStyle = 'var(--ink)';",
      "ctx.fillStyle = cond ? 'currentColor' : 'var(--ink)';",
    ].join("\n");
    expect(tsxColourFindings("probe.tsx", canvasExpressions)).toHaveLength(3);

    // Even when the outer expression cannot be evaluated as a whole, static
    // colour literals in templates, logical branches, and calls are audited.
    const partialExpressions = [
      "<path fill={`red" + "$" + "{suffix}`} />",
      "ctx.fillStyle = `red" + "$" + "{suffix}`;",
      '<path fill={unknown ?? "red"} />',
    ].join("\n");
    expect(tsxColourFindings("probe.tsx", partialExpressions)).toHaveLength(3);
    const partialSafe = [
      "<path fill={`var(--ink)" + "$" + "{suffix}`} />",
      "ctx.fillStyle = `var(--ink)" + "$" + "{suffix}`;",
      '<path fill={unknown ?? "var(--ink)"} />',
      '<path fill={cond ? "currentColor" : "none"} />',
      '<path fill={unknown && "none"} />',
    ].join("\n");
    expect(tsxColourFindings("probe.tsx", partialSafe)).toEqual([]);
    const nestedPartial = [
      'const C = unknown ?? "red";',
      "<path fill={C} />",
      '<path fill={fn("red")} />',
      'ctx.fillStyle = String(cond ? "red" : "blue");',
    ].join("\n");
    expect(tsxColourFindings("probe.tsx", nestedPartial)).toHaveLength(4);
    const nestedSafe = [
      'const C = unknown ?? "var(--ink)";',
      "<path fill={C} />",
      '<path fill={fn("currentColor", "none")} />',
      'ctx.fillStyle = String(cond ? "var(--ink)" : "currentColor");',
    ].join("\n");
    expect(tsxColourFindings("probe.tsx", nestedSafe)).toEqual([]);
    const spreadPartial = [
      '<path {...{ fill: unknown ?? "red" }} />',
      "<path {...{ stroke: `red" + "$" + "{suffix}` }} />",
      '<path {...{ fill: unknown ?? "var(--ink)" }} />',
    ].join("\n");
    expect(tsxColourFindings("probe.tsx", spreadPartial)).toHaveLength(2);
    const nestedTemplate = [
      "<path fill={`" + "$" + '{unknown ?? "red"}`} />',
      'ctx.fillStyle = `prefix ${fn("blue")}`;',
      "<path fill={`" + "$" + '{unknown ?? "var(--ink)"}`} />',
    ].join("\n");
    expect(tsxColourFindings("probe.tsx", nestedTemplate)).toHaveLength(2);

    // Resolved safe tokens pass; a spread that cannot be resolved on an SVG
    // paint element fails closed, while a non-SVG component spread is out of
    // this attribute guard's scope.
    const safeSpread = [
      "const TOKEN = 'var(--accent)';",
      "const SAFE = { fill: 'var(--ink)', stroke: 'currentColor', color: 'none' };",
      "<path {...SAFE} fill={TOKEN} stroke={cond ? 'currentColor' : 'var(--line)'} />",
      "<path {...{ fill: 'var(--ink)', stroke: 'none' }} />",
      "ctx.fillStyle = TOKEN;",
      "ctx.strokeStyle = cond ? 'var(--ink)' : 'currentColor';",
    ].join("\n");
    expect(tsxColourFindings("probe.tsx", safeSpread)).toEqual([]);
    const unknownSpread = [
      "<svg>",
      "  <path {...props} />",
      "  <path {...{ ...props, fill: 'var(--ink)' }} />",
      "</svg>",
      "<div {...props} />",
    ].join("\n");
    expect(tsxColourFindings("probe.tsx", unknownSpread)).toHaveLength(2);

    // The optical-asset allowlist is exact to its file and value, including
    // when the value comes from a spread or a resolved constant.
    expect(
      tsxColourFindings(
        "pages/chat/ui/ScreenOverlays.tsx",
        '<path fill="#ffffff" stroke="#000000" />',
      ),
    ).toEqual([]);
    expect(tsxColourFindings("pages/chat/ui/Other.tsx", '<path fill="#ffffff" />')).toHaveLength(1);
    expect(
      tsxColourFindings("shared/account/QrCode.tsx", 'context.fillStyle = "#ffffff";'),
    ).toEqual([]);
    expect(
      tsxColourFindings(
        "pages/chat/ui/ScreenOverlays.tsx",
        '<path {...{ fill: "#ffffff", stroke: "#000000" }} />',
      ),
    ).toEqual([]);
    expect(
      tsxColourFindings("pages/chat/ui/Other.tsx", '<path {...{ fill: "#ffffff" }} />'),
    ).not.toEqual([]);
    expect(
      tsxColourFindings(
        "shared/account/QrCode.tsx",
        "const WHITE = '#ffffff';\ncontext.fillStyle = WHITE;",
      ),
    ).toEqual([]);
    expect(
      tsxColourFindings(
        "shared/account/Other.tsx",
        "const WHITE = '#ffffff';\ncontext.fillStyle = WHITE;",
      ),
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
      ".setup__composer-input::placeholder",
      ".bot-settings__instructions::placeholder",
    ]) {
      expect(placeholderSelectors.has(field), `${field} asks a token for its colour`).toBe(true);
      const rule = findRules(field)[0];
      expect(rule, `${field} exists`).toBeTruthy();
      expect(declValue(rule!, "color")).toMatch(/^var\(--[a-z0-9-]+\)$/);
    }
  });
});

// A reliable JSX open-tag scan: finds every opening tag and returns its
// attribute text, respecting quotes, braces, and template literals so a `>`
// inside an expression does not end the tag early.
function jsxTags(source: string): { name: string; attrs: string }[] {
  const found: { name: string; attrs: string }[] = [];
  const pattern = /<([A-Za-z][\w.-]*)\b/g;
  let match = pattern.exec(source);
  while (match !== null) {
    const name = match[1] ?? "";
    const start = pattern.lastIndex;
    let index = start;
    let braces = 0;
    let quote: string | null = null;
    for (; index < source.length; index += 1) {
      const char = source[index] ?? "";
      if (quote !== null) {
        if (char === "\\") index += 1;
        else if (char === quote) quote = null;
        continue;
      }
      if (char === '"' || char === "'" || char === "`") {
        quote = char;
        continue;
      }
      if (char === "{") braces += 1;
      else if (char === "}") braces = Math.max(0, braces - 1);
      else if (char === ">" && braces === 0) break;
    }
    if (index < source.length) {
      found.push({ name, attrs: source.slice(start, index) });
      pattern.lastIndex = index + 1;
    }
    match = pattern.exec(source);
  }
  return found;
}

type JsxAttribute = {
  name: string;
  value: string;
  expression: boolean;
  spread?: boolean;
};

// Parse one tag's attributes. Literal attributes yield their text; expression
// attributes keep the JavaScript expression so it can be resolved against
// same-file constants; `{...expr}` yields a spread attribute.
function parseJsxAttributes(attrs: string): JsxAttribute[] {
  const found: JsxAttribute[] = [];
  let index = 0;
  while (index < attrs.length) {
    while (index < attrs.length && /[\s/]/.test(attrs[index] ?? "")) index += 1;
    if (attrs[index] === "{") {
      const start = index;
      let braces = 0;
      let quote: string | null = null;
      for (; index < attrs.length; index += 1) {
        const char = attrs[index] ?? "";
        if (quote !== null) {
          if (char === "\\") index += 1;
          else if (char === quote) quote = null;
          continue;
        }
        if (char === '"' || char === "'" || char === "`") {
          quote = char;
          continue;
        }
        if (char === "{") braces += 1;
        else if (char === "}") {
          braces -= 1;
          if (braces === 0) break;
        }
      }
      const inner = attrs.slice(start + 1, index).trim();
      index += 1;
      if (inner.startsWith("...")) {
        found.push({ name: "...", value: inner.slice(3).trim(), expression: true, spread: true });
      }
      continue;
    }
    const nameMatch = attrs.slice(index).match(/^[A-Za-z_:][\w:.-]*/);
    if (nameMatch === null) {
      index += 1;
      continue;
    }
    const name = nameMatch[0];
    index += name.length;
    while (index < attrs.length && /\s/.test(attrs[index] ?? "")) index += 1;
    if (attrs[index] !== "=") continue;
    index += 1;
    while (index < attrs.length && /\s/.test(attrs[index] ?? "")) index += 1;
    const first = attrs[index] ?? "";
    if (first === '"' || first === "'") {
      const end = attrs.indexOf(first, index + 1);
      if (end < 0) break;
      found.push({ name, value: attrs.slice(index + 1, end), expression: false });
      index = end + 1;
      continue;
    }
    if (first === "{") {
      const start = index;
      let braces = 0;
      let quote: string | null = null;
      for (; index < attrs.length; index += 1) {
        const char = attrs[index] ?? "";
        if (quote !== null) {
          if (char === "\\") index += 1;
          else if (char === quote) quote = null;
          continue;
        }
        if (char === '"' || char === "'" || char === "`") {
          quote = char;
          continue;
        }
        if (char === "{") braces += 1;
        else if (char === "}") {
          braces -= 1;
          if (braces === 0) break;
        }
      }
      found.push({ name, value: attrs.slice(start + 1, index), expression: true });
      index += 1;
      continue;
    }
    const bare = attrs.slice(index).match(/^[^\s>]+/);
    if (bare !== null) {
      found.push({ name, value: bare[0], expression: false });
      index += bare[0].length;
    } else {
      index += 1;
    }
  }
  return found;
}

// ---------------------------------------------------------------------------
// Same-file constant resolution for paint values

type StaticValue =
  | { kind: "string"; value: string }
  | { kind: "number"; value: number }
  | { kind: "array"; items: StaticValue[]; unknown: boolean }
  | { kind: "object"; props: Map<string, StaticValue>; unknown: boolean }
  | { kind: "union"; options: StaticValue[] }
  | { kind: "unknown" };

const UNKNOWN_TSX_VALUE: StaticValue = { kind: "unknown" };

function skipQuotedText(text: string, start: number): number {
  const quote = text[start] ?? "";
  let index = start + 1;
  while (index < text.length) {
    const char = text[index] ?? "";
    if (char === "\\") {
      index += 2;
      continue;
    }
    if (char === quote) return index + 1;
    index += 1;
  }
  return text.length;
}

function skipBracedText(text: string, start: number): number {
  const end = matchingDelimiterEnd(text, start, "{", "}");
  return end < 0 ? text.length : end;
}

function skipTemplateText(text: string, start: number): number {
  let index = start + 1;
  while (index < text.length) {
    const char = text[index] ?? "";
    if (char === "\\") {
      index += 2;
      continue;
    }
    if (char === "`") return index + 1;
    if (char === "$" && text[index + 1] === "{") {
      index = skipBracedText(text, index + 1);
      continue;
    }
    index += 1;
  }
  return text.length;
}

function matchingDelimiterEnd(text: string, start: number, open: string, close: string): number {
  let depth = 0;
  let index = start;
  while (index < text.length) {
    const char = text[index] ?? "";
    if (char === '"' || char === "'") {
      index = skipQuotedText(text, index);
      continue;
    }
    if (char === "`") {
      index = skipTemplateText(text, index);
      continue;
    }
    if (char === open) depth += 1;
    else if (char === close) {
      depth -= 1;
      if (depth === 0) return index + 1;
    }
    index += 1;
  }
  return -1;
}

function splitTopLevel(text: string, separator: string): string[] {
  const pieces: string[] = [];
  let start = 0;
  let depth = 0;
  let index = 0;
  while (index < text.length) {
    const char = text[index] ?? "";
    if (char === '"' || char === "'") {
      index = skipQuotedText(text, index);
      continue;
    }
    if (char === "`") {
      index = skipTemplateText(text, index);
      continue;
    }
    if (char === "(" || char === "[" || char === "{") depth += 1;
    else if (char === ")" || char === "]" || char === "}") depth -= 1;
    else if (char === separator && depth === 0) {
      pieces.push(text.slice(start, index));
      start = index + 1;
    }
    index += 1;
  }
  pieces.push(text.slice(start));
  return pieces;
}

function topLevelIndexOf(text: string, needle: string): number {
  let depth = 0;
  let index = 0;
  while (index < text.length) {
    const char = text[index] ?? "";
    if (char === '"' || char === "'") {
      index = skipQuotedText(text, index);
      continue;
    }
    if (char === "`") {
      index = skipTemplateText(text, index);
      continue;
    }
    if (char === "(" || char === "[" || char === "{") depth += 1;
    else if (char === ")" || char === "]" || char === "}") depth -= 1;
    else if (char === needle && depth === 0) return index;
    index += 1;
  }
  return -1;
}

function stripOuterParens(raw: string): string {
  let text = raw.trim();
  while (text.startsWith("(")) {
    const end = matchingDelimiterEnd(text, 0, "(", ")");
    if (end !== text.length) break;
    text = text.slice(1, -1).trim();
  }
  return text;
}

function splitTernary(text: string): { consequent: string; alternate: string } | null {
  let depth = 0;
  let question = -1;
  let nested = 0;
  let index = 0;
  while (index < text.length) {
    const char = text[index] ?? "";
    if (char === '"' || char === "'") {
      index = skipQuotedText(text, index);
      continue;
    }
    if (char === "`") {
      index = skipTemplateText(text, index);
      continue;
    }
    if (char === "(" || char === "[" || char === "{") depth += 1;
    else if (char === ")" || char === "]" || char === "}") depth -= 1;
    else if (depth === 0) {
      if (char === "?" && text[index + 1] !== "?" && text[index + 1] !== ".") {
        if (question < 0) {
          question = index;
          nested = 1;
        } else nested += 1;
      } else if (char === ":" && question >= 0) {
        nested -= 1;
        if (nested === 0) {
          return {
            consequent: text.slice(question + 1, index),
            alternate: text.slice(index + 1),
          };
        }
      }
    }
    index += 1;
  }
  return null;
}

function splitTopLevelLogical(
  text: string,
): { left: string; operator: string; right: string } | null {
  let depth = 0;
  let index = 0;
  while (index < text.length) {
    const char = text[index] ?? "";
    if (char === '"' || char === "'") {
      index = skipQuotedText(text, index);
      continue;
    }
    if (char === "`") {
      index = skipTemplateText(text, index);
      continue;
    }
    if (char === "(" || char === "[" || char === "{") {
      depth += 1;
      index += 1;
      continue;
    }
    if (char === ")" || char === "]" || char === "}") {
      depth -= 1;
      index += 1;
      continue;
    }
    if (depth === 0) {
      const operator = text.slice(index, index + 2);
      if (
        (operator === "??" || operator === "||" || operator === "&&") &&
        text[index + 2] !== "="
      ) {
        return {
          left: text.slice(0, index),
          operator,
          right: text.slice(index + 2),
        };
      }
    }
    index += 1;
  }
  return null;
}

function stripTypeAssertions(raw: string): string {
  let text = stripOuterParens(raw);
  while (true) {
    let depth = 0;
    let cut = -1;
    let index = 0;
    while (index < text.length) {
      const char = text[index] ?? "";
      if (char === '"' || char === "'") {
        index = skipQuotedText(text, index);
        continue;
      }
      if (char === "`") {
        index = skipTemplateText(text, index);
        continue;
      }
      if (char === "(" || char === "[" || char === "{") {
        depth += 1;
        index += 1;
        continue;
      }
      if (char === ")" || char === "]" || char === "}") {
        depth -= 1;
        index += 1;
        continue;
      }
      if (depth === 0 && /[A-Za-z_$]/.test(char)) {
        const start = index;
        while (index < text.length && /[\w$]/.test(text[index] ?? "")) index += 1;
        const word = text.slice(start, index);
        if (word === "as" || word === "satisfies") {
          let back = start - 1;
          while (back >= 0 && /\s/.test(text[back] ?? "")) back -= 1;
          const previous = back >= 0 ? (text[back] ?? "") : "";
          if (previous !== "." && previous !== "?") {
            cut = start;
            break;
          }
        }
        continue;
      }
      index += 1;
    }
    if (cut < 0) break;
    text = stripOuterParens(text.slice(0, cut).trim());
  }
  return text;
}

function parseStringLiteral(text: string): string | null {
  const quote = text[0] ?? "";
  if (quote !== '"' && quote !== "'") return null;
  let value = "";
  let index = 1;
  while (index < text.length) {
    const char = text[index] ?? "";
    if (char === "\\") {
      const next = text[index + 1] ?? "";
      value += next === "n" ? "\n" : next === "t" ? "\t" : next;
      index += 2;
      continue;
    }
    if (char === quote) return index === text.length - 1 ? value : null;
    value += char;
    index += 1;
  }
  return null;
}

function unionValues(...values: StaticValue[]): StaticValue {
  const flat: StaticValue[] = [];
  const push = (value: StaticValue) => {
    if (value.kind === "union") {
      for (const option of value.options) push(option);
    } else flat.push(value);
  };
  for (const value of values) push(value);
  const strings = new Set<string>();
  const numbers = new Set<number>();
  const others: StaticValue[] = [];
  for (const value of flat) {
    if (value.kind === "string") strings.add(value.value);
    else if (value.kind === "number") numbers.add(value.value);
    else others.push(value);
  }
  const result: StaticValue[] = [
    ...[...strings].map((value): StaticValue => ({ kind: "string", value })),
    ...[...numbers].map((value): StaticValue => ({ kind: "number", value })),
    ...others,
  ];
  if (result.length === 0) return UNKNOWN_TSX_VALUE;
  if (result.length === 1) return result[0] ?? UNKNOWN_TSX_VALUE;
  return { kind: "union", options: result };
}

function collectPrimitives(value: StaticValue): {
  strings: string[];
  numbers: number[];
  unknown: boolean;
} {
  const strings = new Set<string>();
  const numbers = new Set<number>();
  let unknown = false;
  const visit = (current: StaticValue) => {
    if (current.kind === "string") strings.add(current.value);
    else if (current.kind === "number") numbers.add(current.value);
    else if (current.kind === "union") {
      for (const option of current.options) visit(option);
    } else if (current.kind === "unknown") unknown = true;
  };
  visit(value);
  return { strings: [...strings], numbers: [...numbers], unknown };
}

function mergeObjectInto(value: StaticValue, props: Map<string, StaticValue>): boolean {
  if (value.kind === "object") {
    for (const [key, property] of value.props) {
      const existing = props.get(key);
      props.set(key, existing === undefined ? property : unionValues(existing, property));
    }
    return value.unknown;
  }
  if (value.kind === "union") {
    let unknown = false;
    for (const option of value.options) {
      unknown = mergeObjectInto(option, props) || unknown;
    }
    return unknown;
  }
  return true;
}

function objectKeys(keyText: string, bindings: Map<string, string[]>, depth: number): string[] {
  const key = keyText.trim();
  if (key.startsWith("[") && key.endsWith("]")) {
    const computed = collectPrimitives(evalValue(key.slice(1, -1), bindings, depth + 1));
    return computed.strings;
  }
  const literal = parseStringLiteral(key);
  if (literal !== null) return [literal];
  if (/^[A-Za-z_$][\w$]*$/.test(key)) return [key];
  if (/^\d+$/.test(key)) return [key];
  return [];
}

// Resolve a template literal. When every interpolation is resolvable the full
// concatenated strings are returned. When any interpolation is unknown, static
// literal chunks and resolvable interpolation pieces are still returned (with
// an unknown marker) so paint auditing can check `red${suffix}` without
// dropping the known `red` prefix and still allow `var(--ink)${suffix}`.
function evalTemplateLiteral(
  text: string,
  bindings: Map<string, string[]>,
  depth: number,
): StaticValue {
  let possibilities = [""];
  let literal = "";
  let incomplete = false;
  const pieces: string[] = [];
  let index = 1;
  while (index < text.length - 1) {
    const char = text[index] ?? "";
    if (char === "\\") {
      literal += text[index + 1] ?? "";
      index += 2;
      continue;
    }
    if (char === "$" && text[index + 1] === "{") {
      if (literal !== "") {
        pieces.push(literal);
        possibilities = possibilities.map((prefix) => prefix + literal);
        literal = "";
      }
      const end = skipBracedText(text, index + 1);
      const interpolation = collectPrimitives(
        evalValue(text.slice(index + 2, end - 1), bindings, depth + 1),
      );
      const parts = [...interpolation.strings, ...interpolation.numbers.map(String)];
      if (parts.length > 0) pieces.push(...parts);
      if (interpolation.unknown || parts.length === 0) {
        incomplete = true;
      } else {
        possibilities = possibilities
          .flatMap((prefix) => parts.map((part) => prefix + part))
          .slice(0, 64);
      }
      index = end;
      continue;
    }
    literal += char;
    index += 1;
  }
  if (literal !== "") {
    pieces.push(literal);
    possibilities = possibilities.map((prefix) => prefix + literal);
  }
  if (!incomplete) {
    return unionValues(...possibilities.map((value): StaticValue => ({ kind: "string", value })));
  }
  const knownPieces = [...new Set(pieces.filter((piece) => piece !== ""))];
  if (knownPieces.length === 0) return UNKNOWN_TSX_VALUE;
  return unionValues(
    UNKNOWN_TSX_VALUE,
    ...knownPieces.map((value): StaticValue => ({ kind: "string", value })),
  );
}

function evalObjectLiteral(
  text: string,
  bindings: Map<string, string[]>,
  depth: number,
): StaticValue {
  const end = matchingDelimiterEnd(text, 0, "{", "}");
  if (end !== text.length) return UNKNOWN_TSX_VALUE;
  const props = new Map<string, StaticValue>();
  let unknown = false;
  for (const rawEntry of splitTopLevel(text.slice(1, -1), ",")) {
    const entry = rawEntry.trim();
    if (entry === "") continue;
    if (entry.startsWith("...")) {
      const spread = evalValue(entry.slice(3), bindings, depth + 1);
      if (mergeObjectInto(spread, props)) unknown = true;
      continue;
    }
    const colon = topLevelIndexOf(entry, ":");
    if (colon < 0) {
      if (/^[A-Za-z_$][\w$]*$/.test(entry)) {
        const value = evalValue(entry, bindings, depth + 1);
        const existing = props.get(entry);
        props.set(entry, existing === undefined ? value : unionValues(existing, value));
      } else unknown = true;
      continue;
    }
    const keys = objectKeys(entry.slice(0, colon), bindings, depth);
    if (keys.length === 0) {
      unknown = true;
      continue;
    }
    const value = evalValue(entry.slice(colon + 1), bindings, depth + 1);
    for (const key of keys) {
      const existing = props.get(key);
      props.set(key, existing === undefined ? value : unionValues(existing, value));
    }
  }
  return { kind: "object", props, unknown };
}

function evalArrayLiteral(
  text: string,
  bindings: Map<string, string[]>,
  depth: number,
): StaticValue {
  const end = matchingDelimiterEnd(text, 0, "[", "]");
  if (end !== text.length) return UNKNOWN_TSX_VALUE;
  const items: StaticValue[] = [];
  let unknown = false;
  for (const rawItem of splitTopLevel(text.slice(1, -1), ",")) {
    const item = rawItem.trim();
    if (item === "") continue;
    if (item.startsWith("...")) {
      const spread = evalValue(item.slice(3), bindings, depth + 1);
      if (spread.kind === "array") {
        items.push(...spread.items);
        if (spread.unknown) unknown = true;
      } else unknown = true;
      continue;
    }
    items.push(evalValue(item, bindings, depth + 1));
  }
  return { kind: "array", items, unknown };
}

function memberValue(base: StaticValue, key: string): StaticValue {
  if (base.kind === "object") return base.props.get(key) ?? UNKNOWN_TSX_VALUE;
  if (base.kind === "array") {
    if (/^\d+$/.test(key)) {
      const item = base.items[Number(key)];
      return item ?? UNKNOWN_TSX_VALUE;
    }
    return UNKNOWN_TSX_VALUE;
  }
  if (base.kind === "union") {
    return unionValues(...base.options.map((option) => memberValue(option, key)));
  }
  return UNKNOWN_TSX_VALUE;
}

function evalMemberExpression(
  text: string,
  bindings: Map<string, string[]>,
  depth: number,
): StaticValue | null {
  type Accessor = { kind: "property"; key: string } | { kind: "index"; expression: string };
  const accessors: Accessor[] = [];
  let index = 0;
  const firstChar = text[0] ?? "";
  if (firstChar === "(" || firstChar === "{" || firstChar === "[") {
    const close = firstChar === "(" ? ")" : firstChar === "{" ? "}" : "]";
    const end = matchingDelimiterEnd(text, 0, firstChar, close);
    if (end < 0) return null;
    index = end;
  } else {
    let depthCount = 0;
    while (index < text.length) {
      const char = text[index] ?? "";
      if (char === '"' || char === "'") {
        index = skipQuotedText(text, index);
        continue;
      }
      if (char === "`") {
        index = skipTemplateText(text, index);
        continue;
      }
      if (char === "(" || char === "{" || char === "[") {
        if (char === "[" && depthCount === 0) break;
        depthCount += 1;
        index += 1;
        continue;
      }
      if (char === ")" || char === "}" || char === "]") {
        depthCount -= 1;
        index += 1;
        continue;
      }
      if (depthCount === 0 && (char === "." || (char === "?" && text[index + 1] === "."))) break;
      index += 1;
    }
    if (index >= text.length) return null;
  }
  const baseEnd = index;
  while (index < text.length) {
    const char = text[index] ?? "";
    if (char === "." || (char === "?" && text[index + 1] === ".")) {
      index += char === "?" ? 2 : 1;
      const nameMatch = text.slice(index).match(/^[A-Za-z_$][\w$]*/);
      if (nameMatch === null) return null;
      accessors.push({ kind: "property", key: nameMatch[0] });
      index += nameMatch[0].length;
      continue;
    }
    if (char === "[") {
      const end = matchingDelimiterEnd(text, index, "[", "]");
      if (end < 0) return null;
      accessors.push({ kind: "index", expression: text.slice(index + 1, end - 1) });
      index = end;
      continue;
    }
    return null;
  }
  if (accessors.length === 0 || baseEnd <= 0) return null;
  let current = evalValue(text.slice(0, baseEnd), bindings, depth + 1);
  for (const accessor of accessors) {
    if (accessor.kind === "property") {
      current = memberValue(current, accessor.key);
      continue;
    }
    const indexValue = collectPrimitives(evalValue(accessor.expression, bindings, depth + 1));
    if (indexValue.unknown) {
      current = UNKNOWN_TSX_VALUE;
      continue;
    }
    const keys = [...indexValue.strings, ...indexValue.numbers.map(String)];
    if (keys.length === 0) {
      current = UNKNOWN_TSX_VALUE;
      continue;
    }
    current = unionValues(...keys.map((key) => memberValue(current, key)));
  }
  return current;
}

const LOOSE_LITERAL_SKIP = new Set([
  "true",
  "false",
  "null",
  "undefined",
  "as",
  "satisfies",
  "new",
  "typeof",
  "void",
  "await",
  "return",
  "const",
  "let",
  "var",
  "function",
  "import",
  "from",
]);

// Last-resort literal collection for an expression the evaluator cannot model
// as values (a call, an unrecognized operator, etc.). It walks the source,
// collecting string literals and template static chunks, and resolving
// same-file const identifiers recursively. It is only used to seed possible
// paint strings when the outer expression is not fully resolvable; raw colour
// checks then run on every collected literal, while token/role literals pass.
function lexicalColourLiterals(text: string, bindings: Map<string, string[]>, depth = 0): string[] {
  if (depth > 16) return [];
  const values: string[] = [];
  let index = 0;
  while (index < text.length) {
    const char = text[index] ?? "";
    if (char === '"' || char === "'") {
      const end = skipQuotedText(text, index);
      const literal = parseStringLiteral(text.slice(index, end));
      if (literal !== null) values.push(literal);
      index = end;
      continue;
    }
    if (char === "`") {
      const end = skipTemplateText(text, index);
      const template = text.slice(index, end);
      let literal = "";
      let cursor = 1;
      while (cursor < template.length - 1) {
        const current = template[cursor] ?? "";
        if (current === "\\") {
          literal += template[cursor + 1] ?? "";
          cursor += 2;
          continue;
        }
        if (current === "$" && template[cursor + 1] === "{") {
          if (literal !== "") {
            values.push(literal);
            literal = "";
          }
          const interpolationEnd = skipBracedText(template, cursor + 1);
          values.push(
            ...lexicalColourLiterals(
              template.slice(cursor + 2, interpolationEnd - 1),
              bindings,
              depth + 1,
            ),
          );
          cursor = interpolationEnd;
          continue;
        }
        literal += current;
        cursor += 1;
      }
      if (literal !== "") values.push(literal);
      index = end;
      continue;
    }
    if (/[A-Za-z_$]/.test(char)) {
      const identifier = readIdentifier(text, index);
      if (identifier !== null) {
        let back = index - 1;
        while (back >= 0 && /\s/.test(text[back] ?? "")) back -= 1;
        const previous = back >= 0 ? (text[back] ?? "") : "";
        if (previous !== "." && !LOOSE_LITERAL_SKIP.has(identifier.name)) {
          const initializers = bindings.get(identifier.name);
          if (initializers !== undefined) {
            for (const initializer of initializers) {
              values.push(...lexicalColourLiterals(initializer, bindings, depth + 1));
            }
          }
        }
        index = identifier.end;
        continue;
      }
    }
    index += 1;
  }
  return values;
}

function unknownFromExpression(
  text: string,
  bindings: Map<string, string[]>,
  depth: number,
): StaticValue {
  const literals = lexicalColourLiterals(text, bindings, depth + 1);
  if (literals.length === 0) return UNKNOWN_TSX_VALUE;
  return unionValues(
    UNKNOWN_TSX_VALUE,
    ...literals.map((value): StaticValue => ({ kind: "string", value })),
  );
}

function evalValue(raw: string, bindings: Map<string, string[]>, depth = 0): StaticValue {
  if (depth > 16) return UNKNOWN_TSX_VALUE;
  let text = stripOuterParens(raw);
  if (text === "") return UNKNOWN_TSX_VALUE;
  const ternary = splitTernary(text);
  if (ternary !== null) {
    return unionValues(
      evalValue(ternary.consequent, bindings, depth + 1),
      evalValue(ternary.alternate, bindings, depth + 1),
    );
  }
  // For auditing, either side of a logical operator may be the returned
  // value: `unknown ?? "red"` and `unknown && "red"` must still expose "red".
  const logical = splitTopLevelLogical(text);
  if (logical !== null) {
    return unionValues(
      evalValue(logical.left, bindings, depth + 1),
      evalValue(logical.right, bindings, depth + 1),
    );
  }
  const asserted = stripTypeAssertions(text);
  if (asserted !== text) return evalValue(asserted, bindings, depth + 1);
  text = asserted;
  const literal = parseStringLiteral(text);
  if (literal !== null) return { kind: "string", value: literal };
  if (/^-?\d+(?:\.\d+)?$/.test(text)) return { kind: "number", value: Number(text) };
  if (text.startsWith("`") && skipTemplateText(text, 0) === text.length) {
    return evalTemplateLiteral(text, bindings, depth);
  }
  if (text.startsWith("{")) {
    const end = matchingDelimiterEnd(text, 0, "{", "}");
    if (end === text.length) return evalObjectLiteral(text, bindings, depth);
  }
  if (text.startsWith("[")) {
    const end = matchingDelimiterEnd(text, 0, "[", "]");
    if (end === text.length) return evalArrayLiteral(text, bindings, depth);
  }
  if (/^[A-Za-z_$][\w$]*$/.test(text)) {
    if (["true", "false", "null", "undefined"].includes(text)) return UNKNOWN_TSX_VALUE;
    const initializers = bindings.get(text);
    if (initializers === undefined || initializers.length === 0) return UNKNOWN_TSX_VALUE;
    return unionValues(
      ...initializers.map((initializer) => evalValue(initializer, bindings, depth + 1)),
    );
  }
  const member = evalMemberExpression(text, bindings, depth);
  if (member !== null) return member;
  // Calls and other expressions we cannot evaluate still expose every static
  // literal they contain, so a raw colour inside `fn("red")` is not dropped.
  return unknownFromExpression(text, bindings, depth);
}

// A compact top-level `const` scanner. It handles type annotations before the
// initializer, multiple declarators in one statement, and initializers that
// continue across lines. Only initializers are retained; later uses resolve
// them through evalValue.
function skipTrivia(source: string, start: number): number {
  let index = start;
  while (index < source.length) {
    if (/\s/.test(source[index] ?? "")) {
      index += 1;
      continue;
    }
    if (source[index] === "/" && source[index + 1] === "/") {
      const end = source.indexOf("\n", index);
      index = end < 0 ? source.length : end + 1;
      continue;
    }
    if (source[index] === "/" && source[index + 1] === "*") {
      const end = source.indexOf("*/", index + 2);
      index = end < 0 ? source.length : end + 2;
      continue;
    }
    break;
  }
  return index;
}

function readIdentifier(source: string, start: number): { name: string; end: number } | null {
  const match = source.slice(start).match(/^[A-Za-z_$][\w$]*/);
  if (match === null) return null;
  return { name: match[0], end: start + match[0].length };
}

function skipTypeAnnotation(source: string, start: number): number {
  let depth = 0;
  let index = start;
  while (index < source.length) {
    const char = source[index] ?? "";
    if (char === '"' || char === "'") {
      index = skipQuotedText(source, index);
      continue;
    }
    if (char === "`") {
      index = skipTemplateText(source, index);
      continue;
    }
    if (char === "(" || char === "[" || char === "{" || char === "<") depth += 1;
    else if (char === ")" || char === "]" || char === "}" || char === ">") {
      if (depth > 0) depth -= 1;
    } else if (depth === 0 && char === "=") {
      if (source[index + 1] === ">") {
        index += 2;
        continue;
      }
      return index;
    } else if (depth === 0 && (char === ";" || char === ",")) return index;
    index += 1;
  }
  return index;
}

function expressionEnd(source: string, start: number, stopAtComma: boolean): number {
  let depth = 0;
  let index = start;
  while (index < source.length) {
    const char = source[index] ?? "";
    if (char === '"' || char === "'") {
      index = skipQuotedText(source, index);
      continue;
    }
    if (char === "`") {
      index = skipTemplateText(source, index);
      continue;
    }
    if (char === "(" || char === "[" || char === "{") depth += 1;
    else if (char === ")" || char === "]" || char === "}") {
      if (depth === 0) return index;
      depth -= 1;
    } else if (depth === 0 && (char === ";" || (stopAtComma && char === ","))) {
      return index;
    } else if (depth === 0 && char === "\n" && !expressionContinues(source, start, index)) {
      return index;
    }
    index += 1;
  }
  return index;
}

function expressionContinues(source: string, start: number, newline: number): boolean {
  let previous = newline - 1;
  while (previous >= start && /\s/.test(source[previous] ?? "")) previous -= 1;
  const before = previous >= start ? (source[previous] ?? "") : "";
  let next = newline + 1;
  while (next < source.length && /\s/.test(source[next] ?? "")) next += 1;
  const after = source[next] ?? "";
  if ("?:.,+-*/&|=(>".includes(before)) return true;
  if ("?:.,+-*/&|=".includes(after)) return true;
  return false;
}

function extractConstBindings(source: string): Map<string, string[]> {
  const bindings = new Map<string, string[]>();
  let index = 0;
  while (index < source.length) {
    const char = source[index] ?? "";
    if (char === '"' || char === "'") {
      index = skipQuotedText(source, index);
      continue;
    }
    if (char === "`") {
      index = skipTemplateText(source, index);
      continue;
    }
    if (char === "/" && source[index + 1] === "/") {
      const end = source.indexOf("\n", index);
      index = end < 0 ? source.length : end + 1;
      continue;
    }
    if (char === "/" && source[index + 1] === "*") {
      const end = source.indexOf("*/", index + 2);
      index = end < 0 ? source.length : end + 2;
      continue;
    }
    if (/[A-Za-z_$]/.test(char)) {
      const word = readIdentifier(source, index);
      if (word === null) {
        index += 1;
        continue;
      }
      index = word.end;
      if (word.name !== "const") continue;
      let cursor = skipTrivia(source, index);
      while (cursor < source.length) {
        const identifier = readIdentifier(source, cursor);
        if (identifier === null) break;
        cursor = skipTrivia(source, identifier.end);
        if (source[cursor] === ":") {
          cursor = skipTrivia(source, skipTypeAnnotation(source, cursor + 1));
        }
        if (source[cursor] !== "=") break;
        cursor = skipTrivia(source, cursor + 1);
        const end = expressionEnd(source, cursor, true);
        const initializer = source.slice(cursor, end).trim();
        if (initializer !== "") {
          const list = bindings.get(identifier.name) ?? [];
          list.push(initializer);
          bindings.set(identifier.name, list);
        }
        cursor = skipTrivia(source, end);
        if (source[cursor] === ",") {
          cursor = skipTrivia(source, cursor + 1);
          continue;
        }
        if (source[cursor] === ";") cursor += 1;
        break;
      }
      index = Math.max(index, cursor);
      continue;
    }
    index += 1;
  }
  return bindings;
}

const SVG_PAINT_ATTRIBUTES = new Set(["fill", "stroke", "stop-color", "color"]);
const SVG_PAINT_ELEMENTS = new Set([
  "svg",
  "path",
  "circle",
  "rect",
  "line",
  "polyline",
  "polygon",
  "ellipse",
  "g",
  "defs",
  "use",
  "symbol",
  "text",
  "tspan",
  "textPath",
  "linearGradient",
  "radialGradient",
  "stop",
  "mask",
  "clipPath",
  "pattern",
  "filter",
  "marker",
  "image",
  "foreignObject",
]);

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

function paintValuesFrom(
  path: string,
  attribute: string,
  value: StaticValue,
  viaSpread: boolean,
  findings: string[],
): void {
  const values = collectPrimitives(value).strings;
  for (const colour of values) {
    const finding = paintFinding(path, attribute, colour, viaSpread);
    if (finding !== null) findings.push(finding);
  }
}

// Raw colour findings in one production TSX source: inline style expressions,
// SVG paint attributes (literal, expression, and spread), and canvas style
// assignments. Same-file constants are resolved through evalValue; unknown
// spreads on SVG paint elements fail closed. The allowlist is exact to one
// file, attribute, and value.
function tsxColourFindings(path: string, source: string): string[] {
  const findings: string[] = [];
  const bindings = extractConstBindings(source);
  for (const expression of styleExpressions(source)) {
    if (RAW_COLOUR.test(expression) || NAMED_COLOUR.test(expression)) {
      findings.push(`${path}: inline style carries a raw colour (${expression.trim()})`);
    }
  }
  for (const tag of jsxTags(source)) {
    const attributes = parseJsxAttributes(tag.attrs);
    const hasPaintAttribute = attributes.some(
      (attribute) => !attribute.spread && SVG_PAINT_ATTRIBUTES.has(attribute.name),
    );
    for (const attribute of attributes) {
      if (attribute.spread === true) {
        const spread = evalValue(attribute.value, bindings);
        const props = new Map<string, StaticValue>();
        const unknownSpread = mergeObjectInto(spread, props);
        for (const [key, value] of props) {
          if (!SVG_PAINT_ATTRIBUTES.has(key)) continue;
          paintValuesFrom(path, key, value, true, findings);
        }
        if (unknownSpread && (SVG_PAINT_ELEMENTS.has(tag.name) || hasPaintAttribute)) {
          findings.push(
            `${path}: <${tag.name}> has an unresolved spread that may carry an SVG paint colour (${attribute.value.trim()})`,
          );
        }
        continue;
      }
      if (!SVG_PAINT_ATTRIBUTES.has(attribute.name)) continue;
      if (!attribute.expression) {
        const finding = paintFinding(path, attribute.name, attribute.value, false);
        if (finding !== null) findings.push(finding);
        continue;
      }
      paintValuesFrom(path, attribute.name, evalValue(attribute.value, bindings), false, findings);
    }
  }
  // Canvas style assignments: inspect the right-hand expression, resolving
  // constants and ternaries. Strings and comments are skipped so only real
  // assignments are read.
  let index = 0;
  while (index < source.length) {
    const char = source[index] ?? "";
    if (char === '"' || char === "'") {
      index = skipQuotedText(source, index);
      continue;
    }
    if (char === "`") {
      index = skipTemplateText(source, index);
      continue;
    }
    if (char === "/" && source[index + 1] === "/") {
      const end = source.indexOf("\n", index);
      index = end < 0 ? source.length : end + 1;
      continue;
    }
    if (char === "/" && source[index + 1] === "*") {
      const end = source.indexOf("*/", index + 2);
      index = end < 0 ? source.length : end + 2;
      continue;
    }
    if (/[A-Za-z_$]/.test(char)) {
      const word = readIdentifier(source, index);
      if (word === null) {
        index += 1;
        continue;
      }
      index = word.end;
      if (word.name !== "fillStyle" && word.name !== "strokeStyle") continue;
      const equals = skipTrivia(source, index);
      if (source[equals] !== "=" || source[equals + 1] === "=") continue;
      const start = skipTrivia(source, equals + 1);
      const end = expressionEnd(source, start, false);
      const expression = source.slice(start, end).trim();
      index = Math.max(index, end);
      if (expression === "") continue;
      const values = collectPrimitives(evalValue(expression, bindings));
      for (const colour of values.strings) {
        if (!rawPaintColour(colour)) continue;
        if (TSX_COLOR_ALLOWLIST.has(`${path}|${word.name}=${colour}`)) continue;
        findings.push(`${path}: ${word.name} = "${colour}" is a raw colour`);
      }
      continue;
    }
    index += 1;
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
    for (const page of ["index.html", "desktop.html", "spaces.html"]) {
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
