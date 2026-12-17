// The production TSX must go through the shared primitives and the token
// tables instead of hand-rolling controls and inline styles. This audit reads
// the TSX with a small JSX-aware scanner (comments, strings, template text,
// and test fixtures are not markup) and checks four contracts:
//
//   1. Native controls stay inside their shared primitive: no raw <input
//      type="checkbox|radio|search">, no raw switch control, no raw <details>,
//      and no raw `btn`/`icon-btn`/`link-btn` classes outside the primitive
//      implementations.
//   2. Inline styles are dynamic only: no static style object/string, and
//      dynamic properties stay inside the runtime geometry whitelist below.
//   3. Every literal `btn--*`, `badge--*`, and `banner--*` modifier in
//      production TSX resolves to a selector in the CSS AST.
//   4. General primitives in `shared/ui/` never import `@/shared/api`,
//      `@/shared/desktop`, or `@/pages/`.
//
// Expressions are resolved against same-file const declarations (strings,
// templates, objects, arrays, member access, and conditional/logical branches).
// A class, style, spread, dynamic template fragment, or native type/role that
// cannot be proven safe fails closed unless the exact file + target tag +
// expression appears in a reviewed allowlist beside the resolver. Native
// elements may not forward class props; shared wrapper roots are explicit
// exceptions. Allowlisted class helper implementations are audited by output
// contracts (word tokens, raw classes, return expressions), and primitive
// implementation files stay on the whitelist.
import { readdirSync, readFileSync } from "node:fs";
import { join, relative, resolve, sep } from "node:path";
import { describe, expect, it } from "vitest";

import { dataAttrs } from "@/shared/lib/dataAttrs";
import { readAllSheets } from "@/test/cssAudit";

const srcRoot = resolve(process.cwd(), "src");
const TEST_FILE = /\.(?:test|spec|testkit)\.[cm]?[jt]sx?$/;
const TEST_DIRECTORIES = new Set(["test", "__tests__"]);
// A modifier starts its own class token: `icon-btn--circle` and
// `screen__mode-btn--on` are different primitives and must not match.
const MODIFIER = /(?<![\w-])((?:btn|badge|banner)--[a-z0-9_-]+)/g;

// The primitive implementations that own the native elements and the
// primitive button classes. Everything else must use these components:
//   Button owns <button class="btn ...">, IconButton owns <button class="icon-btn ...">,
//   Checkbox/Radio/SearchInput own their <input type>, Switch owns the switch
//   input, and Disclosure owns <details>.
const PRIMITIVE_IMPLEMENTATIONS = [
  "shared/ui/Button",
  "shared/ui/IconButton",
  "shared/ui/Checkbox",
  "shared/ui/Radio",
  "shared/ui/SearchInput",
  "shared/ui/Switch",
  "shared/ui/Disclosure",
] as const;

// One narrow exception: a GFM task-list marker is rendered from untrusted-safe
// Markdown as a disabled presentation box, not as a controlled form boolean,
// so Checkbox (a user input with a label) would be the wrong owner. The audit
// accepts only <input type="checkbox" disabled> in Markdown.tsx (and the
// md-task-box class whenever a class is present); disabled radios/searches,
// non-disabled checkboxes, and the same element in any other file stay errors.
const MARKDOWN_PATH = "shared/ui/Markdown/Markdown.tsx";
const MARKDOWN_TASK_CLASS = "md-task-box";

// Dynamic inline styles are allowed only for runtime geometry and CSS custom
// properties. A static literal belongs in a class/token rule; a dynamic value
// with another property (for example a colour) belongs in a CSS variable.
//   left/top/right/bottom: pointer-tracked overlays (ScreenOverlays/Stage).
//   width/height/min/max: progress bars (Meter, UsageSection) and the live
//     screen stage size (ScreenPanel, AppCard).
//   transform: the screen cursor and stage translation.
//   aspect-ratio: the live screen card's real display ratio (ScreenPanel).
//   --*: shell pane widths (App), avatar swatch colour (ColourPicker).
const DYNAMIC_STYLE_PROPERTIES = new Set([
  "left",
  "top",
  "right",
  "bottom",
  "width",
  "height",
  "min-width",
  "max-width",
  "min-height",
  "max-height",
  "transform",
  "aspect-ratio",
]);

// General primitives: every shared/ui component that is not a domain
// composite. The list is the design-system primitive vocabulary: controls,
// fields, feedback, overlays, layout helpers, and generic content renderers.
// ProviderMark, VerificationCode, CommandSnippet, VendorPicker,
// Brand, Avatar, and Markdown are included here too: although several serve a
// named feature, they take plain props/brand glyphs and import no domain
// module, so keeping them inside the guarded set is stricter, not an
// exemption.
const GENERAL_PRIMITIVES = new Set([
  "ActionMenu",
  "Avatar",
  "Badge",
  "Banner",
  "Brand",
  "Button",
  "CheckRow",
  "Checkbox",
  "CodeBlock",
  "Combobox",
  "CommandSnippet",
  "ConfirmDialog",
  "CopyButton",
  "DetailRow",
  "DialogShell",
  "Disclosure",
  "EmptyState",
  "Field",
  "FilterChip",
  "HelpPopover",
  "Icon",
  "IconButton",
  "InlineConfirm",
  "Kbd",
  "LocaleSwitch",
  "Markdown",
  "Menu",
  "Meter",
  "PageHeader",
  "PasswordInput",
  "Popover",
  "ProviderMark",
  "Radio",
  "SearchInput",
  "SegmentedControl",
  "Spinner",
  "StatePill",
  "SubpageFormFoot",
  "SubpageHeader",
  "Switch",
  "TabBar",
  "Tooltip",
  "VendorPicker",
  "VerificationCode",
]);

// Domain composites that live in shared/ui because more than one slice (and,
// for some, an entry shell) renders them. Each one models a domain record or
// platform bridge, so it is deliberately outside the general-primitive rule.
const DOMAIN_COMPOSITES: Readonly<Record<string, string>> = {
  AnswerCards:
    "approval, credential, question, and takeover cards model record entities from @/shared/api",
  BackgroundProcesses: "the process panel reads Commands and process records from @/shared/api",
  BotAvatar: "draws and edits Bot pictures from @/shared/api types",
  DesktopUpdateFooter: "the desktop shell updater is bound to the @/shared/desktop bridge",
  FileCard: "renders FileSummary and formats bytes through @/shared/api",
  FileLightbox: "the file viewer uses the @/shared/desktop save/reveal bridge for Space Files",
  FolderField:
    "the folder picker uses the local computer id and Space page bridge from @/shared/desktop",
  GroupCanvas: "the group canvas models Group, Author, Bot, and Commands from @/shared/api",
  MemberPictures: "the member avatar strip models Bot, Group, and User from @/shared/api",
  ModelCaps: "model capability marks read the Model type from @/shared/api",
  PageViewer: "the page viewer models Page, PageAccess, BoardView, and Commands from @/shared/api",
  ProviderConnectForm: "provider setup drives provider commands and records from @/shared/api",
  SpaceList: "the Space list uses SpaceEntry from @/shared/desktop",
  TaskCard: "a task card models TaskView and Commands from @/shared/api",
  TaskFormSheet: "the task sheet models Account, Bot, Group, and Commands from @/shared/api",
  TaskList: "the task list and board lanes model TaskView, Bot, and User from @/shared/api",
  UsageCounts: "usage totals read Model and Usage from @/shared/api",
  VaultFieldForm: "vault field controls model VaultFieldSpec and VaultSchema from @/shared/api",
};

// The forbidden reverse-dependency prefixes for general primitives.
const DOMAIN_IMPORT_PREFIXES = ["@/shared/api", "@/shared/desktop", "@/pages/"];

type ParsedAttributeValue =
  | { kind: "none" }
  | { kind: "literal"; text: string }
  | { kind: "expression"; raw: string; chunks: string[] };

type ParsedAttribute = { name: string; value: ParsedAttributeValue };

type ParsedElement = {
  tag: string;
  attributes: ParsedAttribute[];
  line: number;
};

type ParsedSource = {
  path: string;
  elements: ParsedElement[];
  // Every string literal and template chunk in the file, with comments and
  // regular expressions excluded. The modifier audit checks each one on its
  // own, so a dynamic `badge--${tone}` yields only "badge--" and stays out.
  literals: string[];
  // Same-file `const NAME = initializer` declarations, by name, in source
  // order. Resolution is textual: the initializer expression is analyzed with
  // the same rules as a literal written at the use site.
  constants: Map<string, string[]>;
  // Same-file `function NAME(...) { ... }` declarations by name, stored as the
  // full declaration text. Used to audit helper bodies and recurse through
  // helper-to-helper calls.
  functions: Map<string, string[]>;
};

type ChunkCollector = { chunks: string[] };

const IDENT_START = /[A-Za-z_$]/;
const IDENT_PART = /[A-Za-z0-9_$]/;
const TAG_NAME_PART = /[A-Za-z0-9_$:.-]/;
const ATTR_NAME_PART = /[A-Za-z0-9_$:.-]/;
const VOID_ELEMENTS = new Set([
  "area",
  "base",
  "br",
  "col",
  "embed",
  "hr",
  "img",
  "input",
  "link",
  "meta",
  "param",
  "source",
  "track",
  "wbr",
]);

// Words after which `<` and `/` begin an expression rather than continue one.
const EXPRESSION_START_WORDS = new Set([
  "as",
  "await",
  "case",
  "default",
  "delete",
  "do",
  "else",
  "export",
  "from",
  "import",
  "in",
  "instanceof",
  "new",
  "of",
  "return",
  "satisfies",
  "throw",
  "typeof",
  "void",
  "yield",
]);

type PreviousToken =
  | { kind: "start" }
  | { kind: "word"; word: string }
  | { kind: "value" }
  | { kind: "punct" };

function expressionMayStart(previous: PreviousToken): boolean {
  if (previous.kind === "start") return true;
  if (previous.kind === "word") return EXPRESSION_START_WORDS.has(previous.word);
  return previous.kind === "punct";
}

// A small JSX-aware scanner over TSX source. It tracks comments, string and
// template literals, regular expressions, balanced braces, and JSX children,
// so the audit never mistakes prose or quoted markup for a rendered element.
class TsxScanner {
  readonly elements: ParsedElement[] = [];
  readonly literals: string[] = [];
  readonly constants = new Map<string, string[]>();
  readonly functionBodies = new Map<string, string[]>();
  private readonly lineStarts: number[] = [0];

  constructor(
    readonly path: string,
    private readonly source: string,
  ) {
    for (let index = 0; index < source.length; index += 1) {
      if (source[index] === "\n") this.lineStarts.push(index + 1);
    }
  }

  scan(): ParsedSource {
    this.scanJs(false, null);
    return {
      path: this.path,
      elements: this.elements,
      literals: this.literals,
      constants: this.constants,
      functions: this.functionBodies,
    };
  }

  private get length(): number {
    return this.source.length;
  }

  private lineAt(position: number): number {
    let low = 0;
    let high = this.lineStarts.length - 1;
    while (low < high) {
      const middle = Math.ceil((low + high) / 2);
      const start = this.lineStarts[middle] ?? 0;
      if (start <= position) low = middle;
      else high = middle - 1;
    }
    return low + 1;
  }

  private skipTrivia(): void {
    while (this.pos < this.length) {
      const ch = this.source[this.pos];
      if (ch !== undefined && /\s/.test(ch)) {
        this.pos += 1;
        continue;
      }
      if (ch === "/" && this.source[this.pos + 1] === "/") {
        this.pos += 2;
        while (this.pos < this.length && this.source[this.pos] !== "\n") this.pos += 1;
        continue;
      }
      if (ch === "/" && this.source[this.pos + 1] === "*") {
        this.pos += 2;
        while (
          this.pos < this.length &&
          !(this.source[this.pos] === "*" && this.source[this.pos + 1] === "/")
        ) {
          this.pos += 1;
        }
        this.pos = Math.min(this.length, this.pos + 2);
        continue;
      }
      break;
    }
  }

  private pos = 0;

  private scanJs(stopAtCloseBrace: boolean, collector: ChunkCollector | null): void {
    let depth = stopAtCloseBrace ? 1 : 0;
    let groupDepth = 0;
    let previous: PreviousToken = { kind: "start" };
    const constFrames: {
      phase: "name" | "value";
      name?: string;
      start?: number;
      base?: number;
    }[] = [];
    while (this.pos < this.length) {
      this.skipTrivia();
      if (this.pos >= this.length) break;
      const frame = constFrames[constFrames.length - 1];
      if (frame?.phase === "name") {
        const ch = this.source[this.pos] ?? "";
        if (!IDENT_START.test(ch)) {
          constFrames.pop();
        } else {
          const start = this.pos;
          this.pos += 1;
          while (this.pos < this.length && IDENT_PART.test(this.source[this.pos] ?? "")) {
            this.pos += 1;
          }
          const name = this.source.slice(start, this.pos);
          this.skipTrivia();
          if (this.source[this.pos] === ":") {
            if (!this.scanTypeAnnotationToAssign()) {
              constFrames.pop();
              previous = { kind: "value" };
              continue;
            }
            this.skipTrivia();
          }
          if (this.source[this.pos] !== "=") {
            constFrames.pop();
            previous = { kind: "value" };
            continue;
          }
          this.pos += 1;
          this.skipTrivia();
          frame.phase = "value";
          frame.name = name;
          frame.start = this.pos;
          frame.base = groupDepth;
          previous = { kind: "punct" };
          continue;
        }
      } else if (frame?.phase === "value") {
        const ch = this.source[this.pos] ?? "";
        if (groupDepth === frame.base && (ch === ";" || ch === "," || ch === "}")) {
          const raw = this.source.slice(frame.start ?? this.pos, this.pos).trim();
          if (raw !== "" && frame.name !== undefined) {
            const list = this.constants.get(frame.name) ?? [];
            list.push(raw);
            this.constants.set(frame.name, list);
          }
          if (ch === ",") {
            this.pos += 1;
            frame.phase = "name";
            frame.name = undefined;
            frame.start = undefined;
            previous = { kind: "punct" };
            continue;
          }
          constFrames.pop();
        }
      }
      const ch = this.source[this.pos] ?? "";
      if (ch === '"' || ch === "'") {
        const value = this.scanString();
        this.literals.push(value);
        collector?.chunks.push(value);
        previous = { kind: "value" };
        continue;
      }
      if (ch === "`") {
        this.scanTemplate(collector);
        previous = { kind: "value" };
        continue;
      }
      if (ch === "/") {
        if (expressionMayStart(previous)) {
          this.scanRegex();
        } else {
          this.pos += 1;
        }
        previous = { kind: "value" };
        continue;
      }
      if (ch === "<") {
        if (expressionMayStart(previous) && this.tryParseJsxElement()) {
          previous = { kind: "value" };
          continue;
        }
        this.pos += 1;
        previous = { kind: "punct" };
        continue;
      }
      if (ch === "{") {
        depth += 1;
        groupDepth += 1;
        this.pos += 1;
        previous = { kind: "punct" };
        continue;
      }
      if (ch === "}") {
        if (stopAtCloseBrace && depth === 1) {
          this.pos += 1;
          return;
        }
        depth -= 1;
        groupDepth = Math.max(0, groupDepth - 1);
        this.pos += 1;
        previous = { kind: "value" };
        continue;
      }
      if (ch === ")" || ch === "]") {
        groupDepth = Math.max(0, groupDepth - 1);
        this.pos += 1;
        previous = { kind: "value" };
        continue;
      }
      if (ch === "(" || ch === "[") {
        groupDepth += 1;
        this.pos += 1;
        previous = { kind: "punct" };
        continue;
      }
      if (IDENT_START.test(ch)) {
        const start = this.pos;
        this.pos += 1;
        while (this.pos < this.length && IDENT_PART.test(this.source[this.pos] ?? "")) {
          this.pos += 1;
        }
        const word = this.source.slice(start, this.pos);
        if (word === "const" && !(previous.kind === "word" && previous.word === "as")) {
          constFrames.push({ phase: "name" });
        }
        if (word === "function" && !(previous.kind === "punct" && this.source[start - 1] === ".")) {
          this.captureFunctionDefinition(start);
        }
        previous = { kind: "word", word };
        continue;
      }
      if (/[0-9]/.test(ch)) {
        this.pos += 1;
        while (this.pos < this.length && /[0-9A-Za-z_.]/.test(this.source[this.pos] ?? "")) {
          this.pos += 1;
        }
        previous = { kind: "value" };
        continue;
      }
      this.pos += 1;
      previous = { kind: "punct" };
    }
    const open = constFrames[constFrames.length - 1];
    if (open?.phase === "value" && open.name !== undefined && open.start !== undefined) {
      const raw = this.source.slice(open.start, this.pos).trim();
      if (raw !== "") {
        const list = this.constants.get(open.name) ?? [];
        list.push(raw);
        this.constants.set(open.name, list);
      }
    }
  }

  private captureFunctionDefinition(functionStart: number): void {
    const saved = this.pos;
    try {
      this.skipTrivia();
      if (this.source[this.pos] === "*") this.pos += 1;
      this.skipTrivia();
      if (!IDENT_START.test(this.source[this.pos] ?? "")) return;
      const nameStart = this.pos;
      this.pos += 1;
      while (this.pos < this.length && IDENT_PART.test(this.source[this.pos] ?? "")) {
        this.pos += 1;
      }
      const name = this.source.slice(nameStart, this.pos);
      this.skipTrivia();
      if (this.source[this.pos] === "<") {
        let angle = 0;
        while (this.pos < this.length) {
          const ch = this.source[this.pos] ?? "";
          if (ch === "<") angle += 1;
          else if (ch === ">") {
            angle -= 1;
            if (angle === 0) {
              this.pos += 1;
              break;
            }
          }
          this.pos += 1;
        }
        this.skipTrivia();
      }
      if (this.source[this.pos] !== "(") return;
      const paramsEnd = matchingClose(this.source, this.pos);
      if (paramsEnd < 0) return;
      this.pos = paramsEnd + 1;
      this.skipTrivia();
      while (this.pos < this.length) {
        const ch = this.source[this.pos] ?? "";
        if (ch === '"' || ch === "'") {
          this.pos = skipStringAt(this.source, this.pos);
          continue;
        }
        if (ch === "`") {
          this.pos = skipTemplateAt(this.source, this.pos);
          continue;
        }
        if (ch === "/" && this.source[this.pos + 1] === "/") {
          this.pos = skipLineComment(this.source, this.pos + 2);
          continue;
        }
        if (ch === "/" && this.source[this.pos + 1] === "*") {
          this.pos = skipBlockComment(this.source, this.pos + 2);
          continue;
        }
        if (ch === "{") {
          const bodyEnd = matchingClose(this.source, this.pos);
          if (bodyEnd < 0) return;
          // Keep the whole declaration (name, parameter list, return type and
          // body) so contracts can extract parameter names and audit calls.
          const body = this.source.slice(functionStart, bodyEnd + 1);
          const bodies = this.functionBodies.get(name) ?? [];
          bodies.push(body);
          this.functionBodies.set(name, bodies);
          return;
        }
        if (ch === ";") return;
        this.pos += 1;
      }
    } finally {
      this.pos = saved;
    }
  }

  private scanTypeAnnotationToAssign(): boolean {
    const start = this.pos;
    this.pos += 1;
    let angle = 0;
    let paren = 0;
    let bracket = 0;
    let brace = 0;
    while (this.pos < this.length) {
      this.skipTrivia();
      if (this.pos >= this.length) break;
      const ch = this.source[this.pos] ?? "";
      if (ch === '"' || ch === "'") {
        this.scanString();
        continue;
      }
      if (ch === "`") {
        this.scanTemplate(null);
        continue;
      }
      if (ch === "=") {
        const next = this.source[this.pos + 1];
        if (next === ">" || next === "=") {
          this.pos += 2;
          continue;
        }
        if (angle === 0 && paren === 0 && bracket === 0 && brace === 0) {
          return true;
        }
        this.pos += 1;
        continue;
      }
      if (ch === "<") angle += 1;
      else if (ch === ">" && angle > 0) angle -= 1;
      else if (ch === "(") paren += 1;
      else if (ch === ")") paren = Math.max(0, paren - 1);
      else if (ch === "[") bracket += 1;
      else if (ch === "]") bracket = Math.max(0, bracket - 1);
      else if (ch === "{") brace += 1;
      else if (ch === "}") {
        if (brace === 0) break;
        brace -= 1;
      } else if (
        (ch === ";" || ch === ",") &&
        angle === 0 &&
        paren === 0 &&
        bracket === 0 &&
        brace === 0
      ) {
        break;
      }
      this.pos += 1;
    }
    this.pos = start;
    return false;
  }

  private scanString(): string {
    const quote = this.source[this.pos] ?? '"';
    this.pos += 1;
    const start = this.pos;
    while (this.pos < this.length) {
      const ch = this.source[this.pos] ?? "";
      if (ch === "\\") {
        this.pos += 2;
        continue;
      }
      if (ch === quote) {
        const value = this.source.slice(start, this.pos);
        this.pos += 1;
        return value;
      }
      if (ch === "\n") return this.source.slice(start, this.pos);
      this.pos += 1;
    }
    return this.source.slice(start, this.pos);
  }

  private scanTemplate(collector: ChunkCollector | null): void {
    this.pos += 1;
    let chunkStart = this.pos;
    while (this.pos < this.length) {
      const ch = this.source[this.pos] ?? "";
      if (ch === "\\") {
        this.pos += 2;
        continue;
      }
      if (ch === "`") {
        const chunk = this.source.slice(chunkStart, this.pos);
        this.literals.push(chunk);
        collector?.chunks.push(chunk);
        this.pos += 1;
        return;
      }
      if (ch === "$" && this.source[this.pos + 1] === "{") {
        const chunk = this.source.slice(chunkStart, this.pos);
        this.literals.push(chunk);
        collector?.chunks.push(chunk);
        // Keep template chunks apart so static text cannot be glued into a
        // modifier by the dynamic part between them.
        collector?.chunks.push("\u0000");
        this.pos += 2;
        this.scanJs(true, collector);
        chunkStart = this.pos;
        continue;
      }
      this.pos += 1;
    }
    const chunk = this.source.slice(chunkStart, this.pos);
    this.literals.push(chunk);
    collector?.chunks.push(chunk);
  }

  private scanRegex(): void {
    this.pos += 1;
    let inClass = false;
    while (this.pos < this.length) {
      const ch = this.source[this.pos] ?? "";
      if (ch === "\\") {
        this.pos += 2;
        continue;
      }
      if (ch === "\n") return;
      if (ch === "[") inClass = true;
      else if (ch === "]") inClass = false;
      else if (ch === "/" && !inClass) {
        this.pos += 1;
        while (this.pos < this.length && /[a-z]/i.test(this.source[this.pos] ?? "")) {
          this.pos += 1;
        }
        return;
      }
      this.pos += 1;
    }
  }

  private tryParseJsxElement(): boolean {
    const snapshot = {
      pos: this.pos,
      elements: this.elements.length,
      literals: this.literals.length,
    };
    if (!this.parseJsxElement()) {
      this.pos = snapshot.pos;
      this.elements.length = snapshot.elements;
      this.literals.length = snapshot.literals;
      return false;
    }
    return true;
  }

  private parseJsxElement(): boolean {
    if (this.source[this.pos] !== "<") return false;
    const start = this.pos;
    const line = this.lineAt(start);
    this.pos += 1;
    if (this.source[this.pos] === ">") {
      this.pos += 1;
      return this.parseJsxChildren("", null);
    }
    if (!IDENT_START.test(this.source[this.pos] ?? "")) return false;
    const tagStart = this.pos;
    this.pos += 1;
    while (this.pos < this.length && TAG_NAME_PART.test(this.source[this.pos] ?? "")) {
      this.pos += 1;
    }
    const tag = this.source.slice(tagStart, this.pos);
    const attributes: ParsedAttribute[] = [];
    let selfClosing = false;
    while (true) {
      this.skipTrivia();
      if (this.pos >= this.length) return false;
      const ch = this.source[this.pos] ?? "";
      if (ch === ">") {
        this.pos += 1;
        break;
      }
      if (ch === "/" && this.source[this.pos + 1] === ">") {
        this.pos += 2;
        selfClosing = true;
        break;
      }
      if (ch === "{") {
        const exprStart = this.pos + 1;
        this.pos += 1;
        const collector: ChunkCollector = { chunks: [] };
        this.scanJs(true, collector);
        const spreadRaw = this.source.slice(exprStart, this.pos - 1);
        const trimmedSpread = spreadRaw.trimStart();
        attributes.push({
          name: "...",
          value: {
            kind: "expression",
            raw: trimmedSpread.startsWith("...") ? trimmedSpread.slice(3).trim() : spreadRaw,
            chunks: collector.chunks,
          },
        });
        continue;
      }
      if (!IDENT_START.test(ch)) return false;
      const nameStart = this.pos;
      this.pos += 1;
      while (this.pos < this.length && ATTR_NAME_PART.test(this.source[this.pos] ?? "")) {
        this.pos += 1;
      }
      const name = this.source.slice(nameStart, this.pos);
      this.skipTrivia();
      if (this.source[this.pos] === "=") {
        this.pos += 1;
        this.skipTrivia();
        const valueCh = this.source[this.pos];
        if (valueCh === '"' || valueCh === "'") {
          this.pos += 1;
          const valueStart = this.pos;
          while (this.pos < this.length && this.source[this.pos] !== valueCh) this.pos += 1;
          if (this.pos >= this.length) return false;
          const text = this.source.slice(valueStart, this.pos);
          this.pos += 1;
          this.literals.push(text);
          attributes.push({ name, value: { kind: "literal", text } });
        } else if (valueCh === "{") {
          const exprStart = this.pos + 1;
          this.pos += 1;
          const collector: ChunkCollector = { chunks: [] };
          this.scanJs(true, collector);
          attributes.push({
            name,
            value: {
              kind: "expression",
              raw: this.source.slice(exprStart, this.pos - 1),
              chunks: collector.chunks,
            },
          });
        } else {
          return false;
        }
      } else {
        attributes.push({ name, value: { kind: "none" } });
      }
    }
    if (selfClosing || VOID_ELEMENTS.has(tag)) {
      this.elements.push({ tag, attributes, line });
      return true;
    }
    return this.parseJsxChildren(tag, { tag, attributes, line });
  }

