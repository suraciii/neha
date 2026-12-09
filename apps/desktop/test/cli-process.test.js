// The one rule for launching the configured CLI, pinned on every platform.
const assert = require("node:assert/strict");
const os = require("node:os");
const path = require("node:path");
const { test } = require("node:test");

const { cliInvocation } = require("../src/cli-process");

const SCRIPT = path.join(__dirname, "support", "fake-neha.js");
const BINARY = path.join(os.tmpdir(), process.platform === "win32" ? "neha.exe" : "neha");

test("a configured Node script starts through this runtime's own executable", () => {
  const invocation = cliInvocation(SCRIPT, ["computer", "pairings", "--json"]);

  assert.equal(invocation.command, process.execPath);
  assert.deepEqual(invocation.args, [SCRIPT, "computer", "pairings", "--json"]);
  assert.equal(invocation.env.ELECTRON_RUN_AS_NODE, "1");
});

test("a real binary path is launched unchanged", () => {
  const invocation = cliInvocation(BINARY, ["serve", "--port", "0"]);

  assert.equal(invocation.command, BINARY);
  assert.deepEqual(invocation.args, ["serve", "--port", "0"]);
  assert.deepEqual(invocation.env, {});
});
