// The Electron preload bridge and the UI's typed bridge interfaces are one
// contract. This test reads the UI sources from `../../ui` (never the reverse:
// the ui-build Docker stage does not copy `apps/`) and checks two sets:
//   - every page kind exposes exactly the members of its UI interface;
//   - every refusal code the shell emits has a UI entry, and no entry is dead.
//
// The readers parse TypeScript/JavaScript with the TypeScript compiler's AST
// and fail closed on syntax they do not understand, so a new generic method,
// quoted/spread bridge key, template-literal code, or dynamic code expression
// cannot slip past the gate silently.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { after, test } = require("node:test");
const { BridgeContract, ContractSyntaxError } = require("./support/bridge-contract");

const DESKTOP_ROOT = path.resolve(__dirname, "..");
const SRC = path.join(DESKTOP_ROOT, "src");
const UI_DESKTOP = path.resolve(DESKTOP_ROOT, "../../ui/src/shared/desktop");

const contract = new BridgeContract();
after(() => contract.close());

// Codes the page reads directly instead of mapping through `errors.ts`.
// `capture_failed` is read by CompanionBar's picker state and surfaced by the
// fail-closed scan when it resolves `code: errorCode`.
const WHITELIST = new Set([
  "local.start_failed",
  "invalid_shortcut",
  "password_protected",
  "screen_recording_denied",
  "capture_failed",
]);
const ERROR_KEYS = new Set(
  contract.errorTableKeys(path.join(UI_DESKTOP, "errors.ts"), "ERROR_KEYS"),
);
const WARNING_KEYS = new Set(
  contract.errorTableKeys(path.join(UI_DESKTOP, "errors.ts"), "WARNING_KEYS"),
);
const KNOWN_CODES = new Set([...ERROR_KEYS, ...WARNING_KEYS, ...WHITELIST]);

function desktopBridgeCodes() {
  const codes = new Set();
  const files = [];
  const walk = (dir) => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) {
        walk(full);
      } else if (entry.isFile() && entry.name.endsWith(".js")) {
        files.push(full);
      }
    }
  };
  walk(SRC);
  for (const file of files.sort()) {
    for (const code of contract.bridgeCodes(file)) codes.add(code);
  }
  return codes;
}

test("preload exposes exactly the UI bridge interfaces for every page kind", () => {
  const branches = contract.preloadExposures(path.join(SRC, "preload.js"));
  assert.deepEqual([...branches.keys()], ["companion", "trusted", "space"]);
  // The fourth page kind (`root`) matches no branch and exposes no bridge.
  assert.deepEqual(branches.get("companion"), {
    nehaCompanion: contract.interfaceMembers(
      path.join(UI_DESKTOP, "companion.ts"),
      "CompanionBridge",
    ),
  });
  assert.deepEqual(branches.get("trusted"), {
    nehaDesktop: contract.interfaceMembers(path.join(UI_DESKTOP, "spaces.ts"), "LauncherBridge"),
    nehaSpaces: contract.interfaceMembers(path.join(UI_DESKTOP, "spaces.ts"), "SpacesBridge"),
    nehaUpdater: contract.interfaceMembers(
      path.join(UI_DESKTOP, "updater.ts"),
      "DesktopUpdaterBridge",
    ),
  });
  assert.deepEqual(branches.get("space"), {
    nehaDesktop: contract.interfaceMembers(path.join(UI_DESKTOP, "spaces.ts"), "SpacePageBridge"),
  });
});

test("desktop refusal codes match the UI's localized tables exactly", () => {
  const emitted = desktopBridgeCodes();
  assert.deepEqual([...emitted].sort(), [...KNOWN_CODES].sort());
});

