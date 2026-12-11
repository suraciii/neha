// The sandboxed preload carries its own copy of the channel names (it cannot
// require a local module), generated from src/ipc-channels.js. This test loads
// the generated file and checks every bridge method against the method's own
// channel, so two methods that swap channels fail even though the set of
// channels is unchanged.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");
const vm = require("node:vm");

const { CHANNELS } = require("../src/ipc-channels");
const source = fs.readFileSync(path.join(__dirname, "../src/preload.js"), "utf8");

function load(kind, protocol = "https:") {
  const exposed = {};
  const calls = [];
  const listeners = new Map();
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
        on: (name, listener) => listeners.set(name, listener),
        removeListener: () => {},
      },
    }),
    process: { argv: [`--neha-${kind}`], platform: "linux" },
    window: { location: { protocol } },
  });
  return { exposed, calls, listeners };
}

async function called(loadPage, invoke) {
  const page = loadPage();
  await invoke(page);
  return page.calls;
}

test("the trusted bridges map each method to its own channel", async () => {
  const page = load("trusted", "neha:");
  await page.exposed.nehaDesktop.chooseLocal(false, true);
  await page.exposed.nehaDesktop.localSettings();
  await page.exposed.nehaDesktop.setIsolatedComputers(false);
  await page.exposed.nehaDesktop.connectRemote("https://acme.example.com");
  await page.exposed.nehaSpaces.list();
  await page.exposed.nehaSpaces.open("https://acme.example.com");
  await page.exposed.nehaSpaces.add("https://studio.example.com");
  await page.exposed.nehaSpaces.remove("https://studio.example.com");
  await page.exposed.nehaSpaces.rename("https://studio.example.com", "Studio");
  await page.exposed.nehaSpaces.sync();
  await page.exposed.nehaSpaces.hostedRoot();
  await page.exposed.nehaSpaces.openYourSpaces();
  await page.exposed.nehaSpaces.close();
  await page.exposed.nehaUpdater.state();
  await page.exposed.nehaUpdater.check();
  await page.exposed.nehaUpdater.download();
  await page.exposed.nehaUpdater.setReceiveBeta(true);
  await page.exposed.nehaUpdater.install(true);
  await page.exposed.nehaUpdater.dismiss();
  await page.exposed.nehaUpdater.openReleaseNotes();
  assert.deepEqual(
    page.calls.map(([channel]) => channel),
    [
      CHANNELS.chooseLocal,
      CHANNELS.localSettings,
      CHANNELS.localSettingsSet,
      CHANNELS.connectRemote,
      CHANNELS.spacesList,
      CHANNELS.spacesOpen,
      CHANNELS.spacesAdd,
      CHANNELS.spacesRemove,
      CHANNELS.spacesRename,
      CHANNELS.spacesSync,
      CHANNELS.spacesRoot,
      CHANNELS.spacesOpenRoot,
      CHANNELS.spacesClose,
      CHANNELS.updaterState,
      CHANNELS.updaterCheck,
      CHANNELS.updaterDownload,
      CHANNELS.updaterSetReceiveBeta,
      CHANNELS.updaterInstall,
      CHANNELS.updaterDismiss,
      CHANNELS.updaterReleaseNotes,
    ],
  );
  // Both choices stay strict booleans, and the install flag travels as one.
  assert.deepEqual(Array.from(page.calls[0]), [CHANNELS.chooseLocal, false, true]);
  assert.deepEqual(
    JSON.parse(JSON.stringify(page.calls[16])),
    [CHANNELS.updaterSetReceiveBeta, true],
  );
  assert.deepEqual(
    JSON.parse(JSON.stringify(page.calls[17])),
    [CHANNELS.updaterInstall, { confirmed: true }],
  );
  page.exposed.nehaSpaces.onChanged(() => {});
  page.exposed.nehaSpaces.onLayout(() => {});
  page.exposed.nehaUpdater.onChanged(() => {});
  assert.deepEqual(
    [...page.listeners.keys()],
    [CHANNELS.spacesChanged, CHANNELS.spacesLayout, CHANNELS.updaterChanged],
  );
});

test("the Space bridge maps each method to its own channel", async () => {
  const page = load("space");
  await page.exposed.nehaDesktop.openSpaces({ x: 1 });
  await page.exposed.nehaDesktop.getSpaceLabel();
  await page.exposed.nehaDesktop.localComputerId("p1");
  await page.exposed.nehaDesktop.pairLocalComputer();
  await page.exposed.nehaDesktop.hostedRoot();
  await page.exposed.nehaDesktop.openYourSpaces();
  assert.deepEqual(
    page.calls.map(([channel]) => channel),
    [
      CHANNELS.spaceOpenPicker,
      CHANNELS.spaceLabel,
      CHANNELS.localComputerId,
      CHANNELS.localComputerConnect,
      CHANNELS.hostedRoot,
      CHANNELS.openYourSpaces,
    ],
  );
  page.exposed.nehaDesktop.onLocalComputerCode(() => {});
  page.exposed.nehaDesktop.onLocalComputerState(() => {});
  page.exposed.nehaDesktop.onSpaceAttention(() => {});
  assert.deepEqual(
    [...page.listeners.keys()],
    [CHANNELS.localComputerCode, CHANNELS.localComputerState, CHANNELS.spaceAttention],
  );
});
