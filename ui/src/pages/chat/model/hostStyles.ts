// The paper-ink palette an MCP App sees through `hostContext.styles`: every
// standardized `McpUiStyleVariableKey` (MCP Apps 2026-01-26) resolved to the
// concrete CSS value of the reader's current theme.
//
// `ui/src/shared/styles/tokens.css` is the one source of the palette, sizes,
// radii, and shadows. The stylesheet is read through Vite's `?raw` import and
// parsed here, so the two palettes stay in that file and this module only maps
// the standardized keys onto its semantic roles. Only the tokens those 76
// mapping entries read are resolved, so an unrelated token elsewhere in the
// stylesheet cannot break the host.
//
// `styles.css.fonts` is deliberately never emitted. A Card runs in an
// opaque-origin frame that cannot load the Space's bundled `/fonts/*.woff2`
// files, and font bytes have no place in a JSON-RPC context. The two family
// variables are clean system stacks that name none of the bundled faces.
import type { ResolvedTheme } from "@/shared/lib/interaction";
import rawTokens from "@/shared/styles/tokens.css?raw";

// Every CSS variable key the MCP Apps specification standardizes, in the
// specification's order. The mapping table below is typed by this union, so a
// key without a value or a value without a key fails to type-check.
export type McpUiStyleVariableKey =
  | "--color-background-primary"
  | "--color-background-secondary"
  | "--color-background-tertiary"
  | "--color-background-inverse"
  | "--color-background-ghost"
  | "--color-background-info"
  | "--color-background-danger"
  | "--color-background-success"
  | "--color-background-warning"
  | "--color-background-disabled"
  | "--color-text-primary"
  | "--color-text-secondary"
  | "--color-text-tertiary"
  | "--color-text-inverse"
  | "--color-text-ghost"
  | "--color-text-info"
  | "--color-text-danger"
  | "--color-text-success"
  | "--color-text-warning"
  | "--color-text-disabled"
  | "--color-border-primary"
  | "--color-border-secondary"
  | "--color-border-tertiary"
  | "--color-border-inverse"
  | "--color-border-ghost"
  | "--color-border-info"
  | "--color-border-danger"
  | "--color-border-success"
  | "--color-border-warning"
  | "--color-border-disabled"
  | "--color-ring-primary"
  | "--color-ring-secondary"
  | "--color-ring-inverse"
  | "--color-ring-info"
  | "--color-ring-danger"
  | "--color-ring-success"
  | "--color-ring-warning"
  | "--font-sans"
  | "--font-mono"
  | "--font-weight-normal"
  | "--font-weight-medium"
  | "--font-weight-semibold"
  | "--font-weight-bold"
  | "--font-text-xs-size"
  | "--font-text-sm-size"
  | "--font-text-md-size"
  | "--font-text-lg-size"
  | "--font-heading-xs-size"
  | "--font-heading-sm-size"
  | "--font-heading-md-size"
  | "--font-heading-lg-size"
  | "--font-heading-xl-size"
  | "--font-heading-2xl-size"
  | "--font-heading-3xl-size"
  | "--font-text-xs-line-height"
  | "--font-text-sm-line-height"
  | "--font-text-md-line-height"
  | "--font-text-lg-line-height"
  | "--font-heading-xs-line-height"
  | "--font-heading-sm-line-height"
  | "--font-heading-md-line-height"
  | "--font-heading-lg-line-height"
  | "--font-heading-xl-line-height"
  | "--font-heading-2xl-line-height"
  | "--font-heading-3xl-line-height"
  | "--border-radius-xs"
  | "--border-radius-sm"
  | "--border-radius-md"
  | "--border-radius-lg"
  | "--border-radius-xl"
  | "--border-radius-full"
  | "--border-width-regular"
  | "--shadow-hairline"
  | "--shadow-sm"
  | "--shadow-md"
  | "--shadow-lg";

// The shape of `hostContext.styles`. Only `variables` travels: the
// specification's optional `css.fonts` block is intentionally absent.
export interface McpUiHostStyles {
  variables: Record<McpUiStyleVariableKey, string>;
}

// System stacks for the two family variables. Neha's own faces (Inter, Noto
// Sans SC, Geist Mono) live behind `/fonts/*.woff2` and `@font-face` rules,
// neither of which an opaque-origin app frame can use; these stacks name the
// platform faces and the CJK fallbacks the client already relies on.
const FONT_SANS =
  'system-ui, -apple-system, "Segoe UI", Roboto, "Helvetica Neue", Arial, "PingFang SC", "Microsoft YaHei", sans-serif';
const FONT_MONO = "ui-monospace, SFMono-Regular, Menlo, Consolas, monospace";

// One standardized key resolves either to a token from tokens.css or to a
// constant value explained where it is declared.
type StyleSource = { readonly token: string } | { readonly value: string };

