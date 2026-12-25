// The Desktop's new Workspace defaults and how a running daemon follows the
// path the pairing table saves for its Space.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { test } = require("node:test");

const selection = require("../src/selection");
const { createTestShell, fakeComputerChild, flush } = require("./support/shell-harness");

const FAKE_CLI = path.join(__dirname, "support", "fake-neha.js");
const LOCAL_ORIGIN = "http://neha-0123456789abcdef.localhost:7444";
const LOCAL_KEY = "http://neha-0123456789abcdef.localhost";
const ACME = "https://acme.example.com";
const COMPUTER = "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b";

/** The CLI's own words, after the launcher a configured script needs. */
function cliArgs(call) {
  return call.args[0] === FAKE_CLI ? call.args.slice(1) : call.args;
}

/** Saves one pairing row the way the CLI's locked writer would. */
function savePairing(main, key, workspace) {
  const file = path.join(main.home, "computer", "computer.json");
  const current = fs.existsSync(file)
    ? JSON.parse(fs.readFileSync(file, "utf8"))
    : { version: 2, spaces: [] };
  const spaces = (current.spaces ?? []).filter((entry) => entry.space_key !== key);
  spaces.push({
    space_key: key,
    space_url: key,
    computer: COMPUTER,
    token: "token-never-exposed",
    workspace,
  });
  fs.mkdirSync(path.dirname(file), { recursive: true });
  // Write through a rename so the shell's table stamp changes even when the
  // new path has the same byte length.
  const temporary = `${file}.${process.pid}.tmp`;
  fs.writeFileSync(temporary, JSON.stringify({ version: 2, spaces }, null, 2), { mode: 0o600 });
  fs.renameSync(temporary, file);
}

/** Loads the shell with a fake daemon spawn and the bundled fake CLI. */
function loadWithDaemon(t) {
  const calls = [];
  const children = [];
  const main = createTestShell(t, {
    childProcess: {
      spawn: (binary, args, options) => {
        const child = fakeComputerChild({ pid: 4800 + children.length });
        calls.push({ binary, args: [...args], options, child });
        children.push(child);
        return child;
      },
    },
  });
  main.ctx.binaryPath = () => FAKE_CLI;
  t.after(() => {
    for (const child of children) child.emit("close", 0, null);
  });
  return { main, calls, children };
}

test("new Workspaces default under the test base and the real default is ~/.neha", (t) => {
  const main = createTestShell(t);
  const base = path.join(main.home, "workspaces");
  assert.equal(main.process.env.NEHA_WORKSPACE_BASE, base);
  assert.equal(main.ctx.localComputerWorkspace(), path.join(base, "local"));
  assert.equal(
    main.ctx.hostedComputerWorkspace(ACME),
    path.join(base, "acme-example-com-c737c17900f285ac"),
  );
  assert.equal(
    main.ctx.hostedComputerWorkspace("https://acme.neha.app"),
    path.join(base, "acme-neha-app-6876f8c349b06443"),
  );
  // A Hosted Space named like the Local Space's default folder never collides
  // with it.
  assert.notEqual(main.ctx.hostedComputerWorkspace("local"), path.join(base, "local"));

  // Without the test override the default is this user's ~/.neha.
  const saved = main.process.env.NEHA_WORKSPACE_BASE;
  delete main.process.env.NEHA_WORKSPACE_BASE;
  try {
    assert.equal(main.ctx.localComputerWorkspace(), path.join(os.homedir(), ".neha", "local"));
  } finally {
    main.process.env.NEHA_WORKSPACE_BASE = saved;
  }
});

test("the Local Space default degrades when another paired Space holds ~/.neha/local", (t) => {
  const main = createTestShell(t);
  const base = path.join(main.home, "workspaces");
  main.ctx.localOrigin = LOCAL_ORIGIN;
  // A paired Hosted Space occupying ~/.neha/local pushes the Local Space to
  // local-<digest of its stable key>, matching the CLI's space_workspace_from.
  savePairing(main, ACME, path.join(base, "local"));
  assert.equal(main.ctx.localComputerWorkspace(), path.join(base, "local-6c8b85a532fcf796"));
  assert.equal(
    main.ctx.computerController("local").workspace,
    path.join(base, "local-6c8b85a532fcf796"),
  );

  // The Local Space's own pairing holding ~/.neha/local is not "another"
  // Space, so the default stays.
  const own = createTestShell(t);
  const ownBase = path.join(own.home, "workspaces");
  own.ctx.localOrigin = LOCAL_ORIGIN;
  savePairing(own, LOCAL_KEY, path.join(ownBase, "local"));
  assert.equal(own.ctx.localComputerWorkspace(), path.join(ownBase, "local"));

  // A workspace that contains ~/.neha/local occupies it too.
  const containing = createTestShell(t);
  const containingBase = path.join(containing.home, "workspaces");
  containing.ctx.localOrigin = LOCAL_ORIGIN;
  savePairing(containing, ACME, containingBase);
  assert.equal(
    containing.ctx.localComputerWorkspace(),
    path.join(containingBase, "local-6c8b85a532fcf796"),
  );

  // A legacy loopback Local Space degrades by its own key's digest too.
  const legacy = createTestShell(t);
  const legacyBase = path.join(legacy.home, "workspaces");
  legacy.ctx.localOrigin = "http://127.0.0.1:7337";
  savePairing(legacy, ACME, path.join(legacyBase, "local"));
  assert.equal(
    legacy.ctx.localComputerWorkspace(),
    path.join(legacyBase, "local-73f4355deb1ac377"),
  );
});

