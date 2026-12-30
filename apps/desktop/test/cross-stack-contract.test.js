// The Electron preload bridge and the UI's typed bridge interfaces are one
// contract. This test reads the UI types from `../../ui` (never the reverse:
// the ui-build Docker stage does not copy `apps/`) and checks two sets:
//   - every page kind exposes exactly the members of its UI interface;
//   - every refusal code the shell emits has a UI entry, and no entry is dead.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");

const DESKTOP_ROOT = path.resolve(__dirname, "..");
const SRC = path.join(DESKTOP_ROOT, "src");
const UI_DESKTOP = path.resolve(DESKTOP_ROOT, "../../ui/src/shared/desktop");

const read = (file) => fs.readFileSync(file, "utf8");
const preload = read(path.join(SRC, "preload.js"));
const spaces = read(path.join(UI_DESKTOP, "spaces.ts"));
const companion = read(path.join(UI_DESKTOP, "companion.ts"));
const updater = read(path.join(UI_DESKTOP, "updater.ts"));
const errors = read(path.join(UI_DESKTOP, "errors.ts"));

/** The top-level member names of one exported TypeScript interface. */
function interfaceKeys(source, name) {
  const lines = source.split("\n");
  const start = lines.findIndex((line) => line.startsWith(`export interface ${name} {`));
  assert.notEqual(start, -1, `missing UI interface ${name}`);
  const keys = [];
  for (const line of lines.slice(start + 1)) {
    if (line === "}") break;
    const match = /^ {2}([A-Za-z_$][\w$]*)\??\s*[(:]/.exec(line);
    if (match) keys.push(match[1]);
  }
  return keys.sort();
}

/** The top-level keys of the object literal starting at `open`. */
function objectKeys(source, open) {
  const keys = [];
  let depth = 0;
  let parenDepth = 0;
  let atKey = false;
  let i = open;
  while (i < source.length) {
    const c = source[i];
    if (c === '"' || c === "'") {
      i += 1;
      while (i < source.length) {
        if (source[i] === "\\") i += 2;
        else if (source[i] === c) {
          i += 1;
          break;
        } else i += 1;
      }
      atKey = false;
      continue;
    }
    if (c === "/" && source[i + 1] === "/") {
      const newline = source.indexOf("\n", i + 2);
      i = newline === -1 ? source.length : newline;
      continue;
    }
    if (c === "/" && source[i + 1] === "*") {
      const close = source.indexOf("*/", i + 2);
      i = close === -1 ? source.length : close + 2;
      continue;
    }
    if (c === "{") {
      depth += 1;
      atKey = depth === 1;
      i += 1;
      continue;
    }
    if (c === "}") {
      depth -= 1;
      if (depth === 0) break;
      i += 1;
      continue;
    }
    if (depth === 1 && parenDepth === 0 && c === ",") {
      atKey = true;
      i += 1;
      continue;
    }
    if (depth === 1 && parenDepth === 0 && atKey) {
      while (i < source.length) {
        if (/\s/.test(source[i])) {
          i += 1;
          continue;
        }
        if (source[i] === "/" && source[i + 1] === "/") {
          const newline = source.indexOf("\n", i + 2);
          i = newline === -1 ? source.length : newline;
          continue;
        }
        if (source[i] === "/" && source[i + 1] === "*") {
          const close = source.indexOf("*/", i + 2);
          i = close === -1 ? source.length : close + 2;
          continue;
        }
        break;
      }
      const match = /^([A-Za-z_$][\w$]*)\s*:/.exec(source.slice(i));
      if (match) {
        keys.push(match[1]);
        i += match[0].length;
      } else {
        const shorthand = /^([A-Za-z_$][\w$]*)\s*(?=,|\})/.exec(source.slice(i));
        if (shorthand) {
          keys.push(shorthand[1]);
          i += shorthand[1].length;
        }
      }
      atKey = false;
      continue;
    }
    if (c === "(" || c === "[") parenDepth += 1;
    else if (c === ")" || c === "]") parenDepth = Math.max(0, parenDepth - 1);
    i += 1;
  }
  return keys.sort();
}