// The mapping from the standardized MCP variables to Neha's paper-ink roles.
//
// Colors follow the neutral surface ladder (page ground, quiet panel, recessed
// well) and the ink ladder (primary through ghost to disabled). The inverse
// pair is the client's own primary-control contrast: `--ink` fills and `--bg`
// reads on it. `info` takes the monochrome accent role, `warning` the
// monochrome attention role, and `danger`/`success` their own status marks;
// Neha keeps saturated hue for status marks only, so no new hue is invented.
// `ghost` backgrounds and borders are transparent, as a ghost control draws no
// fill and no edge. Borders walk Neha's three line steps from strong to soft.
//
// Typography, radius, and shadow values come from tokens.css wherever the file
// names a step. The remaining values are constants documented at their source:
// - Weights: tokens.css has no weight tokens; 400/500/600 are the weights the
//   client uses, and 700 is the top of the bundled Inter face's 400 700 range.
// - Text sizes: `--text-sm` (13px), `--text-md` (14px), `--text-lg` (16px), and
//   `--text-title` (17px) make one ascending ladder inside Neha's type floor.
// - Heading sizes above 17px: `--text-display` (23px) is the host's ceiling.
//   20px fills the step between title and display, and 28px/32px continue the
//   ladder above display on the 4px grid so an app's h1 stays below Neha's
//   entry-page display clamp (32-46px).
// - Line heights: tokens.css keeps leading in component rules (1.5 body, 1.45
//   small copy, 1.3 titles, 1.25/1.2 display); the values repeat those ratios.
// - Radius xs: Neha's scale starts at `--r-sm` (8px); 4px is the smallest step
//   on the 4px grid and the value already used for tiny inline corners.
// - Border width: Neha draws every standard edge at 1px; tokens.css does not
//   name a width token.
// - Shadows: Neha's four elevation steps map one-to-one in ascending order:
//   composer -> hairline, card -> sm, popover -> md, dialog -> lg.
const STYLE_SOURCES: Record<McpUiStyleVariableKey, StyleSource> = {
  "--color-background-primary": { token: "--bg" },
  "--color-background-secondary": { token: "--sidebar" },
  "--color-background-tertiary": { token: "--sunken" },
  "--color-background-inverse": { token: "--ink" },
  "--color-background-ghost": { value: "transparent" },
  "--color-background-info": { token: "--accent-wash" },
  "--color-background-danger": { token: "--danger-soft" },
  "--color-background-success": { token: "--success-soft" },
  "--color-background-warning": { token: "--attention-soft" },
  "--color-background-disabled": { token: "--sunken" },
  "--color-text-primary": { token: "--ink" },
  "--color-text-secondary": { token: "--ink-2" },
  "--color-text-tertiary": { token: "--ink-3" },
  "--color-text-inverse": { token: "--bg" },
  "--color-text-ghost": { token: "--ink-4" },
  "--color-text-info": { token: "--accent" },
  "--color-text-danger": { token: "--danger" },
  "--color-text-success": { token: "--success" },
  "--color-text-warning": { token: "--attention" },
  "--color-text-disabled": { token: "--ink-time" },
  "--color-border-primary": { token: "--line-strong" },
  "--color-border-secondary": { token: "--line" },
  "--color-border-tertiary": { token: "--line-soft" },
  "--color-border-inverse": { token: "--bg" },
  "--color-border-ghost": { value: "transparent" },
  "--color-border-info": { token: "--accent-line" },
  "--color-border-danger": { token: "--danger-line" },
  "--color-border-success": { token: "--success-line" },
  "--color-border-warning": { token: "--attention-line" },
  "--color-border-disabled": { token: "--line-soft" },
  "--color-ring-primary": { token: "--accent" },
  "--color-ring-secondary": { token: "--control-line" },
  "--color-ring-inverse": { token: "--bg" },
  "--color-ring-info": { token: "--accent" },
  "--color-ring-danger": { token: "--danger" },
  "--color-ring-success": { token: "--success" },
  "--color-ring-warning": { token: "--attention" },
  "--font-sans": { value: FONT_SANS },
  "--font-mono": { value: FONT_MONO },
  "--font-weight-normal": { value: "400" },
  "--font-weight-medium": { value: "500" },
  "--font-weight-semibold": { value: "600" },
  "--font-weight-bold": { value: "700" },
  "--font-text-xs-size": { token: "--text-sm" },
  "--font-text-sm-size": { token: "--text-md" },
  "--font-text-md-size": { token: "--text-lg" },
  "--font-text-lg-size": { token: "--text-title" },
  "--font-heading-xs-size": { token: "--text-md" },
  "--font-heading-sm-size": { token: "--text-lg" },
  "--font-heading-md-size": { token: "--text-title" },
  "--font-heading-lg-size": { value: "20px" },
  "--font-heading-xl-size": { token: "--text-display" },
  "--font-heading-2xl-size": { value: "28px" },
  "--font-heading-3xl-size": { value: "32px" },
  "--font-text-xs-line-height": { value: "1.45" },
  "--font-text-sm-line-height": { value: "1.45" },
  "--font-text-md-line-height": { value: "1.5" },
  "--font-text-lg-line-height": { value: "1.4" },
  "--font-heading-xs-line-height": { value: "1.35" },
  "--font-heading-sm-line-height": { value: "1.35" },
  "--font-heading-md-line-height": { value: "1.3" },
  "--font-heading-lg-line-height": { value: "1.3" },
  "--font-heading-xl-line-height": { value: "1.25" },
  "--font-heading-2xl-line-height": { value: "1.2" },
  "--font-heading-3xl-line-height": { value: "1.2" },
  "--border-radius-xs": { value: "4px" },
  "--border-radius-sm": { token: "--r-sm" },
  "--border-radius-md": { token: "--r-md" },
  "--border-radius-lg": { token: "--r-lg" },
  "--border-radius-xl": { token: "--r-xl" },
  "--border-radius-full": { token: "--r-pill" },
  "--border-width-regular": { value: "1px" },
  "--shadow-hairline": { token: "--elev-composer" },
  "--shadow-sm": { token: "--elev-card" },
  "--shadow-md": { token: "--elev-popover" },
  "--shadow-lg": { token: "--elev-dialog" },
};

