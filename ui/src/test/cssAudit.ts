import { readdirSync, readFileSync } from "node:fs";
import { join, relative, resolve, sep } from "node:path";
import postcss from "postcss";

export type Sheet = { path: string; css: string; root: postcss.Root };

export type FindRuleOptions = {
  path?: string | RegExp;
  media?: string | RegExp;
  layer?: string;
};

const src = resolve(process.cwd(), "src");

function cssFiles(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) return cssFiles(path);
    return entry.isFile() && entry.name.endsWith(".css") ? [path] : [];
  });
}

export function readAllSheets(): Sheet[] {
  return cssFiles(src)
    .map((path) => ({
      path: relative(src, path).split(sep).join("/"),
      css: readFileSync(path, "utf8"),
    }))
    .sort((left, right) => (left.path < right.path ? -1 : left.path > right.path ? 1 : 0))
    .map((sheet) => ({
      ...sheet,
      root: postcss.parse(sheet.css, { from: resolve(src, sheet.path) }),
    }));
}

function matches(filter: string | RegExp | undefined, value: string): boolean {
  if (filter === undefined) return true;
  if (typeof filter === "string") return value === filter;
  filter.lastIndex = 0;
  return filter.test(value);
}

function normalize(value: string): string {
  return value.trim().replace(/\s+/g, " ");
}

function selectorMatches(rule: postcss.Rule, selector: string | RegExp): boolean {
  if (selector instanceof RegExp) return matches(selector, rule.selector);
  const expected = postcss.list.comma(selector).map(normalize);
  const actual = rule.selectors.map(normalize);
  if (expected.length === 1) return expected[0] !== undefined && actual.includes(expected[0]);
  return (
    expected.length === actual.length && expected.every((part, index) => part === actual[index])
  );
}

function ancestorAtRules(rule: postcss.Rule, name: string): postcss.AtRule[] {
  const found: postcss.AtRule[] = [];
  for (let parent: postcss.Node | undefined = rule.parent; parent; parent = parent.parent) {
    if (parent instanceof postcss.AtRule && parent.name === name) found.push(parent);
  }
  return found;
}

export function mediaQueries(rule: postcss.Rule): string[] {
  return ancestorAtRules(rule, "media").map((atRule) => atRule.params);
}

export function layerOf(rule: postcss.Rule): string | undefined {
  return ancestorAtRules(rule, "layer")[0]?.params;
}

export function findRules(selector: string | RegExp, opts: FindRuleOptions = {}): postcss.Rule[] {
  const found: postcss.Rule[] = [];
  for (const { path, root } of readAllSheets()) {
    if (!matches(opts.path, path)) continue;
    root.walkRules((rule) => {
      if (!selectorMatches(rule, selector)) return;
      const layer = layerOf(rule);
      if (opts.layer !== undefined && (layer === undefined || !matches(opts.layer, layer))) return;
      const media = typeof opts.media === "string" ? normalize(opts.media) : opts.media;
      if (
        media !== undefined &&
        !mediaQueries(rule).some((query) => matches(media, normalize(query)))
      ) {
        return;
      }
      found.push(rule);
    });
  }
  return found;
}

export function declarations(rule: postcss.Rule): postcss.Declaration[] {
  return (rule.nodes ?? []).filter((node): node is postcss.Declaration => node.type === "decl");
}

export function declarationsInMedia(
  selector: string | RegExp,
  media: string | RegExp,
  opts: Omit<FindRuleOptions, "media"> = {},
): postcss.Declaration[] {
  return findRules(selector, { ...opts, media }).flatMap(declarations);
}

export function declValue(rule: postcss.Rule, prop: string): string | undefined {
  const nodes = declarations(rule);
  for (let index = nodes.length - 1; index >= 0; index -= 1) {
    const declaration = nodes[index];
    if (declaration?.prop === prop) {
      return declaration.important ? `${declaration.value} !important` : declaration.value;
    }
  }
  return undefined;
}

// The first matching rule is the base token block; media overrides stay scoped
// to declarationsInMedia rather than silently replacing the palette.
export function customProps(selector: string): Record<string, string> {
  const rule = findRules(selector)[0];
  if (!rule) throw new Error(`no ${selector} rule`);
  const tokens: Record<string, string> = {};
  for (const declaration of declarations(rule)) {
    if (declaration.prop.startsWith("--")) tokens[declaration.prop] = declaration.value;
  }
  return tokens;
}