/** The exposed bridge objects of every `pageKind` branch in preload.js. */
function exposedBridges(source) {
  const branches = new Map();
  const kinds = [...source.matchAll(/pageKind === "([a-z]+)"/g)];
  const expose =
    /contextBridge\.exposeInMainWorld\(\s*"([A-Za-z]+)",\s*\/\*\* @type \{[A-Za-z]+\} \*\/\s*\(\{/g;
  for (let index = 0; index < kinds.length; index += 1) {
    const start = kinds[index].index;
    const end = index + 1 < kinds.length ? kinds[index + 1].index : source.length;
    const slice = source.slice(start, end);
    const exposed = {};
    for (const match of slice.matchAll(expose)) {
      const open = match.index + match[0].length - 1;
      exposed[match[1]] = objectKeys(slice, open);
    }
    branches.set(kinds[index][1], exposed);
  }
  return branches;
}

/** Blank JS comments while keeping string and template literals intact. */
function stripComments(source) {
  let out = "";
  let i = 0;
  let mode = "code";
  const templateBraces = [];
  let braceDepth = 0;
  while (i < source.length) {
    const c = source[i];
    if (mode === "template") {
      if (c === "\\") {
        out += source.slice(i, i + 2);
        i += 2;
        continue;
      }
      if (c === "`") {
        out += c;
        i += 1;
        mode = "code";
        continue;
      }
      if (c === "$" && source[i + 1] === "{") {
        out += "${";
        i += 2;
        templateBraces.push(braceDepth);
        mode = "code";
        continue;
      }
      out += c;
      i += 1;
      continue;
    }
    if (c === "/" && source[i + 1] === "/") {
      const newline = source.indexOf("\n", i + 2);
      i = newline === -1 ? source.length : newline;
      continue;
    }
    if (c === "/" && source[i + 1] === "*") {
      const close = source.indexOf("*/", i + 2);
      i = close === -1 ? source.length : close + 2;
      continue;
    }
    if (c === '"' || c === "'") {
      let j = i + 1;
      while (j < source.length) {
        if (source[j] === "\\") j += 2;
        else if (source[j] === c) {
          j += 1;
          break;
        } else j += 1;
      }
      out += source.slice(i, j);
      i = j;
      continue;
    }
    if (c === "`") {
      out += c;
      i += 1;
      mode = "template";
      continue;
    }
    if (c === "{") braceDepth += 1;
    else if (c === "}") {
      if (templateBraces.length > 0 && braceDepth === templateBraces[templateBraces.length - 1]) {
        templateBraces.pop();
        out += c;
        i += 1;
        mode = "template";
        continue;
      }
      braceDepth -= 1;
    }
    out += c;
    i += 1;
  }
  return out;
}

/** The keys of one `const NAME = { ... }` table in errors.ts. */
function errorTableKeys(name) {
  const start = errors.indexOf(`const ${name}`);
  assert.notEqual(start, -1, `missing ${name} in errors.ts`);
  const end = errors.indexOf("\n};", start);
  return new Set(
    [...errors.slice(start, end).matchAll(/^\s*"([^"]+)":/gm)].map((match) => match[1]),
  );
}

// Codes the page reads directly instead of mapping through `errors.ts`.
const WHITELIST = new Set([
  "local.start_failed",
  "invalid_shortcut",
  "password_protected",
  "screen_recording_denied",
]);
const ERROR_KEYS = errorTableKeys("ERROR_KEYS");
const WARNING_KEYS = errorTableKeys("WARNING_KEYS");
const KNOWN_CODES = new Set([...ERROR_KEYS, ...WARNING_KEYS, ...WHITELIST]);

/** Every bridge refusal/warning code the desktop shell can emit. */
function desktopBridgeCodes() {
  const families = new Set(
    [...KNOWN_CODES].filter((code) => code.includes(".")).map((code) => code.split(".")[0]),
  );
  const bridgeShape = /^[a-z][a-z0-9_]*(?:\.[a-z0-9_]+)+$/;
  const fileNames = /\.(?:html|js|json|png|ico|exe|gz|py|sqlite3|tgz|db)$/;
  const codes = new Set();
  for (const name of fs.readdirSync(SRC)) {
    if (!name.endsWith(".js")) continue;
    const source = stripComments(read(path.join(SRC, name)));
    for (const match of source.matchAll(/\b(?:code|warningCode)\s*[:=]\s*"([^"\n]+)"/g)) {
      // Internal `Error.code` and CLI diagnostic codes are not bridge codes.
      if (bridgeShape.test(match[1]) || WHITELIST.has(match[1])) codes.add(match[1]);
    }
    // Recovery helpers and ternaries pass their codes as plain strings.
    for (const match of source.matchAll(/"([a-z][a-z0-9_]*(?:\.[a-z0-9_]+)+)"/g)) {
      const value = match[1];
      if (!fileNames.test(value) && families.has(value.split(".")[0])) codes.add(value);
    }
  }
  return codes;
}

test("preload exposes exactly the UI bridge interfaces for every page kind", () => {
  const branches = exposedBridges(preload);
  assert.deepEqual([...branches.keys()], ["companion", "trusted", "space"]);
  // The fourth page kind (`root`) matches no branch and exposes no bridge.
  assert.equal([...preload.matchAll(/contextBridge\.exposeInMainWorld\(/g)].length, 5);
  assert.deepEqual(branches.get("companion"), {
    nehaCompanion: interfaceKeys(companion, "CompanionBridge"),
  });
  assert.deepEqual(branches.get("trusted"), {
    nehaDesktop: interfaceKeys(spaces, "LauncherBridge"),
    nehaSpaces: interfaceKeys(spaces, "SpacesBridge"),
    nehaUpdater: interfaceKeys(updater, "DesktopUpdaterBridge"),
  });
  assert.deepEqual(branches.get("space"), {
    nehaDesktop: interfaceKeys(spaces, "SpacePageBridge"),
  });
});

test("desktop refusal codes match the UI's localized tables exactly", () => {
  const emitted = desktopBridgeCodes();
  assert.deepEqual([...emitted].sort(), [...KNOWN_CODES].sort());
});
