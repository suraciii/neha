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
      webUtils: { getPathForFile: () => "/projects/dropped" },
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
  await page.exposed.nehaDesktop.chooseLocal();
  await page.exposed.nehaDesktop.connectRemote("https://acme.example.com");
  await page.exposed.nehaDesktop.waitRemoteLogin();
  await page.exposed.nehaDesktop.cancelRemoteLogin();
  await page.exposed.nehaDesktop.remoteAccess();
  await page.exposed.nehaDesktop.setRemoteAccess({
    enabled: true,
    externalOrigin: "https://my-pc.tailnet.ts.net",
    port: 7337,
    preventSleep: true,
    trustedProxies: "127.0.0.1,::1",
  });
  await page.exposed.nehaDesktop.testRemoteAccess("https://my-pc.tailnet.ts.net");
  await page.exposed.nehaDesktop.showPhonePairing();
  await page.exposed.nehaDesktop.getPreferences();
  await page.exposed.nehaDesktop.setLocale(null);
  await page.exposed.nehaDesktop.setTimeZone("Asia/Shanghai");
  await page.exposed.nehaDesktop.setTheme("dark");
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
  await page.exposed.nehaDesktop.errorRetry();
  await page.exposed.nehaDesktop.errorOpenLauncher();
  assert.deepEqual(
    page.calls.map(([channel]) => channel),
    [
      CHANNELS.chooseLocal,
      CHANNELS.connectRemote,
      CHANNELS.remoteLoginWait,
      CHANNELS.remoteLoginCancel,
      CHANNELS.remoteAccess,
      CHANNELS.remoteAccessSet,
      CHANNELS.remoteAccessTest,
      CHANNELS.remoteAccessShowPairing,
      CHANNELS.getPreferences,
      CHANNELS.setLocale,
      CHANNELS.setTimeZone,
      CHANNELS.setTheme,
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
      CHANNELS.errorRetry,
      CHANNELS.errorOpenLauncher,
    ],
  );
  // Opening the Local Space always starts this computer; no flag travels.
  assert.deepEqual(Array.from(page.calls[0]), [CHANNELS.chooseLocal]);
  assert.deepEqual(JSON.parse(JSON.stringify(page.calls[5])), [
    CHANNELS.remoteAccessSet,
    {
      enabled: true,
      externalOrigin: "https://my-pc.tailnet.ts.net",
      port: 7337,
      preventSleep: true,
      trustedProxies: "127.0.0.1,::1",
    },
  ]);
  assert.deepEqual(JSON.parse(JSON.stringify(page.calls[24])), [
    CHANNELS.updaterSetReceiveBeta,
    true,
  ]);
  assert.deepEqual(JSON.parse(JSON.stringify(page.calls[25])), [
    CHANNELS.updaterInstall,
    { confirmed: true },
  ]);
  assert.deepEqual(Array.from(page.calls[28]), [CHANNELS.errorRetry]);
  assert.deepEqual(Array.from(page.calls[29]), [CHANNELS.errorOpenLauncher]);
  page.exposed.nehaSpaces.onChanged(() => {});
  page.exposed.nehaSpaces.onLayout(() => {});
  page.exposed.nehaUpdater.onChanged(() => {});
  page.exposed.nehaDesktop.onPreferencesChanged(() => {});
  let changedView = null;
  page.exposed.nehaDesktop.onRemoteAccessChanged((view) => {
    changedView = view;
  });
  assert.deepEqual(
    [...page.listeners.keys()],
    [
      CHANNELS.spacesChanged,
      CHANNELS.spacesLayout,
      CHANNELS.updaterChanged,
      CHANNELS.preferencesChanged,
      CHANNELS.remoteAccessChanged,
    ],
  );
  page.listeners.get(CHANNELS.remoteAccessChanged)({}, { enabled: false });
  assert.deepEqual(changedView, { enabled: false });
});

