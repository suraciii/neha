// Static cross-stack contract test between the Android Capacitor Java plugin
// (`NehaSpacePlugin.java`) and the bundled WebView scripts (`apps/android/www/*.js`).
//
// Verifies three invariants so JS and Java cannot silently drift apart:
//   1. Every bridge method invoked in `apps/android/www/*.js` matches a
//      `@PluginMethod` in `NehaSpacePlugin.java` (and no orphan JS calls).
//   2. Every `addListener("<event>", ...)` in `apps/android/www/*.js` matches a
//      `notifyListeners("<event>", ...)` in `NehaSpacePlugin.java`.
//   3. Every error code checked in `apps/android/www/*.js` matches a
//      two-argument `call.reject(..., "<CODE>")` in `NehaSpacePlugin.java`,
//      and every Java error code is either checked by JS or listed in the
//      explicit message-only allowlist.

import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const ANDROID_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const WWW_DIR = path.join(ANDROID_ROOT, "www");
const PLUGIN_JAVA = path.join(
  ANDROID_ROOT,
  "android/app/src/main/java/ai/neha/android/NehaSpacePlugin.java",
);

// Built-in Capacitor plugin methods inherited from `Plugin` rather than
// annotated with `@PluginMethod` on `NehaSpacePlugin`.
const CAPACITOR_BUILTIN_METHODS = new Set(["addListener", "removeAllListeners"]);

// Java error codes intentionally surfaced only through `reason.message` in JS
// (the UI shows the localized message without branching on `reason.code`).
const MESSAGE_ONLY_ERROR_CODES = new Set(["NOTIFICATION_PERMISSION_DENIED"]);

// Native bridge methods kept for the retired Beta preference after the UI
// switch was hidden; the Beta backend and stored preference remain intact.
const JAVA_ONLY_RETAINED_METHODS = new Set(["setReceiveBeta"]);

/**
 * Strips `//` line comments and `/* ... *\/` block comments while preserving
 * string literals so commented-out code never satisfies or breaks a contract.
 */
function stripComments(source) {
  let out = "";
  let i = 0;
  let quote = null;
  while (i < source.length) {
    const ch = source[i];
    const next = source[i + 1];
    if (quote !== null) {
      out += ch;
      if (ch === "\\" && i + 1 < source.length) {
        out += next;
        i += 2;
        continue;
      }
      if (ch === quote) quote = null;
      i += 1;
      continue;
    }
    if (ch === '"' || ch === "'" || ch === "`") {
      quote = ch;
      out += ch;
      i += 1;
      continue;
    }
    if (ch === "/" && next === "/") {
      i += 2;
      while (i < source.length && source[i] !== "\n") i += 1;
      continue;
    }
    if (ch === "/" && next === "*") {
      i += 2;
      while (i < source.length && !(source[i] === "*" && source[i + 1] === "/")) i += 1;
      i += 2;
      continue;
    }
    out += ch;
    i += 1;
  }
  return out;
}

/** Splits a top-level argument list inside balanced parentheses/brackets. */
function splitTopLevelArgs(argList) {
  const args = [];
  let depth = 0;
  let quote = null;
  let current = "";
  for (let i = 0; i < argList.length; i += 1) {
    const ch = argList[i];
    if (quote !== null) {
      current += ch;
      if (ch === "\\" && i + 1 < argList.length) {
        current += argList[i + 1];
        i += 1;
        continue;
      }
      if (ch === quote) quote = null;
      continue;
    }
    if (ch === '"' || ch === "'") {
      quote = ch;
      current += ch;
      continue;
    }
    if (ch === "(" || ch === "[" || ch === "{") {
      depth += 1;
      current += ch;
      continue;
    }
    if (ch === ")" || ch === "]" || ch === "}") {
      depth -= 1;
      current += ch;
      continue;
    }
    if (ch === "," && depth === 0) {
      args.push(current.trim());
      current = "";
      continue;
    }
    current += ch;
  }
  if (current.trim() !== "") args.push(current.trim());
  return args;
}

/** Extracts `@PluginMethod` method names from Java source. */
function extractJavaPluginMethods(javaSource) {
  const code = stripComments(javaSource);
  const methods = new Set();
  const re = /@PluginMethod\b(?:\([^)]*\))?\s+public\s+void\s+([A-Za-z_][A-Za-z0-9_]*)\s*\(/g;
  for (const match of code.matchAll(re)) {
    methods.add(match[1]);
  }
  return methods;
}

