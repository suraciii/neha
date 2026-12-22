// Production TSX must use the shared primitives and token tables instead of
// hand-rolled controls, button classes, and inline styles. The audit reads the
// real Oxc AST and resolves same-file constants for five contracts: native
// control isolation, hand-written button classes, dynamic-only inline styles,
// CSS modifiers, and general-primitive domain imports.
import { readdirSync } from "node:fs";
import { relative, resolve, sep } from "node:path";
import { describe, expect, it } from "vitest";

import { dataAttrs } from "@/shared/lib/interaction";
import { readAllSheets } from "@/test/cssAudit";
import {
  type AstNode,
  evaluate,
  evaluateFragments,
  isStaticValue,
  type JsxAttribute,
  type JsxElement,
  type JsxSpread,
  jsxElements,
  lineOf,
  objectProperties,
  parseFile,
  readProduction,
  resolveStrings,
  type StaticValue,
  srcRoot,
  stringPieces,
  type TsxFile,
  UNKNOWN_TEXT,
  walk,
} from "@/test/tsxAudit";

const TEST_FILE = /\.(?:test|spec|testkit)\.[cm]?[jt]sx?$/;
const productionTsx = readProduction(".tsx");

// The primitive implementations that own native controls and button classes.
const PRIMITIVE_IMPLEMENTATIONS = [
  "shared/ui/Button",
  "shared/ui/IconButton",
  "shared/ui/Checkbox",
  "shared/ui/Radio",
  "shared/ui/SearchInput",
  "shared/ui/Switch",
  "shared/ui/Disclosure",
] as const;

// The single narrow Markdown exception: a disabled presentation checkbox with
// a literal type and no spread, optionally carrying the GFM task-box class.
const MARKDOWN_PATH = "shared/ui/Markdown/Markdown.tsx";
const MARKDOWN_TASK_CLASS = "md-task-box";

// Dynamic inline styles are allowed only for runtime geometry and CSS custom
// properties; a static literal belongs in a class/token rule.
const DYNAMIC_STYLE_PROPERTIES = new Set(
  "left top right bottom width height min-width max-width min-height max-height transform aspect-ratio".split(
    " ",
  ),
);

// General primitives: every shared/ui component that is not a domain
// composite. Domain composites model a record or platform bridge.
const GENERAL_PRIMITIVES = new Set(
  "ActionMenu Avatar Badge Banner Brand Button Checkbox CodeBlock Combobox CommandSnippet ConfirmDialog CopyButton CopyableValue DetailRow DialogShell Disclosure EmptyState Field FilterChip Icon IconButton InlineConfirm Kbd LocaleSwitch Markdown Menu Meter PageHeader PasswordInput Popover ProviderMark Radio SearchInput SegmentedControl Spinner StatePill SubpageFormFoot Switch SwitchRow TabBar Tooltip VendorPicker VerificationCode".split(
    " ",
  ),
);

const DOMAIN_COMPOSITES: Readonly<Record<string, string>> = {
  AnswerCards:
    "approval, credential, question, and takeover cards model record entities from @/shared/api",
  AudioPlayer:
    "the audio player reads FileSummary from @/shared/api and the desktop save/open bridge",
  BackgroundProcesses: "the process panel reads Commands and process records from @/shared/api",
  BotAvatar: "draws and edits Bot pictures from @/shared/api types",
  DesktopUpdateFooter: "the desktop shell updater is bound to the @/shared/desktop bridge",
  FileCard: "renders FileSummary and formats bytes through @/shared/api",
  FileLightbox: "the file viewer uses the @/shared/desktop save/reveal bridge for Space Files",
  FolderField:
    "the folder picker uses the local computer id and Space page bridge from @/shared/desktop",
  GroupCanvas: "the group canvas models Group, Author, Bot, and Commands from @/shared/api",
  MemberPictures: "the member avatar strip models Bot, Group, and User from @/shared/api",
  MessageFiles: "the message attachment list renders FileSummary records from @/shared/api",
  ModelCaps: "model capability marks read the Model type from @/shared/api",
  PageViewer: "the page viewer models Page, PageAccess, BoardView, and Commands from @/shared/api",
  ProviderConnectForm: "provider setup drives provider commands and records from @/shared/api",
  SpaceList: "the Space list uses SpaceEntry from @/shared/desktop",
  TaskCard: "a task card models TaskView and Commands from @/shared/api",
  TaskFormSheet: "the task sheet models Account, Bot, Group, and Commands from @/shared/api",
  TaskList: "the task list and board lanes model TaskView, Bot, and User from @/shared/api",
  UsageCounts: "usage totals read Model and Usage from @/shared/api",
  VaultFieldForm: "vault field controls model VaultFieldSpec and VaultSchema from @/shared/api",
  ViewCard: "renders declarative view Card records from @/shared/api",
};

const DOMAIN_IMPORT_PREFIXES = ["@/shared/api", "@/shared/desktop", "@/pages"];
const DOMAIN_MODULE_PREFIXES = ["shared/api", "shared/desktop", "pages"];

// Dynamic native input types and roles stay fail-closed; these two reviewed
// exceptions are exact to file, tag, and expression.
const NATIVE_INPUT_TYPE_EXCEPTIONS = new Set([
  'shared/ui/Field/Field.tsx|input|props.type ?? "text"',
]);
const NATIVE_ROLE_EXCEPTIONS = new Set([
  "shared/ui/Banner/Banner.tsx|div|resolvedRole()",
  'shared/ui/DialogShell/DialogShell.tsx|div|props.role ?? "dialog"',
  "shared/ui/Popover/Popover.tsx|div|props.role",
  // A checked MenuItem is a menuitemradio; the choice is between those two
  // roles, never switch. Menu.test.tsx asserts both ARIA roles.
  "shared/ui/Menu/MenuItem.tsx|button|role()",
  "shared/ui/Menu/MenuItem.tsx|a|role()",
]);

const MODIFIER = /(?<![\w-])((?:btn|badge|banner)--[a-z0-9_-]+)/g;
const NATIVE_TAG = /^[a-z][a-z0-9-]*$/;
const BANNED_INPUT_TYPES = new Set(["checkbox", "radio", "search"]);

type Violation = string;

function where(file: TsxFile, node: AstNode): string {
  return `${file.path}:${lineOf(file, node)}`;
}

