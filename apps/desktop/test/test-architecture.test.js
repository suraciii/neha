// Architecture ratchet for the desktop shell test suite (see eng/testing.md).
//
// Prevents new tests or production files from introducing VM evaluation
// harnesses, global test bridges, module-loader hooks, or global process /
// require.cache / fetch monkey-patching. Every allowlist is asserted with
// exact-set equality (`assert.deepEqual`), so migrating a legacy file requires
// shrinking its list in the same commit.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");

const DESKTOP_ROOT = path.resolve(__dirname, "..");
const SELF = "test/test-architecture.test.js";

// Permanent exceptions with explicit rationale:
// - Preload scripts execute in Electron's isolated renderer preload context and
//   run inside a sandboxed VM in tests to verify the contextBridge boundary.
const PERMANENT_PRELOAD_VM_FILES = ["test/preload.test.js"];
// - `updater-nsis.test.js` imports third-party `electron-updater/out/NsisUpdater`,
//   which calls `require("electron")` internally without a DI seam.
const PERMANENT_MODULE_LOAD_FILES = ["test/updater-nsis.test.js"];

// Zero legacy allowlists: every desktop shell test now runs directly against
// `createDesktopShell` / `createTestShell` without VM harnesses, test bridges,
// or global monkey-patching.
const LEGACY_TEST_BRIDGE_FILES = [];

const LEGACY_VM_FILES = [];

const LEGACY_LOAD_MAIN_FILES = [];

const LEGACY_MONKEYPATCH_FILES = [];

// Every `ctx.<field> = ...` write belongs to one domain module. `main.js`
// initializes every field and is always allowed; any other file must match the
// field's owner exactly, or be the one writer inside the owner directory when
// the value ends with `/` (W4-D2 splits `windows.js` into `windows/`). The map
// is asserted against the scanned write set, so a new field requires an
// explicit owner.
const SHELL_CONTEXT_OWNERS = {
  COMPUTER_CONNECT_TIMEOUT_MS: "main.js",
  COMPUTER_RESTART_BASE_MS: "main.js",
  COMPUTER_RESTART_MAX_MS: "main.js",
  DEEP_LINK_SCHEME: "main.js",
  DIRECT_BRIDGE_TIMEOUT_MS: "main.js",
  DIRECT_DESCRIPTOR_POLL_MS: "main.js",
  DIRECT_STOP_TIMEOUT_MS: "main.js",
  LAUNCHER_KEY: "main.js",
  LAUNCHER_URL: "main.js",
  MAX_RESIDENT: "main.js",
  PICKER_GAP: "main.js",
  PICKER_HEIGHT: "main.js",
  PICKER_MARGIN: "main.js",
  PICKER_WIDTH: "main.js",
  QUIESCE_MAX_ROUNDS: "main.js",
  READY_GRACE_MS: "main.js",
  REMOTE_ACTION_ACTIVE_MS: "main.js",
  REPO_ROOT: "main.js",
  SPACES_URL: "main.js",
  SPACE_STOP_TIMEOUT_MS: "main.js",
  SPACE_UPDATE_STOP_TIMEOUT_MS: "main.js",
  START_TIMEOUT_MS: "main.js",
  UI_SCHEME: "main.js",
  activeKey: "windows/",
  appIdentity: "main.js",
  catalogSync: "space-store.js",
  cleanupDone: "lifecycle.js",
  cleanupGeneration: "lifecycle.js",
  cleanupTask: "lifecycle.js",
  computerControllers: "main.js",
  confirmingInstall: "tray.js",
  desktopLog: "main.js",
  desktopUpdater: "lifecycle.js",
  detectedMachineName: "main.js",
  driverTask: "computer/",
  driverTasksRunning: "computer/",
  errorTarget: "windows/",
  errorView: "windows/",
  lastCatalogSync: "space-store.js",
  lastSystemLocale: "space-store.js",
  launcherView: "windows/",
  localListening: "local-space.js",
  localOrigin: "local-space.js",
  localRecoveryTask: "local-space.js",
  localSpaceNeedsStart: "local-space.js",
  localSpaceRecovery: "local-space.js",
  localSpaceRestoreTask: "local-space-recovery.js",
  localUrl: "local-space.js",
  mainWindow: "windows/",
  model: "space-store.js",
  officeTask: "computer/",
  officeTasksRunning: "computer/",
  pairingSessions: "main.js",
  pickerAnchor: "windows/",
  pickerGeneration: "windows/",
  pickerLocale: "windows/",
  pickerOpen: "windows/",
  pickerView: "windows/",
  quitting: "lifecycle.js",
  relayReporter: "remote-access.js",
  removingSpaces: "main.js",
  rootActive: "windows/",
  rootLoadError: "windows/",
  rootOrigin: "windows/",
  rootReturnKey: "windows/",
  rootView: "windows/",
  autoLockBlocker: "desktop-power.js",
  server: "local-space.js",
  sleepBlocker: "desktop-power.js",
  spaceMonitor: "main.js",
  spaceStopTask: "local-space.js",
  spaces: "main.js",
  tray: "tray.js",
  userQuitting: "lifecycle.js",
  voiceSleepBlocker: "companion.js",
};

