// Shared TSX static-audit base: Vite's Oxc parser and a same-file constant
// evaluator. Audits read the real AST instead of a hand-written lexer, so
// comments and strings never look like JSX.
import { readdirSync, readFileSync } from "node:fs";
import { join, relative, resolve, sep } from "node:path";
import { parseSync } from "vite";

export const srcRoot = resolve(process.cwd(), "src");
const TEST_FILE = /\.(?:test|spec|testkit)\.[cm]?[jt]sx?$/;
const TEST_DIRECTORIES = new Set(["test", "__tests__"]);

export type AstNode = { type: string; start?: number; end?: number } & Record<string, unknown>;
export type StaticValue =
  | { kind: "string"; value: string }
  | { kind: "number"; value: number }
  | { kind: "boolean"; value: boolean }
  | { kind: "null" }
  | { kind: "array"; items: StaticValue[]; unknown: boolean }
  | { kind: "object"; props: Map<string, StaticValue>; unknown: boolean }
  | { kind: "union"; options: StaticValue[] }
  | { kind: "unknown" };
export type TsxFile = {
  path: string;
  source: string;
  program: AstNode;
  constants: Map<string, AstNode[]>;
  jsxElements: JsxElement[];
  assignments: AstNode[];
};
export type JsxValue =
  { kind: "none" } | { kind: "string"; value: string } | { kind: "expression"; node: AstNode };
export type JsxAttribute = { name: string; node: AstNode; value: JsxValue };
export type JsxSpread = { spread: true; node: AstNode; argument: AstNode };
export type JsxElement = {
  node: AstNode;
  tag: string;
  attributes: (JsxAttribute | JsxSpread)[];
};

export const UNKNOWN_TEXT = "\u0000";
const UNKNOWN: StaticValue = { kind: "unknown" };
const NULL: StaticValue = { kind: "null" };

export function walk(root: unknown, visit: (node: AstNode, parent: AstNode | null) => void): void {
  const step = (value: unknown, parent: AstNode | null): void => {
    if (Array.isArray(value)) {
      for (const item of value) step(item, parent);
      return;
    }
    if (value === null || typeof value !== "object") return;
    const node = value as AstNode;
    if (typeof node.type !== "string") return;
    visit(node, parent);
    for (const key in node) {
      if (key !== "type" && key !== "start" && key !== "end" && key !== "loc" && key !== "range") {
        step(node[key], node);
      }
    }
  };
  step(root, null);
}

export function parseFile(path: string, source: string): TsxFile {
  const parsed = parseSync(path, source);
  if (parsed.errors.length > 0) {
    throw new Error(`${path}: ${parsed.errors.map((error) => error.message).join("; ")}`);
  }
  const program = parsed.program as unknown as AstNode;
  const constants = new Map<string, AstNode[]>();
  const elements: JsxElement[] = [];
  const assignments: AstNode[] = [];
  walk(program, (node) => {
    if (node.type === "VariableDeclaration" && node.kind === "const") {
      for (const declaration of (node.declarations as AstNode[] | undefined) ?? []) {
        const id = declaration.id as AstNode | undefined;
        const init = declaration.init as AstNode | null | undefined;
        if (id?.type !== "Identifier" || !init) continue;
        const name = id.name as string;
        const existing = constants.get(name);
        if (existing) existing.push(init);
        else constants.set(name, [init]);
      }
    } else if (node.type === "JSXOpeningElement") {
      elements.push(readJsxElement(node));
    } else if (node.type === "AssignmentExpression") {
      assignments.push(node);
    }
  });
  return { path, source, program, constants, jsxElements: elements, assignments };
}

const defaultProductionCache = new Map<string, TsxFile[]>();