// Resolve a node's line only when a violation is actually reported; the clean
// production scan must not slice and split every file for every element.
function location(file: TsxFile, node: AstNode): () => string {
  let value: string | undefined;
  return () => (value ??= where(file, node));
}

function isPrimitiveImplementation(path: string): boolean {
  return PRIMITIVE_IMPLEMENTATIONS.some((directory) => path.startsWith(`${directory}/`));
}

function isClassAttribute(name: string): boolean {
  return name === "class" || name === "className" || name === "classList" || name.endsWith("Class");
}

// The primitive button vocabulary owned by Button/IconButton (and the retired
// link/row-action button classes).
function isRawButtonClass(token: string): boolean {
  return (
    token === "btn" ||
    token.startsWith("btn--") ||
    token === "icon-btn" ||
    token.startsWith("icon-btn--") ||
    token === "link-btn" ||
    token === "row__edit" ||
    token === "row__remove"
  );
}

function isSpread(attribute: JsxAttribute | JsxSpread): attribute is JsxSpread {
  return "spread" in attribute;
}

// The one recognized safe spread: dataAttrs(props) copies only data-* keys at
// runtime. Every other unresolved spread on a native element stays fail-closed
// because it can override type, role, or class behind the audit's back.
const dataAttrsBindings = new WeakMap<TsxFile, Set<string>>();

function isDataAttrsModule(file: TsxFile, specifier: string): boolean {
  if (specifier === "@/shared/lib/interaction") return true;
  if (!specifier.startsWith(".")) return false;
  return (
    relative(srcRoot, resolve(srcRoot, file.path, "..", specifier))
      .split(sep)
      .join("/") === "shared/lib/interaction/dataAttrs"
  );
}

function patternNames(node: AstNode | undefined): string[] {
  if (!node) return [];
  switch (node.type) {
    case "Identifier":
      return typeof node.name === "string" ? [node.name] : [];
    case "ObjectPattern":
      return ((node.properties as AstNode[] | undefined) ?? []).flatMap((property) =>
        property.type === "RestElement"
          ? patternNames(property.argument as AstNode | undefined)
          : patternNames(property.value as AstNode | undefined),
      );
    case "ArrayPattern":
      return ((node.elements as AstNode[] | undefined) ?? []).flatMap(patternNames);
    case "RestElement":
      return patternNames(node.argument as AstNode | undefined);
    case "AssignmentPattern":
      return patternNames(node.left as AstNode | undefined);
    case "TSParameterProperty":
      return patternNames(node.parameter as AstNode | undefined);
    default:
      return [];
  }
}

function localDeclarations(file: TsxFile): Set<string> {
  const names = new Set<string>();
  walk(file.program, (node) => {
    if (node.type === "VariableDeclarator") {
      for (const name of patternNames(node.id as AstNode | undefined)) names.add(name);
    } else if (node.type === "FunctionDeclaration" || node.type === "ClassDeclaration") {
      const id = node.id as AstNode | undefined;
      if (id?.type === "Identifier" && typeof id.name === "string") names.add(id.name);
    } else if (node.type === "CatchClause") {
      for (const name of patternNames(node.param as AstNode | undefined)) names.add(name);
    }
    if (
      node.type === "ArrowFunctionExpression" ||
      node.type === "FunctionExpression" ||
      node.type === "FunctionDeclaration"
    ) {
      for (const parameter of (node.params as AstNode[] | undefined) ?? []) {
        for (const name of patternNames(parameter)) names.add(name);
      }
    }
  });
  return names;
}

function dataAttrsImportBindings(file: TsxFile): Set<string> {
  const cached = dataAttrsBindings.get(file);
  if (cached !== undefined) return cached;
  const bindings = new Set<string>();
  for (const node of (file.program.body as AstNode[] | undefined) ?? []) {
    if (node.type !== "ImportDeclaration") continue;
    const source = node.source as AstNode | undefined;
    if (
      source?.type !== "Literal" ||
      typeof source.value !== "string" ||
      !isDataAttrsModule(file, source.value)
    ) {
      continue;
    }
    for (const specifier of (node.specifiers as AstNode[] | undefined) ?? []) {
      if (specifier.type !== "ImportSpecifier") continue;
      const imported = specifier.imported as AstNode | undefined;
      const importedName =
        imported?.type === "Identifier"
          ? imported.name
          : imported?.type === "Literal"
            ? imported.value
            : undefined;
      if (importedName !== "dataAttrs") continue;
      const local = specifier.local as AstNode | undefined;
      if (local?.type === "Identifier" && typeof local.name === "string") {
        bindings.add(local.name);
      }
    }
  }
  if (bindings.size > 0) {
    // A same-named local declaration shadows the import somewhere in the file;
    // keep the spread fail-closed instead of guessing which scope a call uses.
    const local = localDeclarations(file);
    for (const name of [...bindings]) {
      if (local.has(name)) bindings.delete(name);
    }
  }
  dataAttrsBindings.set(file, bindings);
  return bindings;
}

function isDataAttrsSpread(file: TsxFile, spread: JsxSpread): boolean {
  const argument = spread.argument;
  const callee = argument.callee as AstNode | undefined;
  return (
    argument.type === "CallExpression" &&
    callee?.type === "Identifier" &&
    typeof callee.name === "string" &&
    dataAttrsImportBindings(file).has(callee.name)
  );
}

function attributesNamed(element: JsxElement, name: string): JsxAttribute[] {
  return element.attributes.filter(
    (attribute): attribute is JsxAttribute => !isSpread(attribute) && attribute.name === name,
  );
}

function firstAttribute(element: JsxElement, name: string): JsxAttribute | undefined {
  return attributesNamed(element, name)[0];
}

function expressionText(file: TsxFile, node: AstNode): string {
  return file.source
    .slice(node.start ?? 0, node.end ?? 0)
    .replace(/\s+/g, " ")
    .trim();
}

function allowKey(file: TsxFile, element: JsxElement, node: AstNode): string {
  return `${file.path}|${element.tag}|${expressionText(file, node)}`;
}

function pushProblems(violations: Violation[], at: string, problems: string[]): void {
  for (const problem of problems) violations.push(`${at} ${problem}`);
}

function tokensOf(pieces: Iterable<string>): string[] {
  return [...pieces].flatMap((piece) => piece.split(/\s+/)).filter((token) => token !== "");
}

function keyPieces(key: string): string[] {
  return key.split(UNKNOWN_TEXT).filter((piece) => piece !== "");
}

