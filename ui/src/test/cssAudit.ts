import { readdirSync, readFileSync, statSync } from "node:fs";
import { join, relative, resolve, sep } from "node:path";
import postcss from "postcss";

export type Sheet = { path: string; css: string; root: postcss.Root };

export type FindRuleOptions = {
  path?: string | RegExp;
  media?: string | RegExp;
  layer?: string;
};

/** One rule flattened against the context that decides its selector and media. */
export type FlatRule = {
  path: string;
  rule: postcss.Rule;
  selectors: string[];
  media: string[];
  layer?: string;
  declarations: postcss.Declaration[];
};

const src = resolve(process.cwd(), "src");

function cssFiles(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) return cssFiles(path);
    return entry.isFile() && entry.name.endsWith(".css") ? [path] : [];
  });
}

/** Parses one sheet so a test can audit a fixture string without a file. */
export function parseSheet(path: string, css: string): Sheet {
  return { path, css, root: postcss.parse(css, { from: path }) };
}

const sheetByPath = new Map<string, Sheet>();
let allSheetsCache: Sheet[] | null = null;

function readSingleSheet(relPath: string): Sheet | null {
  const cached = sheetByPath.get(relPath);
  if (cached) return cached;
  if (!relPath.endsWith(".css")) return null;
  const fullPath = resolve(src, relPath);
  if (relative(src, fullPath).split(sep).join("/") !== relPath) return null;
  try {
    if (!statSync(fullPath).isFile()) return null;
  } catch {
    return null;
  }
  const css = readFileSync(fullPath, "utf8");
  const sheet: Sheet = { path: relPath, css, root: postcss.parse(css, { from: fullPath }) };
  sheetByPath.set(relPath, sheet);
  return sheet;
}

