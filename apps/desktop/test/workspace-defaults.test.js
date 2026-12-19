// The Desktop's new Workspace defaults and how a running daemon follows the
// path the pairing table saves for its Space.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const vm = require("node:vm");
const { test } = require("node:test");

const { fakeComputerChild, flush, loadMain } = require("./support/main-harness");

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
  const main = loadMain(t, {
    childProcess: {
      spawn: (binary, args, options) => {
        const child = fakeComputerChild({ pid: 4800 + children.length });
        calls.push({ binary, args: [...args], options, child });
        children.push(child);
        return child;
      },
    },
  });
  vm.runInContext(`binaryPath = () => ${JSON.stringify(FAKE_CLI)};`, main.context);
  t.after(() => {
    for (const child of children) child.emit("close", 0, null);
  });
  return { main, calls, children };
}

test("new Workspaces default under the test base and the real default is ~/.neha", (t) => {
  const main = loadMain(t);
  const base = path.join(main.home, "workspaces");
  assert.equal(main.context.process.env.NEHA_WORKSPACE_BASE, base);
  assert.equal(vm.runInContext("localComputerWorkspace()", main.context), path.join(base, "local"));
  assert.equal(
    vm.runInContext(`hostedComputerWorkspace(${JSON.stringify(ACME)})`, main.context),
    path.join(base, "acme-example-com-c737c17900f285ac"),
  );
  assert.equal(
    vm.runInContext(`hostedComputerWorkspace("https://acme.neha.app")`, main.context),
    path.join(base, "acme-neha-app-6876f8c349b06443"),
  );
  // A Hosted Space named like the Local Space's default folder never collides
  // with it, and the old Desktop Workspace stays known for upgrading.
  assert.notEqual(
    vm.runInContext(`hostedComputerWorkspace("local")`, main.context),
    path.join(base, "local"),
  );
  assert.equal(
    vm.runInContext("legacyLocalComputerWorkspace()", main.context),
    path.join(main.home, "workspace"),
  );

  // Without the test override the default is this user's ~/.neha.
  const saved = main.context.process.env.NEHA_WORKSPACE_BASE;
  delete main.context.process.env.NEHA_WORKSPACE_BASE;
  try {
    assert.equal(
      vm.runInContext("localComputerWorkspace()", main.context),
      path.join(os.homedir(), ".neha", "local"),
    );
  } finally {
    main.context.process.env.NEHA_WORKSPACE_BASE = saved;
  }
});

test("the Local Space default degrades when another paired Space holds ~/.neha/local", (t) => {
  const main = loadMain(t);
  const base = path.join(main.home, "workspaces");
  vm.runInContext(`localOrigin = ${JSON.stringify(LOCAL_ORIGIN)};`, main.context);
  // A paired Hosted Space occupying ~/.neha/local pushes the Local Space to
  // local-<digest of its stable key>, matching the CLI's space_workspace_from.
  savePairing(main, ACME, path.join(base, "local"));
  assert.equal(
    vm.runInContext("localComputerWorkspace()", main.context),
    path.join(base, "local-6c8b85a532fcf796"),
  );
  assert.equal(
    vm.runInContext('computerController("local").workspace', main.context),
    path.join(base, "local-6c8b85a532fcf796"),
  );

  // The Local Space's own pairing holding ~/.neha/local is not "another"
  // Space, so the default stays.
  const own = loadMain(t);
  const ownBase = path.join(own.home, "workspaces");
  vm.runInContext(`localOrigin = ${JSON.stringify(LOCAL_ORIGIN)};`, own.context);
  savePairing(own, LOCAL_KEY, path.join(ownBase, "local"));
  assert.equal(
    vm.runInContext("localComputerWorkspace()", own.context),
    path.join(ownBase, "local"),
  );

  // A workspace that contains ~/.neha/local occupies it too.
  const containing = loadMain(t);
  const containingBase = path.join(containing.home, "workspaces");
  vm.runInContext(`localOrigin = ${JSON.stringify(LOCAL_ORIGIN)};`, containing.context);
  savePairing(containing, ACME, containingBase);
  assert.equal(
    vm.runInContext("localComputerWorkspace()", containing.context),
    path.join(containingBase, "local-6c8b85a532fcf796"),
  );

  // A legacy loopback Local Space degrades by its own key's digest too.
  const legacy = loadMain(t);
  const legacyBase = path.join(legacy.home, "workspaces");
  vm.runInContext(`localOrigin = "http://127.0.0.1:7337";`, legacy.context);
  savePairing(legacy, ACME, path.join(legacyBase, "local"));
  assert.equal(
    vm.runInContext("localComputerWorkspace()", legacy.context),
    path.join(legacyBase, "local-73f4355deb1ac377"),
  );
});

