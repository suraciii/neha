const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");
const vm = require("node:vm");

const source = fs.readFileSync(path.join(__dirname, "../src/preload.js"), "utf8");

function load(kind, protocol = "https:", platform = "darwin") {
  const exposed = {};
  const calls = [];
  vm.runInNewContext(source, {
    require: () => ({
      contextBridge: {
        exposeInMainWorld: (name, value) => (exposed[name] = value),
      },
      ipcRenderer: {
        invoke: async (...args) => {
          calls.push(args);
          return { ok: true };
        },
        on: () => {},
        removeListener: () => {},
      },
    }),
    process: { argv: [`--neha-${kind}`], platform },
    window: { location: { protocol } },
  });
  return { exposed, calls };
}

test("a root page gets no Space list or desktop bridge", () => {
  const { exposed } = load("root");
  assert.deepEqual(exposed, {});
  assert.deepEqual(load("root", "neha:").exposed, {});
});

test("a Space page can open its root but never receives the Space list", async () => {
  const { exposed, calls } = load("space");
  assert.equal(exposed.nehaSpaces, undefined);
  assert.equal(exposed.nehaUpdater, undefined);
  await exposed.nehaDesktop.hostedRoot();
  assert.deepEqual(calls[0], ["desktop:hosted-root"]);
  assert.deepEqual(await exposed.nehaDesktop.localComputerId("p1"), { ok: true });
  assert.deepEqual(calls[1], ["desktop:local-computer-id", "p1"]);
  assert.equal((await exposed.nehaDesktop.openYourSpaces()).ok, true);
  assert.deepEqual(calls[2], ["desktop:open-your-spaces"]);
  assert.equal(exposed.nehaDesktop.platform, undefined);
});

test("a trusted page keeps the list bridge", () => {
  const { exposed } = load("trusted", "neha:");
  assert.equal(typeof exposed.nehaSpaces.list, "function");
  assert.equal(typeof exposed.nehaDesktop.chooseLocal, "function");
  assert.equal(typeof exposed.nehaUpdater.state, "function");
  assert.equal(typeof exposed.nehaUpdater.onChanged, "function");
  assert.equal(exposed.nehaDesktop.platform, "darwin");
});

test("a trusted page invokes only the narrow updater bridge", async () => {
  const { exposed, calls } = load("trusted", "neha:");
  await exposed.nehaUpdater.state();
  await exposed.nehaUpdater.check();
  await exposed.nehaUpdater.install(true);
  await exposed.nehaUpdater.dismiss();
  await exposed.nehaUpdater.openReleaseNotes();
  assert.deepEqual(JSON.parse(JSON.stringify(calls)), [
    ["updater:state"],
    ["updater:check"],
    ["updater:install", { confirmed: true }],
    ["updater:dismiss"],
    ["updater:release-notes"],
  ]);
});