/** Extracts `notifyListeners("<event>", ...)` event names from Java source. */
function extractJavaEvents(javaSource) {
  const code = stripComments(javaSource);
  const events = new Set();
  const re = /\bnotifyListeners\s*\(\s*"([^"]+)"/g;
  for (const match of code.matchAll(re)) {
    events.add(match[1]);
  }
  return events;
}

/**
 * Extracts error codes passed as the second argument to `call.reject(msg, code)`
 * in Java source, resolving `private static final String NAME = "VALUE"` constants.
 */
function extractJavaErrorCodes(javaSource) {
  const code = stripComments(javaSource);
  const constants = new Map();
  const constRe =
    /\b(?:private|protected|public)?\s*static\s+final\s+String\s+([A-Z0-9_]+)\s*=\s*"([^"]+)"\s*;/g;
  for (const match of code.matchAll(constRe)) {
    constants.set(match[1], match[2]);
  }

  const codes = new Set();
  const rejectRe = /\bcall\.reject\s*\(/g;
  for (const match of code.matchAll(rejectRe)) {
    const start = match.index + match[0].length;
    let depth = 1;
    let quote = null;
    let i = start;
    while (i < code.length && depth > 0) {
      const ch = code[i];
      if (quote !== null) {
        if (ch === "\\" && i + 1 < code.length) {
          i += 2;
          continue;
        }
        if (ch === quote) quote = null;
      } else if (ch === '"' || ch === "'") {
        quote = ch;
      } else if (ch === "(") {
        depth += 1;
      } else if (ch === ")") {
        depth -= 1;
      }
      i += 1;
    }
    const argList = code.slice(start, i - 1);
    const args = splitTopLevelArgs(argList);
    if (args.length < 2) continue;
    const second = args[1];
    const stringLiteral = /^"([^"]+)"$/.exec(second);
    if (stringLiteral) {
      codes.add(stringLiteral[1]);
    } else if (constants.has(second)) {
      codes.add(constants.get(second));
    } else {
      throw new Error(`Unresolved Java error code expression in call.reject: ${second}`);
    }
  }
  return codes;
}

/**
 * Extracts Capacitor plugin calls, event subscriptions, and `.code` comparisons
 * from bundled web scripts in `apps/android/www/*.js`.
 */
