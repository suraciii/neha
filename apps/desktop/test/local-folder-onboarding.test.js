// The native folder picker and Local Space onboarding bridge: the main
// process decides which Space may open the picker and keeps the onboarding
// state on disk for the Local Space page alone.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { test } = require("node:test");

const { CHANNELS } = require("../src/ipc-channels");
const { loadMain } = require("./support/main-harness");

const LOCAL_ORIGIN = "http://neha-abc.localhost:7337";
const ACME = "https://acme.example.com";
const STUDIO = "https://studio.example.com";
const CLI_SPACE = "https://cli.example.com";
const COMPUTER = "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b";

/** A VM-realm object as a plain host-realm value for deepEqual. */
function plain(value) {
  return JSON.parse(JSON.stringify(value));
}

function register(main) {
  main.context.registerIpc();
  return main.ipc;
}

function spaceSender(main, key, origin = key) {
  const webContents = {
    isDestroyed: () => false,
    send: () => {},
    getURL: () => `${origin}/`,
  };
  const entry = { key, view: { webContents }, origin, online: true, waiting: 0 };
  main.context.__entry = entry;
  vm.runInContext("spaces.set(__entry.key, __entry);", main.context);
  return webContents;
}

function localSpace(main) {
  const sender = spaceSender(main, "local", LOCAL_ORIGIN);
  main.context.localOrigin = LOCAL_ORIGIN;
  return sender;
}

function pair(file, key) {
  const spaces = fs.existsSync(file)
    ? JSON.parse(fs.readFileSync(file, "utf8")).spaces ?? []
    : [];
  spaces.push({
    space_key: key,
    space_url: key,
    computer: COMPUTER,
    token: "token-never-exposed",
    workspace: "/work",
  });
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, JSON.stringify({ version: 2, spaces }, null, 2), { mode: 0o600 });
}

test("the folder picker opens only for the Local Space or a Space paired to this machine", async (t) => {
  const main = loadMain(t);
  const pick = register(main).get(CHANNELS.pickLocalFolder);
  assert.equal(typeof pick, "function");

  // The Local Space picks even before this machine is paired.
  const local = localSpace(main);
  main.setOpenDialogResult({ canceled: false, filePaths: ["/projects/tickets", "/projects/other"] });
  assert.equal(await pick({ sender: local }), "/projects/tickets");
  assert.equal(main.openDialogs.length, 1);
  assert.equal(main.openDialogs[0].window, null, "no window means the windowless overload");
  assert.deepEqual(plain(main.openDialogs[0].options), { properties: ["openDirectory"] });

  // A remote Space paired to this machine picks too, with the shell's window.
  pair(path.join(main.home, "computer", "computer.json"), ACME);
  const paired = spaceSender(main, ACME, ACME);
  const window = { isDestroyed: () => false };
  main.context.mainWindow = window;
  main.setOpenDialogResult({ canceled: false, filePaths: ["/projects/acme"] });
  assert.equal(await pick({ sender: paired }), "/projects/acme");
  assert.equal(main.openDialogs.length, 2);
  assert.equal(main.openDialogs[1].window, window);
  assert.deepEqual(plain(main.openDialogs[1].options), { properties: ["openDirectory"] });

  // An unpaired remote Space and a page that is not a Space never open a
  // dialog, even when the dialog would have returned a folder.
  const unpaired = spaceSender(main, STUDIO, STUDIO);
  const launcher = { isDestroyed: () => false };
  const root = { isDestroyed: () => false };
  main.context.launcherView = { webContents: launcher };
  main.context.rootView = { webContents: root };
  main.setOpenDialogResult({ canceled: false, filePaths: ["/should/not/return"] });
  assert.equal(await pick({ sender: unpaired }), null);
  assert.equal(await pick({ sender: launcher }), null);
  assert.equal(await pick({ sender: root }), null);
  assert.equal(await pick({ sender: { isDestroyed: () => false } }), null);
  assert.equal(main.openDialogs.length, 2, "denied requests never open the dialog");

  // Cancelling the native dialog answers null.
  main.setOpenDialogResult({ canceled: true, filePaths: [] });
  assert.equal(await pick({ sender: local }), null);
  assert.equal(main.openDialogs.length, 3);
});