// Assignment, compound assignment (including bitwise), prefix/postfix `++`/`--`,
// and `delete` on a direct ctx field (nested mutations like `++ctx.nested.count`
// or `delete ctx.nested.prop` do not reassign `ctx.nested`). Horizontal-only
// whitespace around `++`/`--` prevents ASI line breaks from false-matching.
const SHELL_CONTEXT_WRITE_PATTERN =
  /(?<![A-Za-z0-9_$.\]+-])(?:\+\+|--)[ \t]*ctx\.([A-Za-z_$][A-Za-z0-9_$]*)(?![A-Za-z0-9_$]|\s*(?:\.|\[))|(?<![A-Za-z0-9_$.])ctx\.([A-Za-z_$][A-Za-z0-9_$]*)[ \t]*(?:\+\+|--)|(?<![A-Za-z0-9_$.])ctx\.([A-Za-z_$][A-Za-z0-9_$]*)\s*(?:\+=|-=|\*=|\/=|%=|\*\*=|&&=|\|\|=|\?\?=|<<=|>>=|>>>=|&=|\|=|\^=|=)(?![=>])|(?<![A-Za-z0-9_$.])delete\s+ctx\.([A-Za-z_$][A-Za-z0-9_$]*)(?![A-Za-z0-9_$]|\s*(?:\.|\[))/g;

// Indirect mutations of `ctx` itself that bypass dot-property syntax
// (`Object.assign(ctx, ...)`, `Object.defineProperty(ctx, ...)`,
// `Reflect.set(ctx, ...)`, `Reflect.deleteProperty(ctx, ...)`, computed
// `ctx[key] = ...`, `++ctx[key]`, `ctx[key]++`, `delete ctx[key]`). Only
// `src/main.js` may compose `ctx` with `Object.assign`.
const SHELL_CONTEXT_INDIRECT_WRITE_PATTERN =
  /(?<![A-Za-z0-9_$.])(?:Object\.(?:assign|definePropert(?:y|ies))|Reflect\.(?:set|deleteProperty))\s*\(\s*ctx(?![A-Za-z0-9_$.[])|(?<![A-Za-z0-9_$.\]+-])(?:\+\+|--)[ \t]*ctx\s*\[[^\]\n]+\](?!\s*(?:\.|\[))|(?<![A-Za-z0-9_$.])delete\s+ctx\s*\[[^\]\n]+\](?!\s*(?:\.|\[))|(?<![A-Za-z0-9_$.])ctx\s*\[[^\]\n]+\][ \t]*(?:\+\+|--)|(?<![A-Za-z0-9_$.])ctx\s*\[[^\]\n]+\]\s*(?:\+=|-=|\*=|\/=|%=|\*\*=|&&=|\|\|=|\?\?=|<<=|>>=|>>>=|&=|\|=|\^=|=)(?![=>])/g;

function contextWrites(code) {
  const writes = [];
  SHELL_CONTEXT_WRITE_PATTERN.lastIndex = 0;
  for (const match of code.matchAll(SHELL_CONTEXT_WRITE_PATTERN)) {
    const field = match[1] ?? match[2] ?? match[3] ?? match[4];
    const line = code.slice(0, match.index).split("\n").length;
    writes.push({ field, line });
  }
  return writes;
}

function indirectContextWrites(code) {
  const writes = [];
  SHELL_CONTEXT_INDIRECT_WRITE_PATTERN.lastIndex = 0;
  for (const match of code.matchAll(SHELL_CONTEXT_INDIRECT_WRITE_PATTERN)) {
    const line = code.slice(0, match.index).split("\n").length;
    writes.push({ line, snippet: match[0].trim() });
  }
  return writes;
}

function ownerAllows(owner, file) {
  if (owner.endsWith("/")) return file.startsWith(`src/${owner}`);
  return file === `src/${owner}`;
}

/**
 * Returns every ShellContext write that is not owned by its field's module.
 * A directory owner covers the files inside it, but only one file in that
 * directory may write the field; two writers are both violations.
 * @param {{ file: string, code: string }[]} entries
 * @param {Record<string, string>} owners
 */
function shellContextOwnershipViolations(entries, owners = SHELL_CONTEXT_OWNERS) {
  /** @type {{ file: string, field: string, line: number }[]} */
  const writes = [];
  for (const { file, code } of entries) {
    if (!file.startsWith("src/")) continue;
    for (const { field, line } of contextWrites(code)) writes.push({ file, field, line });
  }
  /** @type {Map<string, Set<string>>} */
  const filesByField = new Map();
  for (const { file, field } of writes) {
    let files = filesByField.get(field);
    if (files === undefined) {
      files = new Set();
      filesByField.set(field, files);
    }
    files.add(file);
  }
  const violations = [];
  for (const { file, code } of entries) {
    if (!file.startsWith("src/") || file === "src/main.js") continue;
    for (const { line, snippet } of indirectContextWrites(code)) {
      violations.push(`${file}:${line} mutates ctx indirectly (${snippet})`);
    }
  }
  for (const { file, field, line } of writes) {
    const owner = owners[field];
    if (owner === undefined) {
      violations.push(`${file}:${line} writes undeclared ctx.${field}`);
      continue;
    }
    if (file === "src/main.js") continue;
    if (!ownerAllows(owner, file)) {
      violations.push(`${file}:${line} writes ctx.${field}, owned by ${owner}`);
      continue;
    }
    if (owner.endsWith("/")) {
      const writers = [...(filesByField.get(field) ?? [])]
        .filter((candidate) => ownerAllows(owner, candidate))
        .sort();
      if (writers.length > 1) {
        violations.push(
          `${file}:${line} writes ctx.${field} in ${owner}, which has multiple writers: ${writers.join(", ")}`,
        );
      }
    }
  }
  return violations;
}

const REGEX_BEFORE_KEYWORDS = new Set([
  "await",
  "case",
  "delete",
  "do",
  "else",
  "in",
  "instanceof",
  "new",
  "of",
  "return",
  "throw",
  "typeof",
  "void",
  "yield",
]);

const CONDITION_PAREN_KEYWORDS = new Set(["for", "if", "while", "with"]);

function isIdentStart(ch) {
  return (
    (ch >= "a" && ch <= "z") ||
    (ch >= "A" && ch <= "Z") ||
    ch === "_" ||
    ch === "$" ||
    ch.charCodeAt(0) > 0x7f
  );
}

function isIdentPart(ch) {
  return isIdentStart(ch) || (ch >= "0" && ch <= "9");
}

/**
 * Strips `//` line comments and `/* ... *\/` block comments while accurately
 * lexing JS strings, arbitrarily nested template literals (`${`...`}`), and
 * regex literals (including `[...]` character classes like `/[/*]/`).
 */
function stripComments(source) {
  let out = "";
  let i = 0;
  const n = source.length;
  /** @type {number[]} */
  const templateBraceStack = [];
  /** @type {boolean[]} */
  const conditionParenStack = [];
  let regexAllowed = true;
  let lastWord = "";
  let afterDot = false;

  const scanTemplateChunk = () => {
    while (i < n) {
      const ch = source[i];
      out += ch;
      i += 1;
      if (ch === "\\" && i < n) {
        out += source[i];
        i += 1;
        continue;
      }
      if (ch === "$" && source[i] === "{") {
        out += "{";
        i += 1;
        templateBraceStack.push(0);
        regexAllowed = true;
        lastWord = "";
        afterDot = false;
        return;
      }
      if (ch === "`") {
        regexAllowed = false;
        lastWord = "";
        afterDot = false;
        return;
      }
    }
  };

  // Preserve an executable shebang line at byte 0.
  if (source.startsWith("#!")) {
    while (i < n && source[i] !== "\n") {
      out += source[i];
      i += 1;
    }
  }

  while (i < n) {
    const c = source[i];
    const next = source[i + 1];

    // Whitespace preserves token-context flags.
    if (c === " " || c === "\t" || c === "\r" || c === "\n" || c === "\f" || c === "\v") {
      out += c;
      i += 1;
      continue;
    }

    // Line comments.
    if (c === "/" && next === "/") {
      i += 2;
      while (i < n && source[i] !== "\n") i += 1;
      continue;
    }

    // Block comments: emit a space (plus preserved newlines) so adjacent tokens
    // never merge (`return/*c*/x` stays `return x`).
    if (c === "/" && next === "*") {
      let hadNewline = false;
      i += 2;
      while (i < n && !(source[i] === "*" && source[i + 1] === "/")) {
        if (source[i] === "\n") {
          out += "\n";
          hadNewline = true;
        }
        i += 1;
      }
      if (!hadNewline) out += " ";
      i += 2;
      continue;
    }

    // Single- and double-quoted string literals.
    if (c === "'" || c === '"') {
      const quote = c;
      out += c;
      i += 1;
      while (i < n) {
        const ch = source[i];
        out += ch;
        i += 1;
        if (ch === "\\" && i < n) {
          out += source[i];
          i += 1;
        } else if (ch === quote) {
          break;
        }
      }
      regexAllowed = false;
      lastWord = "";
      afterDot = false;
      continue;
    }

    // Template literals (including nested `${ ... }` expressions).
    if (c === "`") {
      out += c;
      i += 1;
      afterDot = false;
      scanTemplateChunk();
      continue;
    }

    // Regex literal vs division operator.
    if (c === "/" && regexAllowed) {
      out += c;
      i += 1;
      let inClass = false;
      while (i < n) {
        const ch = source[i];
        out += ch;
        i += 1;
        if (ch === "\\" && i < n) {
          out += source[i];
          i += 1;
          continue;
        }
        if (ch === "[") {
          inClass = true;
        } else if (ch === "]") {
          inClass = false;
        } else if (ch === "/" && !inClass) {
          break;
        }
      }
      while (i < n && /[a-zA-Z]/.test(source[i])) {
        out += source[i];
        i += 1;
      }
      regexAllowed = false;
      lastWord = "";
      afterDot = false;
      continue;
    }

    // Identifiers and keywords.
    if (isIdentStart(c)) {
      const start = i;
      i += 1;
      while (i < n && isIdentPart(source[i])) i += 1;
      const word = source.slice(start, i);
      out += word;
      // Property accesses (`obj.return`) are identifiers, not keywords.
      regexAllowed = !afterDot && REGEX_BEFORE_KEYWORDS.has(word);
      lastWord = afterDot ? "" : word;
      afterDot = false;
      continue;
    }

    // Numeric literals (decimal, hex/bin/octal, BigInt, scientific notation).
    if ((c >= "0" && c <= "9") || (c === "." && next >= "0" && next <= "9")) {
      const start = i;
      i += 1;
      while (i < n && /[0-9a-fA-FxXoObBn_.]/.test(source[i])) {
        if (
          (source[i] === "e" || source[i] === "E") &&
          (source[i + 1] === "+" || source[i + 1] === "-")
        ) {
          i += 2;
          continue;
        }
        i += 1;
      }
      out += source.slice(start, i);
      regexAllowed = false;
      lastWord = "";
      afterDot = false;
      continue;
    }

    // Property access `.` vs spread/rest `...`.
    if (c === ".") {
      if (next === "." && source[i + 2] === ".") {
        out += "...";
        i += 3;
        afterDot = false;
      } else {
        out += ".";
        i += 1;
        afterDot = true;
      }
      regexAllowed = true;
      lastWord = "";
      continue;
    }

    // Punctuation & operators.
    if (c === "{") {
      out += c;
      i += 1;
      if (templateBraceStack.length > 0) {
        templateBraceStack[templateBraceStack.length - 1] += 1;
      }
      regexAllowed = true;
      lastWord = "";
      afterDot = false;
      continue;
    }

    if (c === "}") {
      out += c;
      i += 1;
      if (templateBraceStack.length > 0) {
        const depth = templateBraceStack[templateBraceStack.length - 1];
        if (depth === 0) {
          templateBraceStack.pop();
          afterDot = false;
          scanTemplateChunk();
          continue;
        }
        templateBraceStack[templateBraceStack.length - 1] = depth - 1;
      }
      regexAllowed = true;
      lastWord = "";
      afterDot = false;
      continue;
    }

    if (c === "(") {
      out += c;
      i += 1;
      conditionParenStack.push(CONDITION_PAREN_KEYWORDS.has(lastWord));
      regexAllowed = true;
      lastWord = "";
      afterDot = false;
      continue;
    }

    if (c === ")") {
      out += c;
      i += 1;
      regexAllowed = conditionParenStack.pop() === true;
      lastWord = "";
      afterDot = false;
      continue;
    }

    if (c === "]") {
      out += c;
      i += 1;
      regexAllowed = false;
      lastWord = "";
      afterDot = false;
      continue;
    }

    if ((c === "+" && next === "+") || (c === "-" && next === "-")) {
      out += c + next;
      i += 2;
      // Postfix `x++ / 2` divides; prefix `++x` never precedes a regex.
      regexAllowed = false;
      lastWord = "";
      afterDot = false;
      continue;
    }

    out += c;
    i += 1;
    regexAllowed = true;
    lastWord = "";
    afterDot = false;
  }
  return out;
}

function listJsFiles(subdir) {
  const found = [];
  const walk = (dir) => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) {
        walk(full);
      } else if (entry.isFile() && entry.name.endsWith(".js")) {
        const rel = path.relative(DESKTOP_ROOT, full).split(path.sep).join("/");
        if (rel !== SELF) found.push(rel);
      }
    }
  };
  walk(path.join(DESKTOP_ROOT, subdir));
  return found.sort();
}