  private parseJsxChildren(
    tag: string,
    element: { tag: string; attributes: ParsedAttribute[]; line: number } | null,
  ): boolean {
    while (this.pos < this.length) {
      const ch = this.source[this.pos] ?? "";
      if (ch === "<") {
        if (this.source[this.pos + 1] === "/") {
          this.pos += 2;
          let closeTag = "";
          if (this.source[this.pos] === ">") {
            this.pos += 1;
          } else {
            if (!IDENT_START.test(this.source[this.pos] ?? "")) return false;
            const nameStart = this.pos;
            this.pos += 1;
            while (this.pos < this.length && TAG_NAME_PART.test(this.source[this.pos] ?? "")) {
              this.pos += 1;
            }
            closeTag = this.source.slice(nameStart, this.pos);
            this.skipTrivia();
            if (this.source[this.pos] !== ">") return false;
            this.pos += 1;
          }
          if (closeTag !== tag) return false;
          if (element !== null) this.elements.push(element);
          return true;
        }
        const before = this.pos;
        if (!this.tryParseJsxElement()) this.pos = before + 1;
        continue;
      }
      if (ch === "{") {
        this.pos += 1;
        this.scanJs(true, null);
        continue;
      }
      // JSX text is prose, not code: advance to the next tag or expression.
      this.pos += 1;
      while (this.pos < this.length) {
        const current = this.source[this.pos];
        if (current === "<" || current === "{") break;
        this.pos += 1;
      }
    }
    return false;
  }
}

function parseTsx(path: string, source: string): ParsedSource {
  return new TsxScanner(path, source).scan();
}

// ---------------------------------------------------------------------------
// Source file discovery

function walkFiles(dir: string, extension: string, skipDirectories: Set<string>): string[] {
  const files: string[] = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) {
      if (skipDirectories.has(entry.name)) continue;
      files.push(...walkFiles(full, extension, skipDirectories));
      continue;
    }
    if (!entry.isFile() || !entry.name.endsWith(extension)) continue;
    if (TEST_FILE.test(entry.name)) continue;
    files.push(full);
  }
  return files;
}

function relativeToSrc(file: string): string {
  return relative(srcRoot, file).split(sep).join("/");
}

const productionTsx: ParsedSource[] = walkFiles(srcRoot, ".tsx", TEST_DIRECTORIES)
  .map((file) => parseTsx(relativeToSrc(file), readFileSync(file, "utf8")))
  .sort((left, right) => (left.path < right.path ? -1 : left.path > right.path ? 1 : 0));

// ---------------------------------------------------------------------------
// Attribute helpers

function attributesNamed(element: ParsedElement, name: string): ParsedAttribute[] {
  return element.attributes.filter((attribute) => attribute.name === name);
}

function firstAttribute(element: ParsedElement, name: string): ParsedAttribute | undefined {
  return element.attributes.find((attribute) => attribute.name === name);
}

function isClassAttribute(name: string): boolean {
  return name === "class" || name === "className" || name === "classList" || name.endsWith("Class");
}

// The primitive button vocabulary owned by Button/IconButton (and the retired
// link button, whose shared replacement is Button variant="link").
function isRawButtonClass(token: string): boolean {
  return (
    token === "btn" ||
    token.startsWith("btn--") ||
    token === "icon-btn" ||
    token.startsWith("icon-btn--") ||
    token === "link-btn"
  );
}

function isPrimitiveImplementation(path: string): boolean {
  return PRIMITIVE_IMPLEMENTATIONS.some((directory) => path.startsWith(`${directory}/`));
}

// ---------------------------------------------------------------------------
// Rule checks

type Violation = string;

function where(file: ParsedSource, element: ParsedElement): string {
  return `${file.path}:${element.line}`;
}

// A bare `disabled` attribute or a literal `disabled={true}` proves the
// native control is not interactive; anything else stays outside an exception.
function disabledAttribute(element: ParsedElement): boolean {
  const attribute = firstAttribute(element, "disabled");
  if (attribute === undefined) return false;
  if (attribute.value.kind === "none") return true;
  if (attribute.value.kind === "literal") return attribute.value.text === "true";
  if (attribute.value.kind === "expression") {
    return stripJsComments(attribute.value.raw).trim() === "true";
  }
  return false;
}

const NATIVE_TAG = /^[a-z][a-z0-9-]*$/;
const BANNED_INPUT_TYPES = new Set(["checkbox", "radio", "search"]);

function isNativeElement(element: ParsedElement): boolean {
  return NATIVE_TAG.test(element.tag);
}

function isSpreadAttribute(attribute: ParsedAttribute): boolean {
  return attribute.name === "...";
}

function inputControlName(type: string): string {
  return type === "search" ? "SearchInput" : type === "radio" ? "Radio" : "Checkbox";
}

// The single Markdown exception: a disabled presentation checkbox, never a
// radio/search/other control and never another file.
function markdownTaskCheckbox(file: ParsedSource, element: ParsedElement): boolean {
  if (file.path !== MARKDOWN_PATH || element.tag !== "input") return false;
  if (element.attributes.some(isSpreadAttribute)) return false;
  const types = attributesNamed(element, "type");
  if (types.length !== 1) return false;
  const type = types[0];
  if (type?.value.kind !== "literal" || type.value.text !== "checkbox") return false;
  if (!disabledAttribute(element)) return false;
  const classes = attributesNamed(element, "class");
  if (classes.length > 0) {
    const classAttribute = classes[0];
    if (classAttribute?.value.kind !== "literal") return false;
    if (!classAttribute.value.text.split(/\s+/).includes(MARKDOWN_TASK_CLASS)) return false;
  }
  return true;
}

function spreadAllowed(file: ParsedSource, elementTag: string, raw: string): boolean {
  return expressionAllowed(SPREAD_ALLOWLIST, file.path, elementTag, canonicalExpression(raw));
}

function spreadObjectList(file: ParsedSource, raw: string): ResolvedObject[] {
  return resolveObjectEntries(raw, file);
}

function spreadStructureViolations(
  file: ParsedSource,
  element: ParsedElement,
  raw: string,
): Violation[] {
  if (spreadAllowed(file, element.tag, raw)) return [];
  const objects = spreadObjectList(file, raw);
  const normalized = normalizeExpression(raw);
  if (objects.length === 0) {
    return [
      `${where(file, element)} unknown spread {...${normalized}} cannot be statically resolved: list the attributes or allow it`,
    ];
  }
  const problems: string[] = [];
  for (const object of objects) {
    if (object.unknown) {
      problems.push(
        `${where(file, element)} spread {...${normalized}} contains an unresolved property that cannot be audited`,
      );
      break;
    }
  }
  for (const object of objects) {
    if (object.entries.some((entry) => entry.kind === "computed")) {
      problems.push(
        `${where(file, element)} spread {...${normalized}} contains a computed property that cannot be audited`,
      );
      break;
    }
  }
  return problems;
}

function inputTypeProblems(
  file: ParsedSource,
  element: ParsedElement,
  raw: string,
  allowMarkdown = false,
): string[] {
  if (allowMarkdown && markdownTaskCheckbox(file, element)) return [];
  if (
    expressionAllowed(
      DYNAMIC_INPUT_TYPE_ALLOWLIST,
      file.path,
      element.tag,
      canonicalExpression(raw),
    )
  ) {
    return [];
  }
  const resolved = resolveTypeValues(raw, file);
  const problems: string[] = [];
  for (const value of resolved.values) {
    if (value !== undefined && BANNED_INPUT_TYPES.has(value)) {
      problems.push(`raw <input type="${value}">: use ${inputControlName(value)}`);
    }
  }
  if (problems.length === 0 && resolved.unknown) {
    problems.push(
      "dynamic <input type> cannot be statically proven safe: use Checkbox/Radio/SearchInput for those types",
    );
  }
  return problems;
}

function roleProblems(file: ParsedSource, element: ParsedElement, raw: string): string[] {
  if (expressionAllowed(DYNAMIC_ROLE_ALLOWLIST, file.path, element.tag, canonicalExpression(raw))) {
    return [];
  }
  const resolved = resolveTypeValues(raw, file);
  const problems: string[] = [];
  if ([...resolved.values].includes("switch")) {
    problems.push(`raw role="switch": use Switch`);
  } else if (resolved.unknown && isNativeElement(element)) {
    problems.push(`dynamic role cannot be statically proven not to be "switch": use Switch`);
  }
  return problems;
}

function rawControlViolations(files: ParsedSource[]): Violation[] {
  const violations: Violation[] = [];
  for (const file of files) {
    const primitive = isPrimitiveImplementation(file.path);
    for (const element of file.elements) {
      if (element.tag === "details" && !primitive) {
        violations.push(`${where(file, element)} raw <details>: use Disclosure`);
      }
      for (const spread of element.attributes.filter(isSpreadAttribute)) {
        if (spread.value.kind !== "expression") continue;
        violations.push(...spreadStructureViolations(file, element, spread.value.raw));
      }
      if (!primitive) {
        if (element.tag === "input") {
          const types = attributesNamed(element, "type");
          let sawType = types.length > 0;
          for (const type of types) {
            if (type.value.kind === "literal") {
              if (BANNED_INPUT_TYPES.has(type.value.text) && !markdownTaskCheckbox(file, element)) {
                violations.push(
                  `${where(file, element)} raw <input type="${type.value.text}">: use ${inputControlName(type.value.text)}`,
                );
              }
            } else if (type.value.kind === "expression") {
              for (const problem of inputTypeProblems(file, element, type.value.raw, true)) {
                violations.push(`${where(file, element)} ${problem}`);
              }
            } else {
              violations.push(
                `${where(file, element)} dynamic <input type> cannot be statically proven safe: use Checkbox/Radio/SearchInput for those types`,
              );
            }
          }
          for (const spread of element.attributes.filter(isSpreadAttribute)) {
            if (spread.value.kind !== "expression") continue;
            for (const object of spreadObjectList(file, spread.value.raw)) {
              for (const entry of object.entries) {
                if (entry.kind !== "property" || entry.key !== "type") continue;
                sawType = true;
                for (const problem of inputTypeProblems(file, element, entry.value)) {
                  violations.push(`${where(file, element)} ${problem}`);
                }
              }
            }
          }
          if (!sawType) {
            violations.push(
              `${where(file, element)} raw <input> has no explicit type: add type="text" or use Input`,
            );
          }
        }
        for (const role of attributesNamed(element, "role")) {
          if (role.value.kind === "literal") {
            if (role.value.text === "switch") {
              violations.push(`${where(file, element)} raw role="switch": use Switch`);
            }
          } else if (role.value.kind === "expression") {
            for (const problem of roleProblems(file, element, role.value.raw)) {
              violations.push(`${where(file, element)} ${problem}`);
            }
          } else if (isNativeElement(element)) {
            violations.push(
              `${where(file, element)} dynamic role cannot be statically proven not to be "switch": use Switch`,
            );
          }
        }
        for (const spread of element.attributes.filter(isSpreadAttribute)) {
          if (spread.value.kind !== "expression") continue;
          for (const object of spreadObjectList(file, spread.value.raw)) {
            for (const entry of object.entries) {
              if (entry.kind === "computed" || entry.key !== "role") continue;
              for (const problem of roleProblems(file, element, entry.value)) {
                violations.push(`${where(file, element)} ${problem}`);
              }
            }
          }
        }
      }
    }
  }
  return violations;
}

function tokensFromStrings(values: string[]): string[] {
  return values
    .flatMap((value) => value.split(/\s+/))
    .map((token) => token.replaceAll(UNKNOWN_TEXT, ""))
    .filter((token) => token !== "");
}

function classTokenViolations(
  file: ParsedSource,
  element: ParsedElement,
  attributeName: string,
  tokens: string[],
): Violation[] {
  const violations: Violation[] = [];
  for (const token of new Set(tokens)) {
    if (!isRawButtonClass(token)) continue;
    violations.push(
      `${where(file, element)} raw button class "${token}" in ${attributeName}: use Button or IconButton`,
    );
  }
  return violations;
}

function classExpressionViolations(
  file: ParsedSource,
  element: ParsedElement,
  attributeName: string,
  raw: string,
  directTokens: string[],
): Violation[] {
  const violations: Violation[] = [];
  if (
    isNativeElement(element) &&
    !expressionAllowed(
      NATIVE_CLASS_PROP_FORWARDING_ALLOWLIST,
      file.path,
      element.tag,
      canonicalExpression(raw),
    ) &&
    usesClassPropForwarding(raw, file)
  ) {
    violations.push(
      `${where(file, element)} native <${element.tag}> class must not forward a class prop: pass the literal at this site or add a reviewed native-wrapper exception`,
    );
  }
  // Primitive implementations own raw native controls and their class
  // vocabulary; only the native class-prop forwarding check above applies to
  // their bare expressions. Every existing forwarding point is listed in the
  // tag + expression exceptions.
  if (isPrimitiveImplementation(file.path)) return violations;
  if (classExpressionAllowed(file.path, element.tag, canonicalExpression(raw))) {
    violations.push(...auditClassExpressionCalls(file, element, raw));
  }
  if (attributeName === "classList") {
    const result = collectClassListKeys(raw, file, element.tag);
    for (const problem of result.problems) {
      violations.push(`${where(file, element)} classList ${problem}`);
    }
    violations.push(...classTokenViolations(file, element, attributeName, result.keys));
    return violations;
  }
  const result = collectClassStrings(raw, file, element.tag);
  const tokens = [...directTokens, ...tokensFromStrings(result.values)];
  violations.push(...classTokenViolations(file, element, attributeName, tokens));
  if (!result.resolved) {
    violations.push(
      `${where(file, element)} class expression "${canonicalExpression(raw)}" cannot be statically resolved: use a constant literal or an allowed helper`,
    );
  }
  return violations;
}

function rawButtonClassViolations(files: ParsedSource[]): Violation[] {
  const violations: Violation[] = [];
  for (const file of files) {
    const primitive = isPrimitiveImplementation(file.path);
    for (const element of file.elements) {
      for (const attribute of element.attributes) {
        if (isSpreadAttribute(attribute)) {
          if (attribute.value.kind !== "expression") continue;
          for (const object of spreadObjectList(file, attribute.value.raw)) {
            for (const entry of object.entries) {
              if (entry.kind !== "property" || !isClassAttribute(entry.key)) continue;
              violations.push(
                ...classExpressionViolations(file, element, entry.key, entry.value, []),
              );
            }
          }
          continue;
        }
        if (!isClassAttribute(attribute.name)) continue;
        if (attribute.value.kind === "literal") {
          if (!primitive) {
            violations.push(
              ...classTokenViolations(
                file,
                element,
                attribute.name,
                attribute.value.text.split(/\s+/).filter(Boolean),
              ),
            );
          }
          continue;
        }
        if (attribute.value.kind !== "expression") continue;
        const directTokens =
          attribute.name === "classList"
            ? []
            : tokensFromStrings(attribute.value.chunks.join(" ").split(/\s+/));
        violations.push(
          ...classExpressionViolations(
            file,
            element,
            attribute.name,
            attribute.value.raw,
            directTokens,
          ),
        );
      }
    }
  }
  violations.push(...classHelperContractViolations(files));
  return violations;
}

function styleViolations(files: ParsedSource[]): Violation[] {
  const violations: Violation[] = [];
  for (const file of files) {
    for (const element of file.elements) {
      for (const attribute of attributesNamed(element, "style")) {
        if (attribute.value.kind === "literal") {
          violations.push(
            `${where(file, element)} static inline style="${attribute.value.text}": use a class or token`,
          );
          continue;
        }
        if (attribute.value.kind !== "expression") continue;
        for (const problem of analyzeStyleExpression(attribute.value.raw, file, element.tag)) {
          violations.push(`${where(file, element)} inline style ${problem}`);
        }
      }
      for (const spread of element.attributes.filter(isSpreadAttribute)) {
        if (spread.value.kind !== "expression") continue;
        for (const object of spreadObjectList(file, spread.value.raw)) {
          for (const entry of object.entries) {
            if (entry.kind !== "property" || entry.key !== "style") continue;
            for (const problem of analyzeStyleExpression(entry.value, file, element.tag)) {
              violations.push(`${where(file, element)} inline style ${problem}`);
            }
          }
        }
      }
    }
  }
  violations.push(...styleHelperContractViolations(files));
  return violations;
}

function recordModifierValues(
  values: Iterable<string>,
  path: string,
  used: Map<string, string[]>,
): void {
  for (const value of values) {
    for (const segment of value.split(UNKNOWN_TEXT)) {
      for (const rawToken of segment.split(/\s+/)) {
        const token = rawToken.trim();
        if (token === "") continue;
        for (const match of token.matchAll(MODIFIER)) {
          const modifier = match[1];
          if (modifier === undefined) continue;
          const where = used.get(modifier) ?? [];
          where.push(path);
          used.set(modifier, where);
        }
      }
    }
  }
}

function collectModifierExpression(
  raw: string,
  file: ParsedSource,
  targetTag: string | null,
  seenHelpers: Set<string>,
  used: Map<string, string[]>,
): void {
  const values = collectClassStrings(raw, file, targetTag, new Set(), true).values;
  recordModifierValues(values, file.path, used);
  for (const call of callsInText(raw)) {
    for (const arg of call.args) {
      const argValues = collectClassStrings(arg, file, targetTag, new Set(), true).values;
      recordModifierValues(argValues, file.path, used);
    }
    for (const helper of resolveClassCallTargets(file, call)) {
      if (seenHelpers.has(helper.name)) continue;
      seenHelpers.add(helper.name);
      for (const definition of helper.definitions) {
        for (const expression of helperClassProducingExpressions(definition)) {
          collectModifierExpression(expression, file, targetTag, seenHelpers, used);
        }
      }
    }
  }
}

function collectModifierClassList(
  raw: string,
  file: ParsedSource,
  targetTag: string | null,
  seenHelpers: Set<string>,
  used: Map<string, string[]>,
): void {
  const result = collectClassListKeys(raw, file, targetTag, new Set(), true);
  recordModifierValues(result.keys, file.path, used);
  recordModifierValues(result.values, file.path, used);
  collectModifierExpression(raw, file, targetTag, seenHelpers, used);
}

function modifierViolations(files: ParsedSource[]): Violation[] {
  const defined = new Set<string>();
  for (const sheet of readAllSheets()) {
    sheet.root.walkRules((rule) => {
      for (const match of rule.selector.matchAll(MODIFIER)) {
        const modifier = match[1];
        if (modifier !== undefined) defined.add(modifier);
      }
    });
  }
  const used = new Map<string, string[]>();
  for (const file of files) {
    for (const literal of file.literals) {
      for (const match of literal.matchAll(MODIFIER)) {
        const modifier = match[1];
        if (modifier === undefined) continue;
        const where = used.get(modifier) ?? [];
        where.push(file.path);
        used.set(modifier, where);
      }
    }
    const seenHelpers = new Set<string>();
    for (const element of file.elements) {
      for (const attribute of element.attributes) {
        if (isSpreadAttribute(attribute)) {
          if (attribute.value.kind !== "expression") continue;
          for (const object of spreadObjectList(file, attribute.value.raw)) {
            for (const entry of object.entries) {
              if (entry.kind !== "property" || !isClassAttribute(entry.key)) continue;
              if (entry.key === "classList") {
                collectModifierClassList(entry.value, file, element.tag, seenHelpers, used);
              } else {
                collectModifierExpression(entry.value, file, element.tag, seenHelpers, used);
              }
            }
          }
          continue;
        }
        if (!isClassAttribute(attribute.name)) continue;
        if (attribute.name === "classList") {
          if (attribute.value.kind === "expression") {
            collectModifierClassList(attribute.value.raw, file, element.tag, seenHelpers, used);
          } else if (attribute.value.kind === "literal") {
            recordModifierValues([attribute.value.text], file.path, used);
          }
          continue;
        }
        if (attribute.value.kind === "expression") {
          collectModifierExpression(attribute.value.raw, file, element.tag, seenHelpers, used);
        } else if (attribute.value.kind === "literal") {
          recordModifierValues([attribute.value.text], file.path, used);
        }
      }
    }
  }
  return [...used.entries()]
    .filter(([modifier]) => !defined.has(modifier))
    .map(([modifier, paths]) => `${modifier} (${[...new Set(paths)].join(", ")})`);
}

function domainImportViolations(sourcePath: string, parsed: ParsedSource): Violation[] {
  const violations: Violation[] = [];
  const file = resolve(srcRoot, sourcePath);
  // Import specifiers and dynamic import arguments are string literals; a
  // non-import literal that names a domain path fails closed too.
  for (const literal of parsed.literals) {
    if (literal.startsWith("@/")) {
      if (
        DOMAIN_IMPORT_PREFIXES.some(
          (prefix) => literal === prefix || literal.startsWith(`${prefix}/`),
        )
      ) {
        violations.push(`${sourcePath} imports ${literal}`);
      }
      continue;
    }
    if (!literal.startsWith(".")) continue;
    const resolved = relative(srcRoot, resolve(file, "..", literal))
      .split(sep)
      .join("/");
    if (
      DOMAIN_IMPORT_PREFIXES.some((prefix) => {
        const base = prefix.replace("@/", "").replace(/\/$/, "");
        return resolved === base || resolved.startsWith(`${base}/`);
      })
    ) {
      violations.push(`${sourcePath} imports ${literal}`);
    }
  }
  return violations;
}

function genericPrimitiveImportViolations(): Violation[] {
  const violations: Violation[] = [];
  for (const primitive of GENERAL_PRIMITIVES) {
    const directory = resolve(srcRoot, "shared/ui", primitive);
    const files = [
      ...walkFiles(directory, ".tsx", TEST_DIRECTORIES),
      ...walkFiles(directory, ".ts", TEST_DIRECTORIES),
    ];
    for (const file of files) {
      const source = readFileSync(file, "utf8");
      const path = relativeToSrc(file);
      violations.push(...domainImportViolations(path, parseTsx(path, source)));
    }
  }
  return violations;
}

// ---------------------------------------------------------------------------
// Inline style analysis

const STATIC_STRING = /^(?:"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*')$/;
const STATIC_TEMPLATE = /^`(?:[^`\\$]|\\.|\$(?!\{))*`$/;
const STATIC_NUMBER = /^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?$/;

function skipStringAt(text: string, index: number): number {
  const quote = text[index] ?? '"';
  index += 1;
  while (index < text.length) {
    const ch = text[index] ?? "";
    if (ch === "\\") {
      index += 2;
      continue;
    }
    if (ch === quote) return index + 1;
    if (ch === "\n") return index;
    index += 1;
  }
  return index;
}

function skipLineComment(text: string, index: number): number {
  while (index < text.length && text[index] !== "\n") index += 1;
  return index;
}

function skipBlockComment(text: string, index: number): number {
  const end = text.indexOf("*/", index);
  return end === -1 ? text.length : end + 2;
}

function skipBracedExpressionAt(text: string, index: number): number {
  let depth = 0;
  while (index < text.length) {
    const ch = text[index] ?? "";
    if (ch === '"' || ch === "'") {
      index = skipStringAt(text, index);
      continue;
    }
    if (ch === "`") {
      index = skipTemplateAt(text, index);
      continue;
    }
    if (ch === "/" && text[index + 1] === "/") {
      index = skipLineComment(text, index + 2);
      continue;
    }
    if (ch === "/" && text[index + 1] === "*") {
      index = skipBlockComment(text, index + 2);
      continue;
    }
    if (ch === "{") depth += 1;
    else if (ch === "}") {
      depth -= 1;
      if (depth === 0) return index + 1;
    }
    index += 1;
  }
  return index;
}

function skipTemplateAt(text: string, index: number): number {
  index += 1;
  while (index < text.length) {
    const ch = text[index] ?? "";
    if (ch === "\\") {
      index += 2;
      continue;
    }
    if (ch === "`") return index + 1;
    if (ch === "$" && text[index + 1] === "{") {
      index = skipBracedExpressionAt(text, index + 1);
      continue;
    }
    index += 1;
  }
  return index;
}

function stripJsComments(text: string): string {
  let result = "";
  let index = 0;
  while (index < text.length) {
    const ch = text[index] ?? "";
    if (ch === '"' || ch === "'") {
      const end = skipStringAt(text, index);
      result += text.slice(index, end);
      index = end;
      continue;
    }
    if (ch === "`") {
      const end = skipTemplateAt(text, index);
      result += text.slice(index, end);
      index = end;
      continue;
    }
    if (ch === "/" && text[index + 1] === "/") {
      index = skipLineComment(text, index + 2);
      result += " ";
      continue;
    }
    if (ch === "/" && text[index + 1] === "*") {
      index = skipBlockComment(text, index + 2);
      result += " ";
      continue;
    }
    result += ch;
    index += 1;
  }
  return result;
}

type TopLevelChar = { ch: string; index: number };

function topLevelChars(text: string): TopLevelChar[] {
  const result: TopLevelChar[] = [];
  let paren = 0;
  let bracket = 0;
  let brace = 0;
  let index = 0;
  while (index < text.length) {
    const ch = text[index] ?? "";
    if (ch === '"' || ch === "'") {
      index = skipStringAt(text, index);
      continue;
    }
    if (ch === "`") {
      index = skipTemplateAt(text, index);
      continue;
    }
    if (ch === "/" && text[index + 1] === "/") {
      index = skipLineComment(text, index + 2);
      continue;
    }
    if (ch === "/" && text[index + 1] === "*") {
      index = skipBlockComment(text, index + 2);
      continue;
    }
    if (ch === "(") {
      if (paren === 0 && bracket === 0 && brace === 0) result.push({ ch, index });
      paren += 1;
      index += 1;
      continue;
    }
    if (ch === ")") {
      paren = Math.max(0, paren - 1);
      index += 1;
      continue;
    }
    if (ch === "[") {
      if (paren === 0 && bracket === 0 && brace === 0) result.push({ ch, index });
      bracket += 1;
      index += 1;
      continue;
    }
    if (ch === "]") {
      bracket = Math.max(0, bracket - 1);
      index += 1;
      continue;
    }
    if (ch === "{") {
      if (paren === 0 && bracket === 0 && brace === 0) result.push({ ch, index });
      brace += 1;
      index += 1;
      continue;
    }
    if (ch === "}") {
      brace = Math.max(0, brace - 1);
      index += 1;
      continue;
    }
    if (paren === 0 && bracket === 0 && brace === 0) result.push({ ch, index });
    index += 1;
  }
  return result;
}

