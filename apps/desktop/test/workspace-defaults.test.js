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
  const current = fs.existsSync(file) ? JSON.parse(fs.readFileSync(file, "utf8")) : { version: 2, spaces: [] };
  const spaces = (current.spaces ?? []).filter((entry) => entry.space_key !== key);
  spaces.push({ space_key: key, space_url: key, computer: COMPUTER, token: "token-never-exposed", workspace });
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
  assert.equal(vm.runInContext("legacyLocalComputerWorkspace()", main.context), path.join(main.home, "workspace"));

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
    "computer", "run", "--space", LOCAL_KEY, "--workspace", path.join(main.home, "workspaces", "local"),
  ]);
  assert.equal(fs.statSync(path.join(main.home, "workspaces", "local")).isDirectory(), true);

  children[0].emit("close", 0, null);
  await flush();

  // A pairing saved by an older Desktop keeps its `userData/workspace` path
  // instead of moving to the new default.
  const oldWorkspace = path.join(main.home, "workspace");
  savePairing(main, LOCAL_KEY, oldWorkspace);
  await vm.runInContext(
    `startControllerDaemon(computerController("local"), ${JSON.stringify(LOCAL_ORIGIN)})`,
    main.context,
  );
  assert.deepEqual(cliArgs(calls[1]), [
    "computer", "run", "--space", LOCAL_KEY, "--workspace", oldWorkspace,
  ]);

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
  assert.deepEqual(cliArgs(calls[2]), [
    "computer", "run", "--space", LOCAL_KEY, "--workspace", changedWorkspace,
  ]);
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
});