test("a Local controller created before the origin uses the current fallback", (t) => {
  const main = createTestShell(t);
  const base = path.join(main.home, "workspaces");
  // The Local controller is created while the Local Space's origin is still
  // unknown, which caches the unoccupied default in `controller.workspace`.
  assert.equal(main.ctx.computerController("local").workspace, path.join(base, "local"));
  assert.equal(
    main.ctx.computerWorkspaceFor(main.ctx.computerController("local")),
    path.join(base, "local"),
  );

  // Once the origin is known and a paired Space occupies ~/.neha/local, the
  // Local controller must report the fallback, not the cached default.
  main.ctx.localOrigin = LOCAL_ORIGIN;
  savePairing(main, ACME, path.join(base, "local"));
  assert.equal(
    main.ctx.computerWorkspaceFor(main.ctx.computerController("local")),
    path.join(base, "local-6c8b85a532fcf796"),
  );
});

test("an idle unpaired Space does not block another Space's Workspace", (t) => {
  const main = createTestShell(t);
  main.ctx.model = selection.withRemote(main.ctx.model, ACME);
  const defaultWorkspace = main.ctx.hostedComputerWorkspace(ACME);
  main.ctx.computerController(ACME);
  assert.equal(
    main.ctx.workspaceConflict(main.ctx.computerController("local"), defaultWorkspace),
    false,
    "an idle unpaired controller does not own its default Workspace",
  );
  savePairing(main, ACME, defaultWorkspace);
  assert.equal(
    main.ctx.workspaceConflict(main.ctx.computerController("local"), defaultWorkspace),
    true,
    "a paired Space's Workspace still conflicts",
  );
});

test("the daemon starts with the saved Workspace and follows a changed one", async (t) => {
  const { main, calls, children } = loadWithDaemon(t);
  main.ctx.localOrigin = LOCAL_ORIGIN;
  main.ctx.model.local = { localComputer: true };

  // No saved pairing: the new Local Space default is used and created.
  await main.ctx.startControllerDaemon(main.ctx.computerController("local"), LOCAL_ORIGIN);
  assert.deepEqual(cliArgs(calls[0]), [
    "computer",
    "run",
    "--space",
    LOCAL_KEY,
    "--working-dir",
    path.join(main.home, "workspaces", "local"),
  ]);
  assert.equal(fs.statSync(path.join(main.home, "workspaces", "local")).isDirectory(), true);

  children[0].emit("close", 0, null);
  await flush();

  // A pairing saved by an older Desktop keeps its `userData/workspace` path
  // instead of moving to the new default. The daemon reads computer.json, so
  // the shell neither creates the directory nor passes --working-dir.
  const oldWorkspace = path.join(main.home, "workspace");
  savePairing(main, LOCAL_KEY, oldWorkspace);
  await main.ctx.startControllerDaemon(main.ctx.computerController("local"), LOCAL_ORIGIN);
  assert.deepEqual(cliArgs(calls[1]), ["computer", "run", "--space", LOCAL_KEY]);
  assert.equal(fs.existsSync(oldWorkspace), false, "the shell does not create a saved Workspace");

  children[1].emit("close", 0, null);
  await flush();

  // Settings changes the path in `computer.json` while the Space is online.
  // The next daemon start must use the new path, not the controller's cached
  // default.
  const changedWorkspace = path.join(main.home, "chosen-workspace");
  savePairing(main, LOCAL_KEY, changedWorkspace);
  await main.ctx.startControllerDaemon(main.ctx.computerController("local"), LOCAL_ORIGIN);
  assert.deepEqual(cliArgs(calls[2]), ["computer", "run", "--space", LOCAL_KEY]);
  assert.equal(fs.existsSync(changedWorkspace), false);
});