export function readAllSheets(): Sheet[] {
  if (allSheetsCache !== null) return [...allSheetsCache];
  const sheets = cssFiles(src)
    .map((fullPath) => ({
      fullPath,
      path: relative(src, fullPath).split(sep).join("/"),
    }))
    .sort((left, right) => (left.path < right.path ? -1 : left.path > right.path ? 1 : 0))
    .map(({ fullPath, path }) => {
      const cached = sheetByPath.get(path);
      if (cached) return cached;
      const css = readFileSync(fullPath, "utf8");
      const sheet: Sheet = { path, css, root: postcss.parse(css, { from: fullPath }) };
      sheetByPath.set(path, sheet);
      return sheet;
    });
  allSheetsCache = sheets;
  return [...sheets];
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

// A nested selector resolves against its parents: `&` is replaced, and a
// selector without `&` becomes the parent's descendant, as CSS nesting says.
function resolveSelectors(children: string[], parents: string[]): string[] {
  return children.flatMap((child) => {
    const selector = normalize(child);
    if (parents.length === 0) return [selector];
    return parents.map((parent) =>
      selector.includes("&")
        ? normalize(selector.replaceAll("&", parent))
        : `${parent} ${selector}`,
    );
  });
}

function contextAtRoot(sheet: Sheet): FlatRule[] {
  const flat: FlatRule[] = [];

  function visitRule(
    rule: postcss.Rule,
    parents: string[],
    media: string[],
    layer: string | undefined,
  ): void {
    const selectors = resolveSelectors(rule.selectors, parents);
    const declarations = declarationsOf(rule);
    if (declarations.length > 0) {
      flat.push({ path: sheet.path, rule, selectors, media, layer, declarations });
    }
    for (const child of rule.nodes ?? []) {
      if (child.type === "rule") visitRule(child, selectors, media, layer);
      else if (child.type === "atrule") visitAtRule(child, selectors, media, layer, rule);
    }
  }

  function visitAtRule(
    atRule: postcss.AtRule,
    parents: string[],
    media: string[],
    layer: string | undefined,
    owner?: postcss.Rule,
  ): void {
    const nested = atRule.name === "layer" ? atRule.params.trim() : layer;
    const conditions = atRule.name === "media" ? [...media, atRule.params] : media;
    // A conditional block nested in a rule carries that rule's selector.
    const direct = (atRule.nodes ?? []).filter(
      (node): node is postcss.Declaration => node.type === "decl",
    );
    if (owner && parents.length > 0 && direct.length > 0) {
      flat.push({
        path: sheet.path,
        rule: owner,
        selectors: parents,
        media: conditions,
        layer: nested,
        declarations: direct,
      });
    }
    for (const child of atRule.nodes ?? []) {
      if (child.type === "rule") visitRule(child, parents, conditions, nested);
      else if (child.type === "atrule") visitAtRule(child, parents, conditions, nested, owner);
    }
  }

  for (const node of sheet.root.nodes) {
    if (node.type === "rule") visitRule(node, [], [], undefined);
    else if (node.type === "atrule") visitAtRule(node, [], [], undefined);
  }
  return flat;
}

const flatCache = new Map<Sheet, FlatRule[]>();

function flatOf(sheet: Sheet): FlatRule[] {
  const known = flatCache.get(sheet);
  if (known) return known;
  const flat = contextAtRoot(sheet);
  flatCache.set(sheet, flat);
  return flat;
}

export function flatten(sheet: Sheet): FlatRule[] {
  return flatOf(sheet);
}

export function findFlatRules(
  selector: string | RegExp,
  opts: FindRuleOptions = {},
  sheets?: Sheet[],
): FlatRule[] {
  let targetSheets: Sheet[];
  if (sheets !== undefined) {
    targetSheets = sheets;
  } else if (typeof opts.path === "string") {
    const one = readSingleSheet(opts.path);
    targetSheets = one ? [one] : [];
  } else {
    targetSheets = readAllSheets();
  }
  const found: FlatRule[] = [];
  for (const sheet of targetSheets) {
    if (!matches(opts.path, sheet.path)) continue;
    for (const entry of flatOf(sheet)) {
      // A grouped query names a rule that carries every arm, so each arm must
      // resolve to the same rule; a single arm keeps matching any grouped rule.
      const hit =
        selector instanceof RegExp
          ? entry.selectors.some((one) => matches(selector, one))
          : postcss.list.comma(selector).every((one) => entry.selectors.includes(normalize(one)));
      if (!hit) continue;
      if (
        opts.layer !== undefined &&
        (entry.layer === undefined || !matches(opts.layer, entry.layer))
      ) {
        continue;
      }
      if (
        opts.media !== undefined &&
        !entry.media.some((query) => matches(opts.media, normalize(query)))
      ) {
        continue;
      }
      found.push(entry);
    }
  }
  return found;
}

// Materializes one flat context as a stand-alone rule: the resolved selector,
// only this context's declarations, and cloned media/layer ancestors so
// `mediaQueries`/`layerOf` keep answering for the caller. Two contexts of one
// source rule are two results, which is what a media-scoped assertion needs.
function materialize(entry: FlatRule): postcss.Rule {
  const rule = postcss.rule({ selector: entry.selectors.join(",\n") });
  // Keep the source location: callers compare two rules' order in one sheet.
  rule.source = entry.rule.source;
  for (const declaration of entry.declarations) rule.append(declaration.clone());
  let node: postcss.Container = rule;
  for (const media of entry.media) {
    const atRule = postcss.atRule({ name: "media", params: media });
    atRule.append(node);
    node = atRule;
  }
  if (entry.layer) {
    const atRule = postcss.atRule({ name: "layer", params: entry.layer });
    atRule.append(node);
    node = atRule;
  }
  return rule;
}

export function findRules(
  selector: string | RegExp,
  opts: FindRuleOptions = {},
  sheets?: Sheet[],
): postcss.Rule[] {
  return findFlatRules(selector, opts, sheets).map(materialize);
}

export function mediaQueries(rule: postcss.Rule): string[] {
  const found: string[] = [];
  for (let parent: postcss.Node | undefined = rule.parent; parent; parent = parent.parent) {
    if (parent instanceof postcss.AtRule && parent.name === "media") found.push(parent.params);
  }
  return found;
}

export function layerOf(rule: postcss.Rule): string | undefined {
  for (let parent: postcss.Node | undefined = rule.parent; parent; parent = parent.parent) {
    if (parent instanceof postcss.AtRule && parent.name === "layer") return parent.params;
  }
  return undefined;
}

export function declarations(rule: postcss.Rule): postcss.Declaration[] {
  return declarationsOf(rule);
}

function declarationsOf(rule: postcss.Rule): postcss.Declaration[] {
  return (rule.nodes ?? []).filter((node): node is postcss.Declaration => node.type === "decl");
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

/** Every declaration the selector resolves to, including nested media blocks. */
export function findDeclarations(
  selector: string | RegExp,
  opts: FindRuleOptions = {},
  sheets?: Sheet[],
): postcss.Declaration[] {
  const entries = findFlatRules(selector, opts, sheets);
  // Without a media filter the base rule is meant; a nested media block is a
  // separate answer, asked for with its query.
  const scoped =
    opts.media === undefined ? entries.filter((entry) => entry.media.length === 0) : entries;
  return scoped.flatMap((entry) => entry.declarations);
}

export function declarationsInMedia(
  selector: string | RegExp,
  media: string | RegExp,
  opts: Omit<FindRuleOptions, "media"> = {},
): postcss.Declaration[] {
  return findDeclarations(selector, { ...opts, media });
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
