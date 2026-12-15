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

let nextProcessId = 20;

function spaceSender(main, key, origin = key) {
  const frame = {
    url: `${origin}/`,
    processId: nextProcessId++,
    routingId: 1,
    isDestroyed: () => false,
  };
  const webContents = {
    isDestroyed: () => false,
    send: () => {},
    getURL: () => frame.url,
    mainFrame: frame,
  };
  const entry = { key, view: { webContents }, origin, online: true, waiting: 0 };
  main.context.__entry = entry;
  vm.runInContext("spaces.set(__entry.key, __entry);", main.context);
  return webContents;
}

/** The IPC event a Space's own main frame sends. */
function eventOf(webContents, frame = webContents.mainFrame) {
  return { sender: webContents, senderFrame: frame };
}

/** Makes the Space the window shows, with no deployment root on top. */
function activate(main, key) {
  main.context.activeKey = key;
  main.context.rootActive = false;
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
  activate(main, "local");
  main.setOpenDialogResult({ canceled: false, filePaths: ["/projects/tickets", "/projects/other"] });
  assert.equal(await pick(eventOf(local)), "/projects/tickets");
  assert.equal(main.openDialogs.length, 1);
  assert.equal(main.openDialogs[0].window, null, "no window means the windowless overload");
  assert.deepEqual(plain(main.openDialogs[0].options), { properties: ["openDirectory"] });

  // A remote Space paired to this machine picks too, with the shell's window.
  pair(path.join(main.home, "computer", "computer.json"), ACME);
  const paired = spaceSender(main, ACME, ACME);
  const window = { isDestroyed: () => false, isVisible: () => true };
  main.context.mainWindow = window;
  activate(main, ACME);
  main.setOpenDialogResult({ canceled: false, filePaths: ["/projects/acme"] });
  assert.equal(await pick(eventOf(paired)), "/projects/acme");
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
  activate(main, STUDIO);
  main.setOpenDialogResult({ canceled: false, filePaths: ["/should/not/return"] });
  assert.equal(await pick(eventOf(unpaired)), null);
  assert.equal(await pick({ sender: launcher, senderFrame: { url: "neha://ui/desktop.html" } }), null);
  assert.equal(await pick({ sender: root, senderFrame: { url: "https://example.com/" } }), null);
  assert.equal(await pick(eventOf({ isDestroyed: () => false, mainFrame: {} })), null);
  assert.equal(main.openDialogs.length, 2, "denied requests never open the dialog");

  // Cancelling the native dialog answers null.
  activate(main, "local");
  main.setOpenDialogResult({ canceled: true, filePaths: [] });
  assert.equal(await pick(eventOf(local)), null);
  assert.equal(main.openDialogs.length, 3);
});

test("a Space paired through the CLI configuration also may pick a folder", async (t) => {
  const main = loadMain(t);
  const pick = register(main).get(CHANNELS.pickLocalFolder);
  const cliFile = path.join(main.home, "cli-config", "computer.json");
  pair(cliFile, CLI_SPACE);
  main.context.cliComputerConfigFile = () => cliFile;

  const paired = spaceSender(main, CLI_SPACE, CLI_SPACE);
  activate(main, CLI_SPACE);
  main.setOpenDialogResult({ canceled: false, filePaths: ["/projects/cli"] });
  assert.equal(await pick(eventOf(paired)), "/projects/cli");
  assert.equal(main.openDialogs.length, 1);

  // A Space with no pairing in either configuration file stays denied.
  const unpaired = spaceSender(main, STUDIO, STUDIO);
  activate(main, STUDIO);
  main.setOpenDialogResult({ canceled: false, filePaths: ["/should/not/return"] });
  assert.equal(await pick(eventOf(unpaired)), null);
  assert.equal(main.openDialogs.length, 1);
});

test("a background Space, a subframe, and a destroyed or navigated frame never open the picker", async (t) => {
  const main = loadMain(t);
  const pick = register(main).get(CHANNELS.pickLocalFolder);
  pair(path.join(main.home, "computer", "computer.json"), ACME);
  const local = localSpace(main);
  const paired = spaceSender(main, ACME, ACME);
  main.setOpenDialogResult({ canceled: false, filePaths: ["/should/not/return"] });

  // The Local Space is in front while the paired Space is in the background.
  activate(main, "local");
  assert.equal(await pick(eventOf(paired)), null);

  // The paired Space is in front while the Local Space is in the background.
  activate(main, ACME);
  assert.equal(await pick(eventOf(local)), null);

  // A Space with no active Space, or under the deployment root, is not shown.
  main.context.activeKey = null;
  assert.equal(await pick(eventOf(paired)), null);
  activate(main, ACME);
  main.context.rootActive = true;
  assert.equal(await pick(eventOf(paired)), null);
  main.context.rootActive = false;
  activate(main, ACME);
  assert.equal(await pick(eventOf(paired)), "/should/not/return");
  assert.equal(main.openDialogs.length, 1);

  // The frame must be the page's own main frame, still alive and on its
  // recorded origin.
  const subframe = { ...paired.mainFrame, routingId: paired.mainFrame.routingId + 1 };
  assert.equal(await pick(eventOf(paired, subframe)), null);
  assert.equal(await pick({ sender: paired }), null);
  const destroyed = { ...paired.mainFrame, isDestroyed: () => true };
  assert.equal(await pick(eventOf(paired, destroyed)), null);
  paired.mainFrame.url = "https://login.example.com/";
  assert.equal(await pick(eventOf(paired)), null);
  assert.equal(main.openDialogs.length, 1, "denied requests never open the dialog");
});

