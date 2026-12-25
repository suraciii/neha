// The desktop writer against the real CLI and its cross-process pairing lock.
//
// CI's shell job has no Rust toolchain, so this file skips without a built
// `neha` binary; `just ci` on a development tree exercises it. The CLI is the
// one reader of the pairing table, so the records it refuses are the records
// the desktop refuses: the Rust unit tests run the same group.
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
  removePairing,
} = require("../src/local-computer");

const BINARY =
  process.env.NEHA_BIN ?? path.resolve(__dirname, "../../..", "target", "debug", "neha");
const AVAILABLE = fs.existsSync(BINARY);
const ACME = "https://acme.example.com";
const DELTA = "https://delta.example.com";
const COMPUTER = "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b";
const APPROVED = "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a61";
const SECRET = "SECRET-TOKEN-MUST-NOT-APPEAR";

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
    child.stdout.on("data", (chunk) => {
      stdout += chunk;
    });
    child.stderr.on("data", (chunk) => {
      stderr += chunk;
    });
    child.once("error", (error) => {
      clearTimeout(timer);
      reject(error);
    });
    child.once("close", (code, signal) => {
      clearTimeout(timer);
      resolve({ code, signal, stdout, stderr });
    });
    child.stdin.end(input);
  });
}

function record(url, workspace, token = randomSecret(), computer = COMPUTER) {
  return {
    space_key: url,
    space_url: url,
    computer,
    token,
    workspace,
  };
}

function pairingServer() {
  let approve = false;
  let started = false;
  let onStart;
  const startedOnce = new Promise((resolve) => {
    onStart = resolve;
  });
  const server = http.createServer((request, response) => {
    if (request.method === "POST" && request.url === "/api/computers/pair") {
      onStart();
      response.writeHead(200, { "content-type": "application/json" });
      response.end(
        JSON.stringify({
          device: Buffer.alloc(16, 4).toString("base64url"),
          code: "ABCD2345",
          expires_in: 60,
          interval: 1,
        }),
      );
      return;
    }
    if (request.method === "POST" && request.url?.startsWith("/api/computers/pair/")) {
      response.writeHead(200, { "content-type": "application/json" });
      response.end(
        JSON.stringify(approve ? { state: "approved", computer: APPROVED } : { state: "pending" }),
      );
      return;
    }
    response.writeHead(404);
    response.end();
  });
  return {
    server,
    started: startedOnce,
    approve() {
      approve = true;
      started = true;
    },
    startedOnce() {
      return started;
    },
  };
}

/** A private configuration directory with named Workspaces beside it. */
function home(t, prefix, workspaces = []) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), prefix));
  const cleanups = [];
  // node:test runs t.after callbacks in FIFO order, so collect child/server
  // teardowns and run them in LIFO order before removing `root`.
  t.after(async () => {
    try {
      for (let index = cleanups.length - 1; index >= 0; index -= 1) {
        await cleanups[index]();
      }
    } finally {
      fs.rmSync(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 50 });
    }
  });
  const config = path.join(root, "config");
  fs.mkdirSync(config, { recursive: true });
  const workspace = Object.fromEntries(workspaces.map((name) => [name, path.join(root, name)]));
  for (const directory of Object.values(workspace)) fs.mkdirSync(directory, { recursive: true });
  return {
    config,
    file: path.join(config, "computer.json"),
    workspace,
    onCleanup(fn) {
      cleanups.push(fn);
    },
  };
}