// HTML compares input type keywords ASCII case-insensitively, so a raw
// `type="Checkbox"` is the same banned control as `type="checkbox"`.
function asciiLower(value: string): string {
  return value.replace(/[A-Z]/g, (character) => character.toLowerCase());
}

function bannedInputType(value: string): string | null {
  const lowered = asciiLower(value);
  return BANNED_INPUT_TYPES.has(lowered) ? lowered : null;
}

function typeProblems(value: StaticValue): string[] {
  const resolved = resolveStrings(value);
  const problems: string[] = [];
  for (const candidate of resolved.values) {
    const banned = bannedInputType(candidate);
    if (banned === null) continue;
    problems.push(
      `raw <input type="${candidate}">: use ${
        banned === "search" ? "SearchInput" : banned === "radio" ? "Radio" : "Checkbox"
      }`,
    );
  }
  if (problems.length === 0 && resolved.unknown) {
    problems.push(
      "dynamic <input type> cannot be statically proven safe: use Checkbox/Radio/SearchInput for those types",
    );
  }
  return problems;
}

function roleProblems(element: JsxElement, value: StaticValue): string[] {
  const resolved = resolveStrings(value);
  if (resolved.values.includes("switch")) return ['raw role="switch": use Switch'];
  if (resolved.unknown && NATIVE_TAG.test(element.tag)) {
    return ['dynamic role cannot be statically proven not to be "switch": use Switch'];
  }
  return [];
}

function disabledAttribute(element: JsxElement): boolean {
  const attribute = firstAttribute(element, "disabled");
  if (attribute === undefined) return false;
  if (attribute.value.kind === "none") return true;
  if (attribute.value.kind === "string") return attribute.value.value === "true";
  const node = attribute.value.node;
  return node.type === "Literal" && node.value === true;
}

function markdownTaskCheckbox(file: TsxFile, element: JsxElement): boolean {
  if (file.path !== MARKDOWN_PATH || element.tag !== "input") return false;
  if (element.attributes.some(isSpread)) return false;
  const types = attributesNamed(element, "type");
  if (types.length !== 1) return false;
  const type = types[0];
  if (type?.value.kind !== "string" || type.value.value !== "checkbox") return false;
  if (!disabledAttribute(element)) return false;
  const classes = attributesNamed(element, "class");
  if (classes.length === 0) return true;
  const classAttribute = classes[0];
  if (classAttribute?.value.kind !== "string") return false;
  return classAttribute.value.value.split(/\s+/).includes(MARKDOWN_TASK_CLASS);
}

function rawControlViolations(files: TsxFile[]): Violation[] {
  const violations: Violation[] = [];
  for (const file of files) {
    if (isPrimitiveImplementation(file.path)) continue;
    for (const element of jsxElements(file)) {
      const at = location(file, element.node);
      if (element.tag === "details") violations.push(`${at()} raw <details>: use Disclosure`);
      if (
        element.tag === "select" &&
        !file.path.startsWith("shared/ui/Field/") &&
        !file.path.startsWith("shared/ui/LocaleSwitch/")
      ) {
        violations.push(`${at()} raw <select>: use Select`);
      }
      const spreadInfo = element.attributes.filter(isSpread).map((spread) => ({
        spread,
        object: objectProperties(evaluate(file, spread.argument)),
        safe: isDataAttrsSpread(file, spread),
      }));
      const spreadObjects = spreadInfo.map(({ object }) => object);
      const unknownSpread = spreadObjects.some((object) => object.unknown);
      if (element.tag === "input" && !markdownTaskCheckbox(file, element)) {
        let sawType = false;
        for (const attribute of attributesNamed(element, "type")) {
          sawType = true;
          if (attribute.value.kind === "string") {
            pushProblems(
              violations,
              at(),
              typeProblems({ kind: "string", value: attribute.value.value }),
            );
          } else if (attribute.value.kind === "expression") {
            if (!NATIVE_INPUT_TYPE_EXCEPTIONS.has(allowKey(file, element, attribute.value.node))) {
              pushProblems(violations, at(), typeProblems(evaluate(file, attribute.value.node)));
            }
          } else {
            violations.push(
              `${at()} dynamic <input type> cannot be statically proven safe: use Checkbox/Radio/SearchInput for those types`,
            );
          }
        }
        for (const object of spreadObjects) {
          for (const [key, value] of object.props) {
            if (key !== "type") continue;
            sawType = true;
            pushProblems(violations, at(), typeProblems(value));
          }
        }
        if (!sawType) {
          violations.push(
            unknownSpread
              ? `${at()} dynamic <input type> cannot be statically proven safe: use Checkbox/Radio/SearchInput for those types`
              : `${at()} raw <input> has no explicit type: add type="text" or use Input`,
          );
        }
      }
      for (const attribute of attributesNamed(element, "role")) {
        if (attribute.value.kind === "string") {
          pushProblems(
            violations,
            at(),
            roleProblems(element, { kind: "string", value: attribute.value.value }),
          );
        } else if (attribute.value.kind === "expression") {
          if (!NATIVE_ROLE_EXCEPTIONS.has(allowKey(file, element, attribute.value.node))) {
            pushProblems(
              violations,
              at(),
              roleProblems(element, evaluate(file, attribute.value.node)),
            );
          }
        } else if (NATIVE_TAG.test(element.tag)) {
          violations.push(
            `${at()} dynamic role cannot be statically proven not to be "switch": use Switch`,
          );
        }
      }
      for (const object of spreadObjects) {
        for (const [key, value] of object.props) {
          if (key !== "role") continue;
          pushProblems(violations, at(), roleProblems(element, value));
        }
      }
      for (const { object, safe } of spreadInfo) {
        if (safe || !object.unknown || !NATIVE_TAG.test(element.tag)) continue;
        // A native element's unresolved spread can overwrite type, role, or
        // class after the static checks above; keep that boundary fail-closed.
        violations.push(
          `${at()} native <${element.tag}> spread cannot be statically proven safe: spell its attributes out or use dataAttrs(props)`,
        );
      }
    }
  }
  return violations;
}

function tokenViolations(
  file: TsxFile,
  element: JsxElement,
  attributeName: string,
  tokens: Iterable<string>,
): Violation[] {
  const violations: Violation[] = [];
  for (const token of new Set(tokens)) {
    if (!isRawButtonClass(token)) continue;
    violations.push(
      `${where(file, element.node)} raw button class "${token}" in ${attributeName}: use Button or IconButton`,
    );
  }
  return violations;
}