test("a hidden or destroyed window never opens the folder picker", async (t) => {
  const main = loadMain(t);
  const pick = register(main).get(CHANNELS.pickLocalFolder);
  pair(path.join(main.home, "computer", "computer.json"), ACME);
  const local = localSpace(main);
  const paired = spaceSender(main, ACME, ACME);
  main.setOpenDialogResult({ canceled: false, filePaths: ["/should/not/return"] });

  // A window hidden to the tray or Dock blocks an active paired Space and the
  // Local Space alike: no native dialog opens over a hidden window.
  let visible = false;
  let destroyed = false;
  main.context.mainWindow = { isDestroyed: () => destroyed, isVisible: () => visible };
  activate(main, ACME);
  assert.equal(await pick(eventOf(paired)), null);
  activate(main, "local");
  assert.equal(await pick(eventOf(local)), null);
  assert.equal(main.openDialogs.length, 0, "a hidden window opens no dialog");

  // A destroyed window refuses even if it still reports itself visible.
  visible = true;
  destroyed = true;
  activate(main, ACME);
  assert.equal(await pick(eventOf(paired)), null);
  assert.equal(main.openDialogs.length, 0, "a destroyed window opens no dialog");

  // Showing the window again restores the picker.
  destroyed = false;
  assert.equal(await pick(eventOf(paired)), "/should/not/return");
  assert.equal(main.openDialogs.length, 1);
});

test("a folder picker drops its answer if the Space loses authorization during the dialog", async (t) => {
  const main = loadMain(t);
  const pick = register(main).get(CHANNELS.pickLocalFolder);
  const pairing = path.join(main.home, "computer", "computer.json");

  // The Space is removed while the native dialog is open.
  pair(pairing, ACME);
  const removed = spaceSender(main, ACME, ACME);
  activate(main, ACME);
  main.setOpenDialogResult(async () => {
    vm.runInContext(`spaces.delete(${JSON.stringify(ACME)});`, main.context);
    return { canceled: false, filePaths: ["/projects/removed"] };
  });
  assert.equal(await pick(eventOf(removed)), null);
  assert.equal(main.openDialogs.length, 1);

  // The Space is unpaired from this machine while the native dialog is open.
  pair(pairing, ACME);
  const unpaired = spaceSender(main, ACME, ACME);
  activate(main, ACME);
  main.setOpenDialogResult(async () => {
    fs.rmSync(pairing, { force: true });
    return { canceled: false, filePaths: ["/projects/unpaired"] };
  });
  assert.equal(await pick(eventOf(unpaired)), null);
  assert.equal(main.openDialogs.length, 2);

  // The window switches to another Space while the native dialog is open.
  pair(pairing, ACME);
  const switched = spaceSender(main, ACME, ACME);
  activate(main, ACME);
  main.setOpenDialogResult(async () => {
    activate(main, "local");
    return { canceled: false, filePaths: ["/projects/switched"] };
  });
  assert.equal(await pick(eventOf(switched)), null);
  assert.equal(main.openDialogs.length, 3);

  // The page navigates to another origin while the native dialog is open.
  const navigated = spaceSender(main, ACME, ACME);
  activate(main, ACME);
  main.setOpenDialogResult(async () => {
    navigated.mainFrame.url = "https://login.example.com/";
    return { canceled: false, filePaths: ["/projects/navigated"] };
  });
  assert.equal(await pick(eventOf(navigated)), null);
  assert.equal(main.openDialogs.length, 4);

  // The page's frame is destroyed while the native dialog is open.
  const destroyed = spaceSender(main, ACME, ACME);
  activate(main, ACME);
  main.setOpenDialogResult(async () => {
    destroyed.mainFrame.isDestroyed = () => true;
    return { canceled: false, filePaths: ["/projects/destroyed"] };
  });
  assert.equal(await pick(eventOf(destroyed)), null);
  assert.equal(main.openDialogs.length, 5);
});