test("a desktop write and a concurrent Rust pair keep both records", {
  skip: !AVAILABLE,
}, async (t) => {
  const { config, workspace, onCleanup } = home(t, "neha-pairing-cli-", ["a", "b", "c"]);
  await applyPairing(BINARY, config, record(ACME, workspace.a));

  const space = pairingServer();
  await new Promise((resolve) => space.server.listen(0, "127.0.0.1", resolve));
  onCleanup(async () => {
    space.server.closeAllConnections?.();
    await new Promise((resolve) => space.server.close(() => resolve()));
  });
  const port = space.server.address().port;
  const pair = spawn(
    BINARY,
    [
      "computer",
      "pair",
      "--pairing-code",
      "--space",
      `http://127.0.0.1:${port}`,
      "--working-dir",
      workspace.b,
      "--yes",
    ],
    {
      env: { ...process.env, NEHA_COMPUTER_HOME: config },
      stdio: ["ignore", "pipe", "pipe"],
      windowsHide: true,
    },
  );
  pair.stdout.resume();
  pair.stderr.resume();
  const pairClosed = new Promise((resolve) => pair.once("close", resolve));
  onCleanup(async () => {
    if (pair.exitCode === null && pair.signalCode === null) pair.kill("SIGKILL");
    await pairClosed;
  });
  await Promise.race([
    space.started,
    new Promise((_, reject) => {
      const timer = setTimeout(() => reject(new Error("the pair did not start")), 10_000);
      timer.unref();
    }),
  ]);

  // This rides the same `<config>/computer.json.lock` while the CLI pair waits.
  await applyPairing(BINARY, config, record(DELTA, workspace.c));
  space.approve();
  assert.equal(await pairClosed, 0);

  const saved = readPairings(BINARY, path.join(config, "computer.json"));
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

test("a rollback keeps the sibling a drifted origin would have named", {
  skip: !AVAILABLE,
}, async (t) => {
  // B is paired first. A's transaction then writes A, fails, and rolls back
  // by the key and Computer it wrote: B is still paired afterwards.
  const { config, file, workspace } = home(t, "neha-pairing-rollback-", ["a", "b"]);
  await applyPairing(BINARY, config, record("https://b.example.com", workspace.b));
  await applyPairing(BINARY, config, record("https://a.example.com", workspace.a));
  assert.deepEqual(
    readPairings(BINARY, file)
      .spaces.map((entry) => entry.space_key)
      .sort(),
    ["https://a.example.com", "https://b.example.com"],
  );

  assert.equal(
    await removePairing(BINARY, config, "https://a.example.com", { computer: COMPUTER }),
    true,
  );
  const saved = readPairings(BINARY, file);
  assert.deepEqual(
    saved.spaces.map((entry) => entry.space_key),
    ["https://b.example.com"],
  );
  assert.equal(saved.spaces[0].computer, COMPUTER);
  const raw = JSON.parse(fs.readFileSync(file, "utf8"));
  assert.equal(raw.spaces[0].space_url, "https://b.example.com", "B's record is B's own");
});

test("a CLI pair that replaced A's record survives A's rollback", {
  skip: !AVAILABLE,
}, async (t) => {
  const { config, file, workspace, onCleanup } = home(t, "neha-pairing-concurrent-", ["a", "b"]);
  const space = pairingServer();
  await new Promise((resolve) => space.server.listen(0, "127.0.0.1", resolve));
  onCleanup(async () => {
    space.server.closeAllConnections?.();
    await new Promise((resolve) => space.server.close(() => resolve()));
  });
  const port = space.server.address().port;
  const key = `http://127.0.0.1:${port}`;
  await applyPairing(BINARY, config, record("https://b.example.com", workspace.b));
  // A's transaction wrote its record and then waited for its daemon.
  await applyPairing(BINARY, config, record(key, workspace.a));

  // Meanwhile a CLI pair for the same Space finished with another Computer.
  const pair = spawn(
    BINARY,
    ["computer", "pair", "--pairing-code", "--space", key, "--working-dir", workspace.a, "--yes"],
    {
      env: { ...process.env, NEHA_COMPUTER_HOME: config },
      stdio: ["ignore", "pipe", "pipe"],
      windowsHide: true,
    },
  );
  pair.stdout.resume();
  pair.stderr.resume();
  const pairClosed = new Promise((resolve) => pair.once("close", resolve));
  onCleanup(async () => {
    if (pair.exitCode === null && pair.signalCode === null) pair.kill("SIGKILL");
    await pairClosed;
  });
  await space.started;
  space.approve();
  assert.equal(await pairClosed, 0);
  const replaced = readPairings(BINARY, file);
  assert.equal(replaced.spaces.find((entry) => entry.space_key === key).computer, APPROVED);

  // A's rollback names the Computer it wrote, so the CLI's record stays.
  const before = fs.readFileSync(file);
  assert.equal(await removePairing(BINARY, config, key, { computer: COMPUTER }), false);
  assert.deepEqual(fs.readFileSync(file), before, "an unchanged table is not rewritten");
  const after = readPairings(BINARY, file);
  assert.deepEqual(after.spaces.map((entry) => [entry.space_key, entry.computer]).sort(), [
    [key, APPROVED],
    ["https://b.example.com", COMPUTER],
  ]);
  // A key that was never written is no error and changes nothing.
  assert.equal(await removePairing(BINARY, config, "https://missing.example.com"), false);
  assert.deepEqual(fs.readFileSync(file), before);
});

test("remove-if on a machine paired with no Space creates no file", {
  skip: !AVAILABLE,
}, async (t) => {
  const { config, file } = home(t, "neha-pairing-remove-if-", []);
  assert.equal(
    await removePairing(BINARY, config, "https://a.example.com", { computer: COMPUTER }),
    false,
  );
  assert.equal(fs.existsSync(file), false);
  const listed = await runCli(config, [
    "computer",
    "pairings",
    "apply",
    "--operation",
    "remove-if",
    "--space",
    "https://a.example.com",
  ]);
  assert.equal(listed.code, 0, listed.stderr);
  assert.deepEqual(JSON.parse(listed.stdout), { changed: false });
  assert.equal(fs.existsSync(file), false);
});

/** One usable record, with some of its fields replaced. */
function recordWith(changes) {
  return { ...record(ACME, "/tmp/neha-unusable-acme", SECRET), ...changes };
}

/** The records both readers refuse; pairing.rs runs the same group. */
function unusableRecords() {
  return [
    ["empty token", { token: "" }],
    ["padded token", { token: " SECRET " }],
    ["relative workspace", { workspace: "workspaces/acme" }],
    ["parent workspace", { workspace: "/workspaces/../acme" }],
    ["bad computer", { computer: "not-an-id" }],
    ["version 4 computer", { computer: "01890a5d-ac96-474b-bcce-b302099a8057" }],
    ["padded key", { space_key: ` ${ACME} ` }],
    ["numeric key", { space_key: 7 }],
    ["padded url", { space_url: ` ${ACME} ` }],
    ["double slash url", { space_url: "https://acme.example.com//" }],
  ].map(([name, changes]) => [name, recordWith(changes)]);
}

test("the CLI refuses every unusable record alike and never echoes its token", {
  skip: !AVAILABLE,
}, async (t) => {
  const { config, file, workspace } = home(t, "neha-pairing-cli-bad-", ["delta", "third"]);
  const sibling = record(DELTA, workspace.delta);
  const documents = [
    ...unusableRecords().map(([name, bad]) => [name, { version: 2, spaces: [sibling, bad] }]),
    ["version 3", { version: 3, spaces: [sibling] }],
  ];

  for (const [name, document] of documents) {
    fs.writeFileSync(file, JSON.stringify(document));
    const before = fs.readFileSync(file);

    // A sibling's bad record refuses the whole table, to the reader and to
    // the writer alike, and the file is left exactly as it was.
    const listed = await runCli(config, ["computer", "pairings", "--json"]);
    assert.notEqual(listed.code, 0, name);
    assert.equal(`${listed.stdout}${listed.stderr}`.includes(SECRET), false, name);
    const applied = await runCli(
      config,
      [
        "computer",
        "pairings",
        "apply",
        "--operation",
        "upsert",
        "--space",
        "https://third.example.com",
        "--space-url",
        "https://third.example.com",
        "--computer",
        COMPUTER,
        "--working-dir",
        workspace.third,
      ],
      { input: JSON.stringify({ token: randomSecret() }) },
    );
    assert.notEqual(applied.code, 0, name);
    assert.equal(`${applied.stdout}${applied.stderr}`.includes(SECRET), false, name);
    assert.deepEqual(fs.readFileSync(file), before, name);
  }

  // The same table with every record usable reads, and prints no token.
  fs.writeFileSync(file, JSON.stringify({ version: 2, spaces: [sibling] }));
  const listed = await runCli(config, ["computer", "pairings", "--json"]);
  assert.equal(listed.code, 0, listed.stderr);
  assert.deepEqual(JSON.parse(listed.stdout), {
    version: 2,
    spaces: [
      { space_key: DELTA, space_url: DELTA, computer: COMPUTER, workspace: sibling.workspace },
    ],
  });
});

test("the CLI refuses parent and symlinked Workspaces", { skip: !AVAILABLE }, async (t) => {
  const { config } = home(t, "neha-pairing-cli-path-", []);
  const token = JSON.stringify({ token: randomSecret() });
  const apply = (workspace) =>
    runCli(
      config,
      [
        "computer",
        "pairings",
        "apply",
        "--operation",
        "upsert",
        "--space",
        ACME,
        "--space-url",
        ACME,
        "--computer",
        COMPUTER,
        "--working-dir",
        workspace,
      ],
      { input: token },
    );

  assert.notEqual((await apply(`${config}/../escape`)).code, 0);
  const link = path.join(path.dirname(config), "config-link");
  fs.symlinkSync(config, link);
  assert.notEqual((await apply(link)).code, 0);
});