test("interface reader counts generic members and rejects unsupported syntax", () => {
  const members = contract.interfaceMembersFromSource(
    "fixture.ts",
    [
      "export interface Demo {",
      "  plain: string;",
      "  generic<T>(value: T): T;",
      "  optional?(): void;",
      '  "quoted-name": number;',
      "}",
    ].join("\n"),
    "Demo",
  );
  assert.deepEqual(members, ["generic", "optional", "plain", "quoted-name"]);
  assert.throws(
    () =>
      contract.interfaceMembersFromSource(
        "fixture.ts",
        "export interface Demo { [key: string]: unknown; }",
        "Demo",
      ),
    ContractSyntaxError,
  );
  assert.throws(
    () =>
      contract.interfaceMembersFromSource(
        "fixture.ts",
        "export interface Demo extends Base { x: number; }",
        "Demo",
      ),
    ContractSyntaxError,
  );
});

test("preload reader counts quoted keys and rejects spread or computed keys", () => {
  const branches = contract.preloadExposuresFromSource(
    "fixture-preload.js",
    [
      'if (pageKind === "trusted") {',
      '  contextBridge.exposeInMainWorld("nehaDesktop", /** @type {X} */ ({',
      '    "quoted-key": () => 1,',
      "    ok: () => 2,",
      "  }));",
      "}",
    ].join("\n"),
  );
  assert.deepEqual(branches.get("trusted"), { nehaDesktop: ["ok", "quoted-key"] });
  const computed = contract.preloadExposuresFromSource(
    "fixture-preload.js",
    [
      'if (pageKind === "trusted") {',
      '  contextBridge.exposeInMainWorld("nehaDesktop", ({ ok: () => 1 }));',
      '  contextBridge["exposeInMainWorld"]("extra", ({ secret: () => 2 }));',
      "}",
    ].join("\n"),
  );
  assert.deepEqual(computed.get("trusted"), {
    nehaDesktop: ["ok"],
    extra: ["secret"],
  });
  assert.throws(
    () =>
      contract.preloadExposuresFromSource(
        "fixture-preload.js",
        'if (pageKind === "trusted") { contextBridge.exposeInMainWorld("nehaDesktop", ({ ...other, ok: () => 1 })); }',
      ),
    ContractSyntaxError,
  );
  assert.throws(
    () =>
      contract.preloadExposuresFromSource(
        "fixture-preload.js",
        'if (pageKind === "trusted") { contextBridge[key]("extra", ({ secret: () => 1 })); }',
      ),
    ContractSyntaxError,
  );
  assert.throws(
    () =>
      contract.preloadExposuresFromSource(
        "fixture-preload.js",
        'if (pageKind === "trusted") { contextBridge.exposeInIsolatedWorld("extra", ({ secret: () => 1 })); }',
      ),
    ContractSyntaxError,
  );
  assert.throws(
    () =>
      contract.preloadExposuresFromSource(
        "fixture-preload.js",
        'const expose = contextBridge.exposeInMainWorld; if (pageKind === "trusted") { expose("nehaDesktop", ({ ok: () => 1 })); }',
      ),
    ContractSyntaxError,
  );
  assert.throws(
    () =>
      contract.preloadExposuresFromSource(
        "fixture-preload.js",
        'if (pageKind === "trusted") { contextBridge.exposeInMainWorld("nehaDesktop", ({ [name]: () => 1 })); }',
      ),
    ContractSyntaxError,
  );
  assert.throws(
    () =>
      contract.preloadExposuresFromSource(
        "fixture-preload.js",
        'contextBridge.exposeInMainWorld("nehaDesktop", ({ ok: () => 1 }));',
      ),
    ContractSyntaxError,
  );
});