test("a second folder picker request while one dialog is open answers null", async (t) => {
  const main = loadMain(t);
  const pick = register(main).get(CHANNELS.pickLocalFolder);
  const local = localSpace(main);
  activate(main, "local");

  let opened;
  let release;
  const opening = new Promise((resolve) => {
    opened = resolve;
  });
  main.setOpenDialogResult(() => {
    opened();
    return new Promise((resolve) => {
      release = () => resolve({ canceled: false, filePaths: ["/projects/one"] });
    });
  });

  const first = pick(eventOf(local));
  await opening;
  assert.equal(await pick(eventOf(local)), null);
  assert.equal(main.openDialogs.length, 1, "the concurrent request opens no second dialog");

  release();
  assert.equal(await first, "/projects/one");

  // The single-flight guard is released even when the first dialog ends, so a
  // later request opens its own dialog.
  main.setOpenDialogResult({ canceled: false, filePaths: ["/projects/two"] });
  assert.equal(await pick(eventOf(local)), "/projects/two");
  assert.equal(main.openDialogs.length, 2);
});

test("a failed folder dialog releases the single-flight lock for a later call", async (t) => {
  const main = loadMain(t);
  const pick = register(main).get(CHANNELS.pickLocalFolder);
  const local = localSpace(main);
  activate(main, "local");

  // A dialog that throws while opening answers null and releases the lock.
  main.setOpenDialogResult(() => {
    throw new Error("dialog failed to open");
  });
  assert.equal(await pick(eventOf(local)), null);
  assert.equal(main.openDialogs.length, 1);
  main.setOpenDialogResult({ canceled: false, filePaths: ["/projects/after-throw"] });
  assert.equal(await pick(eventOf(local)), "/projects/after-throw");
  assert.equal(main.openDialogs.length, 2);

  // A dialog that rejects likewise leaves the lock free for the next call.
  main.setOpenDialogResult(() => Promise.reject(new Error("dialog rejected")));
  assert.equal(await pick(eventOf(local)), null);
  assert.equal(main.openDialogs.length, 3);
  main.setOpenDialogResult({ canceled: false, filePaths: ["/projects/after-reject"] });
  assert.equal(await pick(eventOf(local)), "/projects/after-reject");
  assert.equal(main.openDialogs.length, 4);
});

test("Local Space onboarding is pending until completed for this desktop profile", async (t) => {
  const main = loadMain(t);
  const handlers = register(main);
  const pending = handlers.get(CHANNELS.localOnboardingPending);
  const complete = handlers.get(CHANNELS.localOnboardingComplete);
  const local = localSpace(main);
  activate(main, "local");
  pair(path.join(main.home, "computer", "computer.json"), ACME);
  const remote = spaceSender(main, ACME, ACME);
  const launcher = { isDestroyed: () => false };
  main.context.launcherView = { webContents: launcher };
  const file = path.join(main.home, "local-onboarding.json");

  assert.equal(await pending(eventOf(local)), true);
  assert.equal(await pending(eventOf(remote)), false);
  assert.equal(
    await pending({ sender: launcher, senderFrame: { url: "neha://ui/desktop.html" } }),
    false,
  );
  assert.deepEqual(await complete(eventOf(remote)), { ok: false });
  assert.deepEqual(
    await complete({ sender: launcher, senderFrame: { url: "neha://ui/desktop.html" } }),
    { ok: false },
  );

  // A subframe, a destroyed frame, and a frame navigated off the Local Space
  // origin cannot read or complete the step.
  const subframe = { ...local.mainFrame, routingId: local.mainFrame.routingId + 1 };
  assert.equal(await pending(eventOf(local, subframe)), false);
  assert.deepEqual(await complete(eventOf(local, subframe)), { ok: false });
  const destroyed = { ...local.mainFrame, isDestroyed: () => true };
  assert.equal(await pending(eventOf(local, destroyed)), false);
  assert.deepEqual(await complete(eventOf(local, destroyed)), { ok: false });
  local.mainFrame.url = "https://login.example.com/";
  assert.equal(await pending(eventOf(local)), false);
  assert.deepEqual(await complete(eventOf(local)), { ok: false });
  local.mainFrame.url = `${LOCAL_ORIGIN}/`;
  assert.equal(fs.existsSync(file), false, "a refused page writes nothing");
  assert.equal(await pending(eventOf(local)), true);

  assert.deepEqual(await complete(eventOf(local)), { ok: true });
  assert.equal(await pending(eventOf(local)), false);
  assert.deepEqual(JSON.parse(fs.readFileSync(file, "utf8")), { completed: true });

  // A new shell context for the same profile reads the saved completion.
  const reopened = loadMain(t, { home: main.home });
  const reopenedHandlers = register(reopened);
  const reopenedLocal = localSpace(reopened);
  const reopenedPending = reopenedHandlers.get(CHANNELS.localOnboardingPending);
  assert.equal(await reopenedPending(eventOf(reopenedLocal)), false);

  // A missing or damaged record is pending again instead of crashing.
  fs.writeFileSync(file, "not json");
  assert.equal(await reopenedPending(eventOf(reopenedLocal)), true);
  fs.writeFileSync(file, JSON.stringify({ completed: false }));
  assert.equal(await reopenedPending(eventOf(reopenedLocal)), true);
});