test("the Space bridge maps each method to its own channel", async () => {
  const page = load("space");
  await page.exposed.nehaDesktop.openSpaces({ x: 1 });
  await page.exposed.nehaDesktop.getSpaceLabel();
  await page.exposed.nehaDesktop.spaceOpenRemoteAccess();
  await page.exposed.nehaDesktop.localComputerId("p1");
  await page.exposed.nehaDesktop.pairLocalComputer();
  await page.exposed.nehaDesktop.retryLocalComputer();
  await page.exposed.nehaDesktop.localComputerStatus();
  await page.exposed.nehaDesktop.pickLocalFolder();
  await page.exposed.nehaDesktop.openLocalWorkspace("Neha");
  await page.exposed.nehaDesktop.resolveDroppedFolderPath({});
  await page.exposed.nehaDesktop.resolveDroppedFilePath({});
  await page.exposed.nehaDesktop.openSpaceFile(
    "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b",
    "Report.pdf",
  );
  await page.exposed.nehaDesktop.saveSpaceFileAs(
    "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b",
    "Report.pdf",
  );
  await page.exposed.nehaDesktop.saveSpaceExportAs("neha-space-export.tar.gz");
  await page.exposed.nehaDesktop.saveChatExportAs(
    "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b",
    "Neha.md",
  );
  await page.exposed.nehaDesktop.hostedRoot();
  await page.exposed.nehaDesktop.openYourSpaces();
  await page.exposed.nehaDesktop.getPreferences();
  await page.exposed.nehaDesktop.setLocale("zh-CN");
  await page.exposed.nehaDesktop.setTimeZone(null);
  await page.exposed.nehaDesktop.setTheme("light");
  await page.exposed.nehaDesktop.reportCompanionSnapshot({ signedIn: true, bots: [] });
  await page.exposed.nehaDesktop.getCompanionSettings();
  await page.exposed.nehaDesktop.setCompanionSettings({ orbVisible: false });
  assert.deepEqual(
    page.calls.map(([channel]) => channel),
    [
      CHANNELS.spaceOpenPicker,
      CHANNELS.spaceLabel,
      CHANNELS.spaceOpenRemoteAccess,
      CHANNELS.localComputerId,
      CHANNELS.localComputerConnect,
      CHANNELS.localComputerRetry,
      CHANNELS.localComputerStatus,
      CHANNELS.pickLocalFolder,
      CHANNELS.openLocalWorkspace,
      CHANNELS.verifyDroppedFolder,
      CHANNELS.verifyDroppedFile,
      CHANNELS.openSpaceFile,
      CHANNELS.saveSpaceFileAs,
      CHANNELS.saveSpaceExportAs,
      CHANNELS.saveChatExportAs,
      CHANNELS.hostedRoot,
      CHANNELS.openYourSpaces,
      CHANNELS.getPreferences,
      CHANNELS.setLocale,
      CHANNELS.setTimeZone,
      CHANNELS.setTheme,
      CHANNELS.companionSnapshot,
      CHANNELS.companionSettings,
      CHANNELS.companionSettingsSet,
    ],
  );
  page.exposed.nehaDesktop.onLocalComputerState(() => {});
  page.exposed.nehaDesktop.onOpenPhoneConnect(() => {});
  page.exposed.nehaDesktop.onAddComputerRequest(() => {});
  page.exposed.nehaDesktop.onSpaceAttention(() => {});
  page.exposed.nehaDesktop.onPreferencesChanged(() => {});
  page.exposed.nehaDesktop.onCompanionCommand(() => {});
  page.exposed.nehaDesktop.onCompanionSettingsChanged(() => {});
  assert.deepEqual(
    [...page.listeners.keys()],
    [
      CHANNELS.notificationOpen,
      CHANNELS.spaceOpenPhoneConnect,
      CHANNELS.spaceOpenAddComputer,
      CHANNELS.companionCommand,
      CHANNELS.localComputerState,
      CHANNELS.spaceAttention,
      CHANNELS.preferencesChanged,
      CHANNELS.companionSettingsChanged,
    ],
  );
});

test("a companion command before the Space listens is buffered for cold start", () => {
  const page = load("space");
  const onCommand = page.listeners.get(CHANNELS.companionCommand);
  onCommand({}, { type: "clearHistory" });
  const received = [];
  const stop = page.exposed.nehaDesktop.onCompanionCommand((command) => received.push(command));
  onCommand({}, { type: "send", text: "next" });
  stop();
  assert.deepEqual(received, [{ type: "clearHistory" }, { type: "send", text: "next" }]);
});