test("code reader follows templates, static literals, and resolved dynamic codes", () => {
  const staticTemplate = contract.bridgeCodesFromSource(
    "fixture.js",
    "function build() { return { ok: false, code: `spaces.add.failed` }; }",
  );
  assert.deepEqual([...staticTemplate], ["spaces.add.failed"]);

  const singleQuoted = contract.bridgeCodesFromSource(
    "fixture.js",
    "function build() { return { ok: false, code: 'spaces.add.failed' }; }",
  );
  assert.deepEqual([...singleQuoted], ["spaces.add.failed"]);

  // A `//` inside a template literal must not hide the code that follows it.
  const afterTemplateComment = contract.bridgeCodesFromSource(
    "fixture.js",
    [
      "const label = `see // docs`;",
      'function build() { return { ok: false, code: "spaces.add.failed" }; }',
    ].join("\n"),
  );
  assert.deepEqual([...afterTemplateComment], ["spaces.add.failed"]);

  // The same for an unterminated block-comment opener inside a template.
  const afterTemplateBlockComment = contract.bridgeCodesFromSource(
    "fixture.js",
    [
      "const label = `see /* docs`;",
      'function build() { return { ok: false, code: "spaces.add.failed" }; }',
    ].join("\n"),
  );
  assert.deepEqual([...afterTemplateBlockComment], ["spaces.add.failed"]);

  const resolved = contract.bridgeCodesFromSource(
    "fixture.js",
    [
      "function build(flag) {",
      "  let errorCode = null;",
      '  errorCode = flag ? "capture_failed" : "screen_recording_denied";',
      "  return { ok: false, code: errorCode };",
      "}",
    ].join("\n"),
  );
  assert.deepEqual([...resolved].sort(), ["capture_failed", "screen_recording_denied"]);

  const throughHelper = contract.bridgeCodesFromSource(
    "fixture.js",
    [
      "function failed(fallback, code) { return { ok: false, code }; }",
      'function build() { return failed({}, "local_recovery.no_backup"); }',
    ].join("\n"),
  );
  assert.deepEqual([...throughHelper], ["local_recovery.no_backup"]);

  const warning = contract.bridgeCodesFromSource(
    "fixture.js",
    [
      "let warningCode;",
      "function build() {",
      '  warningCode = "remote_access.start_warning_failed";',
      "  return { ok: true, warningCode };",
      "}",
    ].join("\n"),
  );
  assert.deepEqual([...warning], ["remote_access.start_warning_failed"]);

  // A pairing code beside `ok: true` is not a refusal code.
  const pairingCode = contract.bridgeCodesFromSource(
    "fixture.js",
    "function build(started) { return { ok: true, code: started.code }; }",
  );
  assert.deepEqual([...pairingCode], []);

  const assigned = contract.bridgeCodesFromSource(
    "fixture.js",
    'function build() { return Object.assign({ ok: false }, { code: "spaces.add.failed" }); }',
  );
  assert.deepEqual([...assigned], ["spaces.add.failed"]);

  const assignedComputed = contract.bridgeCodesFromSource(
    "fixture.js",
    'function build() { return Object["assign"]({ ok: false }, { code: "spaces.add.failed" }); }',
  );
  assert.deepEqual([...assignedComputed], ["spaces.add.failed"]);
});

