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

// A token carries a colour when its value holds any colour literal: a plain
// colour, or one inside a shadow or overlay shorthand (`--elev-popover`,
// `--focus-ring`, `--scrim`, `--ink-hover`). Every such token has a dark counterpart.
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
    // covers it. Only the two token blocks above may spell a colour value.
    expect(allSheets.length).toBeGreaterThan(0);
    for (const { path, css: source } of allSheets) {
      let css = source;
      if (path === TOKENS) {
        css = css
          .replace(/:root \{[\s\S]*?\n\s*\}/, "")
          .replace(/:root\[data-theme="dark"\] \{[\s\S]*?\n\s*\}/, "");
      }
      expect(css, `${path} spells a raw colour`).not.toMatch(/#[0-9a-fA-F]{3,8}\b/);
      expect(css, `${path} spells a raw colour`).not.toMatch(/\brgba?\(/);
      expect(css, `${path} spells a raw colour`).not.toMatch(/\bhsl[a]?\(/);
      // A named colour is a raw colour too. `transparent`, `currentColor`, and
      // `inherit` are roles, not values from a light-only palette.
      for (const { property, value } of declarations(stripComments(css))) {
        if (!COLOUR_PROPERTY.test(property)) continue;
        expect(value, `${path}: ${property} names a colour`).not.toMatch(NAMED_COLOUR);
      }
    }
  });

  it("takes every placeholder colour from a token", () => {
    // A UA default placeholder is a raw light-only colour the palette never
    // sees. Every field that shows one asks the token list for its colour.
    for (const field of [
      ".input::placeholder",
      ".composer__input::placeholder",
      ".search-input__field::placeholder",
    ]) {
      const rule = findRules(field)[0];
      expect(rule, `${field} asks a token for its colour`).toBeTruthy();
      expect(declValue(rule!, "color")).toMatch(/^var\(--[a-z0-9-]+\)$/);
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
