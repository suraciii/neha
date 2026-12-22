import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import {
  hostStyles,
  MCP_UI_STYLE_VARIABLE_KEYS,
  type McpUiStyleVariableKey,
  parseThemeTokens,
} from "./hostStyles";

// The standardized MCP Apps style keys, in the specification's order.
const EXPECTED_KEYS: readonly McpUiStyleVariableKey[] = [
  "--color-background-primary",
  "--color-background-secondary",
  "--color-background-tertiary",
  "--color-background-inverse",
  "--color-background-ghost",
  "--color-background-info",
  "--color-background-danger",
  "--color-background-success",
  "--color-background-warning",
  "--color-background-disabled",
  "--color-text-primary",
  "--color-text-secondary",
  "--color-text-tertiary",
  "--color-text-inverse",
  "--color-text-ghost",
  "--color-text-info",
  "--color-text-danger",
  "--color-text-success",
  "--color-text-warning",
  "--color-text-disabled",
  "--color-border-primary",
  "--color-border-secondary",
  "--color-border-tertiary",
  "--color-border-inverse",
  "--color-border-ghost",
  "--color-border-info",
  "--color-border-danger",
  "--color-border-success",
  "--color-border-warning",
  "--color-border-disabled",
  "--color-ring-primary",
  "--color-ring-secondary",
  "--color-ring-inverse",
  "--color-ring-info",
  "--color-ring-danger",
  "--color-ring-success",
  "--color-ring-warning",
  "--font-sans",
  "--font-mono",
  "--font-weight-normal",
  "--font-weight-medium",
  "--font-weight-semibold",
  "--font-weight-bold",
  "--font-text-xs-size",
  "--font-text-sm-size",
  "--font-text-md-size",
  "--font-text-lg-size",
  "--font-heading-xs-size",
  "--font-heading-sm-size",
  "--font-heading-md-size",
  "--font-heading-lg-size",
  "--font-heading-xl-size",
  "--font-heading-2xl-size",
  "--font-heading-3xl-size",
  "--font-text-xs-line-height",
  "--font-text-sm-line-height",
  "--font-text-md-line-height",
  "--font-text-lg-line-height",
  "--font-heading-xs-line-height",
  "--font-heading-sm-line-height",
  "--font-heading-md-line-height",
  "--font-heading-lg-line-height",
  "--font-heading-xl-line-height",
  "--font-heading-2xl-line-height",
  "--font-heading-3xl-line-height",
  "--border-radius-xs",
  "--border-radius-sm",
  "--border-radius-md",
  "--border-radius-lg",
  "--border-radius-xl",
  "--border-radius-full",
  "--border-width-regular",
  "--shadow-hairline",
  "--shadow-sm",
  "--shadow-md",
  "--shadow-lg",
];

const THEMES = ["light", "dark"] as const;

const SHADOW_KEYS: readonly McpUiStyleVariableKey[] = [
  "--shadow-hairline",
  "--shadow-sm",
  "--shadow-md",
  "--shadow-lg",
];

// The two keys a ghost control leaves unpainted in both themes.
const GHOST_KEYS: readonly McpUiStyleVariableKey[] = [
  "--color-background-ghost",
  "--color-border-ghost",
];

const FONT_SANS =
  'system-ui, -apple-system, "Segoe UI", Roboto, "Helvetica Neue", Arial, "PingFang SC", "Microsoft YaHei", sans-serif';
const FONT_MONO = "ui-monospace, SFMono-Regular, Menlo, Consolas, monospace";

const rawTokens = readFileSync(
  resolve(process.cwd(), "src", "shared", "styles", "tokens.css"),
  "utf8",
);