function scanDesktopFiles() {
  const files = [...listJsFiles("src"), ...listJsFiles("test")].sort();
  return files.map((file) => ({
    file,
    code: stripComments(fs.readFileSync(path.join(DESKTOP_ROOT, file), "utf8")),
  }));
}

function matchingFiles(entries, pattern) {
  return entries.filter(({ code }) => pattern.test(code)).map(({ file }) => file);
}

test("stripComments handles comments, regex literals, nested templates, and all desktop JS files", () => {
  const nestedExpr = ["$", "{", "`http://127.0.0.1:", "$", "{port}", "`", "}"].join("");
  const sample = [
    "// vm.runInContext in line comment",
    "/* Module._load in block comment */",
    'const url = "https://example.com"; vm.runInContext("ok", ctx);',
    "const re1 = /https:\\/\\//; const afterRe1 = require('node:vm');",
    "const re2 = /^\\//; const re3 = /[/*]/; const afterRe3 = process.kill = 1;",
    "const re4 = /'/; const afterRe4 = require.cache;",
    `const nested = \`${nestedExpr}\`; globalThis.fetch = fn; // trailing comment`,
    "if (ok) /foo\\/bar/.test(s); const ratio = (a + b) / 2 / c;",
    "const hit = /* inline */ Module._load;",
  ].join("\n");
  const stripped = stripComments(sample);
  assert.equal(stripped.includes("vm.runInContext in line comment"), false);
  assert.equal(stripped.includes("in block comment"), false);
  assert.equal(stripped.includes("trailing comment"), false);
  assert.equal(stripped.includes('vm.runInContext("ok", ctx)'), true);
  assert.equal(stripped.includes("require('node:vm')"), true);
  assert.equal(stripped.includes("process.kill = 1"), true);
  assert.equal(stripped.includes("require.cache"), true);
  assert.equal(stripped.includes(nestedExpr), true);
  assert.equal(stripped.includes("globalThis.fetch = fn"), true);
  assert.equal(stripped.includes("Module._load"), true);
  // Every stripped desktop JS file must remain syntactically valid JS, proving
  // no regex literal or nested template caused false truncation.
  for (const { file, code } of scanDesktopFiles()) {
    const body = code.startsWith("#!") ? code.slice(code.indexOf("\n") + 1) : code;
    assert.doesNotThrow(() => new Function(body), `${file} failed to parse after stripComments`);
  }
});