function stripWrappingParens(text: string): string {
  let current = text.trim();
  while (current.startsWith("(") && current.endsWith(")")) {
    let depth = 0;
    let closesAtEnd = false;
    let index = 0;
    while (index < current.length) {
      const ch = current[index] ?? "";
      if (ch === '"' || ch === "'") {
        index = skipStringAt(current, index);
        continue;
      }
      if (ch === "`") {
        index = skipTemplateAt(current, index);
        continue;
      }
      if (ch === "(") depth += 1;
      else if (ch === ")") {
        depth -= 1;
        if (depth === 0) {
          closesAtEnd = index === current.length - 1;
          break;
        }
      }
      index += 1;
    }
    if (!closesAtEnd) break;
    current = current.slice(1, -1).trim();
  }
  return current;
}

function objectLiteralBody(text: string): string | null {
  if (!text.startsWith("{")) return null;
  const end = skipBracedExpressionAt(text, 0);
  if (end !== text.length) return null;
  return text.slice(1, -1);
}

function splitTopLevel(text: string, separator: string): string[] {
  const chars = topLevelChars(text);
  const pieces: string[] = [];
  let start = 0;
  for (const entry of chars) {
    if (entry.ch !== separator) continue;
    pieces.push(text.slice(start, entry.index));
    start = entry.index + 1;
  }
  pieces.push(text.slice(start));
  return pieces;
}

function splitConditional(
  text: string,
): { condition: string; consequent: string; alternate: string } | null {
  const chars = topLevelChars(text);
  const question = chars.find(
    (entry) => entry.ch === "?" && text[entry.index + 1] !== "." && text[entry.index + 1] !== "?",
  );
  if (question === undefined) return null;
  let ternary = 1;
  for (const entry of chars) {
    if (entry.index <= question.index) continue;
    if (entry.ch === "?" && text[entry.index + 1] !== "." && text[entry.index + 1] !== "?") {
      ternary += 1;
      continue;
    }
    if (entry.ch === ":") {
      ternary -= 1;
      if (ternary === 0) {
        return {
          condition: text.slice(0, question.index),
          consequent: text.slice(question.index + 1, entry.index),
          alternate: text.slice(entry.index + 1),
        };
      }
    }
  }
  return null;
}

// ---------------------------------------------------------------------------
// Same-file constants and expression resolution