test("code reader fails closed on interpolated, dynamic, or overriding codes", () => {
  assert.throws(
    () =>
      contract.bridgeCodesFromSource(
        "fixture.js",
        `function build(part) { return { ok: false, code: \`spaces.\${part}.failed\` }; }`,
      ),
    ContractSyntaxError,
  );
  assert.throws(
    () =>
      contract.bridgeCodesFromSource(
        "fixture.js",
        "function build(code) { return Object.assign({ ok: false }, { code }); }",
      ),
    ContractSyntaxError,
  );
  assert.throws(
    () =>
      contract.bridgeCodesFromSource(
        "fixture.js",
        "function build(extra) { return Object.assign({ ok: false }, extra); }",
      ),
    ContractSyntaxError,
  );
  assert.throws(
    () =>
      contract.bridgeCodesFromSource(
        "fixture.js",
        "function build(extra) { return Object.assign({ ok: false }, { ...extra }); }",
      ),
    ContractSyntaxError,
  );
  assert.throws(
    () =>
      contract.bridgeCodesFromSource(
        "fixture.js",
        'function build() { return Object.assign({ ["ok"]: false }, { code: "spaces.add.failed" }); }',
      ),
    ContractSyntaxError,
  );
  assert.throws(
    () =>
      contract.bridgeCodesFromSource(
        "fixture.js",
        'function build() { return Object.assign({ [`ok`]: false }, { code: "spaces.add.failed" }); }',
      ),
    ContractSyntaxError,
  );
  assert.throws(
    () =>
      contract.bridgeCodesFromSource(
        "fixture.js",
        'function build() { return Object.assign({ ok: false }, { ["code"]: "spaces.add.failed" }); }',
      ),
    ContractSyntaxError,
  );
  assert.throws(
    () =>
      contract.bridgeCodesFromSource(
        "fixture.js",
        'function build() { const assign = Object.assign; return assign({ ok: false }, { code: "spaces.add.failed" }); }',
      ),
    ContractSyntaxError,
  );
  assert.throws(
    () =>
      contract.bridgeCodesFromSource(
        "fixture.js",
        'function build() { const { assign } = Object; return assign({ ok: false }, { code: "spaces.add.failed" }); }',
      ),
    ContractSyntaxError,
  );
  assert.throws(
    () =>
      contract.bridgeCodesFromSource(
        "fixture.js",
        'function build() { return Object.assign(Object.assign({ ok: false }, {}), { code: "spaces.add.failed" }); }',
      ),
    ContractSyntaxError,
  );
  assert.throws(
    () =>
      contract.bridgeCodesFromSource(
        "fixture.js",
        "function build(args) { return Object.assign(...args); }",
      ),
    ContractSyntaxError,
  );
  assert.throws(
    () =>
      contract.bridgeCodesFromSource(
        "fixture.js",
        "function build(code) { return { ok: false, code }; }",
      ),
    ContractSyntaxError,
  );
  assert.throws(
    () =>
      contract.bridgeCodesFromSource(
        "fixture.js",
        'function build(extra) { return { ok: false, code: "spaces.add.failed", ...extra }; }',
      ),
    ContractSyntaxError,
  );
  assert.throws(
    () =>
      contract.bridgeCodesFromSource(
        "fixture.js",
        'function build(key) { return { ok: false, [key]: "spaces.add.failed" }; }',
      ),
    ContractSyntaxError,
  );
  assert.throws(
    () =>
      contract.bridgeCodesFromSource(
        "fixture.js",
        `let warningCode; function build(part) { warningCode = \`remote_access.\${part}\`; return { ok: true, warningCode }; }`,
      ),
    ContractSyntaxError,
  );
  // A harmless spread before an explicit code is allowed.
  const spreadBeforeCode = contract.bridgeCodesFromSource(
    "fixture.js",
    'function build(extra) { return { ...extra, ok: false, code: "spaces.add.failed" }; }',
  );
  assert.deepEqual([...spreadBeforeCode], ["spaces.add.failed"]);
  // A spread can carry `ok: false` even when the object does not spell it out.
  const spreadCarriesRefusal = contract.bridgeCodesFromSource(
    "fixture.js",
    'function build(result) { return { ...result, code: "spaces.add.failed" }; }',
  );
  assert.deepEqual([...spreadCarriesRefusal], ["spaces.add.failed"]);
  assert.throws(
    () =>
      contract.bridgeCodesFromSource(
        "fixture.js",
        'function build(result, extra) { return { ...result, code: "spaces.add.failed", ...extra }; }',
      ),
    ContractSyntaxError,
  );
  // A spread that cannot carry a code (the `paired` flag pattern) is allowed.
  const harmlessSpread = contract.bridgeCodesFromSource(
    "fixture.js",
    "function build(paired) { return { ok: false, ...(paired ? { paired: true } : {}) }; }",
  );
  assert.deepEqual([...harmlessSpread], []);
});
