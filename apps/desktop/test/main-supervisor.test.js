// How the main process runs the Local Space's Supervisor: the order it starts
// in, the environment the Space receives, what a missing container engine
// leaves behind, and how the stop and the updater's confirmation treat it.
// The Supervisor itself is a stand-in that records what the shell asked of it;
// `local-supervisor.test.js` covers the process handshake.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");
const vm = require("node:vm");
const selection = require("../src/selection");
const { flush, loadMain } = require("./support/main-harness");

const SUPERVISOR_VARIABLES = [
  "NEHA_WORKER_SUPERVISOR_URL",
  "NEHA_WORKER_SUPERVISOR_TOKEN",
  "NEHA_BOT_SPACE_URL",
  "NEHA_BOT_HOST",
];

function supervisorVariables(env) {
  return Object.keys(env).filter((name) => SUPERVISOR_VARIABLES.includes(name)).sort();
}

/** A Supervisor stand-in that records what the shell asked, in order. */
function fakeSupervisor(order, { failStart = false, failRegister = false } = {}) {
  let up = false;
  return {
    async start() {
      order.push("supervisor:start");
      if (failStart) throw new Error("no supported container engine");
      up = true;
      return { supervisorPort: 41001, bridgePort: 41002 };
    },
    async registerSpace(port) {
      order.push(`supervisor:register:${port}`);
      if (failRegister) throw new Error("refused (400)");
    },
    async stop() {
      if (!up) return;
      order.push("supervisor:stop");
      up = false;
    },
    spaceEnv: () => (up ? {
      NEHA_WORKER_SUPERVISOR_URL: "http://127.0.0.1:41001",
      NEHA_WORKER_SUPERVISOR_TOKEN: "secret-token",
      NEHA_BOT_SPACE_URL: "http://host.docker.internal:41002",
      NEHA_BOT_HOST: "localhost",
    } : {}),
    isActive: () => up,
    isRunning: () => up,
  };
}

/** Loads the main process with the Space and the Supervisor replaced by recorders. */
function shell(t, options = {}) {
  const main = loadMain(t);
  const order = [];
  const seen = { env: null };
  main.context.__order = order;
  main.context.__seen = seen;
  main.context.__supervisor = fakeSupervisor(order, options);
  main.context.__startSpace = async () => {
    order.push("space:start");
    seen.env = vm.runInContext("spaceEnv()", main.context);
    return { child: {}, listening: "http://127.0.0.1:7337", invite: null, browser: null };
  };
  main.context.__stopSpace = async () => {
    order.push("space:stop");
    vm.runInContext("server = undefined", main.context);
  };
  main.context.__discoverOrigin = async () => "http://neha-abc.localhost:7337";
  vm.runInContext(
    `
      localSupervisor = __supervisor;
      startSpace = __startSpace;
      stopSpace = __stopSpace;
      discoverOrigin = __discoverOrigin;
      stopLocalComputer = () => {};
    `,
    main.context,
  );
  // A shell configured for a public proxy must not leak it into the Space.
  main.context.process.env.NEHA_PUBLIC_URL = "https://space.example.com";
  return { main, order, seen };
}

test("the isolated choice starts the Supervisor first and registers the Space's port after it", async (t) => {
  const { main, order, seen } = shell(t);
  vm.runInContext("model.local = { localComputer: false, isolatedComputers: true }", main.context);
  await vm.runInContext("ensureLocalSpace(false)", main.context);

  assert.deepEqual(order, ["supervisor:start", "space:start", "supervisor:register:7337"]);
  assert.deepEqual(supervisorVariables(seen.env), [...SUPERVISOR_VARIABLES].sort());
  assert.equal(seen.env.NEHA_WORKER_SUPERVISOR_URL, "http://127.0.0.1:41001");
  assert.equal(seen.env.NEHA_WORKER_SUPERVISOR_TOKEN, "secret-token");
  assert.equal(seen.env.NEHA_BOT_SPACE_URL, "http://host.docker.internal:41002");
  assert.equal(seen.env.NEHA_BOT_HOST, "localhost");
  // The Space stays private: no public origin, its own home, the same Computer home.
  assert.equal(Object.hasOwn(seen.env, "NEHA_PUBLIC_URL"), false);
  assert.equal(seen.env.NEHA_HOME, path.join(main.home, "space"));
  assert.equal(seen.env.NEHA_COMPUTER_HOME, path.join(main.home, "computer"));
  assert.equal(vm.runInContext("localUrl", main.context), "http://neha-abc.localhost:7337/");
  assert.equal(main.dialogs.length, 0);
});