const UNKNOWN_TEXT = "\u0000";
// A component's class prop is set by its caller, where the caller's class
// expression is audited at its own JSX site. Forwarding it verbatim is the one
// dynamic class source allowed without a per-file entry.
const PROP_FORWARDED_CLASS = /^props\??\.(?:class|className|[A-Za-z_$][\w$]*Class)$/;
const PROP_FORWARDED_CLASS_BRACKET =
  /^props(?:\?\.)?\[\s*["'](?:class|className|[A-Za-z_$][\w$]*Class)["']\s*\]$/;

function isPropForwardedClass(text: string): boolean {
  return PROP_FORWARDED_CLASS.test(text) || PROP_FORWARDED_CLASS_BRACKET.test(text);
}
type ExpressionAllow = {
  // Exact JSX target tags. Native tags are lowercase; components keep their
  // capitalized component name, so a file-level allow for a shared wrapper
  // cannot be reused on a raw <button> in the same file.
  tags: readonly string[];
  expression: RegExp;
  reason: string;
  // Local helper functions whose implementations are audited separately by
  // helperContractViolations; a call-site allow never trusts just the name.
  helperNames?: readonly string[];
};

// Reviewed production exceptions that cannot be expressed as static values.
// Every entry names the file, the exact target tags, and the exact expression.
// A new expression or a new target tag in the same file still fails closed.
const CLASS_EXPRESSION_ALLOWLIST: Readonly<Record<string, readonly ExpressionAllow[]>> = {
  "pages/chat/ui/ActivityCard.tsx": [
    {
      tags: ["div", "Button"],
      expression: /^rowClass\(\)$/,
      helperNames: ["rowClass"],
      reason:
        "local row class builder: static activity__row classes plus status flags; forwards no primitive class",
    },
  ],
  "pages/chat/ui/ComputerPanel.tsx": [
    {
      tags: ["span"],
      expression: /^targetDot\((?:target|target\(\))\)$/,
      helperNames: ["targetDot"],
      reason: "local target status-dot class builder: static computer__status-dot classes only",
    },
    {
      tags: ["span"],
      expression: /^targetStateClass\(target\(\)\)$/,
      helperNames: ["targetStateClass"],
      reason: "local target state class builder: static state-text classes only",
    },
  ],
  "pages/chat/ui/ScreenPanel.tsx": [
    {
      tags: ["div"],
      expression: /^viewportClass\(\)$/,
      helperNames: ["viewportClass"],
      reason: "local viewport class builder: static screen__viewport classes only",
    },
  ],
  "pages/chat/ui/chat/MessageTimeline.tsx": [
    {
      tags: ["div"],
      expression: /^rowClass\(\)$/,
      helperNames: ["rowClass"],
      reason: "local timeline row class builder: static chat-row classes only",
    },
  ],
  "shared/ui/AnswerCards/CredentialCard.tsx": [
    {
      tags: ["span"],
      expression: /^outcomeClass\(\)$/,
      helperNames: ["outcomeClass"],
      reason: "local credential outcome class builder: static credential__status classes only",
    },
  ],
  "shared/ui/BotAvatar/BotAvatar.tsx": [
    {
      tags: ["div"],
      expression: /^classes\(\)$/,
      helperNames: ["classes"],
      reason:
        "local avatar class builder: static bav/bav--* classes plus the caller's class prop (native forwarding exception below)",
    },
  ],
  "shared/ui/Brand/Brand.tsx": [
    {
      tags: ["span", "a"],
      expression: /^className\(\)$/,
      helperNames: ["className"],
      reason: "local brand class builder: brand and brand--compact only",
    },
  ],
  "shared/ui/DialogShell/DialogShell.tsx": [
    {
      tags: ["div", "form"],
      expression: /^bodyClasses\(\)$/,
      helperNames: ["bodyClasses"],
      reason:
        "local dialog body class builder: dialog__body plus the caller's bodyClass prop (native forwarding exception below)",
    },
  ],
  "shared/ui/Field/Field.tsx": [
    {
      tags: ["input"],
      expression: /^inputClass\(props\.size, props\.class\)$/,
      helperNames: ["inputClass"],
      reason:
        "local input class builder: static input/input--sm classes plus the caller's class prop (native forwarding exception below)",
    },
  ],
  "shared/ui/Markdown/Markdown.tsx": [
    {
      tags: ["h2", "h3", "h4", "h5", "h6"],
      expression: /^className\(\)$/,
      helperNames: ["className"],
      reason: "local heading class builder: md-heading/md-heading--* classes only",
    },
  ],
  "shared/ui/Menu/MenuItem.tsx": [
    {
      tags: ["button", "a"],
      expression: /^className\(\)$/,
      helperNames: ["className"],
      reason:
        "local menu item class builder: action-menu__item classes plus the caller's class prop (native forwarding exception below)",
    },
  ],
  "shared/ui/ProviderMark/ProviderMark.tsx": [
    {
      tags: ["span"],
      expression: /^classes\(\)$/,
      helperNames: ["classes"],
      reason: "local provider mark class builder: provider-mark classes only",
    },
  ],
  "shared/ui/SubpageHeader/SubpageHeader.tsx": [
    {
      tags: ["header"],
      expression: /^classes\(\)$/,
      helperNames: ["classes"],
      reason:
        "local subpage header class builder: static subpage-head classes plus caller class prop (native forwarding exception below)",
    },
    {
      tags: ["IconButton"],
      expression: /^backClasses\(\)$/,
      helperNames: ["backClasses"],
      reason:
        "local back button class builder: static page__back/subpage-head__back plus caller backClass prop",
    },
    {
      tags: ["h2"],
      expression: /^titleClasses\(\)$/,
      helperNames: ["titleClasses"],
      reason:
        "local subpage title class builder: static subpage-head__title plus caller titleClass prop (native forwarding exception below)",
    },
    {
      tags: ["div"],
      expression: /^actionClasses\(\)$/,
      helperNames: ["actionClasses"],
      reason:
        "local subpage action class builder: static subpage-head__action plus caller actionClass prop (native forwarding exception below)",
    },
  ],
};
// Dynamic class fragments. Every interpolation is runtime data (a status,
// size, colour, or state member), so each existing production site is
// listed with its exact file, target tag, and expression. The static base
// classes are still audited separately via the scanner chunks.
const CLASS_FRAGMENT_ALLOWLIST: Readonly<Record<string, readonly ExpressionAllow[]>> = {
  "app/App.tsx": [
    {
      tags: ["div"],
      expression:
        /^`\$\{shellClass\(\)\}\$\{ view\(\) === "board" && boardTask\(\) !== null && !isMobile\(\) \? " app--board-docked" : "" \}`$/,
      reason:
        "shellClass() builds the audited shell layout classes; the only other literal is app--board-docked when the board task is docked on a non-mobile view",
    },
  ],
  "app/shell/Groups.tsx": [
    {
      tags: ["span"],
      expression: /^`roster__state roster__state--\$\{state\(\)\}`$/,
      reason:
        "runtime status/state/size/colour modifier appended to audited static base class(es); only this exact file + tag + expression is allowed",
    },
  ],
  "app/shell/PaneResizer.tsx": [
    {
      tags: ["div"],
      expression:
        /^`pane-resizer pane-resizer--\$\{props\.side\}\$\{dragging\(\) \? " is-dragging" : ""\}`$/,
      reason:
        "runtime status/state/size/colour modifier appended to audited static base class(es); only this exact file + tag + expression is allowed",
    },
  ],
  "app/shell/Roster.tsx": [
    {
      tags: ["span"],
      expression: /^`roster__state roster__state--\$\{state\(\)\.mark\}`$/,
      reason:
        "runtime status/state/size/colour modifier appended to audited static base class(es); only this exact file + tag + expression is allowed",
    },
  ],
  "pages/chat/ui/ActivityCard.tsx": [
    {
      tags: ["span"],
      expression: /^`activity__mark activity__mark--\$\{markClass\(status\(\)\)\}`$/,
      reason:
        "runtime status/state/size/colour modifier appended to audited static base class(es); only this exact file + tag + expression is allowed",
    },
    {
      tags: ["span"],
      expression:
        /^`activity__mark activity__mark--\$\{status\(\) === "stopped" \? "stopped" : status\(\)\}`$/,
      reason:
        "runtime status/state/size/colour modifier appended to audited static base class(es); only this exact file + tag + expression is allowed",
    },
    {
      tags: ["li"],
      expression:
        /^`activity__plan-entry activity__plan-entry--\$\{planEntryClass\( entry\.state, props\.activity\.completed === true, \)\}`$/,
      reason:
        "runtime status/state/size/colour modifier appended to audited static base class(es); only this exact file + tag + expression is allowed",
    },
  ],
  "pages/chat/ui/AutomationsPage.tsx": [
    {
      tags: ["span"],
      expression: /^`automations-page__state automations-page__state--\$\{state\(\)\.kind\}`$/,
      reason:
        "runtime status/state/size/colour modifier appended to audited static base class(es); only this exact file + tag + expression is allowed",
    },
  ],
  "pages/chat/ui/BotStandingWork.tsx": [
    {
      tags: ["span"],
      expression:
        /^`standing-work__outcome standing-work__outcome--\$\{outcome\(\)\.kind\} badge`$/,
      reason:
        "runtime status/state/size/colour modifier appended to audited static base class(es); only this exact file + tag + expression is allowed",
    },
    {
      tags: ["span"],
      expression:
        /^`standing-work__status standing-work__status--\$\{statusOf\(props\.work\)\.kind\} badge`$/,
      reason:
        "runtime status/state/size/colour modifier appended to audited static base class(es); only this exact file + tag + expression is allowed",
    },
  ],
  "pages/chat/ui/ComputerPanel.tsx": [
    {
      tags: ["li"],
      expression: /^`computer__plan-entry computer__plan-entry--\$\{entry\.state\}`$/,
      reason:
        "runtime status/state/size/colour modifier appended to audited static base class(es); only this exact file + tag + expression is allowed",
    },
  ],
  "pages/chat/ui/RunDetailsView.tsx": [
    {
      tags: ["span"],
      expression: /^`run-details__status \$\{statusClass\(\)\}`$/,
      reason:
        "runtime status/state/size/colour modifier appended to audited static base class(es); only this exact file + tag + expression is allowed",
    },
  ],
  "pages/chat/ui/SidebarSchedule.tsx": [
    {
      tags: ["span"],
      expression: /^`computer__schedule-next computer__schedule-next--\$\{state\(\)\}`$/,
      reason:
        "runtime status/state/size/colour modifier appended to audited static base class(es); only this exact file + tag + expression is allowed",
    },
  ],
  "pages/chat/ui/ThreadView.tsx": [
    {
      tags: ["span"],
      expression: /^`thread-view__status thread-view__status--\$\{statusTone\(\)\}`$/,
      reason:
        "runtime status/state/size/colour modifier appended to audited static base class(es); only this exact file + tag + expression is allowed",
    },
  ],
  "pages/chat/ui/botPanel/ActivityTab.tsx": [
    {
      tags: ["span"],
      expression: /^`bot-status bot-status--\$\{props\.status\(\)\}`$/,
      reason:
        "runtime status/state/size/colour modifier appended to audited static base class(es); only this exact file + tag + expression is allowed",
    },
    {
      tags: ["li"],
      expression: /^`bot-plan__entry bot-plan__entry--\$\{entry\.state\}`$/,
      reason:
        "runtime status/state/size/colour modifier appended to audited static base class(es); only this exact file + tag + expression is allowed",
    },
    {
      tags: ["span"],
      expression: /^`bot-recent-runs__dot bot-status--\$\{statusClass\(entry\.status\)\}`$/,
      reason:
        "runtime status/state/size/colour modifier appended to audited static base class(es); only this exact file + tag + expression is allowed",
    },
    {
      tags: ["span"],
      expression:
        /^`bot-recent-runs__status bot-recent-runs__status--\$\{statusClass\(entry\.status\)\}`$/,
      reason:
        "runtime status/state/size/colour modifier appended to audited static base class(es); only this exact file + tag + expression is allowed",
    },
  ],
  "pages/chat/ui/botPanel/RulesTab.tsx": [
    {
      tags: ["span"],
      expression: /^`chip chip--\$\{rule\.effect\}`$/,
      reason:
        "runtime status/state/size/colour modifier appended to audited static base class(es); only this exact file + tag + expression is allowed",
    },
  ],
  "pages/settings/ui/settings/ApprovalsSection.tsx": [
    {
      tags: ["span"],
      expression: /^`chip chip--\$\{rule\.effect\}`$/,
      reason:
        "runtime status/state/size/colour modifier appended to audited static base class(es); only this exact file + tag + expression is allowed",
    },
  ],
  "pages/settings/ui/settings/ComputersSection.tsx": [
    {
      tags: ["span"],
      expression: /^`computer-mcp__state is-\$\{server\.state\}`$/,
      reason:
        "runtime status/state/size/colour modifier appended to audited static base class(es); only this exact file + tag + expression is allowed",
    },
    {
      tags: ["span"],
      expression: /^`computer-state is-\$\{statusTone\(computer\)\}`$/,
      reason:
        "runtime status/state/size/colour modifier appended to audited static base class(es); only this exact file + tag + expression is allowed",
    },
  ],
  "pages/settings/ui/settings/UsageSection.tsx": [
    {
      tags: ["span"],
      expression: /^`usage-daily__swatch usage-daily__swatch--\$\{item\.swatch\}`$/,
      reason:
        "runtime status/state/size/colour modifier appended to audited static base class(es); only this exact file + tag + expression is allowed",
    },
  ],
  "shared/ui/Badge/Badge.tsx": [
    {
      tags: ["span"],
      expression:
        /^\["badge", tone\(\) !== "neutral" \? `badge--\$\{tone\(\)\}` : "", props\.class \?\? ""\] \.filter\(Boolean\) \.join\(" "\)$/,
      reason:
        "shared UI wrapper: audited static base classes plus the caller's class prop; only this exact runtime modifier suffix is allowed",
    },
  ],
  "shared/ui/Banner/Banner.tsx": [
    {
      tags: ["div"],
      expression:
        /^\["banner", `banner--\$\{tone\(\)\}`, props\.class \?\? ""\]\.filter\(Boolean\)\.join\(" "\)$/,
      reason:
        "shared UI wrapper: audited static base classes plus the caller's class prop; only this exact runtime modifier suffix is allowed",
    },
  ],
  "shared/ui/BotAvatar/engines/cats/CatAvatar.tsx": [
    {
      tags: ["div"],
      expression: /^`bav__art bav__art--cat bav__art--cat-\$\{props\.series\.toLowerCase\(\)\}`$/,
      reason:
        "runtime status/state/size/colour modifier appended to audited static base class(es); only this exact file + tag + expression is allowed",
    },
  ],
  "shared/ui/BotAvatar/engines/cats/CatControls.tsx": [
    {
      tags: ["span"],
      expression:
        /^`bpe__shape-icon bpe__shape-icon--cat\$\{props\.colour \? ` bav-c--\$\{props\.colour\}` : ""\}`$/,
      reason:
        "runtime status/state/size/colour modifier appended to audited static base class(es); only this exact file + tag + expression is allowed",
    },
  ],
  "shared/ui/BotAvatar/engines/grokbot/GrokbotControls.tsx": [
    {
      tags: ["span"],
      expression: /^`bpe__shape-icon bav-c--\$\{props\.picture\.colour\}`$/,
      reason:
        "runtime status/state/size/colour modifier appended to audited static base class(es); only this exact file + tag + expression is allowed",
    },
  ],
  "shared/ui/DialogShell/DialogShell.tsx": [
    {
      tags: ["div"],
      expression:
        /^\[ "dialog", `dialog--\$\{props\.size \?\? "md"\}`, props\.expandable && expanded\(\) \? "dialog--expanded" : "", props\.class \?\? "", \] \.filter\(Boolean\) \.join\(" "\)$/,
      reason:
        "shared UI wrapper: audited static base classes plus the caller's class prop; only this exact runtime modifier suffix is allowed",
    },
  ],
  "shared/ui/EmptyState/EmptyState.tsx": [
    {
      tags: ["div"],
      expression:
        /^\[ "empty-state", size\(\) !== "md" \? `empty-state--\$\{size\(\)\}` : "", props\.align === "start" \? "empty-state--start" : "", props\.class \?\? "", \] \.filter\(Boolean\) \.join\(" "\)$/,
      reason:
        "shared UI wrapper: audited static base classes plus the caller's class prop; only this exact runtime modifier suffix is allowed",
    },
  ],
  "shared/ui/Icon/Icon.tsx": [
    {
      tags: ["svg"],
      expression:
        /^`icon \$\{props\.size \? `icon--\$\{props\.size\}` : ""\} \$\{props\.class \?\? ""\}`$/,
      reason:
        "shared UI wrapper: audited static base classes plus the caller's class prop; only this exact runtime modifier suffix is allowed",
    },
  ],
  "shared/ui/Kbd/Kbd.tsx": [
    {
      tags: ["kbd"],
      expression:
        /^\[ "kbd", props\.size && props\.size !== "md" \? `kbd--\$\{props\.size\}` : "", props\.class \?\? "", \] \.filter\(Boolean\) \.join\(" "\)$/,
      reason:
        "shared UI wrapper: audited static base classes plus the caller's class prop; only this exact runtime modifier suffix is allowed",
    },
  ],
  "shared/ui/MemberPictures/MemberPictures.tsx": [
    {
      tags: ["span"],
      expression:
        /^`member-pictures member-pictures--\$\{props\.size \?\? "md"\} member-pictures--\$\{layout\(\)\}`$/,
      reason:
        "runtime status/state/size/colour modifier appended to audited static base class(es); only this exact file + tag + expression is allowed",
    },
  ],
  "shared/ui/Meter/Meter.tsx": [
    {
      tags: ["div"],
      expression:
        /^\["meter", tone\(\) === "accent" \? "" : `meter--\$\{tone\(\)\}`, props\.class \?\? ""\] \.filter\(Boolean\) \.join\(" "\)$/,
      reason:
        "shared UI wrapper: audited static base classes plus the caller's class prop; only this exact runtime modifier suffix is allowed",
    },
  ],
  "shared/ui/Spinner/Spinner.tsx": [
    {
      tags: ["span"],
      expression:
        /^\["spinner", `spinner--\$\{size\(\)\}`, props\.class \?\? ""\]\.filter\(Boolean\)\.join\(" "\)$/,
      reason:
        "shared UI wrapper: audited static base classes plus the caller's class prop; only this exact runtime modifier suffix is allowed",
    },
  ],
  "shared/ui/StatePill/StatePill.tsx": [
    {
      tags: ["span"],
      expression:
        /^\["state-pill", `state-pill--\$\{props\.state\}`, props\.class \?\? ""\] \.filter\(Boolean\) \.join\(" "\)$/,
      reason:
        "shared UI wrapper: audited static base classes plus the caller's class prop; only this exact runtime modifier suffix is allowed",
    },
  ],
  "shared/ui/TaskCard/TaskCard.tsx": [
    {
      tags: ["span"],
      expression: /^`task-card__state task-card__state--\$\{props\.task\.state\} badge`$/,
      reason:
        "runtime status/state/size/colour modifier appended to audited static base class(es); only this exact file + tag + expression is allowed",
    },
  ],
  "shared/ui/TaskList/BoardLanes.tsx": [
    {
      tags: ["span"],
      expression: /^`board-lanes__why board-lanes__why--\$\{reason\(\)\.tone\}`$/,
      reason:
        "runtime status/state/size/colour modifier appended to audited static base class(es); only this exact file + tag + expression is allowed",
    },
  ],
  "shared/ui/TaskList/TaskList.tsx": [
    {
      tags: ["span"],
      expression: /^`task-list__state-mark task-list__state-mark--\$\{task\.state\}`$/,
      reason:
        "runtime status/state/size/colour modifier appended to audited static base class(es); only this exact file + tag + expression is allowed",
    },
  ],
  "shared/ui/VerificationCode/VerificationCode.tsx": [
    {
      tags: ["div"],
      expression:
        /^\["verification-code", `verification-code--\$\{props\.size \?\? "md"\}`, props\.class \?\? ""\] \.filter\(Boolean\) \.join\(" "\)$/,
      reason:
        "shared UI wrapper: audited static base classes plus the caller's class prop; only this exact runtime modifier suffix is allowed",
    },
  ],
};

const STYLE_EXPRESSION_ALLOWLIST: Readonly<Record<string, readonly ExpressionAllow[]>> = {
  "app/App.tsx": [
    {
      tags: ["div"],
      expression: /^paneWidths\.style\(\)$/,
      reason:
        "returns the two --roster-width/--panel-width CSS custom properties for the shell grid; audited by a source contract test",
    },
  ],
  "pages/chat/ui/ScreenPanel.tsx": [
    {
      tags: ["div"],
      expression: /^cardViewportStyle\(\)$/,
      helperNames: ["cardViewportStyle"],
      reason: "returns the live display aspect-ratio from runtime screen geometry",
    },
  ],
  "pages/spaces/ui/SpacesMenu.tsx": [
    {
      tags: ["div"],
      expression: /^panelStyle\(\)$/,
      helperNames: ["panelStyle"],
      reason: "returns the launcher panel's runtime window geometry",
    },
  ],
};
const DYNAMIC_INPUT_TYPE_ALLOWLIST: Readonly<Record<string, readonly ExpressionAllow[]>> = {
  "shared/ui/Field/Field.tsx": [
    {
      tags: ["input"],
      expression: /^props\.type \?\? "text"$/,
      reason:
        "Field's Input is the shared text-like input primitive; InputProps['type'] excludes checkbox and radio, and its callers use the Input component rather than a raw input",
    },
  ],
};
const DYNAMIC_ROLE_ALLOWLIST: Readonly<Record<string, readonly ExpressionAllow[]>> = {
  "shared/ui/Banner/Banner.tsx": [
    {
      tags: ["div"],
      expression: /^resolvedRole\(\)$/,
      reason:
        'Banner.role is limited to "alert" | "status"; resolvedRole only derives from it and the tone',
    },
  ],
  "shared/ui/DialogShell/DialogShell.tsx": [
    {
      tags: ["div"],
      expression: /^props\.role \?\? "dialog"$/,
      reason: 'DialogShellProps[\'role\'] is limited to "dialog" | "alertdialog"',
    },
  ],
  "shared/ui/Popover/Popover.tsx": [
    {
      tags: ["div"],
      expression: /^props\.role$/,
      reason: 'PopoverProps[\'role\'] is limited to "dialog" | "menu" | "listbox"',
    },
  ],
};
const SPREAD_ALLOWLIST: Readonly<Record<string, readonly ExpressionAllow[]>> = {
  "pages/chat/ui/ChatView.tsx": [
    {
      tags: [
        "ChatScreen",
        "MessageTimeline",
        "ChatHeader",
        "Composer",
        "ThreadView",
        "ChatOverlays",
      ],
      expression: /^props$/,
      reason:
        "forwards the shared ChatViewProps contract only to these six custom chat child surfaces, whose own elements are audited; native elements in the same file do not qualify",
    },
  ],
  "pages/chat/ui/ThreadView.tsx": [
    {
      tags: ["MessageTimeline", "Composer"],
      expression: /^messageProps\(\)$/,
      reason: "forwards this Thread's props only to the custom MessageTimeline/Composer surfaces",
    },
  ],
  "shared/ui/VaultFieldForm/VaultFieldForm.tsx": [
    {
      tags: ["Input"],
      expression: /^props$/,
      reason:
        "forwards VaultSecretInput's typed props only to the Input primitive; the same element sets type explicitly after the spread and the VaultSecretInput contract has no class/style/role",
    },
  ],
  "shared/ui/PageHeader/PageHeader.tsx": [
    {
      tags: ["IconButton"],
      expression: /^backData\(\)$/,
      reason:
        "spreads one computed attribute with an empty string value only onto the custom IconButton; IconButton forwards only its known props plus data-* keys, so no class/style/type/role value reaches the DOM",
    },
  ],
  "shared/ui/Badge/Badge.tsx": [
    {
      tags: ["span"],
      expression: /^dataAttrs\(props\)$/,
      reason: "dataAttrs only copies data-* keys (output contract test); exact target tag",
    },
  ],
  "shared/ui/Banner/Banner.tsx": [
    {
      tags: ["div"],
      expression: /^dataAttrs\(props\)$/,
      reason: "dataAttrs only copies data-* keys (output contract test); exact target tag",
    },
  ],
  "shared/ui/Button/Button.tsx": [
    {
      tags: ["button", "a"],
      expression: /^dataAttrs\(props\)$/,
      reason: "dataAttrs only copies data-* keys (output contract test); exact target tags",
    },
  ],
  "shared/ui/Disclosure/Disclosure.tsx": [
    {
      tags: ["details"],
      expression: /^dataAttrs\(props\)$/,
      reason: "dataAttrs only copies data-* keys (output contract test); exact target tag",
    },
  ],
  "shared/ui/FilterChip/FilterChip.tsx": [
    {
      tags: ["button"],
      expression: /^dataAttrs\(props\)$/,
      reason: "dataAttrs only copies data-* keys (output contract test); exact target tag",
    },
  ],
  "shared/ui/IconButton/IconButton.tsx": [
    {
      tags: ["button", "a"],
      expression: /^dataAttrs\(props\)$/,
      reason: "dataAttrs only copies data-* keys (output contract test); exact target tags",
    },
  ],
  "shared/ui/Menu/MenuItem.tsx": [
    {
      tags: ["button", "a"],
      expression: /^dataAttrs\(props\)$/,
      reason: "dataAttrs only copies data-* keys (output contract test); exact target tags",
    },
  ],
  "shared/ui/Popover/Popover.tsx": [
    {
      tags: ["div"],
      expression: /^dataAttrs\(props\)$/,
      reason: "dataAttrs only copies data-* keys (output contract test); exact target tag",
    },
  ],
};

type ClassCallAllow = { expression: RegExp; reason: string };

// Cross-file, prop, signal-accessor and builtin calls that appear in
// class-producing positions and are deliberately allowed. Every entry names
// the file and the exact call expression; local helpers are audited through
// output contracts instead of this list.
const CLASS_CALL_ALLOWLIST: Readonly<Record<string, readonly ClassCallAllow[]>> = {
  "app/App.tsx": [
    {
      expression: /^shellClass\(\)$/,
      reason:
        "shellClass is the createChatShell layout accessor; its implementation only assembles the shell layout classes (app, app--detail, app--setup, app--chat, app--library) and is audited by the shell source contract below",
    },
  ],
  "pages/chat/ui/botPanel/ActivityTab.tsx": [
    {
      expression: /^props\.status\(\)$/,
      reason:
        "component prop callback supplies the status text for the exact allowlisted bot-status-- fragment; the static prefix constrains the token",
    },
  ],
  "pages/chat/ui/ThreadView.tsx": [
    {
      expression:
        /^botStateOf\(\{ status: summary\(\)\?\.status \?\? null, waiting: status\.waiting\(\)\.length > 0 \|\| status\.questionWaiting\(\) \|\| status\.credentialWaiting\(\), \}\)$/,
      reason:
        "status projection call in the exact allowlisted thread-view__status-- path; returns a bounded status projection object",
    },
  ],
  "shared/ui/BotAvatar/BotAvatar.tsx": [
    {
      expression: /^pictureColour\(resolved\(\)\.picture\)$/,
      reason:
        "palette helper maps picture metadata to a bounded BotColour enum for the exact allowlisted bav-c-- fragment",
    },
  ],
  "shared/ui/BotAvatar/engines/cats/CatAvatar.tsx": [
    {
      expression: /^props\.series\.toLowerCase\(\)$/,
      reason:
        "typed CatSeries prop lower-cased into the static bav__art--cat-... suffix; exact allowlisted fragment",
    },
  ],
  "shared/ui/Markdown/Markdown.tsx": [
    {
      expression: /^Math\.min\(props\.depth, 4\)$/,
      reason:
        "numeric Math.min bounded depth for the md-heading--* suffix; cannot produce class tokens",
    },
  ],
  "shared/ui/TaskList/BoardLanes.tsx": [
    {
      expression: /^reason\(\)$/,
      reason:
        "TaskReason render-prop accessor used only for the .tone field in the exact allowlisted board-lanes__why-- fragment",
    },
  ],
};

// Shared wrapper components that legitimately expose a class prop on their
// native root. Only the exact file + native tag + expression is allowed; direct
// `class={props.class}` on a raw <button>/<a>/<input>/etc. still fails closed.
const NATIVE_CLASS_PROP_FORWARDING_ALLOWLIST: Readonly<Record<string, readonly ExpressionAllow[]>> =
  {
    "shared/ui/BackgroundProcesses/BackgroundProcesses.tsx": [
      {
        tags: ["span"],
        expression: /^`\$\{props\.textClass\} mono`$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
      {
        tags: ["div"],
        expression: /^props\.rowClass$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
      {
        tags: ["pre"],
        expression: /^props\.screenClass$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
    ],
    "shared/ui/Badge/Badge.tsx": [
      {
        tags: ["span"],
        expression:
          /^\["badge", tone\(\) !== "neutral" \? `badge--\$\{tone\(\)\}` : "", props\.class \?\? ""\] \.filter\(Boolean\) \.join\(" "\)$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
    ],
    "shared/ui/Banner/Banner.tsx": [
      {
        tags: ["div"],
        expression:
          /^\["banner", `banner--\$\{tone\(\)\}`, props\.class \?\? ""\]\.filter\(Boolean\)\.join\(" "\)$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
    ],
    "shared/ui/BotAvatar/BotAvatar.tsx": [
      {
        tags: ["div"],
        expression: /^classes\(\)$/,
        reason:
          "shared wrapper helper forwards its documented class prop on the native root; the helper implementation is audited separately and callers are audited at their JSX sites",
      },
    ],
    "shared/ui/CodeBlock/CodeBlock.tsx": [
      {
        tags: ["div"],
        expression:
          /^\["code-block", props\.wrap \? "code-block--wrap" : "", props\.class \?\? ""\] \.filter\(Boolean\) \.join\(" "\)$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
    ],
    "shared/ui/Combobox/Combobox.tsx": [
      {
        tags: ["button"],
        expression:
          /^\["input", "combobox__trigger", props\.triggerClass \?\? ""\]\.filter\(Boolean\)\.join\(" "\)$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
      {
        tags: ["div"],
        expression:
          /^\["combobox", props\.readonly \? "combobox--readonly" : "", props\.class \?\? ""\] \.filter\(Boolean\) \.join\(" "\)$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
    ],
    "shared/ui/CopyButton/CopyButton.tsx": [
      {
        tags: ["button"],
        expression: /^\["copy-button", props\.class \?\? ""\]\.filter\(Boolean\)\.join\(" "\)$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
    ],
    "shared/ui/DetailRow/DetailRow.tsx": [
      {
        tags: ["div"],
        expression: /^\["detail-row", props\.class \?\? ""\]\.filter\(Boolean\)\.join\(" "\)$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
    ],
    "shared/ui/DialogShell/DialogShell.tsx": [
      {
        tags: ["div", "form"],
        expression: /^bodyClasses\(\)$/,
        reason:
          "shared wrapper helper forwards its documented class prop on the native root; the helper implementation is audited separately and callers are audited at their JSX sites",
      },
      {
        tags: ["footer"],
        expression:
          /^\["dialog__foot", props\.footerClass \?\? ""\]\.filter\(Boolean\)\.join\(" "\)$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
      {
        tags: ["div"],
        expression:
          /^\[ "dialog", `dialog--\$\{props\.size \?\? "md"\}`, props\.expandable && expanded\(\) \? "dialog--expanded" : "", props\.class \?\? "", \] \.filter\(Boolean\) \.join\(" "\)$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
      {
        tags: ["div"],
        expression:
          /^\["dialog-layer", props\.layerClass \?\? ""\]\.filter\(Boolean\)\.join\(" "\)$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
    ],
    "shared/ui/EmptyState/EmptyState.tsx": [
      {
        tags: ["div"],
        expression:
          /^\[ "empty-state", size\(\) !== "md" \? `empty-state--\$\{size\(\)\}` : "", props\.align === "start" \? "empty-state--start" : "", props\.class \?\? "", \] \.filter\(Boolean\) \.join\(" "\)$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
    ],
    "shared/ui/Field/Field.tsx": [
      {
        tags: ["input"],
        expression: /^inputClass\(props\.size, props\.class\)$/,
        reason:
          "shared wrapper helper forwards its documented class prop on the native root; the helper implementation is audited separately and callers are audited at their JSX sites",
      },
      {
        tags: ["textarea"],
        expression:
          /^\[ "input", "input--multiline", props\.size === "sm" \? "input--sm" : "", props\.class \?\? "", \] \.filter\(Boolean\) \.join\(" "\)$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
      {
        tags: ["select"],
        expression:
          /^\[ "input", "select", props\.size === "sm" \? "input--sm" : "", props\.inline \? "select--inline" : "", props\.class \?\? "", \] \.filter\(Boolean\) \.join\(" "\)$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
      {
        tags: ["div"],
        expression: /^\["field", props\.class \?\? ""\]\.filter\(Boolean\)\.join\(" "\)$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
    ],
    "shared/ui/FilterChip/FilterChip.tsx": [
      {
        tags: ["button"],
        expression:
          /^\["chip", "chip--button", props\.class \?\? ""\]\.filter\(Boolean\)\.join\(" "\)$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
    ],
    "shared/ui/Icon/Icon.tsx": [
      {
        tags: ["svg"],
        expression:
          /^`icon \$\{props\.size \? `icon--\$\{props\.size\}` : ""\} \$\{props\.class \?\? ""\}`$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
    ],
    "shared/ui/InlineConfirm/InlineConfirm.tsx": [
      {
        tags: ["fieldset"],
        expression:
          /^\[ "inline-confirm", props\.tone === "neutral" \? "inline-confirm--neutral" : "", props\.class \?\? "", \] \.filter\(Boolean\) \.join\(" "\)$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
    ],
    "shared/ui/Kbd/Kbd.tsx": [
      {
        tags: ["kbd"],
        expression:
          /^\[ "kbd", props\.size && props\.size !== "md" \? `kbd--\$\{props\.size\}` : "", props\.class \?\? "", \] \.filter\(Boolean\) \.join\(" "\)$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
    ],
    "shared/ui/LocaleSwitch/LocaleSwitch.tsx": [
      {
        tags: ["span"],
        expression: /^`locale-switch \$\{props\.class \?\? ""\}`$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
    ],
    "shared/ui/Menu/MenuItem.tsx": [
      {
        tags: ["button", "a"],
        expression: /^className\(\)$/,
        reason:
          "shared wrapper helper forwards its documented class prop on the native root; the helper implementation is audited separately and callers are audited at their JSX sites",
      },
    ],
    "shared/ui/Menu/MenuSeparator.tsx": [
      {
        tags: ["hr"],
        expression:
          /^\["action-menu__sep", props\.class \?\? ""\]\.filter\(Boolean\)\.join\(" "\)$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
    ],
    "shared/ui/Meter/Meter.tsx": [
      {
        tags: ["div"],
        expression:
          /^\["meter", tone\(\) === "accent" \? "" : `meter--\$\{tone\(\)\}`, props\.class \?\? ""\] \.filter\(Boolean\) \.join\(" "\)$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
    ],
    "shared/ui/ModelCaps/ModelCaps.tsx": [
      {
        tags: ["span"],
        expression: /^\["model-caps", props\.class \?\? ""\]\.filter\(Boolean\)\.join\(" "\)$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
    ],
    "shared/ui/PageHeader/PageHeader.tsx": [
      {
        tags: ["h2", "h1"],
        expression: /^props\.titleClass$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
      {
        tags: ["header"],
        expression:
          /^\[ "page__head", props\.variant === "inline" \? "page__head--inline" : "", props\.class \?\? "", \] \.filter\(Boolean\) \.join\(" "\)$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
    ],
    "shared/ui/PasswordInput/PasswordInput.tsx": [
      {
        tags: ["div"],
        expression: /^\["password-input", props\.class \?\? ""\]\.filter\(Boolean\)\.join\(" "\)$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
    ],
    "shared/ui/Popover/Popover.tsx": [
      {
        tags: ["div"],
        expression: /^\["popover", props\.class \?\? ""\]\.filter\(Boolean\)\.join\(" "\)$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
    ],
    "shared/ui/SegmentedControl/SegmentedControl.tsx": [
      {
        tags: ["fieldset"],
        expression: /^\["segmented", props\.class \?\? ""\]\.filter\(Boolean\)\.join\(" "\)$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
    ],
    "shared/ui/Spinner/LoadingState.tsx": [
      {
        tags: ["div"],
        expression: /^\["loading-state", props\.class \?\? ""\]\.filter\(Boolean\)\.join\(" "\)$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
    ],
    "shared/ui/Spinner/Spinner.tsx": [
      {
        tags: ["span"],
        expression:
          /^\["spinner", `spinner--\$\{size\(\)\}`, props\.class \?\? ""\]\.filter\(Boolean\)\.join\(" "\)$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
    ],
    "shared/ui/StatePill/StatePill.tsx": [
      {
        tags: ["span"],
        expression:
          /^\["state-pill", `state-pill--\$\{props\.state\}`, props\.class \?\? ""\] \.filter\(Boolean\) \.join\(" "\)$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
    ],
    "shared/ui/SubpageFormFoot/SubpageFormFoot.tsx": [
      {
        tags: ["footer"],
        expression:
          /^\["subpage-form-foot", props\.class \?\? ""\]\.filter\(Boolean\)\.join\(" "\)$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
    ],
    "shared/ui/SubpageHeader/SubpageHeader.tsx": [
      {
        tags: ["h2"],
        expression: /^titleClasses\(\)$/,
        reason:
          "shared wrapper helper forwards its documented class prop on the native root; the helper implementation is audited separately and callers are audited at their JSX sites",
      },
      {
        tags: ["div"],
        expression: /^actionClasses\(\)$/,
        reason:
          "shared wrapper helper forwards its documented class prop on the native root; the helper implementation is audited separately and callers are audited at their JSX sites",
      },
      {
        tags: ["header"],
        expression: /^classes\(\)$/,
        reason:
          "shared wrapper helper forwards its documented class prop on the native root; the helper implementation is audited separately and callers are audited at their JSX sites",
      },
    ],
    "shared/ui/TabBar/Tab.tsx": [
      {
        tags: ["button"],
        expression: /^\["tab-pill", props\.class \?\? ""\]\.filter\(Boolean\)\.join\(" "\)$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
    ],
    "shared/ui/TabBar/TabBar.tsx": [
      {
        tags: ["div"],
        expression: /^\["tab-bar", props\.class \?\? ""\]\.filter\(Boolean\)\.join\(" "\)$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
    ],
    "shared/ui/TabBar/TabPanel.tsx": [
      {
        tags: ["div"],
        expression: /^\["tab-panel", props\.class \?\? ""\]\.filter\(Boolean\)\.join\(" "\)$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
    ],
    "shared/ui/Tooltip/Tooltip.tsx": [
      {
        tags: ["span"],
        expression: /^\["tooltip-anchor", props\.class \?\? ""\]\.filter\(Boolean\)\.join\(" "\)$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
    ],
    "shared/ui/VerificationCode/VerificationCode.tsx": [
      {
        tags: ["div"],
        expression:
          /^\["verification-code", `verification-code--\$\{props\.size \?\? "md"\}`, props\.class \?\? ""\] \.filter\(Boolean\) \.join\(" "\)$/,
        reason:
          "shared wrapper exposes its documented class prop on its native root; callers' class expressions are audited at their own JSX sites",
      },
    ],
    "shared/ui/Button/Button.tsx": [
      {
        tags: ["button", "a"],
        expression: /^buttonClass\(props\)$/,
        reason:
          "primitive implementation forwards its documented class prop through its audited primitive class builder on the native root; the primitive vocabulary is authoritative",
      },
    ],
    "shared/ui/Checkbox/Checkbox.tsx": [
      {
        tags: ["label"],
        expression: /^\["check", props\.class \?\? ""\]\.filter\(Boolean\)\.join\(" "\)$/,
        reason:
          "primitive implementation exposes its documented class prop on the primitive native root; callers are audited at their JSX sites",
      },
    ],
    "shared/ui/Disclosure/Disclosure.tsx": [
      {
        tags: ["details"],
        expression: /^\["disclosure", props\.class \?\? ""\]\.filter\(Boolean\)\.join\(" "\)$/,
        reason:
          "primitive implementation exposes its documented class prop on the primitive native root; callers are audited at their JSX sites",
      },
    ],
    "shared/ui/IconButton/IconButton.tsx": [
      {
        tags: ["button", "a"],
        expression: /^iconButtonClass\(props\)$/,
        reason:
          "primitive implementation forwards its documented class prop through its audited primitive class builder on the native root; the primitive vocabulary is authoritative",
      },
    ],
    "shared/ui/Radio/Radio.tsx": [
      {
        tags: ["input"],
        expression: /^props\.inputClass$/,
        reason:
          "primitive implementation exposes its documented class prop on the primitive native root; callers are audited at their JSX sites",
      },
      {
        tags: ["label"],
        expression: /^\["radio", props\.class \?\? ""\]\.filter\(Boolean\)\.join\(" "\)$/,
        reason:
          "primitive implementation exposes its documented class prop on the primitive native root; callers are audited at their JSX sites",
      },
    ],
    "shared/ui/SearchInput/SearchInput.tsx": [
      {
        tags: ["div"],
        expression:
          /^\[ "search-input", props\.size === "sm" \? "search-input--sm" : "", props\.value\.length > 0 \? "search-input--has-value" : "", props\.shortcut && props\.value\.length === 0 \? "search-input--has-shortcut" : "", props\.class \?\? "", \] \.filter\(Boolean\) \.join\(" "\)$/,
        reason:
          "primitive implementation exposes its documented class prop on the primitive native root; callers are audited at their JSX sites",
      },
    ],
    "shared/ui/Switch/Switch.tsx": [
      {
        tags: ["label", "span"],
        expression: /^classes\(\)$/,
        reason:
          "primitive implementation exposes its documented class prop on the primitive native root; callers are audited at their JSX sites",
      },
    ],
  };

// Output contract for the local style helpers. Their return expressions are
// audited for static/unreviewed properties below; the word set keeps an edit
// from introducing a new property source or value source unnoticed.
const STYLE_HELPER_WORD_CONTRACTS: Readonly<Record<string, string>> = {
  "pages/chat/ui/ScreenPanel.tsx::cardViewportStyle":
    "$ aspect const display expanded height if immersive props ratio return size undefined width",
  "pages/spaces/ui/SpacesMenu.tsx::panelStyle":
    "$ const height if layout left max panelLayout px return top undefined width x y",
};

// Output contract for each allowlisted class helper: the exact set of word
// tokens (identifiers and literal fragments) its implementation may use. Adding
// a new token — including a new raw class name or a dynamic source — fails the
// helper contract test even before the raw-class scan runs.
const CLASS_HELPER_WORD_CONTRACTS: Readonly<Record<string, string>> = {
  "pages/chat/ui/ActivityCard.tsx::rowClass":
    "action activity__row failed filter join name running status subagent",
  "pages/chat/ui/ComputerPanel.tsx::targetDot":
    "PanelTarget computerFailed computer__status danger dot dot$ if online return string target",
  "pages/chat/ui/ComputerPanel.tsx::targetStateClass":
    "PanelTarget computerFailed danger if online return state string target text",
  "pages/chat/ui/ScreenPanel.tsx::viewportClass":
    "active atFit classes const controlled failed grab if join live push readOnly return screen__viewport state workbench workbenchOpen",
  "pages/chat/ui/chat/MessageTimeline.tsx::rowClass":
    "active activeThread author bot card change chat closing const createdBots file group has hidden id if isBot isOwnUser join length message parts props push return root rootTask row startsRun summaries thread user",
  "shared/ui/AnswerCards/CredentialCard.tsx::outcomeClass":
    "credential__status declined denied done expired if return",
  "shared/ui/BotAvatar/BotAvatar.tsx::classes":
    "$ bav c class colour filter join part props size state",
  "shared/ui/Brand/Brand.tsx::className": "$ brand compact props",
  "shared/ui/DialogShell/DialogShell.tsx::bodyClasses":
    "Boolean bodyClass dialog__body filter join props",
  "shared/ui/Field/Field.tsx::inputClass":
    "Boolean FieldSize extra filter function input inputClass join return size sm string undefined",
  "shared/ui/Markdown/Markdown.tsx::className": "$ Math depth heading md min props",
  "shared/ui/Menu/MenuItem.tsx::className":
    "Boolean action class danger filter join menu__item props",
  "shared/ui/ProviderMark/ProviderMark.tsx::classes":
    "$ Boolean bare filter join mark md props provider size",
  "shared/ui/SubpageHeader/SubpageHeader.tsx::classes":
    "Boolean class filter head join props subpage",
  "shared/ui/SubpageHeader/SubpageHeader.tsx::backClasses":
    "Boolean backClass filter head__back join page__back props subpage",
  "shared/ui/SubpageHeader/SubpageHeader.tsx::titleClasses":
    "Boolean filter head__title join props subpage titleClass",
  "shared/ui/SubpageHeader/SubpageHeader.tsx::actionClasses":
    "Boolean actionClass filter head__action join props subpage",
  "app/shell/Groups.tsx::state":
    "background group item null props some status undefined unread waiting waitingOn working",
  "app/shell/Roster.tsx::state": "bot chat entry stateOf",
  "app/shell/Roster.tsx::stateOf":
    "AttentionEntry Bot Chat as attention background base bot botModelReadiness botStateOf bot_usable chat const detail entry false function id if item mark modelUnavailable model_unavailable models needsModel needs_setup null progress props providers readiness return roster some stateOf status statuses t text tone true undefined unread waiting",
  "pages/chat/ui/ActivityCard.tsx::markClass":
    "ToolAction failed function if markClass return running status string succeeded unknown",
  "pages/chat/ui/ActivityCard.tsx::status": "first node row status unknown",
  "pages/chat/ui/ActivityCard.tsx::first": "item items row",
  "pages/chat/ui/ActivityCard.tsx::planEntryClass":
    "PlanState completed doing false function planEntryClass return stale state string",
  "pages/chat/ui/AutomationsPage.tsx::state": "stateOf work",
  "pages/chat/ui/AutomationsPage.tsx::stateOf":
    "StandingWorkView function kind label stateOf string work",
  "pages/chat/ui/BotStandingWork.tsx::outcome": "firing outcomeOf props",
  "pages/chat/ui/BotStandingWork.tsx::outcomeOf":
    "StandingWorkFireView firing function kind label outcomeOf string",
  "pages/chat/ui/BotStandingWork.tsx::statusOf":
    "StandingWorkView function kind label statusOf string work",
  "pages/chat/ui/RunDetailsView.tsx::statusClass":
    "action const danger details__status failed if in_progress return run status timed_out true",
  "pages/chat/ui/SidebarSchedule.tsx::state": "props scheduleState work",
  "pages/chat/ui/SidebarSchedule.tsx::scheduleState":
    "StandingWorkView active done function if paused return scheduleState work",
  "pages/chat/ui/ThreadView.tsx::statusTone": "failed state status summary tone",
  "pages/chat/ui/ThreadView.tsx::state":
    "botStateOf credentialWaiting length null questionWaiting status summary waiting",
  "pages/chat/ui/botPanel/ActivityTab.tsx::statusClass":
    "RunListItem failed function idle if queued return running status statusClass string waiting working",
  "pages/settings/ui/settings/ComputersSection.tsx::statusTone":
    "Computer asleep awake computeSupported computer computerOffersScreen connected connecting const error failed function hosted hostedWorkerState if isThisComputer kind null offline online ready restoring return ssh ssh_status starting statusTone thisComputerOnline undefined wait workerBacked",
  "shared/ui/Badge/Badge.tsx::tone": "neutral props tone",
  "shared/ui/Banner/Banner.tsx::tone": "info props tone",
  "shared/ui/BotAvatar/BotAvatar.tsx::size": "md props size",
  "shared/ui/BotAvatar/BotAvatar.tsx::state": "idle props state",
  "shared/ui/BotAvatar/BotAvatar.tsx::colour": "picture pictureColour resolved",
  "shared/ui/EmptyState/EmptyState.tsx::size": "md props size",
  "shared/ui/MemberPictures/MemberPictures.tsx::layout":
    "const count empty group if length members pair props return single tiles trio",
  "shared/ui/Meter/Meter.tsx::tone": "accent props tone",
  "shared/ui/Spinner/Spinner.tsx::size": "md props size",
};

function expressionAllowed(
  allowlist: Readonly<Record<string, readonly ExpressionAllow[]>>,
  filePath: string,
  tag: string | null,
  canonical: string,
): boolean {
  if (tag === null) return false;
  return (
    allowlist[filePath]?.some(
      (entry) => entry.tags.includes(tag) && entry.expression.test(canonical),
    ) ?? false
  );
}

function classExpressionAllowed(filePath: string, tag: string | null, canonical: string): boolean {
  return (
    expressionAllowed(CLASS_EXPRESSION_ALLOWLIST, filePath, tag, canonical) ||
    expressionAllowed(CLASS_FRAGMENT_ALLOWLIST, filePath, tag, canonical)
  );
}

function canonicalExpression(raw: string): string {
  return normalizeExpression(raw).replace(/\s+/g, " ");
}

function normalizeExpression(raw: string): string {
  let text = stripWrappingParens(stripJsComments(raw).trim());
  while (/\s+as\s+const$/.test(text)) {
    text = stripWrappingParens(text.replace(/\s+as\s+const$/, "").trim());
  }
  return text;
}

function unquoteString(text: string): string {
  if (!STATIC_STRING.test(text)) return text;
  return text.slice(1, -1).replace(/\\(["'\\])/g, "$1");
}

function isIdentifier(text: string): boolean {
  return /^[A-Za-z_$][\w$]*$/.test(text);
}

// A file may declare the same local const name in two functions (for example
// a helper arrow named `className` and a string named `className` in the table
// renderer). Value contexts only care about non-function initializers; when
// no such initializer exists the function-valued ones stay unresolved.
function isFunctionLikeExpression(raw: string): boolean {
  const text = normalizeExpression(raw);
  return (
    /^(?:async\s+)?(?:function\b|\([^)]*\)\s*(?::[^=]+)?=>|[A-Za-z_$][\w$]*\s*=>)/.test(text) ||
    /^(?:async\s+)?\([^)]*\)\s*(?::[^=]+)?=>/.test(text)
  );
}

function valueInitializers(ctx: ParsedSource, name: string): string[] {
  const all = ctx.constants.get(name) ?? [];
  const values = all.filter((value) => !isFunctionLikeExpression(value));
  return values.length > 0 ? values : all;
}

function splitTopLevelLogical(
  text: string,
): { left: string; operator: "&&" | "||" | "??"; right: string } | null {
  for (const entry of topLevelChars(text)) {
    const pair = text.slice(entry.index, entry.index + 2);
    if (pair === "&&" || pair === "||" || pair === "??") {
      return {
        left: text.slice(0, entry.index),
        operator: pair,
        right: text.slice(entry.index + 2),
      };
    }
  }
  return null;
}

function splitConcatenation(text: string): { left: string; right: string } | null {
  for (const entry of topLevelChars(text)) {
    if (entry.ch !== "+") continue;
    const before = text[entry.index - 1] ?? "";
    const after = text[entry.index + 1] ?? "";
    if (before === "+" || after === "+" || after === "=") continue;
    if (entry.index === 0 || "+-*/%([,:?&|!~^<>=;".includes(before)) continue;
    return { left: text.slice(0, entry.index), right: text.slice(entry.index + 1) };
  }
  return null;
}

function matchingClose(text: string, openIndex: number): number {
  const stack: string[] = [];
  let index = openIndex;
  while (index < text.length) {
    const ch = text[index] ?? "";
    if (ch === '"' || ch === "'") {
      index = skipStringAt(text, index);
      continue;
    }
    if (ch === "`") {
      index = skipTemplateAt(text, index);
      continue;
    }
    if (ch === "/" && text[index + 1] === "/") {
      index = skipLineComment(text, index + 2);
      continue;
    }
    if (ch === "/" && text[index + 1] === "*") {
      index = skipBlockComment(text, index + 2);
      continue;
    }
    if (ch === "(") stack.push(")");
    else if (ch === "[") stack.push("]");
    else if (ch === "{") stack.push("}");
    else if (ch === ")" || ch === "]" || ch === "}") {
      const expected = stack.pop();
      if (expected !== ch) return -1;
      if (stack.length === 0) return index;
    }
    index += 1;
  }
  return -1;
}

function splitTrailingMethodCall(
  text: string,
  method: string,
): { receiver: string; args: string } | null {
  if (!text.endsWith(")")) return null;
  const chars = topLevelChars(text);
  for (let position = chars.length - 1; position >= 0; position -= 1) {
    const entry = chars[position];
    if (entry === undefined || entry.ch !== ".") continue;
    if (!text.startsWith(`${method}(`, entry.index + 1)) continue;
    const open = entry.index + method.length + 1;
    const close = matchingClose(text, open);
    if (close === text.length - 1) {
      return { receiver: text.slice(0, entry.index), args: text.slice(open + 1, close) };
    }
  }
  return null;
}

function stripFilterBoolean(text: string): string {
  let current = text.trim();
  while (true) {
    const match = /\.filter\(\s*Boolean\s*\)$/.exec(current);
    if (match === null) return current;
    current = current.slice(0, match.index).trim();
  }
}

function arrayLiteralItems(text: string): string[] | null {
  const trimmed = text.trim();
  if (!trimmed.startsWith("[")) return null;
  const close = matchingClose(trimmed, 0);
  if (close !== trimmed.length - 1) return null;
  const body = trimmed.slice(1, -1).trim();
  if (body === "") return [];
  return splitTopLevel(body, ",").map((piece) => piece.trim());
}

type TemplatePart = { kind: "text"; value: string } | { kind: "expr"; value: string };

function templateLiteralParts(text: string): TemplatePart[] | null {
  if (!text.startsWith("`")) return null;
  const parts: TemplatePart[] = [];
  let index = 1;
  let chunkStart = 1;
  while (index < text.length) {
    const ch = text[index] ?? "";
    if (ch === "\\") {
      index += 2;
      continue;
    }
    if (ch === "`") {
      if (index !== text.length - 1) return null;
      parts.push({ kind: "text", value: text.slice(chunkStart, index) });
      return parts;
    }
    if (ch === "$" && text[index + 1] === "{") {
      parts.push({ kind: "text", value: text.slice(chunkStart, index) });
      const end = skipBracedExpressionAt(text, index + 1);
      if (end <= index + 2 || text[end - 1] !== "}") return null;
      parts.push({ kind: "expr", value: text.slice(index + 2, end - 1) });
      index = end;
      chunkStart = end;
      continue;
    }
    index += 1;
  }
  return null;
}

type MemberAccess = { base: string; properties: string[] };

function parseMemberAccess(text: string): MemberAccess | null {
  let index = 0;
  if (!IDENT_START.test(text[0] ?? "")) return null;
  while (index < text.length && IDENT_PART.test(text[index] ?? "")) index += 1;
  const base = text.slice(0, index);
  const properties: string[] = [];
  while (index < text.length) {
    if (text[index] === "?" && text[index + 1] === ".") index += 2;
    else if (text[index] === ".") index += 1;
    else if (text[index] === "[") {
      const close = text.indexOf("]", index);
      if (close === -1) return null;
      const inner = text.slice(index + 1, close).trim();
      if (!STATIC_STRING.test(inner)) return null;
      properties.push(unquoteString(inner));
      index = close + 1;
      continue;
    } else break;
    if (!IDENT_START.test(text[index] ?? "")) return null;
    const start = index;
    while (index < text.length && IDENT_PART.test(text[index] ?? "")) index += 1;
    properties.push(text.slice(start, index));
  }
  if (properties.length === 0 || index !== text.length) return null;
  return { base, properties };
}

type ObjectEntry =
  | { kind: "property"; key: string; value: string }
  | { kind: "computed"; keyRaw: string; value: string };

type ResolvedObject = { entries: ObjectEntry[]; unknown: boolean };

function objectEntriesFromBody(body: string, ctx: ParsedSource, seen: Set<string>): ResolvedObject {
  const entries: ObjectEntry[] = [];
  let unknown = false;
  for (const rawProperty of splitTopLevel(body, ",")) {
    const property = rawProperty.trim();
    if (property === "") continue;
    if (property.startsWith("...")) {
      const spread = resolveObjectEntries(property.slice(3), ctx, seen);
      if (spread.length === 0) {
        unknown = true;
        continue;
      }
      for (const object of spread) {
        entries.push(...object.entries);
        if (object.unknown) unknown = true;
      }
      continue;
    }
    const chars = topLevelChars(property);
    const colon = chars.find((entry) => entry.ch === ":");
    if (colon === undefined) {
      if (isIdentifier(property)) {
        entries.push({ kind: "property", key: property, value: property });
        continue;
      }
      const method = /^([A-Za-z_$][\w$]*)\s*\(/.exec(property);
      if (method?.[1] !== undefined) {
        entries.push({ kind: "property", key: method[1], value: property });
        continue;
      }
      unknown = true;
      continue;
    }
    const rawKey = property.slice(0, colon.index).trim();
    const value = property.slice(colon.index + 1).trim();
    if (rawKey.startsWith("[") && rawKey.endsWith("]")) {
      entries.push({ kind: "computed", keyRaw: rawKey.slice(1, -1).trim(), value });
      continue;
    }
    if (STATIC_STRING.test(rawKey)) {
      entries.push({ kind: "property", key: unquoteString(rawKey), value });
      continue;
    }
    if (isIdentifier(rawKey)) {
      entries.push({ kind: "property", key: rawKey, value });
      continue;
    }
    unknown = true;
  }
  return { entries, unknown };
}

function resolveObjectEntries(
  raw: string,
  ctx: ParsedSource,
  seen: Set<string> = new Set(),
): ResolvedObject[] {
  const text = normalizeExpression(raw);
  if (text === "" || seen.has(text)) return [];
  const nextSeen = new Set(seen);
  nextSeen.add(text);
  const body = objectLiteralBody(text);
  if (body !== null) return [objectEntriesFromBody(body, ctx, nextSeen)];
  if (parseMemberAccess(text) !== null) {
    return resolveMemberRaws(text, ctx, nextSeen).flatMap((value) =>
      resolveObjectEntries(value, ctx, nextSeen),
    );
  }
  if (isIdentifier(text)) {
    const initializers = valueInitializers(ctx, text);
    if (initializers.length === 0) return [];
    return initializers.flatMap((value) => resolveObjectEntries(value, ctx, nextSeen));
  }
  const conditional = splitConditional(text);
  if (conditional !== null) {
    return [
      ...resolveObjectEntries(conditional.consequent, ctx, nextSeen),
      ...resolveObjectEntries(conditional.alternate, ctx, nextSeen),
    ];
  }
  const logical = splitTopLevelLogical(text);
  if (logical !== null) {
    if (logical.operator === "&&") return resolveObjectEntries(logical.right, ctx, nextSeen);
    return [
      ...resolveObjectEntries(logical.left, ctx, nextSeen),
      ...resolveObjectEntries(logical.right, ctx, nextSeen),
    ];
  }
  return [];
}

function resolveMemberRaws(raw: string, ctx: ParsedSource, seen: Set<string>): string[] {
  const access = parseMemberAccess(normalizeExpression(raw));
  if (access === null) return [];
  let current = valueInitializers(ctx, access.base);
  if (current.length === 0) return [];
  for (const property of access.properties) {
    const next: string[] = [];
    for (const value of current) {
      for (const object of resolveObjectEntries(value, ctx, seen)) {
        let found: string | undefined;
        for (const entry of object.entries) {
          if (entry.kind === "property" && entry.key === property) found = entry.value;
        }
        if (found !== undefined) next.push(found);
      }
    }
    current = next;
    if (current.length === 0) return [];
  }
  return current;
}

type CandidateResult = { values: string[]; resolved: boolean };

function unionCandidates(results: CandidateResult[]): CandidateResult {
  const values = new Set<string>();
  let resolved = results.length > 0;
  for (const result of results) {
    for (const value of result.values) values.add(value);
    if (!result.resolved) resolved = false;
  }
  return { values: [...values], resolved };
}

function combineCandidates(parts: CandidateResult[], separator: string): CandidateResult {
  let values = [""];
  let resolved = true;
  for (let index = 0; index < parts.length; index += 1) {
    const part = parts[index];
    if (part === undefined) continue;
    if (!part.resolved) resolved = false;
    const choices = part.values.length > 0 ? part.values : [UNKNOWN_TEXT];
    const next: string[] = [];
    for (const prefix of values) {
      for (const choice of choices) {
        if (next.length >= 128) break;
        next.push(index === 0 ? choice : `${prefix}${separator}${choice}`);
      }
    }
    values = next;
  }
  return { values: [...new Set(values)], resolved };
}

function emptyClassResult(resolved = true): CandidateResult {
  return { values: [], resolved };
}

function joinCandidates(
  rawReceiver: string,
  separator: string,
  ctx: ParsedSource,
  targetTag: string | null,
  seen: Set<string>,
  ignoreAllowlist = false,
): CandidateResult {
  const receiver = stripFilterBoolean(normalizeExpression(rawReceiver));
  if (receiver === "") return emptyClassResult();
  const key = `join:${receiver}`;
  if (seen.has(key)) return emptyClassResult(false);
  const nextSeen = new Set(seen);
  nextSeen.add(key);
  const items = arrayLiteralItems(receiver);
  if (items !== null) {
    const parts: CandidateResult[] = [];
    let resolved = true;
    for (const item of items) {
      if (item.startsWith("...")) {
        resolved = false;
        parts.push({ values: [UNKNOWN_TEXT], resolved: false });
        continue;
      }
      const result = collectClassStrings(item, ctx, targetTag, nextSeen, ignoreAllowlist);
      if (!result.resolved) resolved = false;
      parts.push({
        values: result.values.length > 0 ? result.values : result.resolved ? [""] : [UNKNOWN_TEXT],
        resolved: result.resolved,
      });
    }
    const combined = combineCandidates(parts, separator);
    return { values: combined.values, resolved: resolved && combined.resolved };
  }
  if (parseMemberAccess(receiver) !== null) {
    const raws = resolveMemberRaws(receiver, ctx, nextSeen);
    if (raws.length === 0) return emptyClassResult(false);
    return unionCandidates(
      raws.map((value) =>
        joinCandidates(value, separator, ctx, targetTag, nextSeen, ignoreAllowlist),
      ),
    );
  }
  if (isIdentifier(receiver)) {
    const initializers = valueInitializers(ctx, receiver);
    if (initializers.length === 0) return emptyClassResult(false);
    return unionCandidates(
      initializers.map((value) =>
        joinCandidates(value, separator, ctx, targetTag, nextSeen, ignoreAllowlist),
      ),
    );
  }
  const conditional = splitConditional(receiver);
  if (conditional !== null) {
    return unionCandidates([
      joinCandidates(conditional.consequent, separator, ctx, targetTag, nextSeen, ignoreAllowlist),
      joinCandidates(conditional.alternate, separator, ctx, targetTag, nextSeen, ignoreAllowlist),
    ]);
  }
  const logical = splitTopLevelLogical(receiver);
  if (logical !== null) {
    if (logical.operator === "&&") {
      return joinCandidates(logical.right, separator, ctx, targetTag, nextSeen, ignoreAllowlist);
    }
    return unionCandidates([
      joinCandidates(logical.left, separator, ctx, targetTag, nextSeen, ignoreAllowlist),
      joinCandidates(logical.right, separator, ctx, targetTag, nextSeen, ignoreAllowlist),
    ]);
  }
  return emptyClassResult(false);
}

function collectClassStrings(
  raw: string,
  ctx: ParsedSource,
  targetTag: string | null = null,
  seen: Set<string> = new Set(),
  ignoreAllowlist = false,
): CandidateResult {
  const text = normalizeExpression(raw);
  if (text === "") return emptyClassResult();
  if (text === "undefined" || text === "null" || text === "false") return emptyClassResult();
  if (seen.has(text)) return emptyClassResult(false);
  const nextSeen = new Set(seen);
  nextSeen.add(text);
  if (!ignoreAllowlist && classExpressionAllowed(ctx.path, targetTag, canonicalExpression(text))) {
    return { values: [UNKNOWN_TEXT], resolved: true };
  }
  if (STATIC_STRING.test(text)) return { values: [unquoteString(text)], resolved: true };
  if (STATIC_TEMPLATE.test(text)) return { values: [text.slice(1, -1)], resolved: true };
  if (STATIC_NUMBER.test(text)) return { values: [text], resolved: true };
  if (text === "true") return { values: [text], resolved: true };
  const template = templateLiteralParts(text);
  if (template !== null) {
    const parts: CandidateResult[] = [];
    let interpolationsResolved = true;
    for (const part of template) {
      if (part.kind === "text") {
        parts.push({ values: [part.value], resolved: true });
      } else {
        // Every interpolation must be statically resolved. A dynamic fragment
        // mixed with a static prefix still fails closed; production fragments
        // carry an exact file + tag + expression entry above.
        const result = collectClassStrings(part.value, ctx, targetTag, nextSeen, ignoreAllowlist);
        if (!result.resolved) interpolationsResolved = false;
        parts.push(result);
      }
    }
    const combined = combineCandidates(parts, "");
    return { values: combined.values, resolved: interpolationsResolved };
  }
  const joinCall = splitTrailingMethodCall(text, "join");
  if (joinCall !== null) {
    const args = joinCall.args.trim();
    let separator = ",";
    let separatorResolved = true;
    if (args !== "") {
      const separatorResult = collectClassStrings(args, ctx, targetTag, nextSeen, ignoreAllowlist);
      if (separatorResult.resolved && separatorResult.values.length === 1) {
        separator = separatorResult.values[0] ?? UNKNOWN_TEXT;
      } else {
        separator = UNKNOWN_TEXT;
        separatorResolved = false;
      }
    }
    const joined = joinCandidates(
      joinCall.receiver,
      separator,
      ctx,
      targetTag,
      nextSeen,
      ignoreAllowlist,
    );
    return { values: joined.values, resolved: joined.resolved && separatorResolved };
  }
  const arrayItems = arrayLiteralItems(text);
  if (arrayItems !== null) {
    return unionCandidates(
      arrayItems.map((item) =>
        item.startsWith("...")
          ? emptyClassResult(false)
          : collectClassStrings(item, ctx, targetTag, nextSeen, ignoreAllowlist),
      ),
    );
  }
  const conditional = splitConditional(text);
  if (conditional !== null) {
    return unionCandidates([
      collectClassStrings(conditional.consequent, ctx, targetTag, nextSeen, ignoreAllowlist),
      collectClassStrings(conditional.alternate, ctx, targetTag, nextSeen, ignoreAllowlist),
    ]);
  }
  const logical = splitTopLevelLogical(text);
  if (logical !== null) {
    if (logical.operator === "&&") {
      return collectClassStrings(logical.right, ctx, targetTag, nextSeen, ignoreAllowlist);
    }
    return unionCandidates([
      collectClassStrings(logical.left, ctx, targetTag, nextSeen, ignoreAllowlist),
      collectClassStrings(logical.right, ctx, targetTag, nextSeen, ignoreAllowlist),
    ]);
  }
  const concat = splitConcatenation(text);
  if (concat !== null) {
    return combineCandidates(
      [
        collectClassStrings(concat.left, ctx, targetTag, nextSeen, ignoreAllowlist),
        collectClassStrings(concat.right, ctx, targetTag, nextSeen, ignoreAllowlist),
      ],
      "",
    );
  }
  if (parseMemberAccess(text) !== null) {
    if (isPropForwardedClass(text)) return { values: [UNKNOWN_TEXT], resolved: true };
    const raws = resolveMemberRaws(text, ctx, nextSeen);
    if (raws.length === 0) return emptyClassResult(false);
    return unionCandidates(
      raws.map((value) => collectClassStrings(value, ctx, targetTag, nextSeen, ignoreAllowlist)),
    );
  }
  if (isIdentifier(text)) {
    const initializers = valueInitializers(ctx, text);
    if (initializers.length === 0) return emptyClassResult(false);
    return unionCandidates(
      initializers.map((value) =>
        collectClassStrings(value, ctx, targetTag, nextSeen, ignoreAllowlist),
      ),
    );
  }
  // A remaining call, object, or other expression is a class source we cannot
  // inspect; only the exact allowlist above or a local const may clear it.
  return emptyClassResult(false);
}

function collectClassListKeys(
  raw: string,
  ctx: ParsedSource,
  targetTag: string | null = null,
  seen: Set<string> = new Set(),
  ignoreAllowlist = false,
): { keys: string[]; values: string[]; problems: string[] } {
  const text = normalizeExpression(raw);
  if (text === "" || text === "undefined" || text === "null" || text === "false") {
    return { keys: [], values: [], problems: [] };
  }
  const key = `classList:${text}`;
  if (seen.has(key)) {
    return { keys: [], values: [], problems: [`classList cycles (${text})`] };
  }
  const nextSeen = new Set(seen);
  nextSeen.add(key);
  const body = objectLiteralBody(text);
  if (body !== null) {
    const resolved = objectEntriesFromBody(body, ctx, nextSeen);
    const keys: string[] = [];
    const values: string[] = [];
    const problems: string[] = [];
    if (resolved.unknown) problems.push("spreads an unresolved classList object");
    for (const entry of resolved.entries) {
      if (entry.kind === "property") {
        keys.push(entry.key);
      } else {
        const forwardedKey = usesClassPropForwarding(entry.keyRaw, ctx);
        const resolvedKeys = collectClassStrings(
          entry.keyRaw,
          ctx,
          targetTag,
          nextSeen,
          ignoreAllowlist,
        );
        values.push(...resolvedKeys.values);
        const hasUnknown = resolvedKeys.values.some((value) => value.includes(UNKNOWN_TEXT));
        if (
          forwardedKey ||
          !resolvedKeys.resolved ||
          resolvedKeys.values.length === 0 ||
          hasUnknown
        ) {
          problems.push(
            forwardedKey
              ? `forwards a class prop in a computed classList key (${entry.keyRaw})`
              : `uses a computed classList key that cannot be resolved (${entry.keyRaw})`,
          );
        } else {
          for (const value of resolvedKeys.values) {
            for (const token of value.split(/\s+/)) {
              if (token !== "") keys.push(token.replaceAll(UNKNOWN_TEXT, ""));
            }
          }
        }
      }
      const valueResult = collectClassStrings(
        entry.value,
        ctx,
        targetTag,
        nextSeen,
        ignoreAllowlist,
      );
      values.push(...valueResult.values);
      if (usesClassPropForwarding(entry.value, ctx)) {
        problems.push(`forwards a class prop in a classList value (${entry.value})`);
      }
    }
    return { keys, values, problems };
  }
  const conditional = splitConditional(text);
  if (conditional !== null) {
    const consequent = collectClassListKeys(
      conditional.consequent,
      ctx,
      targetTag,
      nextSeen,
      ignoreAllowlist,
    );
    const alternate = collectClassListKeys(
      conditional.alternate,
      ctx,
      targetTag,
      nextSeen,
      ignoreAllowlist,
    );
    return {
      keys: [...consequent.keys, ...alternate.keys],
      values: [...consequent.values, ...alternate.values],
      problems: [...consequent.problems, ...alternate.problems],
    };
  }
  const logical = splitTopLevelLogical(text);
  if (logical !== null) {
    if (logical.operator === "&&") {
      return collectClassListKeys(logical.right, ctx, targetTag, nextSeen, ignoreAllowlist);
    }
    const left = collectClassListKeys(logical.left, ctx, targetTag, nextSeen, ignoreAllowlist);
    const right = collectClassListKeys(logical.right, ctx, targetTag, nextSeen, ignoreAllowlist);
    return {
      keys: [...left.keys, ...right.keys],
      values: [...left.values, ...right.values],
      problems: [...left.problems, ...right.problems],
    };
  }
  if (parseMemberAccess(text) !== null) {
    const raws = resolveMemberRaws(text, ctx, nextSeen);
    if (raws.length === 0) {
      return {
        keys: [],
        values: [],
        problems: [`cannot statically resolve classList expression (${text})`],
      };
    }
    const results = raws.map((value) =>
      collectClassListKeys(value, ctx, targetTag, nextSeen, ignoreAllowlist),
    );
    return {
      keys: results.flatMap((result) => result.keys),
      values: results.flatMap((result) => result.values),
      problems: results.flatMap((result) => result.problems),
    };
  }
  if (isIdentifier(text)) {
    const initializers = valueInitializers(ctx, text);
    if (initializers.length === 0) {
      return {
        keys: [],
        values: [],
        problems: [`cannot statically resolve classList expression (${text})`],
      };
    }
    const results = initializers.map((value) =>
      collectClassListKeys(value, ctx, targetTag, nextSeen, ignoreAllowlist),
    );
    return {
      keys: results.flatMap((result) => result.keys),
      values: results.flatMap((result) => result.values),
      problems: results.flatMap((result) => result.problems),
    };
  }
  return {
    keys: [],
    values: [],
    problems: [`cannot statically resolve classList expression (${text})`],
  };
}

type StaticStringSet = { values: Set<string | undefined>; unknown: boolean };

function unionStaticStrings(results: StaticStringSet[]): StaticStringSet {
  const values = new Set<string | undefined>();
  let unknown = results.length === 0;
  for (const result of results) {
    for (const value of result.values) values.add(value);
    if (result.unknown) unknown = true;
  }
  return { values, unknown };
}

function resolveTypeValues(
  raw: string,
  ctx: ParsedSource,
  seen: Set<string> = new Set(),
): StaticStringSet {
  const text = normalizeExpression(raw);
  if (text === "") return { values: new Set(), unknown: true };
  if (seen.has(text)) return { values: new Set(), unknown: true };
  const nextSeen = new Set(seen);
  nextSeen.add(text);
  if (STATIC_STRING.test(text)) {
    return { values: new Set([unquoteString(text)]), unknown: false };
  }
  if (STATIC_TEMPLATE.test(text)) {
    return { values: new Set([text.slice(1, -1)]), unknown: false };
  }
  if (STATIC_NUMBER.test(text) || text === "true" || text === "false") {
    return { values: new Set([text]), unknown: false };
  }
  if (text === "undefined" || text === "null") {
    return { values: new Set([undefined]), unknown: false };
  }
  const template = templateLiteralParts(text);
  if (template !== null) {
    let values = [""];
    let unknown = false;
    for (const part of template) {
      if (part.kind === "text") {
        values = values.map((value) => value + part.value);
        continue;
      }
      const inner = resolveTypeValues(part.value, ctx, nextSeen);
      if (inner.unknown) unknown = true;
      const choices = [...inner.values].map((value) => (value === undefined ? "undefined" : value));
      if (choices.length === 0) {
        unknown = true;
        choices.push(UNKNOWN_TEXT);
      }
      const next: string[] = [];
      for (const prefix of values) {
        for (const choice of choices) {
          if (next.length < 64) next.push(prefix + choice);
        }
      }
      values = next;
    }
    return { values: new Set(values), unknown };
  }
  if (parseMemberAccess(text) !== null) {
    const raws = resolveMemberRaws(text, ctx, nextSeen);
    if (raws.length === 0) return { values: new Set(), unknown: true };
    return unionStaticStrings(raws.map((value) => resolveTypeValues(value, ctx, nextSeen)));
  }
  if (isIdentifier(text)) {
    const initializers = valueInitializers(ctx, text);
    if (initializers.length === 0) return { values: new Set(), unknown: true };
    return unionStaticStrings(initializers.map((value) => resolveTypeValues(value, ctx, nextSeen)));
  }
  const conditional = splitConditional(text);
  if (conditional !== null) {
    return unionStaticStrings([
      resolveTypeValues(conditional.consequent, ctx, nextSeen),
      resolveTypeValues(conditional.alternate, ctx, nextSeen),
    ]);
  }
  const logical = splitTopLevelLogical(text);
  if (logical !== null) {
    if (logical.operator === "&&") return resolveTypeValues(logical.right, ctx, nextSeen);
    return unionStaticStrings([
      resolveTypeValues(logical.left, ctx, nextSeen),
      resolveTypeValues(logical.right, ctx, nextSeen),
    ]);
  }
  const concat = splitConcatenation(text);
  if (concat !== null) {
    const left = resolveTypeValues(concat.left, ctx, nextSeen);
    const right = resolveTypeValues(concat.right, ctx, nextSeen);
    if (left.unknown || right.unknown) return { values: new Set(), unknown: true };
    const values = new Set<string | undefined>();
    for (const prefix of left.values) {
      for (const suffix of right.values) {
        if (prefix === undefined || suffix === undefined) continue;
        values.add(prefix + suffix);
      }
    }
    return { values, unknown: false };
  }
  return { values: new Set(), unknown: true };
}

function isStaticStyleScalar(raw: string, ctx: ParsedSource, seen: Set<string>): boolean {
  const text = normalizeExpression(raw);
  if (text === "") return false;
  if (seen.has(text)) return false;
  const nextSeen = new Set(seen);
  nextSeen.add(text);
  if (STATIC_STRING.test(text) || STATIC_TEMPLATE.test(text) || STATIC_NUMBER.test(text)) {
    return true;
  }
  if (text === "true" || text === "false" || text === "null" || text === "undefined") return true;
  const template = templateLiteralParts(text);
  if (template !== null) {
    return template.every(
      (part) => part.kind === "text" || isStaticStyleScalar(part.value, ctx, nextSeen),
    );
  }
  if (parseMemberAccess(text) !== null) {
    const raws = resolveMemberRaws(text, ctx, nextSeen);
    return raws.length > 0 && raws.every((value) => isStaticStyleScalar(value, ctx, nextSeen));
  }
  if (isIdentifier(text)) {
    const initializers = valueInitializers(ctx, text);
    return (
      initializers.length > 0 &&
      initializers.every((value) => isStaticStyleScalar(value, ctx, nextSeen))
    );
  }
  const conditional = splitConditional(text);
  if (conditional !== null) {
    return (
      isStaticStyleScalar(conditional.consequent, ctx, nextSeen) &&
      isStaticStyleScalar(conditional.alternate, ctx, nextSeen)
    );
  }
  const logical = splitTopLevelLogical(text);
  if (logical !== null) {
    if (logical.operator === "&&") return isStaticStyleScalar(logical.right, ctx, nextSeen);
    return (
      isStaticStyleScalar(logical.left, ctx, nextSeen) &&
      isStaticStyleScalar(logical.right, ctx, nextSeen)
    );
  }
  const concat = splitConcatenation(text);
  if (concat !== null) {
    return (
      isStaticStyleScalar(concat.left, ctx, nextSeen) &&
      isStaticStyleScalar(concat.right, ctx, nextSeen)
    );
  }
  return false;
}

function stylePropertyAllowed(name: string): boolean {
  return name.startsWith("--") || DYNAMIC_STYLE_PROPERTIES.has(name);
}

function analyzeStyleTemplate(text: string, ctx: ParsedSource, seen: Set<string>): string[] {
  const parts = templateLiteralParts(text);
  if (parts === null) return [`sets static value ${text}`];
  let synthetic = "";
  let hasDynamic = false;
  for (const part of parts) {
    if (part.kind === "text") {
      synthetic += part.value;
      continue;
    }
    if (isStaticStyleScalar(part.value, ctx, seen)) {
      synthetic += "\u0001";
      continue;
    }
    hasDynamic = true;
    synthetic += UNKNOWN_TEXT;
  }
  const problems: string[] = [];
  for (const rawDeclaration of synthetic.split(";")) {
    const declaration = rawDeclaration.trim();
    if (declaration === "") continue;
    const colon = declaration.indexOf(":");
    if (colon === -1) {
      problems.push(
        declaration.includes(UNKNOWN_TEXT) || declaration.includes("\u0001")
          ? `uses a dynamic style declaration (${declaration.replaceAll(UNKNOWN_TEXT, "$" + "{...}").replaceAll("\u0001", "$" + "{static}")})`
          : `has an unrecognized style declaration (${declaration})`,
      );
      continue;
    }
    const property = declaration.slice(0, colon).trim();
    const value = declaration.slice(colon + 1).trim();
    if (
      property === "" ||
      property.includes(UNKNOWN_TEXT) ||
      property.includes("\u0001") ||
      !/^(?:--[\w-]+|[A-Za-z][\w-]*)$/.test(property)
    ) {
      problems.push(`uses a dynamic CSS property (${property || declaration})`);
      continue;
    }
    const dynamic = value.includes(UNKNOWN_TEXT);
    if (property.startsWith("--")) {
      if (!dynamic) {
        problems.push(`sets static literal "${property}: ${value.replaceAll("\u0001", "…")}"`);
      }
      continue;
    }
    if (!dynamic) {
      problems.push(`sets static literal "${property}: ${value.replaceAll("\u0001", "…")}"`);
      continue;
    }
    if (!stylePropertyAllowed(property)) {
      problems.push(`sets unreviewed dynamic property "${property}"`);
    }
  }
  if (problems.length === 0 && !hasDynamic) {
    problems.push(`sets static value ${text}`);
  }
  return problems;
}

function analyzeStyleObject(body: string, ctx: ParsedSource, seen: Set<string>): string[] {
  const problems: string[] = [];
  const resolved = objectEntriesFromBody(body, ctx, seen);
  if (resolved.unknown) problems.push("spreads an unresolved style value");
  for (const entry of resolved.entries) {
    if (entry.kind === "computed") {
      problems.push(`uses a computed property ([${entry.keyRaw}])`);
      continue;
    }
    const key = entry.key;
    const value = entry.value;
    if (isStaticStyleScalar(value, ctx, seen)) {
      problems.push(`sets static literal "${key}: ${value}"`);
      continue;
    }
    if (!stylePropertyAllowed(key)) {
      problems.push(`sets unreviewed dynamic property "${key}"`);
    }
  }
  return [...new Set(problems)];
}

function analyzeStyleExpression(
  raw: string,
  ctx: ParsedSource,
  targetTag: string | null = null,
): string[] {
  const text = normalizeExpression(raw);
  if (text === "") return [];
  return analyzeStyleValue(text, ctx, targetTag, new Set());
}

function analyzeStyleValue(
  input: string,
  ctx: ParsedSource,
  targetTag: string | null,
  seen: Set<string>,
): string[] {
  const text = normalizeExpression(input);
  if (text === "") return [];
  if (text === "undefined" || text === "null" || text === "false") return [];
  if (
    expressionAllowed(STYLE_EXPRESSION_ALLOWLIST, ctx.path, targetTag, canonicalExpression(text))
  ) {
    return [];
  }
  if (seen.has(text)) return [`cannot statically resolve style expression "${text}"`];
  const nextSeen = new Set(seen);
  nextSeen.add(text);
  const object = objectLiteralBody(text);
  if (object !== null) return analyzeStyleObject(object, ctx, nextSeen);
  if (STATIC_STRING.test(text) || STATIC_NUMBER.test(text)) {
    return [`sets static value ${text}`];
  }
  if (STATIC_TEMPLATE.test(text)) return [`sets static value ${text}`];
  if (templateLiteralParts(text) !== null) return analyzeStyleTemplate(text, ctx, nextSeen);
  const conditional = splitConditional(text);
  if (conditional !== null) {
    return [
      ...analyzeStyleValue(conditional.consequent, ctx, targetTag, nextSeen),
      ...analyzeStyleValue(conditional.alternate, ctx, targetTag, nextSeen),
    ];
  }
  const logical = splitTopLevelLogical(text);
  if (logical !== null) {
    if (logical.operator === "&&") {
      return analyzeStyleValue(logical.right, ctx, targetTag, nextSeen);
    }
    return [
      ...analyzeStyleValue(logical.left, ctx, targetTag, nextSeen),
      ...analyzeStyleValue(logical.right, ctx, targetTag, nextSeen),
    ];
  }
  const concat = splitConcatenation(text);
  if (concat !== null) {
    if (isStaticStyleScalar(text, ctx, nextSeen)) return [`sets static value ${text}`];
    return [`cannot statically resolve style expression "${text}"`];
  }
  if (parseMemberAccess(text) !== null) {
    const raws = resolveMemberRaws(text, ctx, nextSeen);
    if (raws.length === 0) return [`cannot statically resolve style expression "${text}"`];
    return raws.flatMap((value) => analyzeStyleValue(value, ctx, targetTag, nextSeen));
  }
  if (isIdentifier(text)) {
    const initializers = valueInitializers(ctx, text);
    if (initializers.length === 0) return [`cannot statically resolve style expression "${text}"`];
    return initializers.flatMap((value) => analyzeStyleValue(value, ctx, targetTag, nextSeen));
  }
  return [`cannot statically resolve style expression "${text}"`];
}

// ---------------------------------------------------------------------------
// Allowlisted helper implementations and class-prop forwarding

type ResolvedHelper = { name: string; definitions: string[] };

// Resolve a local helper name to its function-like definitions, following
// simple const aliases and const-object members. A cycle in the alias chain
// simply resolves to nothing (the caller sees an unresolved helper and fails
// closed).
function resolveHelperCallables(
  ctx: ParsedSource,
  name: string,
  seen: Set<string> = new Set(),
): ResolvedHelper[] {
  if (seen.has(name)) return [];
  const nextSeen = new Set(seen);
  nextSeen.add(name);
  const grouped = new Map<string, string[]>();
  const add = (origin: string, definition: string) => {
    const defs = grouped.get(origin) ?? [];
    if (!defs.includes(definition)) defs.push(definition);
    grouped.set(origin, defs);
  };
  for (const body of ctx.functions.get(name) ?? []) add(name, body);
  for (const value of ctx.constants.get(name) ?? []) {
    const normalized = normalizeExpression(value);
    if (isFunctionLikeExpression(normalized)) {
      add(name, value);
      continue;
    }
    if (isIdentifier(normalized)) {
      for (const resolved of resolveHelperCallables(ctx, normalized, nextSeen)) {
        for (const definition of resolved.definitions) add(resolved.name, definition);
      }
      continue;
    }
    if (parseMemberAccess(normalized) !== null) {
      for (const rawValue of resolveMemberRaws(normalized, ctx, nextSeen)) {
        const rawText = normalizeExpression(rawValue);
        if (isFunctionLikeExpression(rawText)) {
          add(normalized, rawText);
        } else if (isIdentifier(rawText)) {
          for (const resolved of resolveHelperCallables(ctx, rawText, nextSeen)) {
            for (const definition of resolved.definitions) add(resolved.name, definition);
          }
        }
      }
    }
  }
  return [...grouped.entries()].map(([resolvedName, definitions]) => ({
    name: resolvedName,
    definitions,
  }));
}

function helperDefinitions(ctx: ParsedSource, name: string): string[] {
  return resolveHelperCallables(ctx, name).flatMap((resolved) => resolved.definitions);
}

function helperNameFromCall(text: string): string | null {
  const match = /^([A-Za-z_$][\w$]*)\s*\(/.exec(text);
  return match?.[1] ?? null;
}

function helperBodyForwardsClassProp(definition: string): boolean {
  return /\bprops(?:(?:\.|\?\.)(?:class|className|[A-Za-z_$][\w$]*Class)\b|(?:\?\.)?\[\s*["'](?:class|className|[A-Za-z_$][\w$]*Class)["']\s*\])/.test(
    definition,
  );
}

function stripTrailingFilters(text: string): string {
  let current = text.trim();
  while (true) {
    const call = splitTrailingMethodCall(current, "filter");
    if (call === null) return current;
    current = call.receiver.trim();
  }
}

function helperParameterNames(definition: string): string[] {
  const text = normalizeExpression(definition);
  const single = /^(?:async\s+)?([A-Za-z_$][\w$]*)\s*=>/.exec(text);
  if (single !== null) return single[1] === undefined ? [] : [single[1]];
  const open = text.indexOf("(");
  if (open === -1) return [];
  const close = matchingClose(text, open);
  if (close <= open) return [];
  const names: string[] = [];
  for (const rawParam of splitTopLevel(text.slice(open + 1, close), ",")) {
    let param = rawParam.trim();
    if (param === "") continue;
    if (param.startsWith("...")) param = param.slice(3).trim();
    const colon = topLevelChars(param).find((entry) => entry.ch === ":");
    if (colon !== undefined) param = param.slice(0, colon.index).trim();
    if (isIdentifier(param)) {
      names.push(param);
      continue;
    }
    if (param.startsWith("{") || param.startsWith("[")) {
      for (const word of stripJsComments(param).match(/[A-Za-z_$][\w$]*/g) ?? []) {
        names.push(word);
      }
    }
  }
  return names;
}

function helperMethodArgumentExpressions(definition: string): string[] {
  const out: string[] = [];
  let index = 0;
  while (index < definition.length) {
    const ch = definition[index] ?? "";
    if (ch === '"' || ch === "'") {
      index = skipStringAt(definition, index);
      continue;
    }
    if (ch === "`") {
      index = skipTemplateAt(definition, index);
      continue;
    }
    if (ch === "/" && definition[index + 1] === "/") {
      index = skipLineComment(definition, index + 2);
      continue;
    }
    if (ch === "/" && definition[index + 1] === "*") {
      index = skipBlockComment(definition, index + 2);
      continue;
    }
    if (ch === ".") {
      const match = /^\.(?:push|unshift)\(/.exec(definition.slice(index));
      if (match !== null) {
        const open = index + match[0].length - 1;
        const close = matchingClose(definition, open);
        if (close > open) {
          for (const arg of splitTopLevel(definition.slice(open + 1, close), ",")) {
            if (arg.trim() !== "") out.push(arg.trim());
          }
          index = close + 1;
          continue;
        }
      }
    }
    index += 1;
  }
  return out;
}

function helperClassProducingExpressions(definition: string): string[] {
  return [
    ...new Set([
      ...returnExpressionsFromDefinition(definition),
      ...helperMethodArgumentExpressions(definition),
    ]),
  ];
}

type ParsedClassCall = {
  kind: "bare" | "member";
  target: string;
  callText: string;
  args: string[];
};

function parseClassCalls(text: string): ParsedClassCall[] {
  const normalized = normalizeExpression(text);
  if (normalized === "") return [];
  if (
    normalized.startsWith("{") ||
    normalized.startsWith("[") ||
    normalized.startsWith("`") ||
    normalized.startsWith('"') ||
    normalized.startsWith("'") ||
    normalized.startsWith("(")
  ) {
    return [];
  }
  let index = 0;
  if (!IDENT_START.test(normalized[index] ?? "")) return [];
  const calls: ParsedClassCall[] = [];
  let target = "";
  // Read the first identifier.
  let segmentStart = index;
  index += 1;
  while (index < normalized.length && IDENT_PART.test(normalized[index] ?? "")) index += 1;
  target = normalized.slice(segmentStart, index);
  while (index < normalized.length) {
    const ch = normalized[index] ?? "";
    if (ch === "." || (ch === "?" && normalized[index + 1] === ".")) {
      const dotLen = ch === "?" ? 2 : 1;
      if (!IDENT_START.test(normalized[index + dotLen] ?? "")) break;
      index += dotLen;
      segmentStart = index;
      index += 1;
      while (index < normalized.length && IDENT_PART.test(normalized[index] ?? "")) index += 1;
      target += (dotLen === 2 ? "?." : ".") + normalized.slice(segmentStart, index);
      continue;
    }
    if (
      ch === "(" ||
      (ch === "?" && normalized[index + 1] === "." && normalized[index + 2] === "(")
    ) {
      const open = ch === "?" ? index + 2 : index;
      const close = matchingClose(normalized, open);
      if (close < 0) break;
      const argsText = normalized.slice(open + 1, close);
      calls.push({
        kind: target.includes(".") || target.includes("?.") ? "member" : "bare",
        target,
        callText: normalized.slice(0, close + 1),
        args: argsText.trim() === "" ? [] : splitTopLevel(argsText, ",").map((arg) => arg.trim()),
      });
      index = close + 1;
      continue;
    }
    break;
  }
  return calls;
}

function resolveClassCallTargets(ctx: ParsedSource, call: ParsedClassCall): ResolvedHelper[] {
  if (call.kind === "bare") return resolveHelperCallables(ctx, call.target);
  const normalizedTarget = normalizeExpression(call.target);
  if (parseMemberAccess(normalizedTarget) === null) return [];
  const definitions: string[] = [];
  for (const rawValue of resolveMemberRaws(normalizedTarget, ctx, new Set())) {
    const rawText = normalizeExpression(rawValue);
    if (isFunctionLikeExpression(rawText)) {
      definitions.push(rawValue);
      continue;
    }
    if (isIdentifier(rawText)) {
      definitions.push(...helperDefinitions(ctx, rawText));
    }
  }
  if (definitions.length === 0) return [];
  return [{ name: normalizedTarget, definitions }];
}

function classCallAllowed(filePath: string, canonicalCall: string): boolean {
  return (
    CLASS_CALL_ALLOWLIST[filePath]?.some((entry) => entry.expression.test(canonicalCall)) ?? false
  );
}

type ClassCallAuditState = {
  targetTag: string | null;
  violations: string[];
  stack: Set<string>;
  audited: Set<string>;
  paramFlow: Map<string, boolean>;
  includeTokenChecks: boolean;
};

function recordClassAuditViolation(state: ClassCallAuditState, message: string): void {
  if (!state.violations.includes(message)) state.violations.push(message);
}

function auditClassCall(
  call: ParsedClassCall,
  ctx: ParsedSource,
  state: ClassCallAuditState,
  location: string,
  resolveConsts: boolean,
): void {
  const resolved = resolveClassCallTargets(ctx, call);
  if (resolved.length > 0) {
    let argsNeedAudit = false;
    for (const helper of resolved) {
      if (auditResolvedClassHelper(ctx, helper, state, location)) argsNeedAudit = true;
    }
    if (argsNeedAudit) {
      for (const argument of call.args) {
        walkClassProducing(argument, ctx, state, new Set(), new Set(), null, resolveConsts);
      }
    }
    return;
  }
  const canonicalCall = canonicalExpression(call.callText);
  if (classCallAllowed(ctx.path, canonicalCall)) return;
  recordClassAuditViolation(
    state,
    `${location}class helper call "${canonicalCall}" cannot be statically resolved: add an output contract for a local helper or a precise call exception`,
  );
}

function auditResolvedClassHelper(
  ctx: ParsedSource,
  helper: ResolvedHelper,
  state: ClassCallAuditState,
  location: string,
): boolean {
  const key = `${ctx.path}::${helper.name}`;
  if (state.stack.has(key)) {
    recordClassAuditViolation(state, `${location}class helper cycle detected at ${helper.name}`);
    return false;
  }
  const contract = CLASS_HELPER_WORD_CONTRACTS[key];
  if (contract === undefined) {
    recordClassAuditViolation(
      state,
      `${location}class helper ${helper.name} has no output contract`,
    );
  }
  if (state.audited.has(key)) return state.paramFlow.get(key) ?? false;
  state.audited.add(key);
  state.stack.add(key);
  let usesParams = false;
  try {
    for (const definition of helper.definitions) {
      const rawTokens = new Set(classHelperBodyTokens(definition));
      for (const token of rawTokens) {
        if (isRawButtonClass(token)) {
          recordClassAuditViolation(
            state,
            `${location}class helper ${helper.name} contains raw button class "${token}"`,
          );
        }
      }
      if (contract !== undefined) {
        const allowedWords = new Set(contract.split(" ").filter(Boolean));
        for (const word of new Set(stripJsComments(definition).match(/[A-Za-z_$][\w$]*/g) ?? [])) {
          if (!allowedWords.has(word)) {
            recordClassAuditViolation(
              state,
              `${location}class helper ${helper.name} introduces unreviewed token "${word}"`,
            );
          }
        }
      }
      if (state.includeTokenChecks) {
        for (const expression of helperClassProducingExpressions(definition)) {
          const evaluated = collectClassStrings(expression, ctx, state.targetTag, new Set());
          for (const token of tokensFromStrings(evaluated.values)) {
            if (isRawButtonClass(token) && !rawTokens.has(token)) {
              recordClassAuditViolation(
                state,
                `${location}class helper ${helper.name} produces raw button class "${token}"`,
              );
            }
          }
        }
      }
      const params = new Set(helperParameterNames(definition));
      const usedParams = new Set<string>();
      for (const expression of helperClassProducingExpressions(definition)) {
        walkClassProducing(expression, ctx, state, new Set(), params, usedParams, false);
      }
      if (usedParams.size > 0) usesParams = true;
    }
  } finally {
    state.stack.delete(key);
  }
  state.paramFlow.set(key, usesParams);
  return usesParams;
}

function walkClassProducing(
  raw: string,
  ctx: ParsedSource,
  state: ClassCallAuditState,
  seen: Set<string>,
  paramNames: Set<string>,
  usedParams: Set<string> | null,
  resolveConsts: boolean,
): void {
  const text = normalizeExpression(raw);
  if (text === "") return;
  if (STATIC_STRING.test(text) || STATIC_TEMPLATE.test(text) || STATIC_NUMBER.test(text)) return;
  if (text === "undefined" || text === "null" || text === "true" || text === "false") return;
  if (seen.has(text)) return;
  const nextSeen = new Set(seen);
  nextSeen.add(text);
  const template = templateLiteralParts(text);
  if (template !== null) {
    for (const part of template) {
      if (part.kind === "expr") {
        walkClassProducing(part.value, ctx, state, nextSeen, paramNames, usedParams, resolveConsts);
      }
    }
    return;
  }
  const joinCall = splitTrailingMethodCall(text, "join");
  if (joinCall !== null) {
    const receiver = stripTrailingFilters(joinCall.receiver);
    walkClassProducing(receiver, ctx, state, nextSeen, paramNames, usedParams, resolveConsts);
    if (joinCall.args.trim() !== "") {
      walkClassProducing(
        joinCall.args,
        ctx,
        state,
        nextSeen,
        paramNames,
        usedParams,
        resolveConsts,
      );
    }
    return;
  }
  const arrayText = stripTrailingFilters(text);
  const arrayItems = arrayLiteralItems(arrayText);
  if (arrayItems !== null) {
    for (const item of arrayItems) {
      walkClassProducing(
        item.startsWith("...") ? item.slice(3) : item,
        ctx,
        state,
        nextSeen,
        paramNames,
        usedParams,
        resolveConsts,
      );
    }
    return;
  }
  const conditional = splitConditional(text);
  if (conditional !== null) {
    walkClassProducing(
      conditional.consequent,
      ctx,
      state,
      nextSeen,
      paramNames,
      usedParams,
      resolveConsts,
    );
    walkClassProducing(
      conditional.alternate,
      ctx,
      state,
      nextSeen,
      paramNames,
      usedParams,
      resolveConsts,
    );
    return;
  }
  const logical = splitTopLevelLogical(text);
  if (logical !== null) {
    if (logical.operator === "&&") {
      walkClassProducing(
        logical.right,
        ctx,
        state,
        nextSeen,
        paramNames,
        usedParams,
        resolveConsts,
      );
    } else {
      walkClassProducing(logical.left, ctx, state, nextSeen, paramNames, usedParams, resolveConsts);
      walkClassProducing(
        logical.right,
        ctx,
        state,
        nextSeen,
        paramNames,
        usedParams,
        resolveConsts,
      );
    }
    return;
  }
  const concat = splitConcatenation(text);
  if (concat !== null) {
    walkClassProducing(concat.left, ctx, state, nextSeen, paramNames, usedParams, resolveConsts);
    walkClassProducing(concat.right, ctx, state, nextSeen, paramNames, usedParams, resolveConsts);
    return;
  }
  if (isIdentifier(text)) {
    if (paramNames.has(text)) {
      usedParams?.add(text);
      return;
    }
    if (!resolveConsts) return;
    const initializers = valueInitializers(ctx, text);
    if (initializers.length > 0) {
      for (const value of initializers) {
        walkClassProducing(value, ctx, state, nextSeen, paramNames, usedParams, resolveConsts);
      }
    }
    return;
  }
  if (paramNames.size > 0) {
    for (const word of stripJsComments(text).match(/[A-Za-z_$][\w$]*/g) ?? []) {
      if (paramNames.has(word)) usedParams?.add(word);
    }
  }
  const calls = parseClassCalls(text);
  if (calls.length === 0) {
    // Parenthesized expressions and immediately-invoked arrows can hide a
    // helper call after the leading grouping character. Object literals are
    // intentionally opaque here; their literals/words are covered by the
    // helper contracts.
    if (!text.startsWith("{") && !text.startsWith("[")) {
      for (const call of callsInText(text)) {
        auditClassCall(call, ctx, state, "", resolveConsts);
      }
    }
    return;
  }
  for (const call of calls) {
    auditClassCall(call, ctx, state, "", resolveConsts);
  }
}

function auditClassExpressionCalls(
  file: ParsedSource,
  element: ParsedElement,
  raw: string,
): Violation[] {
  if (isPrimitiveImplementation(file.path)) return [];
  const state: ClassCallAuditState = {
    targetTag: element.tag,
    violations: [],
    stack: new Set(),
    audited: new Set(),
    paramFlow: new Map(),
    includeTokenChecks: true,
  };
  walkClassProducing(raw, file, state, new Set(), new Set(), null, true);
  return state.violations.map((message) => `${where(file, element)} ${message}`);
}

function auditContractHelperDefinitions(files: ParsedSource[]): Violation[] {
  const violations: Violation[] = [];
  const byPath = new Map(files.map((file) => [file.path, file]));
  for (const key of Object.keys(CLASS_HELPER_WORD_CONTRACTS)) {
    const separator = key.lastIndexOf("::");
    if (separator === -1) continue;
    const path = key.slice(0, separator);
    const name = key.slice(separator + 2);
    const file = byPath.get(path);
    if (file === undefined) continue;
    const state: ClassCallAuditState = {
      targetTag: null,
      violations: [],
      stack: new Set(),
      audited: new Set(),
      paramFlow: new Map(),
      includeTokenChecks: true,
    };
    const resolved = resolveHelperCallables(file, name);
    for (const helper of resolved) auditResolvedClassHelper(file, helper, state, "");
    for (const message of state.violations) violations.push(`${path} ${message}`);
  }
  return violations;
}

function containsPropForwardingToken(text: string): boolean {
  const visit = (chunk: string): boolean => {
    let index = 0;
    while (index < chunk.length) {
      const ch = chunk[index] ?? "";
      if (ch === '"' || ch === "'") {
        index = skipStringAt(chunk, index);
        continue;
      }
      if (ch === "`") {
        let cursor = index + 1;
        while (cursor < chunk.length) {
          const current = chunk[cursor] ?? "";
          if (current === "\\") {
            cursor += 2;
            continue;
          }
          if (current === "`") {
            cursor += 1;
            break;
          }
          if (current === "$" && chunk[cursor + 1] === "{") {
            const end = skipBracedExpressionAt(chunk, cursor + 1);
            if (end > cursor + 2 && chunk[end - 1] === "}") {
              if (visit(chunk.slice(cursor + 2, end - 1))) return true;
              cursor = end;
              continue;
            }
          }
          cursor += 1;
        }
        index = cursor;
        continue;
      }
      if (ch === "/" && chunk[index + 1] === "/") {
        index = skipLineComment(chunk, index + 2);
        continue;
      }
      if (ch === "/" && chunk[index + 1] === "*") {
        index = skipBlockComment(chunk, index + 2);
        continue;
      }
      if (IDENT_START.test(ch)) {
        const start = index;
        index += 1;
        while (index < chunk.length && IDENT_PART.test(chunk[index] ?? "")) index += 1;
        if (chunk.slice(start, index) === "props") {
          const rest = chunk.slice(index);
          if (
            /^\s*(?:(?:\.|\?\.)\s*(?:class|className|[A-Za-z_$][\w$]*Class)\b|(?:\?\.)?\s*\[\s*["'](?:class|className|[A-Za-z_$][\w$]*Class)["']\s*\])/.test(
              rest,
            )
          ) {
            return true;
          }
        }
        continue;
      }
      index += 1;
    }
    return false;
  };
  return visit(text);
}

function callsInText(text: string): ParsedClassCall[] {
  const out: ParsedClassCall[] = [];
  const seen = new Set<string>();
  const visit = (chunk: string) => {
    let index = 0;
    while (index < chunk.length) {
      const ch = chunk[index] ?? "";
      if (ch === '"' || ch === "'") {
        index = skipStringAt(chunk, index);
        continue;
      }
      if (ch === "`") {
        let cursor = index + 1;
        while (cursor < chunk.length) {
          const current = chunk[cursor] ?? "";
          if (current === "\\") {
            cursor += 2;
            continue;
          }
          if (current === "`") {
            cursor += 1;
            break;
          }
          if (current === "$" && chunk[cursor + 1] === "{") {
            const end = skipBracedExpressionAt(chunk, cursor + 1);
            if (end > cursor + 2 && chunk[end - 1] === "}") {
              visit(chunk.slice(cursor + 2, end - 1));
              cursor = end;
              continue;
            }
          }
          cursor += 1;
        }
        index = cursor;
        continue;
      }
      if (ch === "/" && chunk[index + 1] === "/") {
        index = skipLineComment(chunk, index + 2);
        continue;
      }
      if (ch === "/" && chunk[index + 1] === "*") {
        index = skipBlockComment(chunk, index + 2);
        continue;
      }
      if (IDENT_START.test(ch)) {
        const calls = parseClassCalls(chunk.slice(index));
        for (const call of calls) {
          if (seen.has(call.callText)) continue;
          seen.add(call.callText);
          out.push(call);
        }
        index += 1;
        continue;
      }
      index += 1;
    }
  };
  visit(text);
  return out;
}

// Follow class constants, templates, arrays, joins, conditional/logical
// branches, and local helper bodies to see whether a class prop is forwarded.
function usesClassPropForwarding(
  raw: string,
  ctx: ParsedSource,
  seen: Set<string> = new Set(),
): boolean {
  const text = normalizeExpression(raw);
  if (text === "" || seen.has(text)) return false;
  if (isPropForwardedClass(text)) return true;
  const nextSeen = new Set(seen);
  nextSeen.add(text);
  if (containsPropForwardingToken(text)) return true;
  const joinCall = splitTrailingMethodCall(text, "join");
  if (joinCall !== null) {
    const receiver = stripFilterBoolean(normalizeExpression(joinCall.receiver));
    if (usesClassPropForwarding(receiver, ctx, nextSeen)) return true;
    return joinCall.args.trim() !== "" && usesClassPropForwarding(joinCall.args, ctx, nextSeen);
  }
  const items = arrayLiteralItems(text);
  if (items !== null) {
    return items.some(
      (item) => !item.startsWith("...") && usesClassPropForwarding(item, ctx, nextSeen),
    );
  }
  const conditional = splitConditional(text);
  if (conditional !== null) {
    return (
      usesClassPropForwarding(conditional.condition, ctx, nextSeen) ||
      usesClassPropForwarding(conditional.consequent, ctx, nextSeen) ||
      usesClassPropForwarding(conditional.alternate, ctx, nextSeen)
    );
  }
  const logical = splitTopLevelLogical(text);
  if (logical !== null) {
    return (
      usesClassPropForwarding(logical.left, ctx, nextSeen) ||
      usesClassPropForwarding(logical.right, ctx, nextSeen)
    );
  }
  const concat = splitConcatenation(text);
  if (concat !== null) {
    return (
      usesClassPropForwarding(concat.left, ctx, nextSeen) ||
      usesClassPropForwarding(concat.right, ctx, nextSeen)
    );
  }
  const template = templateLiteralParts(text);
  if (template !== null) {
    return template.some(
      (part) => part.kind === "expr" && usesClassPropForwarding(part.value, ctx, nextSeen),
    );
  }
  const helperName = helperNameFromCall(text);
  if (helperName !== null) {
    const open = text.indexOf("(");
    const close = open === -1 ? -1 : matchingClose(text, open);
    if (open !== -1 && close > open) {
      for (const argument of splitTopLevel(text.slice(open + 1, close), ",")) {
        if (argument.trim() !== "" && usesClassPropForwarding(argument, ctx, nextSeen)) {
          return true;
        }
      }
    }
    const definitions = helperDefinitions(ctx, helperName);
    for (const definition of definitions) {
      if (helperBodyForwardsClassProp(definition)) return true;
      for (const call of callsInText(definition)) {
        if (usesClassPropForwarding(call.callText, ctx, nextSeen)) return true;
      }
    }
  } else {
    for (const call of parseClassCalls(text)) {
      if (call.callText !== text) continue;
      for (const helper of resolveClassCallTargets(ctx, call)) {
        for (const definition of helper.definitions) {
          if (helperBodyForwardsClassProp(definition)) return true;
          for (const nested of callsInText(definition)) {
            if (usesClassPropForwarding(nested.callText, ctx, nextSeen)) return true;
          }
        }
      }
    }
  }
  if (parseMemberAccess(text) !== null) {
    return resolveMemberRaws(text, ctx, nextSeen).some((value) =>
      usesClassPropForwarding(value, ctx, nextSeen),
    );
  }
  if (isIdentifier(text)) {
    return valueInitializers(ctx, text).some((value) =>
      usesClassPropForwarding(value, ctx, nextSeen),
    );
  }
  return false;
}

function skipTriviaText(text: string, index: number): number {
  let current = index;
  while (current < text.length) {
    const ch = text[current] ?? "";
    if (/\s/.test(ch)) {
      current += 1;
      continue;
    }
    if (ch === "/" && text[current + 1] === "/") {
      current = skipLineComment(text, current + 2);
      continue;
    }
    if (ch === "/" && text[current + 1] === "*") {
      current = skipBlockComment(text, current + 2);
      continue;
    }
    break;
  }
  return current;
}

function topLevelArrowIndex(text: string): number {
  let paren = 0;
  let bracket = 0;
  let brace = 0;
  let index = 0;
  while (index < text.length - 1) {
    const ch = text[index] ?? "";
    if (ch === '"' || ch === "'") {
      index = skipStringAt(text, index);
      continue;
    }
    if (ch === "`") {
      index = skipTemplateAt(text, index);
      continue;
    }
    if (ch === "/" && text[index + 1] === "/") {
      index = skipLineComment(text, index + 2);
      continue;
    }
    if (ch === "/" && text[index + 1] === "*") {
      index = skipBlockComment(text, index + 2);
      continue;
    }
    if (ch === "(") paren += 1;
    else if (ch === ")") paren = Math.max(0, paren - 1);
    else if (ch === "[") bracket += 1;
    else if (ch === "]") bracket = Math.max(0, bracket - 1);
    else if (ch === "{") brace += 1;
    else if (ch === "}") brace = Math.max(0, brace - 1);
    else if (ch === "=" && text[index + 1] === ">" && paren === 0 && bracket === 0 && brace === 0) {
      return index;
    }
    index += 1;
  }
  return -1;
}

function functionBodyBraceIndex(text: string): number {
  const trimmedEnd = text.trimEnd().length - 1;
  let index = 0;
  while (index < text.length) {
    const ch = text[index] ?? "";
    if (ch === '"' || ch === "'") {
      index = skipStringAt(text, index);
      continue;
    }
    if (ch === "`") {
      index = skipTemplateAt(text, index);
      continue;
    }
    if (ch === "/" && text[index + 1] === "/") {
      index = skipLineComment(text, index + 2);
      continue;
    }
    if (ch === "/" && text[index + 1] === "*") {
      index = skipBlockComment(text, index + 2);
      continue;
    }
    if (ch === "{") {
      const close = matchingClose(text, index);
      if (close === trimmedEnd) return index;
      if (close < 0) return -1;
      index = close + 1;
      continue;
    }
    index += 1;
  }
  return -1;
}

function returnExpressionsFromDefinition(raw: string): string[] {
  const text = raw.trim();
  if (text === "") return [];
  const arrowIndex = topLevelArrowIndex(text);
  if (arrowIndex !== -1) {
    const expressionStart = skipTriviaText(text, arrowIndex + 2);
    if (expressionStart < text.length && text[expressionStart] !== "{") {
      return [text.slice(expressionStart).trim()];
    }
  }
  const bodyOpen = functionBodyBraceIndex(text);
  if (bodyOpen === -1) return [];
  const bodyClose = matchingClose(text, bodyOpen);
  if (bodyClose < 0) return [];
  const out: string[] = [];
  let index = bodyOpen + 1;
  let pendingFunction = false;
  let nestedFunctionDepth = 0;
  const braces: ("control" | "nested")[] = [];
  while (index < bodyClose) {
    const ch = text[index] ?? "";
    if (ch === '"' || ch === "'") {
      index = skipStringAt(text, index);
      continue;
    }
    if (ch === "`") {
      index = skipTemplateAt(text, index);
      continue;
    }
    if (ch === "/" && text[index + 1] === "/") {
      index = skipLineComment(text, index + 2);
      continue;
    }
    if (ch === "/" && text[index + 1] === "*") {
      index = skipBlockComment(text, index + 2);
      continue;
    }
    if (IDENT_START.test(ch)) {
      const wordStart = index;
      index += 1;
      while (index < bodyClose && IDENT_PART.test(text[index] ?? "")) index += 1;
      const word = text.slice(wordStart, index);
      if (word === "function") {
        pendingFunction = true;
        continue;
      }
      if (word !== "return" || nestedFunctionDepth > 0) continue;
      const expressionStart = skipTriviaText(text, index);
      let cursor = expressionStart;
      let expressionDepth = 0;
      while (cursor < bodyClose) {
        const current = text[cursor] ?? "";
        if (current === '"' || current === "'") {
          cursor = skipStringAt(text, cursor);
          continue;
        }
        if (current === "`") {
          cursor = skipTemplateAt(text, cursor);
          continue;
        }
        if (current === "/" && text[cursor + 1] === "/") {
          cursor = skipLineComment(text, cursor + 2);
          continue;
        }
        if (current === "/" && text[cursor + 1] === "*") {
          cursor = skipBlockComment(text, cursor + 2);
          continue;
        }
        if (current === "(" || current === "[" || current === "{") expressionDepth += 1;
        else if (current === ")" || current === "]" || current === "}") {
          if (expressionDepth === 0) break;
          expressionDepth -= 1;
        } else if (current === ";" && expressionDepth === 0) break;
        cursor += 1;
      }
      const expression = text.slice(expressionStart, cursor).trim();
      if (expression !== "") out.push(expression);
      index = cursor;
      continue;
    }
    if (ch === "{") {
      let previous = index - 1;
      while (previous >= 0 && /\s/.test(text[previous] ?? "")) previous -= 1;
      const arrowBody = previous >= 1 && text[previous] === ">" && text[previous - 1] === "=";
      if (arrowBody || pendingFunction) {
        nestedFunctionDepth += 1;
        braces.push("nested");
        pendingFunction = false;
      } else {
        braces.push("control");
      }
      index += 1;
      continue;
    }
    if (ch === "}") {
      const kind = braces.pop();
      if (kind === "nested") nestedFunctionDepth = Math.max(0, nestedFunctionDepth - 1);
      index += 1;
      continue;
    }
    index += 1;
  }
  return out;
}

function classHelperBodyTokens(definition: string): string[] {
  const parsed = parseTsx("helper.ts", definition);
  const tokens = new Set(tokensFromStrings(parsed.literals));
  for (const expression of returnExpressionsFromDefinition(definition)) {
    for (const value of collectClassStrings(expression, parsed, null).values) {
      for (const token of tokensFromStrings([value])) tokens.add(token);
    }
  }
  return [...tokens];
}

// The call-site allowlist is only granted while the helper implementation
// still produces safe output. Any later edit that introduces a raw button
// class or a static/unreviewed style property fails this contract audit.
function classHelperContractViolations(files: ParsedSource[]): Violation[] {
  const violations: Violation[] = [];
  const byPath = new Map(files.map((file) => [file.path, file]));
  for (const [path, entries] of Object.entries(CLASS_EXPRESSION_ALLOWLIST)) {
    const file = byPath.get(path);
    if (file === undefined) continue;
    for (const entry of entries) {
      for (const name of entry.helperNames ?? []) {
        if (CLASS_HELPER_WORD_CONTRACTS[`${path}::${name}`] === undefined) {
          violations.push(`${path} allowlisted class helper ${name} has no output contract`);
        }
      }
    }
  }
  for (const key of Object.keys(CLASS_HELPER_WORD_CONTRACTS)) {
    const separator = key.lastIndexOf("::");
    if (separator === -1) continue;
    const path = key.slice(0, separator);
    const name = key.slice(separator + 2);
    const file = byPath.get(path);
    if (file === undefined) continue;
    if (resolveHelperCallables(file, name).length === 0) {
      violations.push(`${path} class helper ${name} has no local definition`);
    }
  }
  violations.push(...auditContractHelperDefinitions(files));
  return violations;
}

function styleHelperContractViolations(files: ParsedSource[]): Violation[] {
  const violations: Violation[] = [];
  const byPath = new Map(files.map((file) => [file.path, file]));
  for (const [path, entries] of Object.entries(STYLE_EXPRESSION_ALLOWLIST)) {
    const file = byPath.get(path);
    if (file === undefined) continue;
    for (const entry of entries) {
      for (const name of entry.helperNames ?? []) {
        const definitions = helperDefinitions(file, name);
        if (definitions.length === 0) {
          violations.push(`${path} allowlisted style helper ${name} has no local definition`);
          continue;
        }
        const contract = STYLE_HELPER_WORD_CONTRACTS[`${path}::${name}`];
        const allowedWords = new Set((contract ?? "").split(" ").filter(Boolean));
        if (contract === undefined) {
          violations.push(`${path} allowlisted style helper ${name} has no output contract`);
        }
        for (const definition of definitions) {
          for (const word of new Set(
            stripJsComments(definition).match(/[A-Za-z_$][\w$]*/g) ?? [],
          )) {
            if (!allowedWords.has(word)) {
              violations.push(
                `${path} allowlisted style helper ${name} introduces unreviewed token "${word}"`,
              );
            }
          }
          const returns = returnExpressionsFromDefinition(definition);
          if (returns.length === 0) {
            violations.push(
              `${path} allowlisted style helper ${name} has no auditable return expression`,
            );
            continue;
          }
          for (const expression of returns) {
            for (const problem of analyzeStyleExpression(expression, file, null)) {
              violations.push(`${path} allowlisted style helper ${name} return ${problem}`);
            }
          }
        }
      }
    }
  }
  return violations;
}

function helperContractViolations(files: ParsedSource[]): Violation[] {
  return [...classHelperContractViolations(files), ...styleHelperContractViolations(files)];
}

// ---------------------------------------------------------------------------
// Tests

function fixtureAudit(path: string, source: string) {
  const parsed = parseTsx(path, source);
  return {
    parsed,
    controls: rawControlViolations([parsed]),
    buttons: rawButtonClassViolations([parsed]),
    styles: styleViolations([parsed]),
  };
}

function withoutLocation(violations: string[]): string[] {
  return violations.map((violation) => violation.replace(/^[^:]+:\d+ /, ""));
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
    expect(genericPrimitiveImportViolations()).toEqual([]);
  });

  it("classifies every shared/ui slice as a general primitive or a domain composite", () => {
    const shared = resolve(srcRoot, "shared/ui");
    const directories = readdirSync(shared, { withFileTypes: true })
      .filter((entry) => entry.isDirectory())
      .map((entry) => entry.name)
      .sort();
    const classified = new Set([...GENERAL_PRIMITIVES, ...Object.keys(DOMAIN_COMPOSITES)]);
    const missing = directories.filter((directory) => !classified.has(directory));
    expect(missing).toEqual([]);
    expect(
      directories.filter(
        (directory) =>
          GENERAL_PRIMITIVES.has(directory) && DOMAIN_COMPOSITES[directory] !== undefined,
      ),
    ).toEqual([]);
  });

  it("audits statically resolved btn/badge/banner modifiers", () => {
    const modifiers = (source: string) => modifierViolations([parseTsx("fixture.tsx", source)]);

    expect(modifiers(`const element = <div class="badge--bogus" />;`)).toContain(
      "badge--bogus (fixture.tsx)",
    );

    const probes = modifiers(`
const element = (
  <>
    <div class={"badge--" + "bogus"} />
    <div class={\`badge--\${"bogus"}\`} />
    <div class={["badge--", "bogus"].join("")} />
    <div class={"banner--" + "bogus"} />
    <div class={"btn--" + "bogus"} />
    <div {...{ class: "badge--" + "bogus" }} />
    <Badge class={"badge--" + "bogus"} />
  </>
);
`);
    expect(probes).toContain("badge--bogus (fixture.tsx)");
    expect(probes).toContain("banner--bogus (fixture.tsx)");
    expect(probes).toContain("btn--bogus (fixture.tsx)");

    const resolved = modifiers(`
const BASE = "badge--";
const SUFFIX = "bogus";
const prefix = "banner--";
const helper = () => prefix + SUFFIX;
const element = (
  <>
    <div class={BASE + SUFFIX} />
    <div class={["badge--", SUFFIX].join("")} />
    <div class={flag ? "badge--bogus" : "safe"} />
    <div class={helper()} />
  </>
);
`);
    expect(resolved).toContain("badge--bogus (fixture.tsx)");
    expect(resolved).toContain("banner--bogus (fixture.tsx)");

    const classList = modifiers(`
const suffix = "bogus";
const element = (
  <>
    <div classList={{ ["badge--" + suffix]: true }} />
    <div classList={{ ["badge--" + "bogus"]: true }} />
    <div classList={{ active: "banner--bogus" }} />
    <div classList={{ [["badge--", "bogus"].join("")]: true }} />
    <div classList={{ ["badge--bogus" + dynamic]: true }} />
  </>
);
`);
    expect(classList).toContain("badge--bogus (fixture.tsx)");
    expect(classList).toContain("banner--bogus (fixture.tsx)");

    const dynamic = modifiers(`
const tone = () => "bogus";
const element = (
  <>
    <div class="badge--accent" />
    <div class="banner--info" />
    <div class="btn--primary" />
    <div class={\`badge--\${tone()}\`} />
    <div class={["badge--", tone()].join("")} />
    <div classList={{ ["badge--" + tone()]: true }} />
  </>
);
`);
    expect(dynamic).toEqual([]);

    expect(
      modifiers(`
const tone = () => "bogus";
const element = <div class={\`badge--\${tone()}\`} />;
`),
    ).toEqual([]);
  });

  it("ignores comments, strings, and JSX text, and catches real elements", () => {
    const fixture = (source: string) => {
      const parsed = parseTsx("fixture.tsx", source);
      return {
        controls: rawControlViolations([parsed]),
        buttons: rawButtonClassViolations([parsed]),
        styles: styleViolations([parsed]),
        modifiers: parsed.literals,
      };
    };
    const prose = fixture(`
      // <details><input type="checkbox" /><button class="btn btn--quiet" role="switch" />
      /* style={{ width: "10px" }} */
      const text = "<details><input type='radio' /><button class='link-btn' />";
      const element = <div title="<details>" />;
      const jsxText = <p>{"<b>"} and it's fine</p>;
    `);
    expect(prose.controls).toEqual([]);
    expect(prose.buttons).toEqual([]);
    expect(prose.styles).toEqual([]);
    expect(prose.modifiers).not.toContain("btn--quiet");

    const markup = fixture(`
      const element = (
        <>
          <details open><summary>More</summary></details>
          <input type="checkbox" />
          <input type={"search"} />
          <button class="btn btn--quiet" role="switch" />
          <button class={["icon-btn", "icon-btn--circle"].join(" ")} />
          <span style={{ margin: 0, width: "100%" }} />
          <span style={{ width: \`\${percent()}%\`, transform: offset() }} />
          <button class={\`badge--\${tone()}\`} />
          <span class="screen__mode-btn--on" />
        </>
      );
    `);
    expect(markup.controls).toEqual([
      "fixture.tsx:4 raw <details>: use Disclosure",
      'fixture.tsx:5 raw <input type="checkbox">: use Checkbox',
      'fixture.tsx:6 raw <input type="search">: use SearchInput',
      'fixture.tsx:7 raw role="switch": use Switch',
    ]);
    expect(markup.buttons).toEqual([
      'fixture.tsx:7 raw button class "btn" in class: use Button or IconButton',
      'fixture.tsx:7 raw button class "btn--quiet" in class: use Button or IconButton',
      'fixture.tsx:8 raw button class "icon-btn" in class: use Button or IconButton',
      'fixture.tsx:8 raw button class "icon-btn--circle" in class: use Button or IconButton',
      `fixture.tsx:11 class expression "\`badge--\${tone()}\`" cannot be statically resolved: use a constant literal or an allowed helper`,
    ]);
    expect(markup.styles).toEqual([
      'fixture.tsx:9 inline style sets static literal "margin: 0"',
      `fixture.tsx:9 inline style sets static literal "width: "100%""`,
    ]);
    expect(markup.modifiers).toContain("badge--");
    const modifierTokens = markup.modifiers.flatMap((literal) =>
      [...literal.matchAll(MODIFIER)].map((match) => match[1]),
    );
    expect(modifierTokens).not.toContain("badge--");
    expect(modifierTokens).not.toContain("icon-btn--circle");
    expect(modifierTokens).not.toContain("screen__mode-btn--on");
  });

  it("scans production TSX only, not tests, testkits, or test helpers", () => {
    expect(productionTsx.length).toBeGreaterThan(0);
    const paths = productionTsx.map((file) => file.path);
    expect(paths.filter((path) => TEST_FILE.test(path))).toEqual([]);
    expect(paths.filter((path) => path.startsWith("test/"))).toEqual([]);
    expect(paths).not.toContain("app/App.manage.testkit.tsx");
  });

  it("rejects dynamic inline styles outside geometry and catches classList keys", () => {
    const parsed = parseTsx(
      "fixture.tsx",
      `
        const element = (
          <div
            classList={{ btn: true }}
            style={{ color: ink() }}
            data-static={\`10px\`}
          >
            <span style="color: red" />
            <span style={{ left: "10px" }} />
            <span style={{ "--tone": \`\${tone()}\` }} />
            <span style={condition() ? { top: "1px" } : undefined} />
            <span style={size()} />
          </div>
        );
      `,
    );
    expect(styleViolations([parsed])).toEqual([
      'fixture.tsx:8 static inline style="color: red": use a class or token',
      'fixture.tsx:9 inline style sets static literal "left: "10px""',
      'fixture.tsx:11 inline style sets static literal "top: "1px""',
      'fixture.tsx:12 inline style cannot statically resolve style expression "size()"',
      'fixture.tsx:3 inline style sets unreviewed dynamic property "color"',
    ]);
    expect(rawButtonClassViolations([parsed])).toEqual([
      'fixture.tsx:3 raw button class "btn" in classList: use Button or IconButton',
    ]);
  });

  it("resolves same-file string and object constants in class, classList, and style", () => {
    const audit = fixtureAudit(
      "fixture.tsx",
      `
const BTN = "btn";
const CLASSES = { primary: "icon-btn icon-btn--circle" };
const CL = { link: true, btn: true };
const S = { color: "red" };
const STYLES = { hero: { margin: 0 } };
const GEOM = { width: \`\${width()}px\` };
const condition = true;
const chosen = condition ? BTN : "quiet";
const PREFIX = "icon";
const SUFFIX = "btn";
const NAME = "btn";
const ACTION = "link-btn";
const ANNOTATED: string = "icon-btn";
const AS_CONST = { color: "red" } as const;
function Example() {
  const LOCAL = "link-btn";
  return <button class={LOCAL} />;
}
const element = (
  <>
    <button class={BTN} />
    <button class={CLASSES.primary} />
    <button class={chosen} />
    <div classList={CL} />
    <div className={NAME} />
    <ActionMenu actionClass={ACTION} />
    <button class={\`\${PREFIX}-\${SUFFIX}\`} />
    <span class={ANNOTATED} />
    <div style={S} />
    <div style={STYLES.hero} />
    <div style={condition ? S : undefined} />
    <div style={GEOM} />
    <div style={AS_CONST} />
  </>
);
`,
    );
    expect(withoutLocation(audit.buttons)).toEqual([
      'raw button class "link-btn" in class: use Button or IconButton',
      'raw button class "btn" in class: use Button or IconButton',
      'raw button class "icon-btn" in class: use Button or IconButton',
      'raw button class "icon-btn--circle" in class: use Button or IconButton',
      'raw button class "btn" in class: use Button or IconButton',
      'raw button class "btn" in classList: use Button or IconButton',
      'raw button class "btn" in className: use Button or IconButton',
      'raw button class "link-btn" in actionClass: use Button or IconButton',
      'raw button class "icon-btn" in class: use Button or IconButton',
      'raw button class "icon-btn" in class: use Button or IconButton',
    ]);
    expect(withoutLocation(audit.styles)).toEqual([
      `inline style sets static literal "color: "red""`,
      'inline style sets static literal "margin: 0"',
      `inline style sets static literal "color: "red""`,
      `inline style sets static literal "color: "red""`,
    ]);
  });

  it("fails closed on unresolved class, classList, style, and spread expressions", () => {
    const audit = fixtureAudit(
      "fixture.tsx",
      `
const S = { color: "red" };
const element = (
  <>
    <button class={unknownClass} />
    <button class={makeClass()} />
    <button class={["safe", unknownPart].join(" ")} />
    <Button class={props.class} />
    <div style={Object.assign({}, S)} />
    <div style={unknownStyle} />
    <div style={{ ...unknownSpread }} />
    <div style={{ color: "red", ...S }} />
    <button {...unknownAttrs} />
    <button {...{ ...unknownAttrs }} />
    <button {...{ [key]: "x" }} />
    <Custom {...props} />
  </>
);
`,
    );
    expect(withoutLocation(audit.buttons)).toEqual([
      'class expression "unknownClass" cannot be statically resolved: use a constant literal or an allowed helper',
      'class expression "makeClass()" cannot be statically resolved: use a constant literal or an allowed helper',
      'class expression "["safe", unknownPart].join(" ")" cannot be statically resolved: use a constant literal or an allowed helper',
    ]);
    expect(withoutLocation(audit.styles)).toEqual([
      'inline style cannot statically resolve style expression "Object.assign({}, S)"',
      'inline style cannot statically resolve style expression "unknownStyle"',
      "inline style spreads an unresolved style value",
      `inline style sets static literal "color: "red""`,
    ]);
    expect(withoutLocation(audit.controls)).toEqual([
      "unknown spread {...unknownAttrs} cannot be statically resolved: list the attributes or allow it",
      "spread {...{ ...unknownAttrs }} contains an unresolved property that cannot be audited",
      'spread {...{ [key]: "x" }} contains a computed property that cannot be audited',
      "unknown spread {...props} cannot be statically resolved: list the attributes or allow it",
    ]);
  });

  it("requires a statically safe native input type and native role", () => {
    const audit = fixtureAudit(
      "fixture.tsx",
      `
const T = "checkbox";
const R = "switch";
const element = (
  <>
    <input type={kind} />
    <input type={cond ? "checkbox" : "text"} />
    <input type={T} />
    <input type="checkbox" />
    <input type={cond ? "text" : "email"} />
    <input type="text" />
    <input name="missing" />
    <button role={role} />
    <button role={cond ? "switch" : "button"} />
    <button role={R} />
    <button role={cond ? "button" : "menuitem"} />
    <button role="button" />
    <div role={props.role} />
  </>
);
`,
    );
    expect(withoutLocation(audit.controls)).toEqual([
      "dynamic <input type> cannot be statically proven safe: use Checkbox/Radio/SearchInput for those types",
      'raw <input type="checkbox">: use Checkbox',
      'raw <input type="checkbox">: use Checkbox',
      'raw <input type="checkbox">: use Checkbox',
      'raw <input> has no explicit type: add type="text" or use Input',
      'dynamic role cannot be statically proven not to be "switch": use Switch',
      'raw role="switch": use Switch',
      'raw role="switch": use Switch',
      'dynamic role cannot be statically proven not to be "switch": use Switch',
    ]);
  });

  it("narrows the Markdown exception to a disabled presentation checkbox", () => {
    const md = (source: string) => rawControlViolations([parseTsx(MARKDOWN_PATH, source)]);
    expect(md(`<input class="md-task-box" type="checkbox" disabled />`)).toEqual([]);
    expect(md(`<input type="checkbox" disabled />`)).toEqual([]);
    expect(withoutLocation(md(`<input class="md-task-box" type="radio" disabled />`))).toEqual([
      'raw <input type="radio">: use Radio',
    ]);
    expect(withoutLocation(md(`<input class="md-task-box" type="search" disabled />`))).toEqual([
      'raw <input type="search">: use SearchInput',
    ]);
    expect(withoutLocation(md(`<input class="md-task-box" type="checkbox" />`))).toEqual([
      'raw <input type="checkbox">: use Checkbox',
    ]);
    expect(withoutLocation(md(`<input class="other" type="checkbox" disabled />`))).toEqual([
      'raw <input type="checkbox">: use Checkbox',
    ]);
    expect(withoutLocation(md(`<input type={"checkbox"} disabled />`))).toEqual([
      'raw <input type="checkbox">: use Checkbox',
    ]);
    expect(
      withoutLocation(
        rawControlViolations([
          parseTsx(
            "shared/ui/Other/Other.tsx",
            `<input class="md-task-box" type="checkbox" disabled />`,
          ),
        ]),
      ),
    ).toEqual(['raw <input type="checkbox">: use Checkbox']);
    expect(
      withoutLocation(md(`<><input class="md-task-box" type="checkbox" disabled /><details /></>`)),
    ).toEqual(["raw <details>: use Disclosure"]);
  });

  it("audits template style declarations and spread styles after custom properties", () => {
    const audit = fixtureAudit(
      "fixture.tsx",
      `
const staticConst = { color: "red" };
const element = (
  <>
    <span style={\`--x: \${x}; margin: 10px\`} />
    <span style={\`--x: \${x}\`} />
    <span style={\`--swatch: var(--bav-c-\${colour})\`} />
    <span style={\`margin: \${x}px\`} />
    <span style={\`width: \${x}px\`} />
    <span style={\`--x: 10px\`} />
    <span style={\`\${declarations}\`} />
    <span style={staticConst} />
    <div {...{ style: { color: "red" } }} />
    <div {...{ style: \`--x: \${x}; margin: 10px\` }} />
  </>
);
`,
    );
    expect(withoutLocation(audit.styles)).toEqual([
      'inline style sets static literal "margin: 10px"',
      'inline style sets unreviewed dynamic property "margin"',
      "inline style sets static value `--x: 10px`",
      "inline style uses a dynamic style declaration ($" + "{...})",
      `inline style sets static literal "color: "red""`,
      `inline style sets static literal "color: "red""`,
      'inline style sets static literal "margin: 10px"',
    ]);
  });

  it("resolves joined const arrays and const spread objects", () => {
    const audit = fixtureAudit(
      "fixture.tsx",
      `
const JOINED = ["link-btn", "extra"].join(" ");
const ATTRS = { class: "btn" };
const INPUT_ATTRS = { type: "checkbox" };
const element = (
  <>
    <div class={JOINED} />
    <button {...ATTRS} />
    <input {...INPUT_ATTRS} />
  </>
);
`,
    );
    expect(withoutLocation(audit.buttons)).toEqual([
      'raw button class "link-btn" in class: use Button or IconButton',
      'raw button class "btn" in class: use Button or IconButton',
    ]);
    expect(withoutLocation(audit.controls)).toEqual(['raw <input type="checkbox">: use Checkbox']);
  });

  it("audits spread-literal class, classList, type, role, and style values", () => {
    const audit = fixtureAudit(
      "fixture.tsx",
      `
const element = (
  <>
    <div {...{ class: "btn" }} />
    <input {...{ type: "checkbox" }} />
    <div {...{ style: { color: "red" } }} />
    <button {...{ role: "switch" }} />
    <input {...{ type: cond ? "checkbox" : "text" }} />
    <div {...{ classList: { btn: true } }} />
  </>
);
`,
    );
    expect(withoutLocation(audit.buttons)).toEqual([
      'raw button class "btn" in class: use Button or IconButton',
      'raw button class "btn" in classList: use Button or IconButton',
    ]);
    expect(withoutLocation(audit.controls)).toEqual([
      'raw <input type="checkbox">: use Checkbox',
      'raw role="switch": use Switch',
      'raw <input type="checkbox">: use Checkbox',
    ]);
    expect(withoutLocation(audit.styles)).toEqual([
      `inline style sets static literal "color: "red""`,
    ]);
  });

  it("forbids class-prop forwarding and unknown template fragments on native elements", () => {
    const audit = fixtureAudit(
      "fixture.tsx",
      `
const element = (
  <>
    <button class={props.class} />
    <button class={props.className} />
    <button class={props.fooClass} />
    <a class={props.class} />
    <input class={props.fooClass} type="text" />
    <button class={["safe", props.class].join(" ")} />
    <button class={\`safe \${unknown}\`} />
    <button class={\`safe \${props.class}\`} />
    <button class={props?.class} />
    <button class={props["class"]} />
    <div class={props.class} />
    <Button class={props.class} />
  </>
);
`,
    );
    expect(withoutLocation(audit.buttons)).toEqual([
      "native <button> class must not forward a class prop: pass the literal at this site or add a reviewed native-wrapper exception",
      "native <button> class must not forward a class prop: pass the literal at this site or add a reviewed native-wrapper exception",
      "native <button> class must not forward a class prop: pass the literal at this site or add a reviewed native-wrapper exception",
      "native <a> class must not forward a class prop: pass the literal at this site or add a reviewed native-wrapper exception",
      "native <input> class must not forward a class prop: pass the literal at this site or add a reviewed native-wrapper exception",
      "native <button> class must not forward a class prop: pass the literal at this site or add a reviewed native-wrapper exception",
      `class expression "\`safe \${unknown}\`" cannot be statically resolved: use a constant literal or an allowed helper`,
      "native <button> class must not forward a class prop: pass the literal at this site or add a reviewed native-wrapper exception",
      "native <button> class must not forward a class prop: pass the literal at this site or add a reviewed native-wrapper exception",
      "native <button> class must not forward a class prop: pass the literal at this site or add a reviewed native-wrapper exception",
      "native <div> class must not forward a class prop: pass the literal at this site or add a reviewed native-wrapper exception",
    ]);
    expect(audit.controls).toEqual([]);
    expect(audit.styles).toEqual([]);

    // Class-helper allowlist entries are scoped to their audited target tags.
    const tagMismatch = parseTsx(
      "shared/ui/ProviderMark/ProviderMark.tsx",
      `
const classes = () => "provider-mark";
const element = <div class={classes()} />;
`,
    );
    expect(withoutLocation(rawButtonClassViolations([tagMismatch]))).toContain(
      'class expression "classes()" cannot be statically resolved: use a constant literal or an allowed helper',
    );
  });

  it("scopes spread allowlist entries to their audited target tags", () => {
    const controlsFor = (path: string, source: string) =>
      withoutLocation(rawControlViolations([parseTsx(path, source)]));
    expect(
      controlsFor(
        "pages/chat/ui/ChatView.tsx",
        `<><ChatScreen {...props} /><button {...props} /><MessageTimeline {...props} /><div {...props} /></>`,
      ),
    ).toEqual([
      "unknown spread {...props} cannot be statically resolved: list the attributes or allow it",
      "unknown spread {...props} cannot be statically resolved: list the attributes or allow it",
    ]);
    expect(
      controlsFor(
        "pages/chat/ui/ThreadView.tsx",
        `<><MessageTimeline {...messageProps()} /><Composer {...messageProps()} /><button {...messageProps()} /></>`,
      ),
    ).toEqual([
      "unknown spread {...messageProps()} cannot be statically resolved: list the attributes or allow it",
    ]);
    expect(
      controlsFor(
        "shared/ui/VaultFieldForm/VaultFieldForm.tsx",
        `<><Input {...props} type="text" /><button {...props} /></>`,
      ),
    ).toEqual([
      "unknown spread {...props} cannot be statically resolved: list the attributes or allow it",
    ]);
    expect(
      controlsFor(
        "shared/ui/PageHeader/PageHeader.tsx",
        `<><IconButton {...backData()} /><button {...backData()} /></>`,
      ),
    ).toEqual([
      "unknown spread {...backData()} cannot be statically resolved: list the attributes or allow it",
    ]);
    expect(
      controlsFor(
        "shared/ui/FilterChip/FilterChip.tsx",
        `<><button {...dataAttrs(props)} /><span {...dataAttrs(props)} /></>`,
      ),
    ).toEqual([
      "unknown spread {...dataAttrs(props)} cannot be statically resolved: list the attributes or allow it",
    ]);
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

  it("audits allowlisted helper implementations and the imported pane width style source", () => {
    expect(helperContractViolations(productionTsx)).toEqual([]);

    const classHelper = parseTsx(
      "shared/ui/Brand/Brand.tsx",
      `
const className = () => "btn";
const element = <span class={className()} />;
`,
    );
    expect(withoutLocation(helperContractViolations([classHelper]))).toEqual([
      'shared/ui/Brand/Brand.tsx class helper className contains raw button class "btn"',
      'shared/ui/Brand/Brand.tsx class helper className introduces unreviewed token "btn"',
    ]);

    const dynamicHelper = parseTsx(
      "shared/ui/Brand/Brand.tsx",
      `
const className = () => unknownClass;
`,
    );
    expect(withoutLocation(helperContractViolations([dynamicHelper]))).toContain(
      'shared/ui/Brand/Brand.tsx class helper className introduces unreviewed token "unknownClass"',
    );

    const blockHelper = parseTsx(
      "shared/ui/Brand/Brand.tsx",
      `
const className = () => {
  return "icon-btn";
};
`,
    );
    expect(withoutLocation(helperContractViolations([blockHelper]))).toContain(
      'shared/ui/Brand/Brand.tsx class helper className contains raw button class "icon-btn"',
    );

    const templateHelper = parseTsx(
      "shared/ui/Brand/Brand.tsx",
      `
const className = () => \`btn \${tone()}\`;
`,
    );
    expect(withoutLocation(helperContractViolations([templateHelper]))).toContain(
      'shared/ui/Brand/Brand.tsx class helper className contains raw button class "btn"',
    );

    const forwardingHelper = parseTsx(
      "shared/ui/Brand/Brand.tsx",
      `
const className = () => props.class;
const element = <span class={className()} />;
`,
    );
    const forwardingMessages = withoutLocation(rawButtonClassViolations([forwardingHelper]));
    expect(forwardingMessages).toContain(
      "native <span> class must not forward a class prop: pass the literal at this site or add a reviewed native-wrapper exception",
    );
    expect(forwardingMessages).toContain(
      'shared/ui/Brand/Brand.tsx class helper className introduces unreviewed token "class"',
    );

    const bracketForwardingHelper = parseTsx(
      "shared/ui/Brand/Brand.tsx",
      `
const className = () => props["class"];
const element = <span class={className()} />;
`,
    );
    const bracketMessages = withoutLocation(rawButtonClassViolations([bracketForwardingHelper]));
    expect(bracketMessages).toContain(
      "native <span> class must not forward a class prop: pass the literal at this site or add a reviewed native-wrapper exception",
    );
    expect(bracketMessages).toContain(
      'shared/ui/Brand/Brand.tsx class helper className introduces unreviewed token "class"',
    );

    const styleHelper = parseTsx(
      "pages/spaces/ui/SpacesMenu.tsx",
      `
const panelStyle = () => ({ color: "red" });
const element = <div style={panelStyle()} />;
`,
    );
    expect(withoutLocation(helperContractViolations([styleHelper]))).toContain(
      `pages/spaces/ui/SpacesMenu.tsx allowlisted style helper panelStyle return sets static literal "color: "red""`,
    );

    const styleBlockHelper = parseTsx(
      "pages/spaces/ui/SpacesMenu.tsx",
      `
const panelStyle = () => {
  return { "aspect-ratio": "16 / 9" };
};
`,
    );
    expect(withoutLocation(helperContractViolations([styleBlockHelper]))).toContain(
      'pages/spaces/ui/SpacesMenu.tsx allowlisted style helper panelStyle return sets static literal "aspect-ratio: "16 / 9""',
    );

    const paneWidthsSource = readFileSync(resolve(srcRoot, "app/shell/paneWidths.ts"), "utf8");
    const match = /style:\s*\(\)\s*=>\s*(`(?:[^`\\]|\\.)*`)/.exec(paneWidthsSource);
    expect(match?.[1]).toBeDefined();
    const parsedPaneWidths = parseTsx("app/shell/paneWidths.ts", paneWidthsSource);
    expect(analyzeStyleExpression(match?.[1] ?? "", parsedPaneWidths, "div")).toEqual([]);
    expect(match?.[1]).toContain("--roster-width");
    expect(match?.[1]).toContain("--panel-width");

    const shellSourceText = readFileSync(resolve(srcRoot, "app/chat/shell.ts"), "utf8");
    const shellFile = parseTsx("app/chat/shell.ts", shellSourceText);
    const shellDefinitions = helperDefinitions(shellFile, "shellClass");
    expect(shellDefinitions.length).toBeGreaterThan(0);
    expect(
      shellDefinitions
        .flatMap((definition) => classHelperBodyTokens(definition))
        .filter(isRawButtonClass),
    ).toEqual([]);
    const shellWords = new Set(
      shellDefinitions.flatMap(
        (definition) => stripJsComments(definition).match(/[A-Za-z_$][\w$]*/g) ?? [],
      ),
    );
    expect([...shellWords].sort()).toEqual([
      "$",
      "app",
      "app$",
      "chat",
      "chatSurface",
      "const",
      "detail",
      "library",
      "libraryView",
      "return",
      "setup",
      "showDetail",
      "showSetup",
    ]);
  });

  it("audits helpers called by allowlisted class fragments and follows helper chains", () => {
    const messagesFor = (path: string, source: string) =>
      withoutLocation(rawButtonClassViolations([parseTsx(path, source)]));

    // A helper called by an allowlisted dynamic class fragment used to bypass
    // the helper contract (RunDetailsView statusClass).
    const fragment = messagesFor(
      "pages/chat/ui/RunDetailsView.tsx",
      `
const statusClass = () => "btn";
const element = <span class={\`run-details__status \${statusClass()}\`} />;
`,
    );
    expect(fragment).toContain(
      'pages/chat/ui/RunDetailsView.tsx class helper statusClass contains raw button class "btn"',
    );
    expect(fragment).toContain(
      'pages/chat/ui/RunDetailsView.tsx class helper statusClass introduces unreviewed token "btn"',
    );

    expect(
      messagesFor(
        "pages/chat/ui/RunDetailsView.tsx",
        `
const statusClass = () => "";
const element = <span class={\`run-details__status \${statusClass()}\`} />;
`,
      ),
    ).toEqual([]);

    // A contracted helper calling another local helper must resolve and audit
    // the target recursively (Brand className -> brand).
    const indirect = messagesFor(
      "shared/ui/Brand/Brand.tsx",
      `
const brand = () => "btn";
const className = () => brand();
const element = <span class={className()} />;
`,
    );
    expect(indirect).toContain(
      "shared/ui/Brand/Brand.tsx class helper brand has no output contract",
    );
    expect(indirect).toContain(
      'shared/ui/Brand/Brand.tsx class helper brand contains raw button class "btn"',
    );

    // Alias chains resolve to the origin helper.
    const aliasChain = messagesFor(
      "shared/ui/Brand/Brand.tsx",
      `
const brand = () => "btn";
const alias = brand;
const className = () => alias();
const element = <span class={className()} />;
`,
    );
    expect(aliasChain).toContain(
      'shared/ui/Brand/Brand.tsx class helper brand contains raw button class "btn"',
    );
    expect(aliasChain).toContain(
      "shared/ui/Brand/Brand.tsx class helper brand has no output contract",
    );

    // An alias to a string constant is resolved while checking helper output.
    const stringAlias = messagesFor(
      "shared/ui/Brand/Brand.tsx",
      `
const brand = "btn";
const className = () => brand;
const element = <span class={className()} />;
`,
    );
    expect(stringAlias).toContain(
      'shared/ui/Brand/Brand.tsx class helper className produces raw button class "btn"',
    );

    // Function-declaration helpers are resolved the same way as arrows.
    const functionChain = messagesFor(
      "shared/ui/Brand/Brand.tsx",
      `
function brand() { return "icon-btn"; }
function className() { return brand(); }
const element = <span class={className()} />;
`,
    );
    expect(functionChain.some((message) => message.includes('raw button class "icon-btn"'))).toBe(
      true,
    );

    // Helper cycles are detected and fail closed.
    const cycle = messagesFor(
      "shared/ui/Brand/Brand.tsx",
      `
const className = () => brand();
const brand = () => className();
const element = <span class={className()} />;
`,
    );
    expect(
      cycle.some((message) => message.includes("class helper cycle detected at className")),
    ).toBe(true);

    // Unknown helper calls fail closed.
    const unknown = messagesFor(
      "shared/ui/Brand/Brand.tsx",
      `
const className = () => unknownHelper();
const element = <span class={className()} />;
`,
    );
    expect(unknown.some((message) => message.includes("unknownHelper"))).toBe(true);

    // Returns inside nested control blocks are still resolved even when the
    // helper body is block-bodied.
    const bracedReturn = messagesFor(
      "shared/ui/Brand/Brand.tsx",
      `
const brand = () => "btn";
const className = () => {
  if (props.compact) {
    return brand();
  }
  return "";
};
const element = <span class={className()} />;
`,
    );
    expect(bracedReturn).toContain(
      'shared/ui/Brand/Brand.tsx class helper brand contains raw button class "btn"',
    );

    // Calls hidden inside an immediately-invoked arrow are followed too.
    const iife = messagesFor(
      "shared/ui/Brand/Brand.tsx",
      `
const brand = () => "btn";
const className = () => (() => brand())();
const element = <span class={className()} />;
`,
    );
    expect(iife).toContain(
      'shared/ui/Brand/Brand.tsx class helper brand contains raw button class "btn"',
    );

    // A class-prop forwarding path through helper calls is caught on native roots.
    const forwarding = messagesFor(
      "shared/ui/Brand/Brand.tsx",
      `
const brand = () => props.class;
const className = () => brand();
const element = <span class={className()} />;
`,
    );
    expect(forwarding).toContain(
      "native <span> class must not forward a class prop: pass the literal at this site or add a reviewed native-wrapper exception",
    );
  });

  it("rejects classList computed-key and nested-spread class forwarding probes", () => {
    const audit = fixtureAudit(
      "fixture.tsx",
      `
const C = props.class;
const element = (
  <>
    <button classList={{ [props.class]: true }} />
    <button classList={{ [props.fooClass]: true }} />
    <button {...{ classList: { [props.class]: true } }} />
    <button class={props.class ?? "safe"} />
    <button class={props.class || "safe"} />
    <button class={props.class && "safe"} />
    <button class={C ?? "safe"} />
    <button classList={{ [props.class ?? "safe"]: true }} />
    <button classList={{ safe: props.class }} />
    <button {...{ class: props.class ?? "safe" }} />
    <button {...{ ...{ classList: { [props.class]: true } } }} />
    <button {...{ style: { color: props.class } }} />
    <button {...{ ...{ style: { color: props.class } } }} />
    <input {...{ type: props.class }} />
    <input {...{ ...{ type: props.class } }} />
    <button {...{ role: props.class }} />
    <button {...{ ...{ role: props.class } }} />
    <button {...{ ...{ class: props.class ?? "safe" } }} />
  </>
);
`,
    );
    const buttons = withoutLocation(audit.buttons);
    expect(
      buttons.filter((message) =>
        message.includes("native <button> class must not forward a class prop"),
      ).length,
    ).toBeGreaterThanOrEqual(9);
    expect(
      buttons.filter((message) =>
        message.includes("forwards a class prop in a computed classList key"),
      ),
    ).toHaveLength(5);
    expect(buttons).toContain("classList forwards a class prop in a classList value (props.class)");
    expect(withoutLocation(audit.styles)).toContain(
      'inline style sets unreviewed dynamic property "color"',
    );
    expect(withoutLocation(audit.controls)).toContain(
      "dynamic <input type> cannot be statically proven safe: use Checkbox/Radio/SearchInput for those types",
    );
    expect(withoutLocation(audit.controls)).toContain(
      'dynamic role cannot be statically proven not to be "switch": use Switch',
    );

    const unknownKey = fixtureAudit(
      "fixture.tsx",
      `
const element = <button classList={{ [key]: true }} />;
`,
    );
    expect(withoutLocation(unknownKey.buttons)).toEqual([
      "classList uses a computed classList key that cannot be resolved (key)",
    ]);

    const safe = fixtureAudit(
      "fixture.tsx",
      `
const K = "safe";
const element = (
  <>
    <button classList={{ active: true, disabled: false }} />
    <button classList={{ [K]: true }} />
    <button classList={{ ...{ safe: true } }} />
    <Button class={props.class} />
    <Button class={props.class ?? "safe"} />
  </>
);
`,
    );
    expect(safe.buttons).toEqual([]);
    expect(safe.controls).toEqual([]);
    expect(safe.styles).toEqual([]);
  });

  it("flags generic-primitive imports of domain layers", () => {
    const fixture = (source: string) =>
      domainImportViolations("shared/ui/Button/Fixture.tsx", parseTsx("fixture.tsx", source));
    expect(fixture('import type { Bot } from "@/shared/api";')).toEqual([
      "shared/ui/Button/Fixture.tsx imports @/shared/api",
    ]);
    expect(fixture('import { bridge } from "@/shared/desktop";')).toEqual([
      "shared/ui/Button/Fixture.tsx imports @/shared/desktop",
    ]);
    expect(fixture('import Page from "../../../pages/page";')).toEqual([
      "shared/ui/Button/Fixture.tsx imports ../../../pages/page",
    ]);
    expect(fixture('import { local } from "@/shared/lib/theme";')).toEqual([]);
    expect(fixture('import { sibling } from "./sibling";')).toEqual([]);
  });
});