test("a Local controller created before the origin uses the current fallback", (t) => {
  const main = loadMain(t);
  const base = path.join(main.home, "workspaces");
  // The Local controller is created while the Local Space's origin is still
  // unknown, which caches the unoccupied default in `controller.workspace`.
  assert.equal(
    vm.runInContext('computerController("local").workspace', main.context),
    path.join(base, "local"),
  );
  assert.equal(
    vm.runInContext('computerWorkspaceFor(computerController("local"))', main.context),
    path.join(base, "local"),
  );

  // Once the origin is known and a paired Space occupies ~/.neha/local, the
  // Local controller must report the fallback, not the cached default.
  vm.runInContext(`localOrigin = ${JSON.stringify(LOCAL_ORIGIN)};`, main.context);
  savePairing(main, ACME, path.join(base, "local"));
  assert.equal(
    vm.runInContext('computerWorkspaceFor(computerController("local"))', main.context),
    path.join(base, "local-6c8b85a532fcf796"),
  );
});

test("an idle unpaired Space does not block another Space's Workspace", (t) => {
  const main = loadMain(t);
  vm.runInContext(`model = selection.withRemote(model, ${JSON.stringify(ACME)});`, main.context);
  const defaultWorkspace = vm.runInContext(
    `hostedComputerWorkspace(${JSON.stringify(ACME)})`,
    main.context,
  );
  vm.runInContext(`computerController(${JSON.stringify(ACME)})`, main.context);
  assert.equal(
    vm.runInContext(
      `workspaceConflict(computerController("local"), ${JSON.stringify(defaultWorkspace)})`,
      main.context,
    ),
    false,
    "an idle unpaired controller does not own its default Workspace",
  );
  savePairing(main, ACME, defaultWorkspace);
  assert.equal(
    vm.runInContext(
      `workspaceConflict(computerController("local"), ${JSON.stringify(defaultWorkspace)})`,
      main.context,
    ),
    true,
    "a paired Space's Workspace still conflicts",
  );
});

test("the daemon starts with the saved Workspace and follows a changed one", async (t) => {
  const { main, calls, children } = loadWithDaemon(t);
  vm.runInContext(
    `localOrigin = ${JSON.stringify(LOCAL_ORIGIN)}; model.local = { localComputer: true };`,
    main.context,
  );

  // No saved pairing: the new Local Space default is used and created.
  await vm.runInContext(
    `startControllerDaemon(computerController("local"), ${JSON.stringify(LOCAL_ORIGIN)})`,
    main.context,
  );
  assert.deepEqual(cliArgs(calls[0]), [
    "computer",
    "run",
    "--space",
    LOCAL_KEY,
    "--workspace",
    path.join(main.home, "workspaces", "local"),
  ]);
  assert.equal(fs.statSync(path.join(main.home, "workspaces", "local")).isDirectory(), true);

  children[0].emit("close", 0, null);
  await flush();

  // A pairing saved by an older Desktop keeps its `userData/workspace` path
  // instead of moving to the new default. The daemon reads computer.json, so
  // the shell neither creates the directory nor passes --workspace.
  const oldWorkspace = path.join(main.home, "workspace");
  savePairing(main, LOCAL_KEY, oldWorkspace);
  await vm.runInContext(
    `startControllerDaemon(computerController("local"), ${JSON.stringify(LOCAL_ORIGIN)})`,
    main.context,
  );
  assert.deepEqual(cliArgs(calls[1]), ["computer", "run", "--space", LOCAL_KEY]);
  assert.equal(fs.existsSync(oldWorkspace), false, "the shell does not create a saved Workspace");

  children[1].emit("close", 0, null);
  await flush();

  // Settings changes the path in `computer.json` while the Space is online.
  // The next daemon start must use the new path, not the controller's cached
  // default.
  const changedWorkspace = path.join(main.home, "chosen-workspace");
  savePairing(main, LOCAL_KEY, changedWorkspace);
  await vm.runInContext(
    `startControllerDaemon(computerController("local"), ${JSON.stringify(LOCAL_ORIGIN)})`,
    main.context,
  );
  assert.deepEqual(cliArgs(calls[2]), ["computer", "run", "--space", LOCAL_KEY]);
  assert.equal(fs.existsSync(changedWorkspace), false);
});