test("the companion bridge maps each method to its own channel", async () => {
  const page = load("companion", "neha:");
  await page.exposed.nehaCompanion.getState();
  await page.exposed.nehaCompanion.act({ type: "openBar" });
  await page.exposed.nehaCompanion.getPreferences();
  assert.deepEqual(
    page.calls.map(([channel]) => channel),
    [CHANNELS.companionState, CHANNELS.companionAction, CHANNELS.getPreferences],
  );
  page.exposed.nehaCompanion.onState(() => {});
  page.exposed.nehaCompanion.onPreferencesChanged(() => {});
  assert.deepEqual(
    [...page.listeners.keys()],
    [CHANNELS.companionChanged, CHANNELS.preferencesChanged],
  );
});

test("the trusted setRemoteAccess preload does not force an undefined proxy list to empty", async () => {
  const page = load("trusted", "neha:");
  await page.exposed.nehaDesktop.setRemoteAccess({
    enabled: true,
    externalOrigin: "https://my-pc.tailnet.ts.net",
    port: 7337,
    preventSleep: true,
  });
  const implicit = page.calls.at(-1)[1];
  assert.equal(Object.hasOwn(implicit, "trustedProxies"), true);
  assert.equal(implicit.trustedProxies, undefined, "the saved list stays in place");

  await page.exposed.nehaDesktop.setRemoteAccess({
    enabled: true,
    externalOrigin: "https://my-pc.tailnet.ts.net",
    port: 7337,
    preventSleep: true,
    trustedProxies: "",
  });
  assert.equal(page.calls.at(-1)[1].trustedProxies, "", "an empty list is a real choice");
});

test("setRemoteAccess passes mode, relayUrl, and a string relayToken only", async () => {
  const page = load("trusted", "neha:");
  await page.exposed.nehaDesktop.setRemoteAccess({
    enabled: true,
    mode: "relay",
    relayUrl: "https://relay.example.com",
    externalOrigin: "",
    port: 7337,
    preventSleep: true,
    trustedProxies: "127.0.0.1,::1",
    relayToken: "secret-token",
  });
  assert.deepEqual(JSON.parse(JSON.stringify(page.calls.at(-1)[1])), {
    enabled: true,
    externalOrigin: "",
    port: 7337,
    preventSleep: true,
    trustedProxies: "127.0.0.1,::1",
    mode: "relay",
    relayUrl: "https://relay.example.com",
    relayToken: "secret-token",
  });

  await page.exposed.nehaDesktop.setRemoteAccess({
    enabled: true,
    mode: "proxy",
    relayUrl: "",
    externalOrigin: "https://my-pc.tailnet.ts.net",
    port: 7443,
    preventSleep: true,
    trustedProxies: "127.0.0.1,::1",
    relayToken: 42,
  });
  const payload = page.calls.at(-1)[1];
  assert.equal("relayToken" in payload, false, "a non-string token never crosses");
  assert.equal(payload.mode, "proxy");
  assert.equal(payload.relayUrl, "");

  // Clearing the saved token is a write-only boolean request that crosses
  // only when explicitly true.
  await page.exposed.nehaDesktop.setRemoteAccess({
    enabled: false,
    mode: "relay",
    relayUrl: "https://relay.example.com",
    externalOrigin: "",
    port: 7337,
    preventSleep: true,
    trustedProxies: "127.0.0.1,::1",
    clearRelayToken: true,
  });
  const cleared = page.calls.at(-1)[1];
  assert.equal(cleared.clearRelayToken, true);
  assert.equal("relayToken" in cleared, false);

  await page.exposed.nehaDesktop.setRemoteAccess({
    enabled: true,
    mode: "relay",
    relayUrl: "https://relay.example.com",
    externalOrigin: "",
    port: 7337,
    preventSleep: true,
    trustedProxies: "127.0.0.1,::1",
    clearRelayToken: false,
  });
  const kept = page.calls.at(-1)[1];
  assert.equal("clearRelayToken" in kept, false, "a false clear request never crosses");
});