test("a Space paired through the CLI configuration also may pick a folder", async (t) => {
  const main = loadMain(t);
  const pick = register(main).get(CHANNELS.pickLocalFolder);
  const cliFile = path.join(main.home, "cli-config", "computer.json");
  pair(cliFile, CLI_SPACE);
  main.context.cliComputerConfigFile = () => cliFile;

  const paired = spaceSender(main, CLI_SPACE, CLI_SPACE);
  main.setOpenDialogResult({ canceled: false, filePaths: ["/projects/cli"] });
  assert.equal(await pick({ sender: paired }), "/projects/cli");
  assert.equal(main.openDialogs.length, 1);

  // A Space with no pairing in either configuration file stays denied.
  const unpaired = spaceSender(main, STUDIO, STUDIO);
  main.setOpenDialogResult({ canceled: false, filePaths: ["/should/not/return"] });
  assert.equal(await pick({ sender: unpaired }), null);
  assert.equal(main.openDialogs.length, 1);
});

test("a folder picker drops its answer if the Space loses authorization during the dialog", async (t) => {
  const main = loadMain(t);
  const pick = register(main).get(CHANNELS.pickLocalFolder);
  const pairing = path.join(main.home, "computer", "computer.json");

  // The Space is removed while the native dialog is open.
  pair(pairing, ACME);
  const removed = spaceSender(main, ACME, ACME);
  main.setOpenDialogResult(async () => {
    vm.runInContext(`spaces.delete(${JSON.stringify(ACME)});`, main.context);
    return { canceled: false, filePaths: ["/projects/removed"] };
  });
  assert.equal(await pick({ sender: removed }), null);
  assert.equal(main.openDialogs.length, 1);

  // The Space is unpaired from this machine while the native dialog is open.
  const unpaired = spaceSender(main, ACME, ACME);
  main.setOpenDialogResult(async () => {
    fs.rmSync(pairing, { force: true });
    return { canceled: false, filePaths: ["/projects/unpaired"] };
  });
  assert.equal(await pick({ sender: unpaired }), null);
  assert.equal(main.openDialogs.length, 2);
});

test("Local Space onboarding is pending until completed for this desktop profile", async (t) => {
  const main = loadMain(t);
  const handlers = register(main);
  const pending = handlers.get(CHANNELS.localOnboardingPending);
  const complete = handlers.get(CHANNELS.localOnboardingComplete);
  const local = localSpace(main);
  const remote = spaceSender(main, ACME, ACME);
  const launcher = { isDestroyed: () => false };
  main.context.launcherView = { webContents: launcher };
  const file = path.join(main.home, "local-onboarding.json");

  assert.equal(await pending({ sender: local }), true);
  assert.equal(await pending({ sender: remote }), false);
  assert.equal(await pending({ sender: launcher }), false);
  assert.deepEqual(await complete({ sender: remote }), { ok: false });
  assert.deepEqual(await complete({ sender: launcher }), { ok: false });
  assert.equal(fs.existsSync(file), false, "a refused page writes nothing");
  assert.equal(await pending({ sender: local }), true);

  assert.deepEqual(await complete({ sender: local }), { ok: true });
  assert.equal(await pending({ sender: local }), false);
  assert.deepEqual(JSON.parse(fs.readFileSync(file, "utf8")), { completed: true });

  // A new shell context for the same profile reads the saved completion.
  const reopened = loadMain(t, { home: main.home });
  const reopenedHandlers = register(reopened);
  const reopenedLocal = localSpace(reopened);
  const reopenedPending = reopenedHandlers.get(CHANNELS.localOnboardingPending);
  assert.equal(await reopenedPending({ sender: reopenedLocal }), false);

  // A missing or damaged record is pending again instead of crashing.
  fs.writeFileSync(file, "not json");
  assert.equal(await reopenedPending({ sender: reopenedLocal }), true);
  fs.writeFileSync(file, JSON.stringify({ completed: false }));
  assert.equal(await reopenedPending({ sender: reopenedLocal }), true);
});