export function readProduction(extension = ".tsx", accept?: (path: string) => boolean): TsxFile[] {
  if (accept === undefined) {
    const cached = defaultProductionCache.get(extension);
    if (cached) return [...cached];
  }
  const paths: string[] = [];
  const visit = (dir: string): void => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, entry.name);
      if (entry.isDirectory()) {
        if (!TEST_DIRECTORIES.has(entry.name)) visit(full);
      } else if (entry.isFile() && entry.name.endsWith(extension) && !TEST_FILE.test(entry.name)) {
        const path = relative(srcRoot, full).split(sep).join("/");
        if (!accept || accept(path)) paths.push(path);
      }
    }
  };
  visit(srcRoot);
  const files = paths
    .sort()
    .map((path) => parseFile(path, readFileSync(resolve(srcRoot, path), "utf8")));
  if (accept === undefined) {
    defaultProductionCache.set(extension, files);
    return [...files];
  }
  return files;
}

function jsxName(node: unknown): string {
  const value = node as AstNode | undefined;
  if (value?.type === "JSXIdentifier" || value?.type === "Identifier") return String(value.name);
  if (value?.type === "JSXNamespacedName")
    return `${jsxName(value.namespace)}:${jsxName(value.name)}`;
  if (value?.type === "JSXMemberExpression") {
    return `${jsxName(value.object)}.${jsxName(value.property)}`;
  }
  return "";
}

function readJsxElement(node: AstNode): JsxElement {
  const attributes: (JsxAttribute | JsxSpread)[] = [];
  for (const raw of (node.attributes as AstNode[] | undefined) ?? []) {
    if (raw.type === "JSXSpreadAttribute") {
      attributes.push({ spread: true, node: raw, argument: raw.argument as AstNode });
      continue;
    }
    if (raw.type !== "JSXAttribute") continue;
    const valueNode = raw.value as AstNode | null | undefined;
    let value: JsxValue = { kind: "none" };
    if (valueNode?.type === "Literal" && typeof valueNode.value === "string") {
      value = { kind: "string", value: valueNode.value };
    } else if (valueNode?.type === "JSXExpressionContainer") {
      const expression = valueNode.expression as AstNode | null | undefined;
      if (expression && expression.type !== "JSXEmptyExpression") {
        value = { kind: "expression", node: expression };
      }
    } else if (valueNode) {
      value = { kind: "expression", node: valueNode };
    }
    attributes.push({ name: jsxName(raw.name), node: raw, value });
  }
  return { node, tag: jsxName(node.name), attributes };
}

export function jsxElements(file: TsxFile): JsxElement[] {
  return file.jsxElements;
}

export function lineOf(file: TsxFile, node: AstNode): number {
  const start = typeof node.start === "number" ? node.start : 0;
  return file.source.slice(0, start).split("\n").length;
}

function union(...values: StaticValue[]): StaticValue {
  const flat = values.flatMap((value) => (value.kind === "union" ? value.options : [value]));
  const keys = new Set<string>();
  const unique: StaticValue[] = [];
  let unknown = false;
  for (const value of flat) {
    if (value.kind === "unknown") {
      unknown = true;
      continue;
    }
    const key =
      value.kind === "string" || value.kind === "number" || value.kind === "boolean"
        ? `${value.kind}:${value.value}`
        : null;
    if (key !== null && keys.has(key)) continue;
    if (key !== null) keys.add(key);
    unique.push(value);
  }
  if (unknown) unique.push(UNKNOWN);
  if (unique.length === 0) return UNKNOWN;
  return unique.length === 1 ? (unique[0] ?? UNKNOWN) : { kind: "union", options: unique };
}

function texts(value: StaticValue): string[] {
  if (value.kind === "string") return [value.value];
  if (value.kind === "number" || value.kind === "boolean") return [String(value.value)];
  if (value.kind === "union") return [...new Set(value.options.flatMap((option) => texts(option)))];
  return [UNKNOWN_TEXT];
}

function combine(parts: string[][], separators: string[] = [""]): string[] {
  let results = [""];
  parts.forEach((choices, index) => {
    const next: string[] = [];
    for (const prefix of results) {
      for (const separator of index === 0 ? [""] : separators) {
        for (const choice of choices) if (next.length < 32) next.push(prefix + separator + choice);
      }
    }
    results = next;
  });
  return results;
}