function classValueViolations(
  file: TsxFile,
  element: JsxElement,
  attributeName: string,
  values: StaticValue[],
): Violation[] {
  return tokenViolations(
    file,
    element,
    attributeName,
    tokensOf(values.flatMap((value) => stringPieces(value))),
  );
}

function classListViolations(
  file: TsxFile,
  element: JsxElement,
  attributeName: string,
  value: StaticValue,
): Violation[] {
  const keys = [...objectProperties(value).props.keys()];
  return tokenViolations(file, element, attributeName, tokensOf(keys.flatMap(keyPieces)));
}

type ClassValue = { name: string; value: StaticValue };

function classValues(file: TsxFile, element: JsxElement): ClassValue[] {
  const values: ClassValue[] = [];
  for (const attribute of element.attributes) {
    if (isSpread(attribute)) {
      for (const [name, value] of objectProperties(evaluateFragments(file, attribute.argument))
        .props) {
        if (isClassAttribute(name)) values.push({ name, value });
      }
      continue;
    }
    if (!isClassAttribute(attribute.name)) continue;
    if (attribute.value.kind === "string") {
      values.push({
        name: attribute.name,
        value: { kind: "string", value: attribute.value.value },
      });
    } else if (attribute.value.kind === "expression") {
      // Class helpers take class strings as arguments. The generic evaluator
      // treats a call result as unknown, but the static fragments passed to it
      // still have to pass the button-class audit.
      values.push({ name: attribute.name, value: evaluateFragments(file, attribute.value.node) });
    }
  }
  return values;
}

function rawButtonClassViolations(files: TsxFile[]): Violation[] {
  const violations: Violation[] = [];
  for (const file of files) {
    if (isPrimitiveImplementation(file.path)) continue;
    for (const element of jsxElements(file)) {
      for (const { name, value } of classValues(file, element)) {
        violations.push(
          ...(name === "classList"
            ? classListViolations(file, element, name, value)
            : classValueViolations(file, element, name, [value])),
        );
      }
    }
  }
  return violations;
}

function stylePropertyAllowed(name: string): boolean {
  return name.startsWith("--") || DYNAMIC_STYLE_PROPERTIES.has(name);
}

function formatStyleValue(value: StaticValue): string {
  if (value.kind === "string") return `"${value.value}"`;
  if (value.kind === "number" || value.kind === "boolean") return String(value.value);
  if (value.kind === "null") return "undefined";
  if (value.kind === "union") return value.options.map(formatStyleValue).join(" | ");
  return "unknown";
}

function templateDeclarationProblems(value: string): string[] {
  const problems: string[] = [];
  for (const raw of value.split(";")) {
    const declaration = raw.trim();
    if (declaration === "") continue;
    const colon = declaration.indexOf(":");
    if (colon === -1) {
      problems.push(
        declaration.includes(UNKNOWN_TEXT)
          ? `uses a dynamic style declaration (${declaration.replaceAll(UNKNOWN_TEXT, "$" + "{...}")})`
          : `has an unrecognized style declaration (${declaration})`,
      );
      continue;
    }
    const property = declaration.slice(0, colon).trim();
    const propertyValue = declaration.slice(colon + 1).trim();
    if (
      property === "" ||
      property.includes(UNKNOWN_TEXT) ||
      !/^(?:--[\w-]+|[A-Za-z][\w-]*)$/.test(property)
    ) {
      problems.push(`uses a dynamic CSS property (${property || declaration})`);
      continue;
    }
    if (!propertyValue.includes(UNKNOWN_TEXT)) {
      problems.push(`sets static literal "${property}: ${propertyValue}"`);
      continue;
    }
    if (!property.startsWith("--") && !stylePropertyAllowed(property)) {
      problems.push(`sets unreviewed dynamic property "${property}"`);
    }
  }
  return problems;
}

function styleProblems(value: StaticValue): string[] {
  if (value.kind === "union") {
    return [...new Set(value.options.flatMap((option) => styleProblems(option)))];
  }
  if (value.kind === "unknown" || value.kind === "null") return [];
  if (value.kind === "string") {
    if (!value.value.includes(UNKNOWN_TEXT)) return [`sets static value "${value.value}"`];
    return templateDeclarationProblems(value.value);
  }
  if (value.kind === "number" || value.kind === "boolean") {
    return [`sets static value ${String(value.value)}`];
  }
  if (value.kind === "object") {
    const problems: string[] = [];
    if (value.unknown) problems.push("spreads an unresolved style value");
    for (const [key, property] of value.props) {
      if (key.includes(UNKNOWN_TEXT)) {
        problems.push(`uses a computed property ([${key.replaceAll(UNKNOWN_TEXT, "…")}])`);
        continue;
      }
      if (isStaticValue(property)) {
        problems.push(`sets static literal "${key}: ${formatStyleValue(property)}"`);
        continue;
      }
      if (!stylePropertyAllowed(key)) problems.push(`sets unreviewed dynamic property "${key}"`);
    }
    return [...new Set(problems)];
  }
  return value.kind === "array" ? ["sets a static array style"] : [];
}

function styleViolations(files: TsxFile[]): Violation[] {
  const violations: Violation[] = [];
  for (const file of files) {
    for (const element of jsxElements(file)) {
      const at = location(file, element.node);
      for (const attribute of element.attributes) {
        if (isSpread(attribute)) {
          for (const [key, value] of objectProperties(evaluate(file, attribute.argument)).props) {
            if (key !== "style") continue;
            for (const problem of styleProblems(value))
              violations.push(`${at()} inline style ${problem}`);
          }
          continue;
        }
        if (attribute.name !== "style") continue;
        if (attribute.value.kind === "string") {
          violations.push(
            `${at()} static inline style="${attribute.value.value}": use a class or token`,
          );
        } else if (attribute.value.kind === "expression") {
          for (const problem of styleProblems(evaluate(file, attribute.value.node))) {
            violations.push(`${at()} inline style ${problem}`);
          }
        }
      }
    }
  }
  return violations;
}

let definedModifiersCache: Set<string> | null = null;

function definedModifiers(): Set<string> {
  if (definedModifiersCache !== null) return definedModifiersCache;
  const defined = new Set<string>();
  for (const sheet of readAllSheets()) {
    sheet.root.walkRules((rule) => {
      for (const match of rule.selector.matchAll(MODIFIER)) {
        const modifier = match[1];
        if (modifier !== undefined) defined.add(modifier);
      }
    });
  }
  definedModifiersCache = defined;
  return defined;
}