function extractJsContract(jsSources) {
  const methods = new Set();
  const events = new Set();
  const errorCodes = new Set();

  for (const source of jsSources) {
    const code = stripComments(source);

    // Direct `NehaSpace.<method>(` or `bridge.<method>(` (including optional
    // chaining `bridge?.<method>(` where `const bridge = plugin()` binds
    // `win.Capacitor?.Plugins?.NehaSpace`).
    const callRe = /\b(?:NehaSpace|bridge)\s*\??\.\s*([A-Za-z_$][A-Za-z0-9_$]*)\s*\(/g;
    for (const match of code.matchAll(callRe)) {
      const name = match[1];
      if (!CAPACITOR_BUILTIN_METHODS.has(name)) {
        methods.add(name);
      }
    }

    // Event subscriptions via `addListener("<event>", ...)`.
    const listenerRe = /\baddListener\s*\(\s*["']([^"']+)["']/g;
    for (const match of code.matchAll(listenerRe)) {
      events.add(match[1]);
    }

    // Error code checks via `.code === "<CODE>"` or `"<CODE>" === <expr>.code`.
    const codeEqRe = /\.code\s*===?\s*["']([A-Z][A-Z0-9_]+)["']/g;
    for (const match of code.matchAll(codeEqRe)) {
      errorCodes.add(match[1]);
    }
    const revCodeEqRe = /["']([A-Z][A-Z0-9_]+)["']\s*===?\s*[A-Za-z0-9_$.]+\.code\b/g;
    for (const match of code.matchAll(revCodeEqRe)) {
      errorCodes.add(match[1]);
    }
  }

  return { methods, events, errorCodes };
}

function loadWwwScripts() {
  return fs
    .readdirSync(WWW_DIR)
    .filter((name) => name.endsWith(".js"))
    .sort()
    .map((name) => fs.readFileSync(path.join(WWW_DIR, name), "utf8"));
}

test("JS bridge calls match @PluginMethod declarations in NehaSpacePlugin.java", () => {
  const javaMethods = extractJavaPluginMethods(fs.readFileSync(PLUGIN_JAVA, "utf8"));
  const { methods: jsMethods } = extractJsContract(loadWwwScripts());

  const missingInJava = [...jsMethods].filter((name) => !javaMethods.has(name)).sort();
  assert.deepEqual(missingInJava, [], "JS calls methods missing from NehaSpacePlugin.java");
  const expectedJavaMethods = new Set([...jsMethods, ...JAVA_ONLY_RETAINED_METHODS]);
  assert.deepEqual([...javaMethods].sort(), [...expectedJavaMethods].sort());
});

test("JS addListener events match notifyListeners calls in NehaSpacePlugin.java", () => {
  const javaEvents = extractJavaEvents(fs.readFileSync(PLUGIN_JAVA, "utf8"));
  const { events: jsEvents } = extractJsContract(loadWwwScripts());

  assert.deepEqual([...jsEvents].sort(), [...javaEvents].sort());
});

test("JS error code checks match call.reject error codes in NehaSpacePlugin.java", () => {
  const javaCodes = extractJavaErrorCodes(fs.readFileSync(PLUGIN_JAVA, "utf8"));
  const { errorCodes: jsCodes } = extractJsContract(loadWwwScripts());

  const missingInJava = [...jsCodes].filter((code) => !javaCodes.has(code)).sort();
  assert.deepEqual(missingInJava, [], "JS checks error codes not emitted by NehaSpacePlugin.java");

  const expectedJavaCodes = new Set([...jsCodes, ...MESSAGE_ONLY_ERROR_CODES]);
  assert.deepEqual([...javaCodes].sort(), [...expectedJavaCodes].sort());
});

test("extractors handle comments, multi-line nested call.reject args, and string constants", () => {
  const sampleJava = `
    private static final String MY_CODE = "MY_CUSTOM_ERROR";
    // @PluginMethod public void ignoredCommented(PluginCall call) {}
    @PluginMethod
    public void realMethod(PluginCall call) {
        /* notifyListeners("ignoredEvent", new JSObject()); */
        notifyListeners("realEvent", new JSObject());
        call.reject(getContext().getString(R.string.msg, 42));
        call.reject(
            getContext().getString(R.string.msg, 42),
            MY_CODE
        );
        call.reject("", "INLINE_CODE");
    }
  `;
  assert.deepEqual([...extractJavaPluginMethods(sampleJava)], ["realMethod"]);
  assert.deepEqual([...extractJavaEvents(sampleJava)], ["realEvent"]);
  assert.deepEqual([...extractJavaErrorCodes(sampleJava)].sort(), [
    "INLINE_CODE",
    "MY_CUSTOM_ERROR",
  ]);

  const sampleJs = `
    async function run(bridge) {
      await bridge?.optionalMethod({ ok: true });
      await NehaSpace?.directMethod();
      bridge.addListener("realEvent", () => {});
    }
  `;
  const jsContract = extractJsContract([sampleJs]);
  assert.deepEqual([...jsContract.methods].sort(), ["directMethod", "optionalMethod"]);
  assert.deepEqual([...jsContract.events], ["realEvent"]);
});

test("SystemBars keeps native inset handling and the keyboard resize contract", () => {
  const config = JSON.parse(
    fs.readFileSync(path.join(ANDROID_ROOT, "capacitor.config.json"), "utf8"),
  );
  assert.equal(config.plugins.SystemBars.style, "DEFAULT");
  assert.equal(config.plugins.SystemBars.insetsHandling, "native");
  assert.equal(config.plugins.SystemBars.initialViewportFitValueHint, "cover");
  assert.equal(config.plugins.Keyboard, undefined);

  const manifest = fs.readFileSync(
    path.join(ANDROID_ROOT, "android/app/src/main/AndroidManifest.xml"),
    "utf8",
  );
  assert.match(manifest, /android:windowSoftInputMode="adjustResize"/);
});

test("updateState exposes the derived failure and nightly fields without adding bridge methods", () => {
  const plugin = fs.readFileSync(PLUGIN_JAVA, "utf8");
  assert.match(plugin, /result\.put\("failure",\s*updater\.failureName\(\)\)/);
  assert.match(
    plugin,
    /result\.put\("nightly",\s*UpdatePolicy\.isNightlyTrack\(updater\.currentVersion\(\)\)\)/,
  );
  assert.doesNotMatch(plugin, /@PluginMethod\s+public\s+void\s+openReleases\b/);
});