test("a saved pairing on a disconnected drive still starts its daemon", async (t) => {
  const { main, calls, children } = loadWithDaemon(t);
  vm.runInContext(
    `localOrigin = ${JSON.stringify(LOCAL_ORIGIN)}; model.local = { localComputer: true };`,
    main.context,
  );

  // ENOENT: the external drive is gone, so its parent cannot be created.
  const missing = path.join(main.home, "missing-drive", "Neha");
  savePairing(main, LOCAL_KEY, missing);
  await vm.runInContext(
    `startControllerDaemon(computerController("local"), ${JSON.stringify(LOCAL_ORIGIN)})`,
    main.context,
  );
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
  await vm.runInContext(
    `startControllerDaemon(computerController("local"), ${JSON.stringify(LOCAL_ORIGIN)})`,
    main.context,
  );
  assert.deepEqual(cliArgs(calls[1]), ["computer", "run", "--space", LOCAL_KEY]);
  assert.equal(fs.readFileSync(blocked, "utf8"), "a file");
  assert.equal(fs.existsSync(blockedWorkspace), false);
});

test("startControllerDaemon always returns a promise", async (t) => {
  const { main } = loadWithDaemon(t);
  const pending = vm.runInContext(
    `startControllerDaemon(computerController("local"), "not a Space address")`,
    main.context,
  );
  assert.equal(typeof pending.then, "function");
  await assert.rejects(pending, /not usable/);
});

test("pairing again keeps the Workspace already saved in computer.json", async (t) => {
  const { main, calls, children } = loadWithDaemon(t);
  const savedWorkspace = path.join(main.home, "kept-workspace");
  savePairing(main, LOCAL_KEY, savedWorkspace);
  vm.runInContext(
    `localOrigin = ${JSON.stringify(LOCAL_ORIGIN)}; model.local = { localComputer: true };`,
    main.context,
  );
  main.context.__signal = new AbortController().signal;

  const pairing = vm.runInContext(
    `runPairing(computerController("local"), ${JSON.stringify(LOCAL_ORIGIN)}, "/tmp/ticket.json", __signal)`,
    main.context,
  );
  await flush();
  children[0].emit("exit", 0, null);
  assert.equal(await pairing, true);

  const args = cliArgs(calls[0]);
  assert.deepEqual(args.slice(0, 2), ["computer", "pair"]);
  assert.equal(args[args.indexOf("--workspace") + 1], savedWorkspace);
  assert.notEqual(
    args[args.indexOf("--workspace") + 1],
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
  vm.runInContext(
    `localOrigin = ${JSON.stringify(LOCAL_ORIGIN)}; model.local = { localComputer: true };`,
    main.context,
  );
  main.context.__signal = new AbortController().signal;

  // ENOENT: the external drive is gone; pairing must not create its parent.
  const missing = path.join(main.home, "missing-drive", "Neha");
  savePairing(main, LOCAL_KEY, missing);
  const first = vm.runInContext(
    `runPairing(computerController("local"), ${JSON.stringify(LOCAL_ORIGIN)}, "/tmp/ticket.json", __signal)`,
    main.context,
  );
  await flush();
  children[0].emit("exit", 0, null);
  assert.equal(await first, true, "normal pairing still succeeds");
  const firstArgs = cliArgs(calls[0]);
  assert.deepEqual(firstArgs.slice(0, 2), ["computer", "pair"]);
  assert.equal(firstArgs[firstArgs.indexOf("--workspace") + 1], missing);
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
  const second = vm.runInContext(
    `runPairing(computerController("local"), ${JSON.stringify(LOCAL_ORIGIN)}, "/tmp/ticket.json", __signal)`,
    main.context,
  );
  await flush();
  children[1].emit("exit", 0, null);
  assert.equal(await second, true);
  assert.equal(fs.readFileSync(blocked, "utf8"), "a file");
  assert.equal(fs.existsSync(blockedWorkspace), false);
});