function recordModifiers(
  values: Iterable<string>,
  path: string,
  used: Map<string, Set<string>>,
): void {
  for (const value of values) {
    for (const segment of value.split(UNKNOWN_TEXT)) {
      for (const rawToken of segment.split(/\s+/)) {
        const token = rawToken.trim();
        if (token === "") continue;
        for (const match of token.matchAll(MODIFIER)) {
          const modifier = match[1];
          if (modifier === undefined) continue;
          const paths = used.get(modifier) ?? new Set<string>();
          paths.add(path);
          used.set(modifier, paths);
        }
      }
    }
  }
}

function modifierViolations(files: TsxFile[]): Violation[] {
  const used = new Map<string, Set<string>>();
  for (const file of files) {
    walk(file.program, (node) => {
      if (node.type === "Literal" && typeof node.value === "string") {
        recordModifiers([node.value], file.path, used);
      } else if (node.type === "TemplateElement") {
        const value = node.value as { cooked?: string | null; raw?: string };
        recordModifiers([value.cooked ?? value.raw ?? ""], file.path, used);
      }
    });
    for (const element of jsxElements(file)) {
      for (const { name, value } of classValues(file, element)) {
        if (name === "classList") {
          for (const [key, item] of objectProperties(value).props) {
            recordModifiers([key], file.path, used);
            recordModifiers(stringPieces(item), file.path, used);
          }
        } else {
          recordModifiers(stringPieces(value), file.path, used);
        }
      }
    }
  }
  const defined = definedModifiers();
  return [...used.entries()]
    .filter(([modifier]) => !defined.has(modifier))
    .map(([modifier, paths]) => `${modifier} (${[...paths].join(", ")})`);
}

function importViolation(file: TsxFile, specifier: string): Violation | null {
  if (
    DOMAIN_IMPORT_PREFIXES.some(
      (prefix) => specifier === prefix || specifier.startsWith(`${prefix}/`),
    )
  ) {
    return `${file.path} imports ${specifier}`;
  }
  if (!specifier.startsWith(".")) return null;
  const target = relative(srcRoot, resolve(srcRoot, file.path, "..", specifier))
    .split(sep)
    .join("/");
  if (
    DOMAIN_MODULE_PREFIXES.some((prefix) => target === prefix || target.startsWith(`${prefix}/`))
  ) {
    return `${file.path} imports ${specifier}`;
  }
  return null;
}

function importedSpecifiers(file: TsxFile, node: AstNode): string[] {
  // Dynamic imports and `import("…")` type queries both reach the module.
  if (node.type === "ImportExpression" || node.type === "TSImportType") {
    return resolveStrings(evaluate(file, node.source as AstNode | undefined)).values;
  }
  if (
    node.type !== "ImportDeclaration" &&
    node.type !== "ExportNamedDeclaration" &&
    node.type !== "ExportAllDeclaration"
  ) {
    return [];
  }
  const source = node.source as AstNode | undefined;
  return source?.type === "Literal" && typeof source.value === "string" ? [source.value] : [];
}

function domainImportViolations(file: TsxFile): Violation[] {
  const violations: Violation[] = [];
  walk(file.program, (node) => {
    for (const specifier of importedSpecifiers(file, node)) {
      const violation = importViolation(file, specifier);
      if (violation !== null) violations.push(violation);
    }
  });
  return violations;
}

function underGeneralPrimitive(path: string): boolean {
  const parts = path.split("/");
  return parts[0] === "shared" && parts[1] === "ui" && GENERAL_PRIMITIVES.has(parts[2] ?? "");
}

const generalPrimitiveFiles: TsxFile[] = [
  ...productionTsx.filter((file) => underGeneralPrimitive(file.path)),
  ...readProduction(".ts", underGeneralPrimitive),
];

function generalPrimitiveImportViolations(): Violation[] {
  return generalPrimitiveFiles.flatMap(domainImportViolations);
}

function fixtureAudit(path: string, source: string) {
  const file = parseFile(path, source);
  return {
    file,
    controls: rawControlViolations([file]),
    buttons: rawButtonClassViolations([file]),
    styles: styleViolations([file]),
  };
}

function withoutLocation(violations: string[]): string[] {
  return violations.map((violation) => violation.replace(/^[^:]+:\d+ /, ""));
}

function modifiers(source: string, path = "fixture.tsx"): string[] {
  return modifierViolations([parseFile(path, source)]);
}

