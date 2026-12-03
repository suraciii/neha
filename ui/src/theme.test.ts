// The theme's stylesheet contract and the script that applies it before the
// client paints. Both palettes stand behind one set of semantic tokens: no
// component carries a raw colour, every pair that carries text, a boundary, a
// focus ring meets its contrast target, the Bot picture palette is pinned to
// the desktop's measured values, and the pre-paint script answers exactly as
// the client module does.
import { readdirSync, readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";

import {
  DARK_THEME_COLOR,
  LIGHT_THEME_COLOR,
  parseThemePreference,
  resolveTheme,
  THEME_MEDIA_QUERY,
  THEME_STORAGE_KEY,
} from "@/shared/lib/theme";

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

// The custom properties one block of styles.css declares.
function tokenBlock(css: string, selector: string): Record<string, string> {
  const start = css.indexOf(`${selector} {`);
  if (start < 0) throw new Error(`styles.css has no ${selector} block`);
  const open = css.indexOf("{", start);
  const end = css.indexOf("}", open);
  const tokens: Record<string, string> = {};
  for (const match of css.slice(open + 1, end).matchAll(/(--[a-z0-9-]+):\s*([^;]+);/g)) {
    const name = match[1];
    const value = match[2];
    if (!name || !value) continue;
    tokens[name] = value.trim();
  }
  return tokens;
}

// A token carries a colour when its value holds any colour literal: a plain
// colour, or one inside a shadow or overlay shorthand (`--shadow-pop`,
// `--scrim`, `--ink-hover`). Every such token has a dark counterpart.
const COLOR_VALUE = /#[0-9a-fA-F]{3,8}\b|\brgba?\(|\bhsl[a]?\(/;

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

const styles = read("src", "app", "styles.css");
const light = colorTokens(tokenBlock(styles, ":root"));
const dark = colorTokens(tokenBlock(styles, ':root[data-theme="dark"]'));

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
    expect(styles).toMatch(/:root \{[^}]*color-scheme:\s*light;/);
    expect(styles).toMatch(/:root\[data-theme="dark"\] \{[^}]*color-scheme:\s*dark;/);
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

  it("keeps the desktop's measured picture palette exact", () => {
    // The eleven colours are artwork extracted from Grok Bot 1.4.0, not
    // contrast-adjusted theme steps. The bright light-theme steps (cyan,
    // green, orange, yellow, and gray at 3.00) sit at or below 3:1, so this
    // pins the desktop values instead of promising a graphic floor the
    // reference does not keep.
    const DESKTOP: Record<string, Record<string, string>> = {
      light: {
        "--bav-c-black": "#000000",
        "--bav-c-blue": "#1e86fc",
        "--bav-c-brown": "#a06b39",
        "--bav-c-cyan": "#13b7a2",
        "--bav-c-gray": "#959595",
        "--bav-c-green": "#14c16f",
        "--bav-c-magenta": "#f93498",
        "--bav-c-orange": "#fd690f",
        "--bav-c-red": "#fb2b3e",
        "--bav-c-violet": "#8f59f9",
        "--bav-c-yellow": "#f59312",
      },
      dark: {
        "--bav-c-black": "#ffffff",
        "--bav-c-blue": "#1884fc",
        "--bav-c-brown": "#a16b39",
        "--bav-c-cyan": "#13b8a3",
        "--bav-c-gray": "#777777",
        "--bav-c-green": "#14c370",
        "--bav-c-magenta": "#fb3499",
        "--bav-c-orange": "#f9670e",
        "--bav-c-red": "#fc2c3e",
        "--bav-c-violet": "#905afb",
        "--bav-c-yellow": "#f69412",
      },
    };
    for (const [name, palette] of palettes) {
      for (const picture of PICTURE_COLORS) {
        expect(palette[picture], `${name}: ${picture}`).toBe(DESKTOP[name]![picture]);
      }
    }
  });

  it("paints the reference's white ground and derives the light surfaces as neutral greys", () => {
    // The reference app's light surface is white: the ground, raised, and
    // quiet surfaces are neutral grey steps around it, not a warm off-white
    // family. The Android app's warm window background (`#f8f7f5`,
    // `Theme.Grok` / `color/appBackground`) is the phone app's own surface and
    // is not the web client's ground. The dark ground keeps the product's
    // near-black values.
    const LIGHT_REFERENCE: [string, string][] = [
      ["--ground", "#ffffff"],
      ["--bg", "#ffffff"],
      ["--raised", "#ffffff"],
      ["--sunken", "#ebebeb"],
      ["--sidebar", "#f7f7f7"],
      ["--line", "#e8e8e8"],
      ["--line-soft", "#efefef"],
      ["--line-strong", "#d4d4d4"],
      ["--control-line", "#8a8a8a"],
      ["--accent-soft", "#e1e1e1"],
      ["--accent-line", "#d4d4d4"],
      ["--accent-wash", "#f2f2f2"],
      ["--attention-soft", "#e8e8e8"],
      ["--attention-line", "#cfcfcf"],
      ["--attention-ink", "#ffffff"],
    ];
    for (const [token, value] of LIGHT_REFERENCE) {
      expect(light[token], `light: ${token}`).toBe(value);
    }
    // The ground is exactly white: a tinted near-white cannot land unnoticed.
    expect(light["--ground"]).toBe("#ffffff");
    expect(light["--bg"]).toBe("#ffffff");
    // The quiet time is the reference's lighter grey, at the AA floor.
    expect(light["--ink-time"]).toBe("#767676");
    expect(dark["--ground"]).toBe("#0a0a0a");
    expect(dark["--bg"]).toBe("#0d0d0d");
    // The address-bar colour the client's module and the pre-paint script
    // write is the same white ground (asserted again below).
    expect(LIGHT_THEME_COLOR).toBe("#ffffff");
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
    // The desktop shell paints its window before the page does.
    expect(readDesktop("src", "main.js")).toContain(`backgroundColor: "${LIGHT_THEME_COLOR}"`);
  });

  it("draws the live screen badge in the ground on the accent", () => {
    // The token pair test alone cannot catch the badge's rule going back to
    // the screen's white ink: this reads the rule and resolves the pair it
    // names, then demands that pair carries the text floor in the contract.
    const rule = stripComments(styles).match(/\.screen__state--live\s*\{([^}]*)\}/);
    expect(rule, "styles.css has the live badge rule").toBeTruthy();
    const found = declarations(`{${rule![1] ?? ""}}`);
    const tokenOf = (property: string) => {
      const value = found.find((declaration) => declaration.property === property)?.value;
      expect(value, `the badge sets ${property}`).toBeTruthy();
      const token = value!.match(/^var\((--[a-z0-9-]+)\)$/);
      expect(token, `the badge's ${property} names one token`).toBeTruthy();
      return token![1]!;
    };
    const foreground = tokenOf("color");
    const background = tokenOf("background");
    expect([foreground, background]).toEqual(["--bg", "--accent"]);
    expect(TEXT_PAIRS, "the badge's pair is in the floor list").toContainEqual([
      foreground,
      background,
    ]);
    for (const theme of [light, dark]) {
      expect(
        contrast(theme[foreground]!, theme[background]!),
        `${foreground} on ${background}`,
      ).toBeGreaterThanOrEqual(4.5);
    }
  });

  it("never sets type below the 13px functional floor", () => {
    // design-system.md gives every functional label a 13px floor. A raw size
    // below it is a regression, and so is a type-scale token below it: most
    // labels take `--text-sm`, so the token must be checked too, not only the
    // literal declarations that bypass it.
    const sheets = readdirSync(uiFile("src"), { recursive: true })
      .map(String)
      .filter((name) => name.endsWith(".css"))
      .map((name) => read("src", name));
    const sizeOf = (value: string): number | null => {
      const px = value.match(/^([0-9.]+)px$/);
      if (px) return Number(px[1]);
      const rem = value.match(/^([0-9.]+)rem$/);
      if (rem) return Number(rem[1]) * 16;
      return null;
    };
    const lightTokens = tokenBlock(styles, ":root");
    const typeTokens = Object.keys(lightTokens).filter((name) => name.startsWith("--text-"));
    expect(typeTokens.length).toBeGreaterThan(0);
    for (const name of typeTokens) {
      const size = sizeOf(lightTokens[name] ?? "");
      expect(size, `${name} is a type size`).not.toBeNull();
      expect(size!, `${name} keeps the floor`).toBeGreaterThanOrEqual(13);
    }
    for (const sheet of sheets) {
      for (const match of stripComments(sheet).matchAll(/font-size:\s*([0-9.]+)(px|rem)/g)) {
        const size = Number(match[1]) * (match[2] === "rem" ? 16 : 1);
        expect(size, match[0]).toBeGreaterThanOrEqual(13);
      }
      for (const match of stripComments(sheet).matchAll(/font-size:\s*var\((--[a-z0-9-]+)\)/g)) {
        const token = match[1]!;
        const size = sizeOf(lightTokens[token] ?? "");
        expect(size, `${token} feeds a font-size and is a type token`).not.toBeNull();
        expect(size!, `${token} keeps the floor`).toBeGreaterThanOrEqual(13);
      }
    }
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
      "--shadow-pop",
      "--dialog-shadow",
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
      "--die-ink",
      "--die-number",
      "--danger",
      "--danger-soft",
      "--danger-line",
      "--success",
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
    // covers it. Only the two token blocks above may spell a colour value.
    const sheets = readdirSync(uiFile("src"), { recursive: true })
      .map(String)
      .filter((name) => name.endsWith(".css"));
    expect(sheets.length).toBeGreaterThan(0);
    for (const name of sheets) {
      let css = read("src", name);
      if (name === "app/styles.css") {
        css = css
          .replace(/:root \{[\s\S]*?\n\}/, "")
          .replace(/:root\[data-theme="dark"\] \{[\s\S]*?\n\}/, "");
      }
      expect(css, `${name} spells a raw colour`).not.toMatch(/#[0-9a-fA-F]{3,8}\b/);
      expect(css, `${name} spells a raw colour`).not.toMatch(/\brgba?\(/);
      expect(css, `${name} spells a raw colour`).not.toMatch(/\bhsl[a]?\(/);
      // A named colour is a raw colour too. `transparent`, `currentColor`, and
      // `inherit` are roles, not values from a light-only palette.
      for (const { property, value } of declarations(stripComments(css))) {
        if (!COLOUR_PROPERTY.test(property)) continue;
        expect(value, `${name}: ${property} names a colour`).not.toMatch(NAMED_COLOUR);
      }
    }
  });

  it("takes every placeholder colour from a token", () => {
    // A UA default placeholder is a raw light-only colour the palette never
    // sees. Every field that shows one asks the token list for its colour.
    const sheets = readdirSync(uiFile("src"), { recursive: true })
      .map(String)
      .filter((name) => name.endsWith(".css"));
    const rules = sheets.flatMap((name) =>
      [
        ...stripComments(read("src", name)).matchAll(/([^{}]*::placeholder[^{}]*)\{([^{}]*)\}/g),
      ].map((match) => ({ name, selector: match[1]!.trim(), body: match[2]! })),
    );
    for (const field of [
      ".input::placeholder",
      ".composer__input::placeholder",
      ".search__input::placeholder",
    ]) {
      const rule = rules.find((candidate) => candidate.selector === field);
      expect(rule, `${field} asks a token for its colour`).toBeTruthy();
      expect(rule!.body).toMatch(/color:\s*var\(--[a-z0-9-]+\)/);
    }
  });
});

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

const COLOUR_PROPERTY =
  /^(color|background|background-color|border(-[a-z]+)*-color|outline-color|box-shadow|text-shadow|fill|stroke|caret-color|accent-color|scrollbar-color)$/;

const NAMED_COLOUR =
  /(?<![-\w])(?:white|black|red|blue|green|yellow|orange|purple|pink|brown|gray|grey|silver|gold|navy|teal|maroon|olive|lime|aqua|fuchsia|cyan|magenta|beige|ivory|khaki)(?![-\w])/i;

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