describe("the MCP Apps host styles", () => {
  it("maps all 76 standardized keys for both themes, with no font CSS block", () => {
    expect(EXPECTED_KEYS).toHaveLength(76);
    expect(new Set(EXPECTED_KEYS).size).toBe(76);
    expect(MCP_UI_STYLE_VARIABLE_KEYS).toEqual(EXPECTED_KEYS);

    for (const theme of THEMES) {
      const styles = hostStyles(theme);
      // The styles object carries only the variables: `css.fonts` never exists.
      expect(Object.keys(styles)).toEqual(["variables"]);
      expect(styles).not.toHaveProperty("css");
      expect(Object.keys(styles.variables)).toEqual(EXPECTED_KEYS);
      for (const key of EXPECTED_KEYS) {
        expect(typeof styles.variables[key], `${theme}: ${key}`).toBe("string");
      }
    }
  });

  it("emits concrete CSS values in both themes", () => {
    for (const theme of THEMES) {
      const { variables } = hostStyles(theme);
      for (const key of EXPECTED_KEYS) {
        const value = variables[key];
        expect(value.trim(), `${theme}: ${key} is not empty`).not.toBe("");
        expect(value, `${theme}: ${key} is a concrete value`).not.toMatch(
          /var\(|light-dark\(|undefined|\bnull\b|url\(|@import/i,
        );
      }
    }
  });

  it("renders shadows as concrete box-shadow strings per theme", () => {
    const light = hostStyles("light").variables;
    const dark = hostStyles("dark").variables;
    for (const key of SHADOW_KEYS) {
      for (const [theme, variables] of [
        ["light", light],
        ["dark", dark],
      ] as const) {
        // Every elevation tier is a shadow-as-ring: the hairline ring first,
        // then its lift shadow.
        expect(variables[key], `${theme}: ${key}`).toMatch(/^0 0 0 \d+px rgb\(/);
        expect(variables[key], `${theme}: ${key}`).not.toBe("none");
      }
      expect(dark[key], `${key} changes with the theme`).not.toBe(light[key]);
    }
  });

  it("varies every color and shadow with the theme and keeps the shared scales", () => {
    const light = hostStyles("light").variables;
    const dark = hostStyles("dark").variables;
    for (const key of EXPECTED_KEYS) {
      if (key.startsWith("--color-")) {
        if (GHOST_KEYS.includes(key)) expect(light[key]).toBe("transparent");
        else expect(light[key], `${key} changes with the theme`).not.toBe(dark[key]);
      } else if (key.startsWith("--shadow-")) {
        expect(light[key], `${key} changes with the theme`).not.toBe(dark[key]);
      } else {
        // Fonts, weights, type sizes, line heights, radii, and border width are
        // one scale shared by both palettes.
        expect(dark[key], `${key} is theme-independent`).toBe(light[key]);
      }
    }
    expect(dark["--color-background-ghost"]).toBe("transparent");
    expect(dark["--color-border-ghost"]).toBe("transparent");
  });

  it("uses clean system font stacks and never leaks bundled font files or bytes", () => {
    for (const theme of THEMES) {
      const styles = hostStyles(theme);
      expect(styles.variables["--font-sans"]).toBe(FONT_SANS);
      expect(styles.variables["--font-mono"]).toBe(FONT_MONO);
      expect(styles).not.toHaveProperty("css");

      const serialized = JSON.stringify(styles);
      expect(serialized).not.toMatch(/\/fonts\//);
      expect(serialized).not.toMatch(/woff2|@font-face|base64|data:/i);
      expect(serialized).not.toMatch(/Inter|Geist|IBM Plex|Noto|Neha Sans/i);
      // Nothing in the context can reference a font resource.
      expect(serialized).not.toMatch(/url\(/);
    }
    expect(FONT_SANS.startsWith("system-ui")).toBe(true);
    expect(FONT_SANS.endsWith("sans-serif")).toBe(true);
    expect(FONT_MONO.startsWith("ui-monospace")).toBe(true);
    expect(FONT_MONO.endsWith("monospace")).toBe(true);
  });

  it("takes its palette, type, radii, and shadows from tokens.css", () => {
    const tokens = parseThemeTokens(rawTokens);
    const light = hostStyles("light").variables;
    const dark = hostStyles("dark").variables;

    // The parsed table is the theme's real token values, light and dark.
    expect(tokens.light["--bg"]).toBe("#ffffff");
    expect(tokens.dark["--bg"]).toBe("#0d0d0d");
    expect(tokens.dark["--ink"]).not.toBe(tokens.light["--ink"]);
    // A token declared only in the light block is inherited by the dark one.
    expect(tokens.dark["--r-md"]).toBe(tokens.light["--r-md"]);

    expect(light["--color-background-primary"]).toBe(tokens.light["--bg"]);
    expect(dark["--color-background-primary"]).toBe(tokens.dark["--bg"]);
    expect(light["--color-text-primary"]).toBe(tokens.light["--ink"]);
    expect(light["--color-border-primary"]).toBe(tokens.light["--line-strong"]);
    expect(light["--color-ring-primary"]).toBe(tokens.light["--accent"]);
    expect(light["--shadow-md"]).toBe(tokens.light["--elev-popover"]);
    expect(dark["--shadow-md"]).toBe(tokens.dark["--elev-popover"]);
    expect(light["--border-radius-lg"]).toBe(tokens.light["--r-lg"]);
    expect(light["--font-text-xs-size"]).toBe(tokens.light["--text-sm"]);
    expect(light["--font-heading-md-size"]).toBe(tokens.light["--text-title"]);
  });
});

describe("reading tokens.css", () => {
  const fixture = `
    @layer tokens {
      @font-face {
        font-family: "Inter";
        src: url("/fonts/Inter-latin.woff2") format("woff2");
      }
      :root {
        --base: #111111;
        --alias: var(--base);
        --chain: var(--alias);
        --fallback: var(--missing, 4px);
        --shadow: 0 1px 2px rgb(0 0 0 / 7%), 0 3px 4px rgb(0 0 0 / 5%);
      }
      :root[data-theme="dark"] {
        --base: #eeeeee;
        --dark-alias: var(--base);
      }
      @media (max-width: 900px) {
        :root { --base: #999999; }
      }
    }
  `;

  it("resolves var() chains against both themes and skips fonts and media overrides", () => {
    const tokens = parseThemeTokens(fixture);
    expect(tokens.light["--base"]).toBe("#111111");
    expect(tokens.light["--alias"]).toBe("#111111");
    expect(tokens.light["--chain"]).toBe("#111111");
    expect(tokens.light["--fallback"]).toBe("4px");
    expect(tokens.light["--shadow"]).toBe("0 1px 2px rgb(0 0 0 / 7%), 0 3px 4px rgb(0 0 0 / 5%)");

    // The dark block inherits the light table and resolves aliases against its
    // own override, exactly as the browser computes the custom properties.
    expect(tokens.dark["--base"]).toBe("#eeeeee");
    expect(tokens.dark["--alias"]).toBe("#eeeeee");
    expect(tokens.dark["--dark-alias"]).toBe("#eeeeee");
    expect(tokens.dark["--fallback"]).toBe("4px");

    // A viewport override is not part of the theme's static table, and the
    // @font-face block never becomes a token.
    expect(tokens.light["--base"]).toBe("#111111");
    expect(tokens.dark["--base"]).toBe("#eeeeee");
    expect(Object.values(tokens.light).some((value) => value.includes("/fonts/"))).toBe(false);
  });

  it("fails loudly when a read token has a var() cycle or a missing reference", () => {
    const cyclic = parseThemeTokens(":root { --a: var(--b); --b: var(--a); }");
    expect(() => cyclic.light["--a"]).toThrow(/cycle/);
    const missing = parseThemeTokens(":root { --a: 1px; --b: var(--missing); }");
    expect(() => missing.light["--b"]).toThrow(/unknown token --missing/);
  });

  it("leaves an unrelated malformed, nested, or cyclic token unread", () => {
    // An unrelated token the host style map never asks for may hold a broken
    // var() chain; the real stylesheet still resolves every mapped token.
    const augmented = rawTokens.replace(
      ":root {",
      `:root {
        --unrelated-missing: var(--never-defined);
        --unrelated-nested: var(--bg, var(--also-never-defined));
        --unrelated-cycle-a: var(--unrelated-cycle-b);
        --unrelated-cycle-b: var(--unrelated-cycle-a);`,
    );
    expect(augmented).not.toBe(rawTokens);
    const tokens = parseThemeTokens(augmented);
    expect(tokens.light["--bg"]).toBe("#ffffff");
    expect(tokens.dark["--bg"]).toBe("#0d0d0d");
    expect(tokens.light["--ink"]).toBe("#0a0a0a");
    expect(tokens.light["--elev-card"]).toContain("rgb(");
    // Asking for a broken token directly still reports the problem.
    expect(() => tokens.light["--unrelated-missing"]).toThrow(/unknown token --never-defined/);
    expect(() => tokens.light["--unrelated-cycle-a"]).toThrow(/cycle/);
  });
});
