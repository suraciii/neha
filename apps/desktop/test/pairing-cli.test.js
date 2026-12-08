// The desktop writer against the real CLI and its cross-process pairing lock.
//
// CI's shell job has no Rust toolchain, so this test skips without a built
// `neha` binary; `just ci` on a development tree exercises it.
const assert = require("node:assert/strict");
const { spawn } = require("node:child_process");
const fs = require("node:fs");
const http = require("node:http");
const os = require("node:os");
const path = require("node:path");
const { test } = require("node:test");

const {
  applyPairing,
  randomSecret,
  readPairings,
} = require("../src/local-computer");

const BINARY =
  process.env.NEHA_BIN ??
  path.resolve(__dirname, "../../..", "target", "debug", "neha");
const AVAILABLE = fs.existsSync(BINARY);
const ACME = "https://acme.example.com";
const DELTA = "https://delta.example.com";
const COMPUTER = "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b";
const APPROVED = "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a61";

function runCli(config, args, { input = "", timeoutMs = 20_000 } = {}) {
  return new Promise((resolve, reject) => {
    const child = spawn(BINARY, args, {
      env: { ...process.env, NEHA_COMPUTER_HOME: config },
      stdio: ["pipe", "pipe", "pipe"],
      windowsHide: true,
    });
    let stdout = "";
    let stderr = "";
    const timer = setTimeout(() => {
      child.kill("SIGKILL");
      reject(new Error("the CLI test command timed out"));
    }, timeoutMs);
    child.stdout.on("data", (chunk) => { stdout += chunk; });
    child.stderr.on("data", (chunk) => { stderr += chunk; });
    child.once("error", reject);
    child.once("close", (code, signal) => {
      clearTimeout(timer);
      resolve({ code, signal, stdout, stderr });
    });
    child.stdin.end(input);
  });
}

function record(url, workspace, token = randomSecret()) {
  return {
    space_key: url,
    space_url: url,
    computer: COMPUTER,
    token,
    workspace,
  };
}

function pairingServer() {
  let approve = false;
  let started;
  let onStart;
  const startedOnce = new Promise((resolve) => { onStart = resolve; });
  const server = http.createServer((request, response) => {
    if (request.method === "POST" && request.url === "/api/computers/pair") {
      onStart();
      response.writeHead(200, { "content-type": "application/json" });
      response.end(JSON.stringify({
        device: Buffer.alloc(16, 4).toString("base64url"),
        code: "ABCD2345",
        expires_in: 60,
        interval: 1,
      }));
      return;
    }
    if (request.method === "POST" && request.url?.startsWith("/api/computers/pair/")) {
      response.writeHead(200, { "content-type": "application/json" });
      response.end(JSON.stringify(
        approve
          ? { state: "approved", computer: APPROVED }
          : { state: "pending" },
      ));
      return;
    }
    response.writeHead(404);
    response.end();
  });
  return {
    server,
    started: startedOnce,
    approve() { approve = true; started = true; },
    startedOnce() { return started; },
  };
}

test("a desktop write and a concurrent Rust pair keep both records", { skip: !AVAILABLE }, async (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "neha-pairing-cli-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const config = path.join(root, "config");
  const workspaceA = path.join(root, "workspace-a");
  const workspaceB = path.join(root, "workspace-b");
  const workspaceC = path.join(root, "workspace-c");
  for (const directory of [config, workspaceA, workspaceB, workspaceC]) {
    fs.mkdirSync(directory, { recursive: true });
  }

  await applyPairing(BINARY, config, record(ACME, workspaceA));

  const space = pairingServer();
  await new Promise((resolve) => space.server.listen(0, "127.0.0.1", resolve));
  t.after(() => {
    space.server.closeAllConnections?.();
    space.server.close();
  });
  const port = space.server.address().port;
  const pair = spawn(BINARY, [
    "computer", "pair",
    "--pairing-code",
    "--space", `http://127.0.0.1:${port}`,
    "--workspace", workspaceB,
    "--yes",
  ], {
    env: { ...process.env, NEHA_COMPUTER_HOME: config },
    stdio: ["ignore", "pipe", "pipe"],
    windowsHide: true,
  });
  pair.stdout.resume();
  pair.stderr.resume();
  const pairClosed = new Promise((resolve) => pair.once("close", resolve));
  t.after(() => { if (pair.exitCode === null && pair.signalCode === null) pair.kill("SIGKILL"); });
  await Promise.race([
    space.started,
    new Promise((_, reject) => {
      const timer = setTimeout(() => reject(new Error("the pair did not start")), 10_000);
      timer.unref();
    }),
  ]);

  // This rides the same `<config>/computer.json.lock` while the CLI pair waits.
  await applyPairing(BINARY, config, record(DELTA, workspaceC));
  space.approve();
  assert.equal(await pairClosed, 0);

  const saved = readPairings(path.join(config, "computer.json"));
  assert.deepEqual(
    saved.spaces.map((entry) => entry.space_key).sort(),
    [ACME, `http://127.0.0.1:${port}`, DELTA].sort(),
  );
  const json = await runCli(config, ["computer", "pairings", "--json"]);
  assert.equal(json.code, 0, json.stderr);
  const shown = JSON.parse(json.stdout);
  assert.equal(shown.spaces.length, 3);
  for (const entry of shown.spaces) {
    assert.equal(Object.hasOwn(entry, "token"), false, "pairings --json never prints a token");
  }
});

test("the CLI refuses a malformed table and never echoes its token", { skip: !AVAILABLE }, async (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "neha-pairing-cli-bad-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const config = path.join(root, "config");
  fs.mkdirSync(config, { recursive: true });
  const file = path.join(config, "computer.json");
  fs.writeFileSync(file, JSON.stringify({
    version: 2,
    spaces: [{
      space_key: ACME,
      space_url: ACME,
      computer: COMPUTER,
      // No token: the same table the desktop must refuse as a whole.
      workspace: path.join(root, "workspace-a"),
    }],
  }));
  const listed = await runCli(config, ["computer", "pairings", "--json"]);
  assert.notEqual(listed.code, 0);

  const secret = "SECRET-TOKEN-MUST-NOT-APPEAR";
  fs.writeFileSync(file, JSON.stringify({
    version: 2,
    spaces: [{
      space_key: ACME,
      space_url: ACME,
      computer: "not-an-id",
      token: secret,
      workspace: path.join(root, "workspace-a"),
    }],
  }));
  const bad = await runCli(config, ["computer", "pairings", "--json"]);
  assert.notEqual(bad.code, 0);
  assert.equal(`${bad.stdout}${bad.stderr}`.includes(secret), false);
});

test("the CLI refuses parent and symlinked Workspaces", { skip: !AVAILABLE }, async (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "neha-pairing-cli-path-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const config = path.join(root, "config");
  fs.mkdirSync(config, { recursive: true });
  const token = JSON.stringify({ token: randomSecret() });
  const apply = (workspace) => runCli(config, [
    "computer", "pairings", "apply",
    "--operation", "upsert",
    "--space", ACME,
    "--space-url", ACME,
    "--computer", COMPUTER,
    "--workspace", workspace,
  ], { input: token });

  assert.notEqual((await apply(`${config}/../escape`)).code, 0);
  const link = path.join(root, "config-link");
  fs.symlinkSync(config, link);
  assert.notEqual((await apply(link)).code, 0);
});