test("desktop test architecture ratchets reject new legacy harness patterns and stale allowlist entries", () => {
  const entries = scanDesktopFiles();

  assert.equal(
    fs.existsSync(path.join(DESKTOP_ROOT, "test/support/main-harness.js")),
    false,
    "legacy VM harness test/support/main-harness.js must stay deleted",
  );

  assert.deepEqual(
    matchingFiles(entries, /\b__nehaTestBridge\b/),
    [...LEGACY_TEST_BRIDGE_FILES].sort(),
    "__nehaTestBridge must not be reintroduced",
  );

  assert.deepEqual(
    matchingFiles(
      entries,
      /\bvm\.(?:runInContext|createContext|runInNewContext|runInThisContext|compileFunction)\b|\bnew\s+vm\.Script\b|\brequire\s*\(\s*["'](?:node:)?vm["']\s*\)/,
    ),
    [...new Set([...PERMANENT_PRELOAD_VM_FILES, ...LEGACY_VM_FILES])].sort(),
    "vm.* evaluation and node:vm imports must stay confined to preload sandbox tests",
  );

  assert.deepEqual(
    matchingFiles(entries, /\b(?:loadMain|exposeMain)\b/),
    [...LEGACY_LOAD_MAIN_FILES].sort(),
    "loadMain/exposeMain must not be reintroduced",
  );

  assert.deepEqual(
    matchingFiles(
      entries,
      /\brequire\s*\(\s*["'][^"']*main-harness(?:\.js)?["']\s*\)|support\/main-harness/,
    ),
    [...LEGACY_LOAD_MAIN_FILES].sort(),
    "support/main-harness imports must not be reintroduced",
  );

  assert.deepEqual(
    matchingFiles(entries, /\._load\b|\brequire\s*\(\s*["'](?:node:)?module["']\s*\)/),
    [...PERMANENT_MODULE_LOAD_FILES].sort(),
    "Module._load patching and node:module imports must stay confined to PERMANENT_MODULE_LOAD_FILES",
  );

  assert.deepEqual(
    matchingFiles(
      entries,
      /\brequire\.cache\b|\bprocess\.kill\s*=(?!=)|\.spawnSync\s*=(?!=)|\bglobalThis\.fetch\s*=(?!=)/,
    ),
    [...LEGACY_MONKEYPATCH_FILES].sort(),
    "require.cache and global process.kill / spawnSync / fetch monkey-patching must not be reintroduced",
  );
});

test("every ShellContext write has exactly one owning module", () => {
  const entries = scanDesktopFiles();
  assert.deepEqual(
    shellContextOwnershipViolations(entries),
    [],
    "ctx fields may only be written by their owner module (or initialized in main.js)",
  );

  // A field that stops being written must lose its mapping in the same change,
  // so the table stays the exact write set rather than a growing allowlist.
  const written = new Set();
  for (const { file, code } of entries) {
    if (!file.startsWith("src/")) continue;
    for (const { field } of contextWrites(code)) written.add(field);
  }
  assert.deepEqual(
    Object.keys(SHELL_CONTEXT_OWNERS).sort(),
    [...written].sort(),
    "SHELL_CONTEXT_OWNERS must match the exact set of written ctx fields",
  );

  for (const owner of new Set(Object.values(SHELL_CONTEXT_OWNERS))) {
    const target = path.join(DESKTOP_ROOT, "src", owner.replace(/\/$/, ""));
    assert.equal(fs.existsSync(target), true, `owner ${owner} must exist`);
  }

  // `ctx.computerControllers` is owned by the Computer controller registry: no
  // other domain module (such as `windows/views.js`) may mutate the Map
  // directly instead of calling domain methods like `rekeyController`.
  const controllerMapMutators = entries
    .filter(
      ({ file, code }) =>
        file.startsWith("src/") &&
        /(?<![A-Za-z0-9_$.])ctx\s*\.\s*computerControllers\s*(?:\?\.|\.)\s*(?:set|delete|clear)\s*\(/.test(
          code,
        ),
    )
    .map(({ file }) => file);
  assert.deepEqual(
    controllerMapMutators,
    ["src/computer/controllers.js"],
    "only src/computer/controllers.js may mutate ctx.computerControllers",
  );
});

test("ShellContext ownership gate rejects cross-file writes, undeclared fields, and ambiguous owner directories", () => {
  const owners = {
    activeKey: "windows/state.js",
    model: "space-store.js",
    localOrigin: "local-space.js",
    tray: "tray.js",
    rootView: "windows/",
  };

  // A field written only by its owner (or initialized in main.js) passes.
  assert.deepEqual(
    shellContextOwnershipViolations(
      [
        { file: "src/main.js", code: "ctx.activeKey = null;" },
        { file: "src/windows/state.js", code: "ctx.activeKey = key;" },
        { file: "src/windows/show.js", code: "ctx.rootView = view;" },
      ],
      owners,
    ),
    [],
  );

  // A write from another module fails, including compound assignment, prefix
  // and postfix update expressions, bitwise assignment, delete, and indirect
  // mutations outside main.js.
  const violations = shellContextOwnershipViolations(
    [
      { file: "src/local-space.js", code: "ctx.activeKey = null;" },
      { file: "src/remote-access.js", code: "ctx.result += 1;" },
      { file: "src/ipc.js", code: "ctx.count++;" },
      { file: "src/ipc.js", code: "++ctx.count;" },
      { file: "src/ipc.js", code: "--ctx.count;" },
      { file: "src/ipc.js", code: "ctx.flags |= 1;" },
      { file: "src/lifecycle.js", code: "delete ctx.tray;" },
      { file: "src/ipc.js", code: "Object.assign(ctx, { activeKey: null });" },
      { file: "src/ipc.js", code: 'ctx["activeKey"] = null;' },
      { file: "src/ipc.js", code: 'Reflect.set(ctx, "activeKey", null);' },
    ],
    { ...owners, result: "windows/", count: "windows/", flags: "windows/" },
  );
  assert.equal(violations.length, 10);
  assert.equal(
    violations.some((v) => v.startsWith("src/local-space.js:1 writes ctx.activeKey")),
    true,
  );
  assert.equal(
    violations.some((v) => v.startsWith("src/remote-access.js:1 writes ctx.result")),
    true,
  );
  assert.equal(violations.filter((v) => v.startsWith("src/ipc.js:1 writes ctx.count")).length, 3);
  assert.equal(
    violations.some((v) => v.startsWith("src/ipc.js:1 writes ctx.flags")),
    true,
  );
  assert.equal(
    violations.some((v) => v.startsWith("src/lifecycle.js:1 writes ctx.tray")),
    true,
  );
  assert.equal(
    violations.filter((v) => v.startsWith("src/ipc.js:1 mutates ctx indirectly")).length,
    3,
  );

  // Composition in main.js, nested mutations on a ctx sub-object, ASI line
  // breaks, and computed reads like Number(ctx[name]) stay legal.
  assert.deepEqual(
    shellContextOwnershipViolations(
      [
        { file: "src/main.js", code: "Object.assign(ctx, windows);" },
        { file: "src/direct.js", code: "const n = Number(ctx[name]);" },
        { file: "src/ipc.js", code: "Object.assign(ctx.state, patch);" },
        { file: "src/ipc.js", code: "Object.defineProperty(ctx.obj, 'k', {});" },
        { file: "src/ipc.js", code: "++ctx.nested.count;\ndelete ctx.nested.prop;" },
        {
          file: "src/ipc.js",
          code: "arr[i]++\nctx.activeKey.toString();\nconst x = ctx.model\n++bar;",
        },
      ],
      owners,
    ),
    [],
  );

  // An exact-file owner rejects a sibling in the same directory.
  assert.deepEqual(
    shellContextOwnershipViolations(
      [{ file: "src/windows/shell.js", code: "ctx.activeKey = key;" }],
      owners,
    ),
    ["src/windows/shell.js:1 writes ctx.activeKey, owned by windows/state.js"],
  );

  // A field missing from the table is rejected, never silently allowed.
  assert.deepEqual(
    shellContextOwnershipViolations(
      [{ file: "src/space-store.js", code: "ctx.model = next;" }],
      {},
    ),
    ["src/space-store.js:1 writes undeclared ctx.model"],
  );

  // A directory owner covers files in that directory but not siblings.
  assert.deepEqual(
    shellContextOwnershipViolations(
      [{ file: "src/windows2.js", code: "ctx.rootView = view;" }],
      owners,
    ),
    ["src/windows2.js:1 writes ctx.rootView, owned by windows/"],
  );

  // A directory owner admits exactly one writer file inside it. A second
  // writer in the same directory is ambiguous and every one of its writes is
  // reported, not silently folded into the directory owner.
  const ambiguous = shellContextOwnershipViolations(
    [
      { file: "src/windows/views.js", code: "ctx.rootView = view;" },
      { file: "src/windows/shell.js", code: "ctx.rootView = view;" },
    ],
    owners,
  );
  assert.equal(ambiguous.length, 2);
  assert.equal(
    ambiguous[0],
    "src/windows/views.js:1 writes ctx.rootView in windows/, which has multiple writers: src/windows/shell.js, src/windows/views.js",
  );
  assert.equal(
    ambiguous[1],
    "src/windows/shell.js:1 writes ctx.rootView in windows/, which has multiple writers: src/windows/shell.js, src/windows/views.js",
  );

  // Reads, comparisons, arrow functions, method calls, comments, and other
  // objects' ctx fields are not writes and never trigger the gate.
  assert.deepEqual(
    shellContextOwnershipViolations(
      [
        {
          file: "src/ipc.js",
          code: stripComments(
            [
              "if (ctx.activeKey === key) return;",
              "const same = ctx.model == other;",
              "const arrow = () => ctx.tray;",
              "ctx.showLauncher();",
              "// ctx.activeKey = null;",
              "/* ctx.model = next; */",
              "other.ctx.activeKey = null;",
            ].join("\n"),
          ),
        },
      ],
      owners,
    ),
    [],
  );
});