// The standardized keys as a list, in specification order, so tests and
// callers can walk the whole contract without repeating the union.
export const MCP_UI_STYLE_VARIABLE_KEYS: readonly McpUiStyleVariableKey[] = Object.keys(
  STYLE_SOURCES,
) as McpUiStyleVariableKey[];

// A theme's custom properties, resolved to concrete values on demand.
type TokenTable = Record<string, string>;

interface ThemeTokens {
  light: TokenTable;
  dark: TokenTable;
}

const DARK_SELECTOR = ':root[data-theme="dark"]';
const VAR_REFERENCE = /var\(\s*(--[\w-]+)\s*(?:,\s*([^()]+))?\)/g;

function stripComments(css: string): string {
  return css.replace(/\/\*[\s\S]*?\*\//g, "");
}

// The close brace of the block that opens at `openIndex`, skipping braces in
// quoted strings so a data URL or content value cannot close it early.
function matchingBrace(css: string, openIndex: number): number {
  let depth = 0;
  let quote: string | null = null;
  for (let index = openIndex; index < css.length; index += 1) {
    const char = css[index];
    if (quote !== null) {
      if (char === "\\") index += 1;
      else if (char === quote) quote = null;
      continue;
    }
    if (char === '"' || char === "'") {
      quote = char;
      continue;
    }
    if (char === "{") depth += 1;
    else if (char === "}") {
      depth -= 1;
      if (depth === 0) return index;
    }
  }
  throw new Error("unterminated CSS block");
}

// Collects the base `:root` and dark `:root[data-theme="dark"]` rule bodies.
// Rules under `@media`, `@supports`, or `@container` are conditional on the
// viewport or device, not on the theme, so the single static value per theme
// leaves them out; `@font-face` and other non-token blocks are skipped too.
function collectThemeRules(
  css: string,
  conditional: boolean,
  out: { selector: string; body: string }[],
): void {
  let index = 0;
  let preludeStart = 0;
  while (index < css.length) {
    const char = css[index];
    if (char === ";") {
      preludeStart = index + 1;
      index += 1;
      continue;
    }
    if (char !== "{") {
      index += 1;
      continue;
    }
    const prelude = css.slice(preludeStart, index).trim();
    const close = matchingBrace(css, index);
    const body = css.slice(index + 1, close);
    if (prelude.startsWith("@")) {
      const atRule = /^@([\w-]+)/.exec(prelude)?.[1]?.toLowerCase() ?? "";
      if (atRule === "media" || atRule === "supports" || atRule === "container") {
        collectThemeRules(body, true, out);
      } else if (atRule === "layer") {
        collectThemeRules(body, conditional, out);
      }
    } else if (!conditional && (prelude === ":root" || prelude === DARK_SELECTOR)) {
      out.push({ selector: prelude, body });
    }
    index = close + 1;
    preludeStart = index;
  }
}

// The custom-property declarations of one rule body. Semicolons inside
// parentheses or quotes (data URLs) do not end a declaration.
function readDeclarations(body: string): { property: string; value: string }[] {
  const declarations: { property: string; value: string }[] = [];
  let start = 0;
  let depth = 0;
  let quote: string | null = null;
  const take = (end: number) => {
    const declaration = body.slice(start, end);
    start = end + 1;
    const colon = declaration.indexOf(":");
    if (colon < 0) return;
    const property = declaration.slice(0, colon).trim();
    if (!property.startsWith("--")) return;
    const value = declaration
      .slice(colon + 1)
      .trim()
      .replace(/\s+/g, " ");
    if (value !== "") declarations.push({ property, value });
  };
  for (let index = 0; index < body.length; index += 1) {
    const char = body[index];
    if (quote !== null) {
      if (char === "\\") index += 1;
      else if (char === quote) quote = null;
      continue;
    }
    if (char === '"' || char === "'") {
      quote = char;
      continue;
    }
    if (char === "(") depth += 1;
    else if (char === ")") depth = Math.max(0, depth - 1);
    else if (char === ";" && depth === 0) take(index);
  }
  take(body.length);
  return declarations;
}

// Resolves one token's `var()` references, recursively, remembering results so
// an alias shared by several tokens resolves once. A cycle or a missing
// reference fails loudly rather than emitting an unusable CSS value.
function resolveToken(
  name: string,
  raw: TokenTable,
  resolved: TokenTable,
  resolving: Set<string>,
): string {
  const cached = resolved[name];
  if (cached !== undefined) return cached;
  const value = raw[name];
  if (value === undefined) throw new Error(`unknown token ${name}`);
  if (resolving.has(name)) throw new Error(`token cycle at ${name}`);
  resolving.add(name);
  const complete = value.replace(
    VAR_REFERENCE,
    (_match, reference: string, fallback: string | undefined) => {
      const target = raw[reference];
      if (target === undefined) {
        const substitute = fallback?.trim() ?? "";
        if (substitute !== "") return substitute;
        throw new Error(`unknown token ${reference} referenced by ${name}`);
      }
      return resolveToken(reference, raw, resolved, resolving);
    },
  );
  resolving.delete(name);
  resolved[name] = complete;
  return complete;
}

// Wraps one theme's raw declarations in a lazy table. A getter resolves its
// token's `var()` dependency chain the first time that token is read and
// caches the concrete value; tokens nothing reads are never evaluated, so an
// unrelated malformed, nested, or cyclic `var()` cannot break the host.
function lazyTokenTable(raw: TokenTable): TokenTable {
  const resolved: TokenTable = {};
  const table: TokenTable = {};
  for (const name of Object.keys(raw)) {
    Object.defineProperty(table, name, {
      enumerable: true,
      configurable: true,
      get: () => resolveToken(name, raw, resolved, new Set()),
    });
  }
  return table;
}

// Reads a stylesheet into the two theme tables the client draws. The dark
// palette inherits every token the light palette declares and then overrides
// its own, matching how the browser computes custom properties in the dark
// block; aliases resolve after the merge so `var()` inside the dark palette
// reads the dark value it would compute in the page. The tables resolve
// lazily, so reading one token parses only its own dependency chain.
export function parseThemeTokens(css: string): ThemeTokens {
  const rules: { selector: string; body: string }[] = [];
  collectThemeRules(stripComments(css), false, rules);
  const lightRaw: TokenTable = {};
  const darkOverrides: TokenTable = {};
  for (const rule of rules) {
    const target = rule.selector === ":root" ? lightRaw : darkOverrides;
    for (const { property, value } of readDeclarations(rule.body)) {
      target[property] = value;
    }
  }
  return {
    light: lazyTokenTable(lightRaw),
    dark: lazyTokenTable({ ...lightRaw, ...darkOverrides }),
  };
}

let parsedTokens: ThemeTokens | null = null;

function hostTokens(): ThemeTokens {
  parsedTokens ??= parseThemeTokens(rawTokens);
  return parsedTokens;
}

// Resolves one mapped source against a theme's tokens.
function sourceValue(source: StyleSource, tokens: TokenTable, key: string): string {
  if ("value" in source) return source.value;
  const value = tokens[source.token];
  if (value === undefined || value === "") {
    throw new Error(`host style ${key} reads a missing token ${source.token}`);
  }
  return value;
}

// One built style set per theme, so the published context's identity changes
// exactly when the theme does and the host context effect can compare it.
const BUILT: Partial<Record<ResolvedTheme, McpUiHostStyles>> = {};

// The style variables for one resolved theme. Both themes are built from the
// same mapping table over their own token table.
export function hostStyles(theme: ResolvedTheme): McpUiHostStyles {
  const known = BUILT[theme];
  if (known !== undefined) return known;
  const tokens = hostTokens();
  const table = theme === "dark" ? tokens.dark : tokens.light;
  const variables = {} as Record<McpUiStyleVariableKey, string>;
  for (const key of MCP_UI_STYLE_VARIABLE_KEYS) {
    variables[key] = sourceValue(STYLE_SOURCES[key], table, key);
  }
  const styles: McpUiHostStyles = { variables };
  BUILT[theme] = styles;
  return styles;
}