test("a saved pairing on a disconnected drive still starts its daemon", async (t) => {
  const { main, calls, children } = loadWithDaemon(t);
  main.ctx.localOrigin = LOCAL_ORIGIN;
  main.ctx.model.local = { localComputer: true };

  // ENOENT: the external drive is gone, so its parent cannot be created.
  const missing = path.join(main.home, "missing-drive", "Neha");
  savePairing(main, LOCAL_KEY, missing);
  await main.ctx.startControllerDaemon(main.ctx.computerController("local"), LOCAL_ORIGIN);
  assert.deepEqual(cliArgs(calls[0]), ["computer", "run", "--space", LOCAL_KEY]);
  assert.equal(fs.existsSync(path.join(main.home, "missing-drive")), false);
  children[0].emit("close", 0, null);
  await flush();

  // EACCES-like: a regular file where the drive root should be would make
  // mkdir fail; the daemon start must not touch it and must still spawn.
  const blocked = path.join(main.home, "not-a-drive");
  fs.writeFileSync(blocked, "a file");
  const blockedWorkspace = path.join(blocked, "Neha");
  savePairing(main, LOCAL_KEY, blockedWorkspace);
  await main.ctx.startControllerDaemon(main.ctx.computerController("local"), LOCAL_ORIGIN);
  assert.deepEqual(cliArgs(calls[1]), ["computer", "run", "--space", LOCAL_KEY]);
  assert.equal(fs.readFileSync(blocked, "utf8"), "a file");
  assert.equal(fs.existsSync(blockedWorkspace), false);
});

test("startControllerDaemon always returns a promise", async (t) => {
  const { main } = loadWithDaemon(t);
  const pending = main.ctx.startControllerDaemon(
    main.ctx.computerController("local"),
    "not a Space address",
  );
  assert.equal(typeof pending.then, "function");
  await assert.rejects(pending, /not usable/);
});

test("pairing again keeps the Workspace already saved in computer.json", async (t) => {
  const { main, calls, children } = loadWithDaemon(t);
  const savedWorkspace = path.join(main.home, "kept-workspace");
  savePairing(main, LOCAL_KEY, savedWorkspace);
  main.ctx.localOrigin = LOCAL_ORIGIN;
  main.ctx.model.local = { localComputer: true };
  const { signal } = new AbortController();

  const pairing = main.ctx.runPairing(
    main.ctx.computerController("local"),
    LOCAL_ORIGIN,
    "/tmp/ticket.json",
    signal,
  );
  await flush();
  children[0].emit("exit", 0, null);
  assert.equal(await pairing, true);

  const args = cliArgs(calls[0]);
  assert.deepEqual(args.slice(0, 2), ["computer", "pair"]);
  assert.equal(args[args.indexOf("--working-dir") + 1], savedWorkspace);
  assert.notEqual(
    args[args.indexOf("--working-dir") + 1],
    path.join(main.home, "workspaces", "local"),
  );
  assert.equal(
    fs.existsSync(savedWorkspace),
    false,
    "the shell leaves Workspace creation to the CLI's validation",
  );
});

test("runPairing does not create a missing or blocked Workspace before the CLI", async (t) => {
  const { main, calls, children } = loadWithDaemon(t);
  main.ctx.localOrigin = LOCAL_ORIGIN;
  main.ctx.model.local = { localComputer: true };
  const { signal } = new AbortController();

  // ENOENT: the external drive is gone; pairing must not create its parent.
  const missing = path.join(main.home, "missing-drive", "Neha");
  savePairing(main, LOCAL_KEY, missing);
  const first = main.ctx.runPairing(
    main.ctx.computerController("local"),
    LOCAL_ORIGIN,
    "/tmp/ticket.json",
    signal,
  );
  await flush();
  children[0].emit("exit", 0, null);
  assert.equal(await first, true, "normal pairing still succeeds");
  const firstArgs = cliArgs(calls[0]);
  assert.deepEqual(firstArgs.slice(0, 2), ["computer", "pair"]);
  assert.equal(firstArgs[firstArgs.indexOf("--working-dir") + 1], missing);
  assert.equal(
    fs.existsSync(path.join(main.home, "missing-drive")),
    false,
    "a missing drive is not created before the CLI validates it",
  );

  // EACCES-like: a file where the drive root should be would make mkdir fail;
  // the pairing command must still run and report the problem itself.
  const blocked = path.join(main.home, "not-a-drive");
  fs.writeFileSync(blocked, "a file");
  const blockedWorkspace = path.join(blocked, "Neha");
  savePairing(main, LOCAL_KEY, blockedWorkspace);
  const second = main.ctx.runPairing(
    main.ctx.computerController("local"),
    LOCAL_ORIGIN,
    "/tmp/ticket.json",
    signal,
  );
  await flush();
  children[1].emit("exit", 0, null);
  assert.equal(await second, true);
  assert.equal(fs.readFileSync(blocked, "utf8"), "a file");
  assert.equal(fs.existsSync(blockedWorkspace), false);
});