test("without the isolated choice no Supervisor starts and the Space gets no Supervisor variables", async (t) => {
  const { main, order, seen } = shell(t);
  vm.runInContext("model.local = { localComputer: false, isolatedComputers: false }", main.context);
  await vm.runInContext("ensureLocalSpace(false)", main.context);

  assert.deepEqual(order, ["space:start"]);
  assert.deepEqual(supervisorVariables(seen.env), []);
  assert.equal(Object.hasOwn(seen.env, "NEHA_WORKERS_DISABLED"), false);
  assert.equal(Object.hasOwn(seen.env, "NEHA_PUBLIC_URL"), false);
  // A list from before the choice existed reads the same way.
  vm.runInContext("model.local = { localComputer: true }", main.context);
  await vm.runInContext("localUrl = null; ensureLocalSpace(false)", main.context);
  assert.deepEqual(order, ["space:start", "space:start"]);
  assert.equal(Object.hasOwn(seen.env, "NEHA_WORKERS_DISABLED"), false);
});

test("a Supervisor that cannot start leaves the Space running without one and says so", async (t) => {
  const { main, order, seen } = shell(t, { failStart: true });
  vm.runInContext("model.local = { localComputer: false, isolatedComputers: true }", main.context);
  await vm.runInContext("ensureLocalSpace(false)", main.context);

  assert.deepEqual(order, ["supervisor:start", "space:start"]);
  assert.deepEqual(supervisorVariables(seen.env), []);
  // The Space must not fall back to this computer's directories for a Hosted
  // Computer whose files are in a Docker Workspace.
  assert.equal(seen.env.NEHA_WORKERS_DISABLED, "true");
  assert.equal(vm.runInContext("localUrl", main.context), "http://neha-abc.localhost:7337/");
  assert.equal(vm.runInContext("hasLocalServices()", main.context), false);

  // The dialog names the cause and what still works; Turn off clears the saved choice.
  await flush();
  assert.equal(main.dialogs.length, 1);
  assert.equal(main.dialogs[0].message, "Isolated Hosted Computers are not available");
  assert.match(main.dialogs[0].detail, /Hosted Computers stay offline/);
  assert.match(main.dialogs[0].detail, /keep their Docker Workspaces/);
  assert.match(main.dialogs[0].detail, /Local Computer still works/);
  assert.match(main.dialogs[0].detail, /Docker, OrbStack, or Colima/);
  // The options were built in the main process's realm, so compare their text.
  assert.equal(main.dialogs[0].buttons.join("|"), "Turn off|Not now");
  assert.equal(vm.runInContext("model.local.isolatedComputers", main.context), false);
  assert.equal(
    selection.readModel(JSON.parse(fs.readFileSync(path.join(main.home, "desktop-space.json"), "utf8")))
      .local.isolatedComputers,
    false,
  );
});

test("a refused registration keeps the worker-backed Space instead of switching Workspaces", async (t) => {
  const { main, order, seen } = shell(t, { failRegister: true });
  vm.runInContext("model.local = { localComputer: false, isolatedComputers: true }", main.context);
  await vm.runInContext("ensureLocalSpace(false)", main.context);

  // Restarting without the Supervisor would silently move every Hosted
  // Computer from its Docker Workspace to this computer's directory.
  assert.deepEqual(order, ["supervisor:start", "space:start", "supervisor:register:7337"]);
  assert.deepEqual(supervisorVariables(seen.env), [...SUPERVISOR_VARIABLES].sort());
  assert.equal(seen.env.NEHA_WORKER_SUPERVISOR_URL, "http://127.0.0.1:41001");
  assert.equal(vm.runInContext("localSupervisor.isRunning()", main.context), true);
  assert.equal(vm.runInContext("model.local.isolatedComputers", main.context), true);
  await flush();
  assert.equal(main.dialogs.length, 1);
  assert.equal(main.dialogs[0].message, "Isolated Hosted Computers are offline");
  assert.match(main.dialogs[0].detail, /Docker Workspaces/);
  assert.match(main.dialogs[0].detail, /Local Computer still works/);
});