describe("the TSX primitive contract", () => {
  it("keeps raw checkboxes, radios, searches, switches, and disclosures inside their primitives", () => {
    expect(rawControlViolations(productionTsx)).toEqual([]);
  });

  it("uses Button and IconButton instead of hand-written button classes", () => {
    expect(rawButtonClassViolations(productionTsx)).toEqual([]);
  });

  it("allows only runtime geometry in inline styles", () => {
    expect(styleViolations(productionTsx)).toEqual([]);
  });

  it("defines every literal btn--*, badge--*, and banner--* modifier in the CSS AST", () => {
    expect(modifierViolations(productionTsx)).toEqual([]);
  });

  it("keeps general primitives free of domain-layer imports", () => {
    expect(generalPrimitiveImportViolations()).toEqual([]);
  });

  it("classifies every shared/ui slice as a general primitive or a domain composite", () => {
    const directories = readdirSync(resolve(srcRoot, "shared/ui"), { withFileTypes: true })
      .filter((entry) => entry.isDirectory())
      .map((entry) => entry.name)
      .sort();
    const general = [...GENERAL_PRIMITIVES].sort();
    const domain = Object.keys(DOMAIN_COMPOSITES).sort();
    expect(general.filter((name) => DOMAIN_COMPOSITES[name] !== undefined)).toEqual([]);
    expect([...general, ...domain].sort()).toEqual(directories);
  });

  it("scans production TSX only, not tests, testkits, or test helpers", () => {
    expect(productionTsx.length).toBeGreaterThan(0);
    const paths = productionTsx.map((file) => file.path);
    expect(paths.filter((path) => TEST_FILE.test(path))).toEqual([]);
    expect(paths.filter((path) => path.startsWith("test/"))).toEqual([]);
    expect(paths).not.toContain("app/App.manage.testkit.tsx");
  });

  it("ignores comments, strings, and JSX text, and catches real raw controls", () => {
    const prose = fixtureAudit(
      "fixture.tsx",
      `
      // <details><input type="checkbox" /><button class="btn btn--quiet" role="switch" />
      /* style={{ width: "10px" }} */
      const text = "<details><input type='radio' /><button class='link-btn' />";
      const element = <div title="<details>" />;
      const jsxText = <p>{"<b>"} and it's fine</p>;
    `,
    );
    expect([prose.controls, prose.buttons, prose.styles]).toEqual([[], [], []]);
    expect(modifiers(`// <div class="badge--bogus" />`)).toEqual([]);
    expect(modifiers(`const a = <p>badge--bogus</p>;`)).toEqual([]);

    const markup = fixtureAudit(
      "fixture.tsx",
      `
const T = "checkbox";
const INPUT_ATTRS = { type: "checkbox" };
const a = <>
  <details />
  <input type="checkbox" />
  <input type={"search"} />
  <input type={cond ? "radio" : "text"} />
  <input type={T} />
  <input type={kind} />
  <input name="missing" />
  <input {...{ type: "checkbox" }} />
  <input {...INPUT_ATTRS} />
  <button {...{ role: "switch" }} />
  <input {...{ type: "text" }} />
  <button role="switch" />
  <button role={cond ? "switch" : "button"} />
  <div role={props.role} />
  <button class="btn btn--quiet" />
  <input type="text" />
  <button role="button" />
  <button role={cond ? "button" : "menuitem"} />
</>;
`,
    );
    expect(withoutLocation(markup.controls)).toEqual([
      "raw <details>: use Disclosure",
      'raw <input type="checkbox">: use Checkbox',
      'raw <input type="search">: use SearchInput',
      'raw <input type="radio">: use Radio',
      'raw <input type="checkbox">: use Checkbox',
      "dynamic <input type> cannot be statically proven safe: use Checkbox/Radio/SearchInput for those types",
      'raw <input> has no explicit type: add type="text" or use Input',
      'raw <input type="checkbox">: use Checkbox',
      'raw <input type="checkbox">: use Checkbox',
      'raw role="switch": use Switch',
      'raw role="switch": use Switch',
      'raw role="switch": use Switch',
      'dynamic role cannot be statically proven not to be "switch": use Switch',
    ]);
    expect(withoutLocation(markup.buttons)).toEqual([
      'raw button class "btn" in class: use Button or IconButton',
      'raw button class "btn--quiet" in class: use Button or IconButton',
    ]);
    expect(markup.styles).toEqual([]);
  });

  it("keeps unresolved spreads on native elements fail-closed", () => {
    const audit = fixtureAudit(
      "fixture.tsx",
      `
      import { dataAttrs } from "@/shared/lib/interaction";
      const attrs = { type: "text" };
      const a = <>
        <input type="text" {...unknownAttrs} />
        <button {...unknownAttrs} />
        <div {...{ ...props, "data-x": "1" }} />
        <input type="text" {...dataAttrs(props)} />
        <input {...{ type: "text" }} />
        <input {...attrs} />
        <Button {...props} />
      </>;
    `,
    );
    expect(withoutLocation(audit.controls)).toEqual([
      "native <input> spread cannot be statically proven safe: spell its attributes out or use dataAttrs(props)",
      "native <button> spread cannot be statically proven safe: spell its attributes out or use dataAttrs(props)",
      "native <div> spread cannot be statically proven safe: spell its attributes out or use dataAttrs(props)",
    ]);
  });

  it("trusts only the imported dataAttrs binding", () => {
    const spreadProblem =
      "native <input> spread cannot be statically proven safe: spell its attributes out or use dataAttrs(props)";
    const shadow = fixtureAudit(
      "fixture.tsx",
      `
      const dataAttrs = (props: Record<string, unknown>) => props;
      const a = <input type="text" {...dataAttrs(props)} />;
    `,
    );
    expect(withoutLocation(shadow.controls)).toEqual([spreadProblem]);
    const nestedShadow = fixtureAudit(
      "fixture.tsx",
      `
      import { dataAttrs } from "@/shared/lib/interaction";
      function Component(props: Record<string, unknown>) {
        const dataAttrs = (input: Record<string, unknown>) => input;
        return <input type="text" {...dataAttrs(props)} />;
      }
    `,
    );
    expect(withoutLocation(nestedShadow.controls)).toEqual([spreadProblem]);
    const destructuredShadow = fixtureAudit(
      "fixture.tsx",
      `
      import { dataAttrs } from "@/shared/lib/interaction";
      function Component(props: { dataAttrs: (input: Record<string, unknown>) => Record<string, unknown> }) {
        const { dataAttrs } = props;
        return <input type="text" {...dataAttrs(props)} />;
      }
    `,
    );
    expect(withoutLocation(destructuredShadow.controls)).toEqual([spreadProblem]);
    const otherModule = fixtureAudit(
      "fixture.tsx",
      `
      import { dataAttrs } from "@/shared/lib/interaction/other";
      const a = <input type="text" {...dataAttrs(props)} />;
    `,
    );
    expect(withoutLocation(otherModule.controls)).toEqual([spreadProblem]);
    const imported = fixtureAudit(
      "fixture.tsx",
      `
      import { dataAttrs } from "@/shared/lib/interaction";
      const a = <input type="text" {...dataAttrs(props)} />;
    `,
    );
    expect(imported.controls).toEqual([]);
    const alias = fixtureAudit(
      "fixture.tsx",
      `
      import { dataAttrs as forwardData } from "@/shared/lib/interaction";
      const a = <input type="text" {...forwardData(props)} />;
    `,
    );
    expect(alias.controls).toEqual([]);
    const relative = fixtureAudit(
      "shared/ui/Button/Fixture.tsx",
      `
      import { dataAttrs } from "../../lib/interaction/dataAttrs";
      const a = <input type="text" {...dataAttrs(props)} />;
    `,
    );
    expect(relative.controls).toEqual([]);
  });

  it("keeps computed-key spreads fail-closed on native elements", () => {
    const audit = fixtureAudit(
      "fixture.tsx",
      `
      const k = dynamicKey;
      const a = <>
        <input type="text" {...{ [k]: "checkbox" }} />
        <button {...{ [k]: "switch" }} />
      </>;
    `,
    );
    expect(withoutLocation(audit.controls)).toEqual([
      "native <input> spread cannot be statically proven safe: spell its attributes out or use dataAttrs(props)",
      "native <button> spread cannot be statically proven safe: spell its attributes out or use dataAttrs(props)",
    ]);
  });

  it("matches banned input types ASCII case-insensitively", () => {
    const audit = fixtureAudit(
      "fixture.tsx",
      `
      const T = "CHECKBOX";
      const a = <>
        <input type="Checkbox" />
        <input type="Search" />
        <input type="RADIO" />
        <input type={T} />
        <input {...{ type: "cHeCkBoX" }} />
        <input type="text" />
      </>;
    `,
    );
    expect(withoutLocation(audit.controls)).toEqual([
      'raw <input type="Checkbox">: use Checkbox',
      'raw <input type="Search">: use SearchInput',
      'raw <input type="RADIO">: use Radio',
      'raw <input type="CHECKBOX">: use Checkbox',
      'raw <input type="cHeCkBoX">: use Checkbox',
    ]);
  });

  it("narrows the Markdown exception to a disabled presentation checkbox", () => {
    const md = (source: string) =>
      withoutLocation(rawControlViolations([parseFile(MARKDOWN_PATH, source)]));
    const other = withoutLocation(
      rawControlViolations([
        parseFile(
          "shared/ui/Other/Other.tsx",
          `<input class="md-task-box" type="checkbox" disabled />`,
        ),
      ]),
    );
    const checkbox = ['raw <input type="checkbox">: use Checkbox'];
    expect([
      md(`<input class="md-task-box" type="checkbox" disabled />`),
      md(`<input type="checkbox" disabled />`),
    ]).toEqual([[], []]);
    expect([
      md(`<input class="md-task-box" type="radio" disabled />`),
      md(`<input class="md-task-box" type="search" disabled />`),
      md(`<input class="md-task-box" type="checkbox" />`),
      md(`<input class="other" type="checkbox" disabled />`),
      md(`<input type={"checkbox"} disabled />`),
      md(`<input class="md-task-box" type="checkbox" disabled {...{}} />`),
      other,
    ]).toEqual([
      ['raw <input type="radio">: use Radio'],
      ['raw <input type="search">: use SearchInput'],
      checkbox,
      checkbox,
      checkbox,
      checkbox,
      checkbox,
    ]);
    expect(md(`<><input class="md-task-box" type="checkbox" disabled /><details /></>`)).toEqual([
      "raw <details>: use Disclosure",
    ]);
    expect(
      rawControlViolations([
        parseFile("shared/ui/Switch/Switch.tsx", `<input type="checkbox" role="switch" />`),
      ]),
    ).toEqual([]);
  });

  it("flags hand-written button classes through consts, ternaries, templates, joins, classList, and spreads", () => {
    const audit = fixtureAudit(
      "fixture.tsx",
      `
const BTN = "btn";
const CLASSES = { primary: "icon-btn icon-btn--circle" };
const CL = { link: true, btn: true };
const PREFIX = "icon";
const SUFFIX = "btn";
const ACTION = "link-btn";
const ANNOTATED: string = "icon-btn";
const ATTRS = { class: "btn" };
const condition = true;
const chosen = condition ? BTN : "quiet";
const element = (
  <>
    <button class={BTN} />
    <button class={CLASSES.primary} />
    <button class={chosen} />
    <div classList={CL} />
    <div className={condition ? "link-btn" : "safe"} />
    <ActionMenu actionClass={ACTION} />
    <button class={\`\${PREFIX}-\${SUFFIX}\`} />
    <span class={ANNOTATED} />
    <button class={["icon-btn", "icon-btn--circle"].join(" ")} />
    <button {...ATTRS} />
    <button {...{ classList: { btn: true } }} />
    <button class={rowClass()} />
    <button class={cx("btn", condition && "icon-btn")} />
    <button class={\`item \${unknown}\`} />
    <button class={["safe", unknownPart].join(" ")} />
    <Button class={props.class} />
    <input class={props.fooClass} type="text" />
    <span class="screen__mode-btn--on" />
  </>
);
`,
    );
    expect(withoutLocation(audit.buttons)).toEqual([
      'raw button class "btn" in class: use Button or IconButton',
      'raw button class "icon-btn" in class: use Button or IconButton',
      'raw button class "icon-btn--circle" in class: use Button or IconButton',
      'raw button class "btn" in class: use Button or IconButton',
      'raw button class "btn" in classList: use Button or IconButton',
      'raw button class "link-btn" in className: use Button or IconButton',
      'raw button class "link-btn" in actionClass: use Button or IconButton',
      'raw button class "icon-btn" in class: use Button or IconButton',
      'raw button class "icon-btn" in class: use Button or IconButton',
      'raw button class "icon-btn" in class: use Button or IconButton',
      'raw button class "icon-btn--circle" in class: use Button or IconButton',
      'raw button class "btn" in class: use Button or IconButton',
      'raw button class "btn" in classList: use Button or IconButton',
      'raw button class "btn" in class: use Button or IconButton',
      'raw button class "icon-btn" in class: use Button or IconButton',
    ]);
    expect(audit.controls).toEqual([]);
    expect(audit.styles).toEqual([]);
  });

  it("resolves filtered joins to the original array items", () => {
    const audit = fixtureAudit(
      "fixture.tsx",
      `const a = <button class={["btn", "icon-btn"].filter(Boolean).join(" ")} />;`,
    );
    expect(withoutLocation(audit.buttons)).toEqual([
      'raw button class "btn" in class: use Button or IconButton',
      'raw button class "icon-btn" in class: use Button or IconButton',
    ]);
  });

  it("treats call results and receivers as unknown in inline styles", () => {
    const audit = fixtureAudit(
      "fixture.tsx",
      `
const layoutConfig = { style: "color: red" };
const element = (
  <>
    <div style={\`width: \${Math.max(0, width())}px\`} />
    <div style={popoverStyle("top")} />
    <div style={getGeom(0)} />
    <div style={layoutConfig.style()} />
  </>
);
`,
    );
    expect(audit.styles).toEqual([]);
  });

  it("flags computed style keys and unary numeric values", () => {
    const computed = fixtureAudit(
      "fixture.tsx",
      `const a = <span style={{ [property]: value() }} />;`,
    );
    expect(withoutLocation(computed.styles)).toContain(
      "inline style uses a computed property ([…])",
    );
    const unary = fixtureAudit(
      "fixture.tsx",
      `
const element = (
  <>
    <div style={{ left: -10 }} />
    <span style={{ left: +0 }} />
    <span style={{ top: -offset() }} />
    <span style={\`width: calc(100% - \${gap()})\`} />
  </>
);
`,
    );
    expect(withoutLocation(unary.styles)).toEqual([
      'inline style sets static literal "left: -10"',
      'inline style sets static literal "left: 0"',
    ]);
  });

  it("allows only runtime geometry and custom properties in inline styles", () => {
    const audit = fixtureAudit(
      "fixture.tsx",
      `
const S = { color: "red" };
const STYLES = { hero: { margin: 0 } };
const GEOM = { width: \`\${width()}px\` };
const AS_CONST = { color: "red" } as const;
const condition = true;
const element = (
  <>
    <span style="color: red" />
    <span style={{ margin: 0, width: "100%" }} />
    <span style={{ left: "10px" }} />
    <span style={{ color: ink() }} />
    <span style={{ "--tone": \`\${tone()}\` }} />
    <span style={{ width: \`\${percent()}%\`, transform: offset() }} />
    <span style={S} />
    <span style={STYLES.hero} />
    <span style={condition ? S : undefined} />
    <span style={GEOM} />
    <span style={AS_CONST} />
    <span style={unknownStyle} />
    <span style={size()} />
    <span style={{ ...unknownSpread }} />
    <span style={{ color: "red", ...S }} />
    <div {...{ style: { color: "red" } }} />
    <div {...{ style: \`--x: \${x}; margin: 10px\` }} />
    <span style={\`--x: \${x}; margin: 10px\`} />
    <span style={\`--x: \${x}\`} />
    <span style={\`margin: \${x}px\`} />
    <span style={\`width: \${x}px\`} />
    <span style={\`--x: 10px\`} />
    <span style={\`\${declarations}\`} />
    <span style={condition ? { top: "1px" } : undefined} />
  </>
);
`,
    );
    expect(withoutLocation(audit.styles)).toEqual([
      'static inline style="color: red": use a class or token',
      'inline style sets static literal "margin: 0"',
      'inline style sets static literal "width: "100%""',
      'inline style sets static literal "left: "10px""',
      'inline style sets unreviewed dynamic property "color"',
      'inline style sets static literal "color: "red""',
      'inline style sets static literal "margin: 0"',
      'inline style sets static literal "color: "red""',
      'inline style sets static literal "color: "red""',
      "inline style spreads an unresolved style value",
      'inline style sets static literal "color: "red""',
      'inline style sets static literal "color: "red""',
      'inline style sets static literal "margin: 10px"',
      'inline style sets static literal "margin: 10px"',
      'inline style sets unreviewed dynamic property "margin"',
      'inline style sets static value "--x: 10px"',
      "inline style uses a dynamic style declaration ($" + "{...})",
      'inline style sets static literal "top: "1px""',
    ]);
  });

  it("audits statically resolvable btn/badge/banner modifiers against the CSS AST", () => {
    expect(modifiers(`const a = <div class="badge--bogus" />;`)).toEqual([
      "badge--bogus (fixture.tsx)",
    ]);
    const probes = modifiers(`
const BASE = "badge--";
const SUFFIX = "bogus";
const banner = "banner--";
const suffix = "bogus";
const a = <>
  <div class={"badge--" + "bogus"} />
  <div class={\`badge--\${"bogus"}\`} />
  <div class={["badge--", "bogus"].join("")} />
  <div class={BASE + SUFFIX} />
  <div class={["badge--", SUFFIX].join("")} />
  <div class={banner + "bogus"} />
  <div class={flag ? "btn--bogus" : "safe"} />
  <div {...{ class: "badge--" + "bogus" }} />
  <Badge class={"badge--" + "bogus"} />
  <div classList={{ ["badge--" + suffix]: true }} />
  <div classList={{ active: "banner--bogus" }} />
</>;
`);
    expect(probes).toEqual(
      expect.arrayContaining([
        "badge--bogus (fixture.tsx)",
        "banner--bogus (fixture.tsx)",
        "btn--bogus (fixture.tsx)",
      ]),
    );
    expect(
      modifiers(`
const tone = () => "bogus";
const tail = props.tail;
const a = <>
  <Badge class={\`badge--\${tone()}\`} />
  <div class={["badge--", tone()].join("")} />
  <div classList={{ ["badge--" + tail]: true }} />
  <div class="badge--accent" />
  <div class="badge--warning" />
  <div class="btn--primary" />
  <div class="banner--info" />
  <span class="icon-btn--circle" />
  <span class="screen__mode-btn--on" />
</>;
`),
    ).toEqual([]);
  });

  it("flags generic-primitive imports of domain layers", () => {
    const fixture = (source: string) =>
      domainImportViolations(parseFile("shared/ui/Button/Fixture.tsx", source));
    const at = "shared/ui/Button/Fixture.tsx imports ";
    const flagged = [
      ['import type { Bot } from "@/shared/api";', "@/shared/api"],
      ['import { bridge } from "@/shared/desktop";', "@/shared/desktop"],
      ['import Page from "@/pages/page";', "@/pages/page"],
      ['const load = () => import("@/shared/api");', "@/shared/api"],
      ["const load = () => import(`@/shared/api`);", "@/shared/api"],
      ['const path = "@/shared/api"; const load = () => import(path);', "@/shared/api"],
      ['import Page from "../../../pages/page";', "../../../pages/page"],
      ['export { Bot } from "@/shared/api";', "@/shared/api"],
      ['type Bot = import("@/shared/api").Bot;', "@/shared/api"],
      ['type Page = import("@/pages/page").Page;', "@/pages/page"],
    ] as const;
    for (const [source, specifier] of flagged) {
      expect(fixture(source)).toEqual([`${at}${specifier}`]);
    }
    expect(fixture('import { local } from "@/shared/lib/interaction";')).toEqual([]);
    expect(fixture('import { sibling } from "./sibling";')).toEqual([]);
  });

  it("keeps the dataAttrs spread helper limited to data-* keys", () => {
    const forwarded = dataAttrs({
      class: "btn",
      className: "icon-btn",
      style: { color: "red" },
      type: "checkbox",
      role: "switch",
      "data-test": "ok",
      "data-empty": undefined,
    });
    expect(Object.keys(forwarded)).toEqual(["data-test", "data-empty"]);
    expect(forwarded["data-test"]).toBe("ok");
  });
});