function member(value: StaticValue, key: string): StaticValue {
  if (value.kind === "object") return value.props.get(key) ?? UNKNOWN;
  if (value.kind === "array") {
    return /^\d+$/.test(key) ? (value.items[Number(key)] ?? UNKNOWN) : UNKNOWN;
  }
  if (value.kind === "union") return union(...value.options.map((option) => member(option, key)));
  return UNKNOWN;
}

function arrayOptions(value: StaticValue): { arrays: StaticValue[][]; unknown: boolean } {
  if (value.kind === "array") return { arrays: [value.items], unknown: value.unknown };
  if (value.kind === "union") {
    const arrays: StaticValue[][] = [];
    let unknown = false;
    for (const option of value.options) {
      const nested = arrayOptions(option);
      arrays.push(...nested.arrays);
      unknown = unknown || nested.unknown;
    }
    return { arrays, unknown };
  }
  return { arrays: [], unknown: true };
}

/** Merges an object value's properties, reporting any part we cannot see. */
export function objectProperties(value: StaticValue): {
  props: Map<string, StaticValue>;
  unknown: boolean;
} {
  const props = new Map<string, StaticValue>();
  let unknown = false;
  const merge = (current: StaticValue): void => {
    if (current.kind === "union") {
      for (const option of current.options) merge(option);
      return;
    }
    if (current.kind !== "object") {
      unknown = true;
      return;
    }
    unknown = unknown || current.unknown;
    for (const [key, item] of current.props) {
      const existing = props.get(key);
      props.set(key, existing === undefined ? item : union(existing, item));
    }
  };
  merge(value);
  return { props, unknown };
}

/** Every static string piece in a value, split at dynamic interpolation points. */
export function stringPieces(value: StaticValue): string[] {
  const pieces = new Set<string>();
  const add = (current: StaticValue): void => {
    if (current.kind === "string") {
      for (const piece of current.value.split(UNKNOWN_TEXT)) if (piece !== "") pieces.add(piece);
    } else if (current.kind === "number" || current.kind === "boolean") {
      pieces.add(String(current.value));
    } else if (current.kind === "union") {
      for (const option of current.options) add(option);
    } else if (current.kind === "array") {
      for (const item of current.items) add(item);
    } else if (current.kind === "object") {
      for (const item of current.props.values()) add(item);
    }
  };
  add(value);
  return [...pieces];
}

/** The possible fully static string values, plus whether something is unknown. */
export function resolveStrings(value: StaticValue): { values: string[]; unknown: boolean } {
  const values = new Set<string>();
  let unknown = false;
  const add = (current: StaticValue): void => {
    if (current.kind === "string") {
      if (current.value.includes(UNKNOWN_TEXT)) unknown = true;
      else values.add(current.value);
    } else if (current.kind === "number" || current.kind === "boolean") {
      values.add(String(current.value));
    } else if (current.kind === "union") {
      for (const option of current.options) add(option);
    } else if (current.kind !== "null") {
      unknown = true;
    }
  };
  add(value);
  return { values: [...values], unknown };
}

export function isStaticValue(value: StaticValue): boolean {
  if (value.kind === "string") return !value.value.includes(UNKNOWN_TEXT);
  if (value.kind === "number" || value.kind === "boolean" || value.kind === "null") return true;
  return value.kind === "union" && value.options.every(isStaticValue);
}

/** Resolves one same-file constant expression; cycles and unknowns stay unknown. */
export function evaluate(
  file: TsxFile,
  node: AstNode | null | undefined,
  seen: Set<string> = new Set(),
  depth = 0,
): StaticValue {
  return evaluateNode(file, node, seen, depth, false);
}