test("cleanup stops the Space before the Supervisor, which counts as a local service", async (t) => {
  const { main, order } = shell(t);
  assert.equal(vm.runInContext("hasLocalServices()", main.context), false);
  await vm.runInContext("startLocalSupervisor()", main.context);
  assert.equal(vm.runInContext("hasLocalServices()", main.context), true);

  vm.runInContext("server = {}", main.context);
  await vm.runInContext("cleanup()", main.context);
  assert.deepEqual(order, ["supervisor:start", "space:stop", "supervisor:stop"]);
  assert.equal(vm.runInContext("hasLocalServices()", main.context), false);
  assert.equal(vm.runInContext("cleanupDone", main.context), true);
});

test("opening This computer saves both choices together", async (t) => {
  const { main, order } = shell(t);
  const opened = [];
  main.context.__openSpace = async () => { opened.push("space"); };
  vm.runInContext("showSpace = __openSpace", main.context);
  await vm.runInContext("openLocalSpace(true, true)", main.context);

  assert.deepEqual(opened, ["space"]);
  assert.deepEqual(order, []);
  const saved = selection.readModel(
    JSON.parse(fs.readFileSync(path.join(main.home, "desktop-space.json"), "utf8")),
  );
  assert.deepEqual(saved.local, { localComputer: true, isolatedComputers: true });
  assert.equal(saved.last, selection.LOCAL_KEY);
});

test("the choose-local bridge takes two strict booleans, and only from a trusted page", async (t) => {
  const { main } = shell(t);
  const handlers = new Map();
  main.electron.ipcMain.handle = (name, handler) => handlers.set(name, handler);
  const opened = [];
  main.context.__openLocal = async (...choices) => {
    opened.push(choices);
  };
  main.context.__launcher = {};
  vm.runInContext(
    "openLocalSpace = __openLocal; launcherView = { webContents: __launcher }; registerIpc();",
    main.context,
  );
  const choose = handlers.get("desktop:choose-local");
  assert.equal(typeof choose, "function");

  assert.equal((await choose({ sender: {} }, true, true)).ok, false);
  assert.deepEqual(opened, []);
  assert.equal((await choose({ sender: main.context.__launcher }, true, true)).ok, true);
  assert.equal((await choose({ sender: main.context.__launcher }, "yes", 1)).ok, true);
  assert.deepEqual(opened, [[true, true], [false, false]]);
});

test("a saved Local Space reads and changes its settings through trusted IPC", async (t) => {
  const { main } = shell(t);
  const handlers = new Map();
  main.electron.ipcMain.handle = (name, handler) => handlers.set(name, handler);
  const trusted = { isDestroyed: () => false, send() {} };
  main.context.__launcher = trusted;
  vm.runInContext("model.local = { localComputer: true, isolatedComputers: false }", main.context);
  vm.runInContext("launcherView = { webContents: __launcher }; registerIpc();", main.context);

  const read = handlers.get("desktop:local-settings");
  const write = handlers.get("desktop:local-settings-set");
  assert.equal(typeof read, "function");
  assert.equal(typeof write, "function");

  // Only the launcher page may read or change the saved choices.
  assert.equal(await read({ sender: {} }), null);
  const settings = await read({ sender: trusted });
  assert.equal(settings.localComputer, true);
  assert.equal(settings.isolatedComputers, false);
  assert.equal((await write({ sender: {} }, true)).ok, false);

  assert.equal((await write({ sender: trusted }, true)).ok, true);
  assert.equal(vm.runInContext("model.local.isolatedComputers", main.context), true);
  const saved = selection.readModel(
    JSON.parse(fs.readFileSync(path.join(main.home, "desktop-space.json"), "utf8")),
  );
  assert.equal(saved.local.isolatedComputers, true);
  assert.equal(saved.local.localComputer, true);
});