// A `.join()` receiver can include a side-effect-free `.filter(...)` step; the
// filter keeps the same array items, so unwrap it before reading the array.
function joinReceiver(node: AstNode | undefined): AstNode | undefined {
  let current = node;
  while (current?.type === "CallExpression") {
    const callee = current.callee as AstNode | undefined;
    if (
      callee?.type === "MemberExpression" &&
      callee.computed !== true &&
      (callee.property as AstNode | undefined)?.type === "Identifier" &&
      (callee.property as AstNode).name === "filter"
    ) {
      current = callee.object as AstNode | undefined;
      continue;
    }
    break;
  }
  return current;
}

/**
 * Conservative companion of evaluate() for the raw-colour guard: calls carry
 * their arguments and receiver as fragments, so `fn("#ff0000")` and
 * `String(flag ? "red" : "blue")` stay visible without teaching the generic
 * evaluator that a call returns its arguments.
 */
export function evaluateFragments(
  file: TsxFile,
  node: AstNode | null | undefined,
  seen: Set<string> = new Set(),
  depth = 0,
): StaticValue {
  return evaluateNode(file, node, seen, depth, true);
}

function evaluateNode(
  file: TsxFile,
  node: AstNode | null | undefined,
  seen: Set<string>,
  depth: number,
  fragments: boolean,
): StaticValue {
  if (!node || depth > 16) return UNKNOWN;
  const sub = (child: unknown): StaticValue =>
    evaluateNode(file, child as AstNode | undefined, seen, depth + 1, fragments);
  switch (node.type) {
    case "ParenthesizedExpression":
    case "TSAsExpression":
    case "TSSatisfiesExpression":
    case "TSNonNullExpression":
    case "TSTypeAssertion":
    case "ChainExpression":
    case "JSXExpressionContainer":
      return sub(node.expression);
    case "Literal": {
      const literal = node.value;
      if (typeof literal === "string") return { kind: "string", value: literal };
      if (typeof literal === "number") return { kind: "number", value: literal };
      if (typeof literal === "boolean") return { kind: "boolean", value: literal };
      return literal === null ? NULL : UNKNOWN;
    }
    case "TemplateLiteral": {
      const quasis = (node.quasis as AstNode[] | undefined) ?? [];
      const expressions = (node.expressions as AstNode[] | undefined) ?? [];
      const parts: string[][] = [];
      quasis.forEach((quasi, index) => {
        const value = quasi.value as { cooked?: string | null; raw?: string } | undefined;
        parts.push([value?.cooked ?? value?.raw ?? ""]);
        const expression = expressions[index];
        if (expression) parts.push(texts(sub(expression)));
      });
      return union(...combine(parts).map((value): StaticValue => ({ kind: "string", value })));
    }
    case "Identifier": {
      const name = node.name as string;
      if (name === "undefined") return NULL;
      if (seen.has(name)) return UNKNOWN;
      const initializers = file.constants.get(name);
      if (!initializers?.length) return UNKNOWN;
      const next = new Set(seen);
      next.add(name);
      return union(
        ...initializers.map((initializer) =>
          evaluateNode(file, initializer, next, depth + 1, fragments),
        ),
      );
    }
    case "UnaryExpression": {
      const argument = sub(node.argument);
      if (argument.kind !== "number") return UNKNOWN;
      if (node.operator === "-") return { kind: "number", value: -argument.value };
      if (node.operator === "+") return argument;
      return UNKNOWN;
    }
    case "BinaryExpression": {
      if (node.operator !== "+") return UNKNOWN;
      const left = sub(node.left);
      const right = sub(node.right);
      if (left.kind === "number" && right.kind === "number") {
        return { kind: "number", value: left.value + right.value };
      }
      return union(
        ...combine([texts(left), texts(right)]).map(
          (value): StaticValue => ({ kind: "string", value }),
        ),
      );
    }
    case "LogicalExpression":
      return union(sub(node.left), sub(node.right));
    case "ConditionalExpression":
      return union(sub(node.consequent), sub(node.alternate));
    case "ArrayExpression": {
      const items: StaticValue[] = [];
      let unknown = false;
      for (const element of (node.elements as (AstNode | null)[] | undefined) ?? []) {
        if (!element) {
          unknown = true;
          continue;
        }
        if (element.type === "SpreadElement") {
          const spread = sub(element.argument);
          if (spread.kind === "array") {
            items.push(...spread.items);
            unknown = unknown || spread.unknown;
          } else {
            unknown = true;
          }
          continue;
        }
        items.push(sub(element));
      }
      return { kind: "array", items, unknown };
    }
    case "ObjectExpression": {
      const props = new Map<string, StaticValue>();
      let unknown = false;
      for (const property of (node.properties as AstNode[] | undefined) ?? []) {
        if (property.type === "SpreadElement") {
          const merged = objectProperties(sub(property.argument));
          for (const [key, value] of merged.props) {
            const existing = props.get(key);
            props.set(key, existing === undefined ? value : union(existing, value));
          }
          unknown = unknown || merged.unknown;
          continue;
        }
        if (property.type !== "Property") {
          unknown = true;
          continue;
        }
        const keyNode = property.key as AstNode | undefined;
        let keys: string[] = [];
        if (property.computed === true) {
          keys = texts(sub(keyNode));
        } else if (keyNode?.type === "Identifier") {
          keys = [keyNode.name as string];
        } else if (typeof keyNode?.value === "string" || typeof keyNode?.value === "number") {
          keys = [String(keyNode.value)];
        }
        if (keys.length === 0) {
          unknown = true;
          continue;
        }
        if (keys.some((key) => key.includes(UNKNOWN_TEXT))) unknown = true;
        const value = sub(property.value);
        for (const key of keys) {
          const existing = props.get(key);
          props.set(key, existing === undefined ? value : union(existing, value));
        }
      }
      return { kind: "object", props, unknown };
    }
    case "MemberExpression": {
      const object = sub(node.object);
      const property = node.property as AstNode | undefined;
      const keys =
        node.computed === true
          ? texts(sub(property))
          : [property?.type === "Identifier" ? (property.name as string) : ""];
      return union(...keys.map((key) => (key === "" ? UNKNOWN : member(object, key))));
    }
    case "CallExpression": {
      const callee = node.callee as AstNode | undefined;
      const member = callee?.type === "MemberExpression" ? callee : undefined;
      let method: string | undefined;
      if (member && member.computed !== true) {
        const property = member.property as AstNode | undefined;
        if (property?.type === "Identifier") method = property.name as string;
      }
      if (method === "join") {
        const { arrays, unknown } = arrayOptions(
          evaluateNode(
            file,
            joinReceiver(member?.object as AstNode | undefined),
            seen,
            depth + 1,
            fragments,
          ),
        );
        if (arrays.length > 0) {
          const separatorNode = ((node.arguments as AstNode[] | undefined) ?? [])[0];
          const separator =
            separatorNode === undefined
              ? { kind: "string" as const, value: "," }
              : sub(
                  separatorNode.type === "SpreadElement" ? separatorNode.argument : separatorNode,
                );
          const separators = texts(separator);
          const results = arrays.flatMap((items) =>
            combine(
              items.map((item) => texts(item)),
              separators,
            ),
          );
          return union(
            ...results.map((value): StaticValue => ({ kind: "string", value })),
            ...(unknown ? [UNKNOWN] : []),
          );
        }
      }
      if (!fragments) return UNKNOWN;
      const args = ((node.arguments as AstNode[] | undefined) ?? []).map((argument) =>
        sub(argument.type === "SpreadElement" ? argument.argument : argument),
      );
      const parts: StaticValue[] = [UNKNOWN, ...args];
      if (callee?.type === "MemberExpression") {
        parts.push(sub(callee.object));
      }
      return union(...parts);
    }
    default:
      return UNKNOWN;
  }
}
