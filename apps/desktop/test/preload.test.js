const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");
const vm = require("node:vm");

const source = fs.readFileSync(path.join(__dirname, "../src/preload.js"), "utf8");

function load(kind, protocol = "https:", platform = "darwin", options = {}) {
  const exposed = {};
  const calls = [];
  const listeners = new Map();
  const removed = [];
  const argv = Array.isArray(options.argv) ? options.argv : [`--neha-${kind}`];
  vm.runInNewContext(source, {
    require: () => ({
      contextBridge: {
        exposeInMainWorld: (name, value) => (exposed[name] = value),
      },
      ipcRenderer: {
        invoke: async (...args) => {
          calls.push(args);
          return options.invoke ? options.invoke(...args) : { ok: true };
        },
        on: (name, listener) => listeners.set(name, listener),
        removeListener: (name, listener) => {
          if (listeners.get(name) === listener) listeners.delete(name);
          removed.push(name);
        },
      },
      webUtils: options.webUtils,
    }),
    process: { argv, platform },
    window: { location: { protocol } },
  });
  return { exposed, calls, listeners, removed };
}

test("a root page gets no Space list or desktop bridge", () => {
  const { exposed } = load("root");
  assert.deepEqual(exposed, {});
  assert.deepEqual(load("root", "neha:").exposed, {});
  // A non-neha: protocol never receives the trusted bridge even without flags.
  assert.deepEqual(load("trusted", "https:").exposed, {});
});

test("preload exposes exact allowlisted bridge keys per page kind", () => {
  const trusted = load("trusted", "neha:").exposed;
  assert.deepEqual(Object.keys(trusted).sort(), ["nehaDesktop", "nehaSpaces", "nehaUpdater"]);
  assert.deepEqual(Object.keys(trusted.nehaDesktop).sort(), [
    "cancelRemoteLogin",
    "chooseLocal",
    "connectRemote",
    "desktopPower",
    "errorOpenLauncher",
    "errorRetry",
    "getPreferences",
    "localRecoveryOpenLogs",
    "localRecoveryRestore",
    "localRecoveryState",
    "onDesktopPowerChanged",
    "onPreferencesChanged",
    "onRemoteAccessChanged",
    "platform",
    "remoteAccess",
    "setDesktopPower",
    "setLocale",
    "setRemoteAccess",
    "setTheme",
    "setTimeZone",
    "showPhonePairing",
    "testRemoteAccess",
    "waitRemoteLogin",
  ]);
  assert.deepEqual(Object.keys(trusted.nehaSpaces).sort(), [
    "add",
    "close",
    "hostedRoot",
    "list",
    "onChanged",
    "onLayout",
    "open",
    "openYourSpaces",
    "remove",
    "rename",
    "sync",
  ]);
  assert.deepEqual(Object.keys(trusted.nehaUpdater).sort(), [
    "check",
    "dismiss",
    "download",
    "install",
    "onChanged",
    "openReleaseNotes",
    "setAutoInstall",
    "setReceiveBeta",
    "state",
  ]);

  const space = load("space", "https:").exposed;
  assert.deepEqual(Object.keys(space).sort(), ["nehaDesktop"]);
  assert.deepEqual(Object.keys(space.nehaDesktop).sort(), [
    "getCompanionSettings",
    "getPreferences",
    "getSpaceLabel",
    "hostedRoot",
    "isLocalSpace",
    "localComputerId",
    "localComputerStatus",
    "notify",
    "onAddComputerRequest",
    "onCompanionCommand",
    "onCompanionSettingsChanged",
    "onLocalComputerState",
    "onNotificationOpen",
    "onOpenPhoneConnect",
    "onPreferencesChanged",
    "onSpaceAttention",
    "openLocalWorkspace",
    "openSpaceFile",
    "openSpaces",
    "openYourSpaces",
    "pairLocalComputer",
    "pickLocalFolder",
    "reportCompanionSnapshot",
    "resolveDroppedFilePath",
    "resolveDroppedFolderPath",
    "retryLocalComputer",
    "saveChatExportAs",
    "saveSpaceExportAs",
    "saveSpaceFileAs",
    "setCompanionSettings",
    "setLocale",
    "setTheme",
    "setTimeZone",
    "spaceOpenRemoteAccess",
  ]);
  assert.equal(space.nehaDesktop.isLocalSpace, false);

  const companion = load("companion", "neha:").exposed;
  assert.deepEqual(Object.keys(companion).sort(), ["nehaCompanion"]);
  assert.deepEqual(Object.keys(companion.nehaCompanion).sort(), [
    "act",
    "getPreferences",
    "getState",
    "onPreferencesChanged",
    "onState",
    "platform",
  ]);
  // A non-neha: protocol never receives the companion bridge even with the flag.
  assert.deepEqual(load("companion", "https:").exposed, {});

  const localSpace = load("space", "http:", "darwin", {
    argv: ["--neha-space", "--neha-local-space"],
  }).exposed;
  assert.deepEqual(Object.keys(localSpace).sort(), ["nehaDesktop"]);
  assert.equal(localSpace.nehaDesktop.isLocalSpace, true);
  assert.equal(trusted.nehaDesktop.isLocalSpace, undefined);
  assert.deepEqual(
    load("root", "https:", "darwin", { argv: ["--neha-root", "--neha-local-space"] }).exposed,
    {},
  );
});

test("a Space page can open its root but never receives the Space list", async () => {
  const { exposed, calls, listeners, removed } = load("space");
  assert.equal(exposed.nehaSpaces, undefined);
  assert.equal(exposed.nehaUpdater, undefined);
  // Remote Access configuration and its probe never cross into a Space page.
  for (const name of [
    "remoteAccess",
    "setRemoteAccess",
    "testRemoteAccess",
    "onRemoteAccessChanged",
    "errorRetry",
    "errorOpenLauncher",
  ]) {
    assert.equal(exposed.nehaDesktop[name], undefined, name);
  }
  assert.equal(typeof exposed.nehaDesktop.onOpenPhoneConnect, "function");
  assert.equal(typeof exposed.nehaDesktop.spaceOpenRemoteAccess, "function");
  await exposed.nehaDesktop.hostedRoot();
  assert.deepEqual(calls[0], ["desktop:hosted-root"]);
  assert.deepEqual(await exposed.nehaDesktop.localComputerId("p1"), { ok: true });
  assert.deepEqual(calls[1], ["desktop:local-computer-id", "p1"]);
  assert.equal(typeof exposed.nehaDesktop.pairLocalComputer, "function");
  assert.deepEqual(await exposed.nehaDesktop.pairLocalComputer(), { ok: true });
  assert.deepEqual(calls[2], ["desktop:local-computer-connect"]);
  assert.equal(typeof exposed.nehaDesktop.onLocalComputerState, "function");
  assert.equal(typeof exposed.nehaDesktop.notify, "function");
  assert.equal(typeof exposed.nehaDesktop.onNotificationOpen, "function");
  assert.equal((await exposed.nehaDesktop.openYourSpaces()).ok, true);
  assert.deepEqual(calls[3], ["desktop:open-your-spaces"]);
  await exposed.nehaDesktop.setLocale("zh-CN");
  assert.deepEqual(calls[4], ["desktop:set-locale", "zh-CN", undefined]);
  await exposed.nehaDesktop.setLocale("zh-CN", { initial: true });
  assert.deepEqual(JSON.parse(JSON.stringify(calls[5])), [
    "desktop:set-locale",
    "zh-CN",
    { initial: true },
  ]);
  // "Follow the system" is a real choice: null must reach the main process as
  // null instead of being swallowed into undefined.
  await exposed.nehaDesktop.setLocale(null);
  assert.deepEqual(calls[6], ["desktop:set-locale", null, undefined]);
  await exposed.nehaDesktop.setTimeZone(null);
  assert.deepEqual(JSON.parse(JSON.stringify(calls[7])), ["desktop:set-time-zone", null]);
  await exposed.nehaDesktop.setTimeZone("Asia/Shanghai");
  assert.deepEqual(calls[8], ["desktop:set-time-zone", "Asia/Shanghai"]);
  await exposed.nehaDesktop.setTheme("dark");
  assert.deepEqual(calls[9], ["desktop:set-theme", "dark"]);
  await exposed.nehaDesktop.getPreferences();
  assert.deepEqual(calls[10], ["desktop:get-preferences"]);
  const preferences = [];
  const stopPreferences = exposed.nehaDesktop.onPreferencesChanged((value) =>
    preferences.push(value),
  );
  listeners.get("desktop:preferences-changed")({}, { locale: "zh-CN" });
  assert.deepEqual(JSON.parse(JSON.stringify(preferences)), [{ locale: "zh-CN" }]);
  stopPreferences();
  assert.equal(removed.at(-1), "desktop:preferences-changed");
  assert.deepEqual(await exposed.nehaDesktop.spaceOpenRemoteAccess(), { ok: true });
  assert.deepEqual(calls[11], ["desktop:space-open-remote-access"]);
  assert.equal(exposed.nehaDesktop.platform, undefined);
});

test("only a trusted neha: page receives the Local Space recovery bridge", async () => {
  const trusted = load("trusted", "neha:");
  assert.equal(typeof trusted.exposed.nehaDesktop.localRecoveryState, "function");
  assert.equal(typeof trusted.exposed.nehaDesktop.localRecoveryRestore, "function");
  assert.equal(typeof trusted.exposed.nehaDesktop.localRecoveryOpenLogs, "function");
  await trusted.exposed.nehaDesktop.localRecoveryState();
  await trusted.exposed.nehaDesktop.localRecoveryRestore({
    hostRestore: true,
    backupTimeIso: "2026-12-01T10:30:00.000Z",
    backupFromVersion: "2026.11.1",
    ignored: "no path crosses",
  });
  await trusted.exposed.nehaDesktop.localRecoveryRestore({ hostRestore: "yes" });
  await trusted.exposed.nehaDesktop.localRecoveryOpenLogs();
  assert.deepEqual(JSON.parse(JSON.stringify(trusted.calls)), [
    ["desktop:local-recovery-state"],
    [
      "desktop:local-recovery-restore",
      {
        hostRestore: true,
        backupTimeIso: "2026-12-01T10:30:00.000Z",
        backupFromVersion: "2026.11.1",
      },
    ],
    ["desktop:local-recovery-restore", { hostRestore: false }],
    ["desktop:local-recovery-open-logs"],
  ]);

  for (const page of [
    load("space", "https:"),
    load("root", "neha:"),
    load("companion", "neha:"),
    load("trusted", "https:"),
  ]) {
    const bridge = page.exposed.nehaDesktop;
    assert.equal(bridge?.localRecoveryState, undefined);
    assert.equal(bridge?.localRecoveryRestore, undefined);
    assert.equal(bridge?.localRecoveryOpenLogs, undefined);
  }
});

test("a trusted page keeps the list bridge", () => {
  const { exposed } = load("trusted", "neha:");
  assert.equal(typeof exposed.nehaSpaces.list, "function");
  assert.equal(typeof exposed.nehaDesktop.chooseLocal, "function");
  assert.equal(typeof exposed.nehaDesktop.waitRemoteLogin, "function");
  assert.equal(typeof exposed.nehaDesktop.cancelRemoteLogin, "function");
  assert.equal(typeof exposed.nehaDesktop.remoteAccess, "function");
  assert.equal(typeof exposed.nehaDesktop.setRemoteAccess, "function");
  assert.equal(typeof exposed.nehaDesktop.testRemoteAccess, "function");
  assert.equal(typeof exposed.nehaDesktop.showPhonePairing, "function");
  assert.equal(typeof exposed.nehaDesktop.onRemoteAccessChanged, "function");
  assert.equal(typeof exposed.nehaDesktop.errorRetry, "function");
  assert.equal(typeof exposed.nehaDesktop.errorOpenLauncher, "function");
  assert.equal(typeof exposed.nehaDesktop.setLocale, "function");
  assert.equal(typeof exposed.nehaDesktop.setTimeZone, "function");
  assert.equal(typeof exposed.nehaDesktop.setTheme, "function");
  assert.equal(typeof exposed.nehaDesktop.getPreferences, "function");
  assert.equal(typeof exposed.nehaDesktop.onPreferencesChanged, "function");
  // The folder picker belongs only to a Space page; a trusted page cannot
  // open the picker.
  for (const name of [
    "pickLocalFolder",
    "openLocalWorkspace",
    "resolveDroppedFolderPath",
    "resolveDroppedFilePath",
    "openSpaceFile",
    "saveSpaceFileAs",
    "saveSpaceExportAs",
    "saveChatExportAs",
  ]) {
    assert.equal(exposed.nehaDesktop[name], undefined, name);
  }
  assert.equal(exposed.nehaDesktop.spaceOpenRemoteAccess, undefined);
  assert.equal(typeof exposed.nehaUpdater.state, "function");
  assert.equal(typeof exposed.nehaUpdater.onChanged, "function");
  assert.equal(exposed.nehaDesktop.platform, "darwin");
});

test("a trusted page invokes only the narrow updater bridge", async () => {
  const { exposed, calls } = load("trusted", "neha:");
  await exposed.nehaUpdater.state();
  await exposed.nehaUpdater.check();
  await exposed.nehaUpdater.setAutoInstall(true);
  await exposed.nehaUpdater.install(true);
  await exposed.nehaUpdater.dismiss();
  await exposed.nehaUpdater.openReleaseNotes();
  assert.deepEqual(JSON.parse(JSON.stringify(calls)), [
    ["updater:state"],
    ["updater:check"],
    ["updater:set-auto-install", true],
    ["updater:install", { confirmed: true }],
    ["updater:dismiss"],
    ["updater:release-notes"],
  ]);
});

test("a trusted page passes follow-system nulls through the preference bridge", async () => {
  const { exposed, calls } = load("trusted", "neha:");
  await exposed.nehaDesktop.setLocale(null);
  await exposed.nehaDesktop.setTimeZone(null);
  await exposed.nehaDesktop.setTheme("system");
  await exposed.nehaDesktop.getPreferences();
  assert.deepEqual(JSON.parse(JSON.stringify(calls)), [
    ["desktop:set-locale", null, null],
    ["desktop:set-time-zone", null],
    ["desktop:set-theme", "system"],
    ["desktop:get-preferences"],
  ]);
});

test("a trusted page starts the Local Space without a Computer flag", async () => {
  const { exposed, calls } = load("trusted", "neha:");
  await exposed.nehaDesktop.chooseLocal();
  await exposed.nehaDesktop.chooseLocal(true);
  await exposed.nehaDesktop.chooseLocal(false);
  assert.deepEqual(calls, [
    ["desktop:choose-local"],
    ["desktop:choose-local"],
    ["desktop:choose-local"],
  ]);
});

test("a trusted page's Remote Access save carries Direct access, its relay, and its fingerprint", async () => {
  const { exposed, calls } = load("trusted", "neha:");
  const plain = (value) => JSON.parse(JSON.stringify(value));
  await exposed.nehaDesktop.setRemoteAccess({
    enabled: false,
    mode: "relay",
    direct: true,
    directRelayUrl: "https://relay.example.com",
    directCaSha256: "ab".repeat(32),
    relayToken: "invite-token",
  });
  const [, first] = plain(calls[0]);
  assert.equal(first.direct, true);
  assert.equal(first.directRelayUrl, "https://relay.example.com");
  assert.equal(first.directCaSha256, "ab".repeat(32));

  // An emptied relay address is a real value and crosses as one.
  await exposed.nehaDesktop.setRemoteAccess({
    enabled: false,
    direct: false,
    directRelayUrl: "",
  });
  const [, second] = plain(calls[1]);
  assert.equal(second.direct, false);
  assert.equal(second.directRelayUrl, "");
  assert.equal("directCaSha256" in second, false);

  // A page from before Direct access omits the fields: the saved switch and
  // relay stay as they are, and only a boolean switch and string addresses
  // ever cross.
  await exposed.nehaDesktop.setRemoteAccess({
    enabled: true,
    externalOrigin: "https://pc.example",
    port: 7337,
  });
  const [, third] = plain(calls[2]);
  for (const key of ["direct", "directRelayUrl", "directCaSha256"]) {
    assert.equal(key in third, false, key);
  }
  await exposed.nehaDesktop.setRemoteAccess({
    direct: "yes",
    directRelayUrl: 42,
    directCaSha256: {},
  });
  const [, fourth] = plain(calls[3]);
  assert.equal(fourth.direct, false);
  for (const key of ["directRelayUrl", "directCaSha256"]) {
    assert.equal(key in fourth, false, key);
  }
});

test("a refusal's code and params and a warning's code cross the bridge unchanged", async () => {
  const refusal = {
    ok: false,
    code: "remote_access.token_invalid",
    params: { port: 7443 },
    message: "The relay invite token must be text.",
  };
  const warning = {
    ok: true,
    view: { enabled: true },
    warning: "Port 7443 is already in use.",
    warningCode: "remote_access.start_warning_port_in_use",
    warningParams: { port: 7443 },
  };
  const { exposed } = load("trusted", "neha:", "darwin", {
    invoke: async (channel) => (channel === "desktop:spaces-add" ? refusal : warning),
  });
  const plain = (value) => JSON.parse(JSON.stringify(value));
  assert.deepEqual(plain(await exposed.nehaSpaces.add("https://space.example.com")), refusal);
  assert.deepEqual(plain(await exposed.nehaDesktop.setRemoteAccess({ enabled: false })), warning);
});

test("a Space page opens its Workspace and Files only through the narrow bridge", async () => {
  const id = "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b";
  const page = load("space", "https:", "darwin", {
    webUtils: { getPathForFile: (file) => file.path },
    invoke: async (channel, value) =>
      channel === "desktop:verify-dropped-folder" ? value : { ok: true },
  });
  const bridge = page.exposed.nehaDesktop;

  await bridge.openLocalWorkspace();
  await bridge.openLocalWorkspace("Neha");
  assert.equal(
    await bridge.resolveDroppedFolderPath({ path: "/projects/dropped" }),
    "/projects/dropped",
  );
  // A dropped File with no path on disk (for example, a pasted or synthetic
  // File) needs no main-process check and resolves null.
  assert.equal(await bridge.resolveDroppedFolderPath({ path: "" }), null);
  assert.deepEqual(await bridge.openSpaceFile(id, "Report.pdf"), { ok: true });
  assert.deepEqual(await bridge.saveSpaceFileAs(id, "Report.pdf"), { ok: true });
  assert.deepEqual(await bridge.saveSpaceExportAs(), { ok: true });
  assert.deepEqual(await bridge.saveSpaceExportAs("neha-space-export.tar.gz"), { ok: true });
  // A non-string argument cannot smuggle another shape across the bridge.
  await bridge.openSpaceFile(123, null);
  await bridge.saveSpaceFileAs({}, ["Report.pdf"]);
  await bridge.saveSpaceExportAs({}, ["other.tar.gz"]);
  assert.deepEqual(JSON.parse(JSON.stringify(page.calls)), [
    ["desktop:open-local-workspace"],
    ["desktop:open-local-workspace", "Neha"],
    ["desktop:verify-dropped-folder", "/projects/dropped"],
    ["desktop:open-space-file", id, "Report.pdf"],
    ["desktop:save-space-file-as", id, "Report.pdf"],
    ["desktop:save-space-export-as", ""],
    ["desktop:save-space-export-as", "neha-space-export.tar.gz"],
    ["desktop:open-space-file", "", ""],
    ["desktop:save-space-file-as", "", ""],
    ["desktop:save-space-export-as", ""],
  ]);

  // Without Electron's `webUtils` the page learns no local path at all.
  const bare = load("space");
  assert.equal(
    await bare.exposed.nehaDesktop.resolveDroppedFolderPath({ path: "/projects/dropped" }),
    null,
  );
  assert.deepEqual(bare.calls, []);

  // A path the main process refuses never reaches the renderer as a string.
  const refused = load("space", "https:", "darwin", {
    webUtils: { getPathForFile: () => "/projects/dropped" },
    invoke: async () => null,
  });
  assert.equal(await refused.exposed.nehaDesktop.resolveDroppedFolderPath({}), null);
});

test("onNotificationOpen buffers cold-start payloads and replays the latest on first subscribe", () => {
  const { exposed, listeners } = load("space", "https:");
  const dispatch = listeners.get("desktop:notification-open");
  assert.equal(typeof dispatch, "function");

  // Two clicks arrive before SolidJS registers `onNotificationOpen`: the latest
  // unconsumed payload is buffered and replayed once on first subscribe.
  dispatch({}, { chat: "chat-old", message: null });
  dispatch({}, { chat: "chat-latest", message: "msg-1" });

  const received = [];
  const stop = exposed.nehaDesktop.onNotificationOpen((target) => received.push(target));
  assert.deepEqual(JSON.parse(JSON.stringify(received)), [
    { chat: "chat-latest", message: "msg-1" },
  ]);

  // A second subscriber must not receive the already-consumed buffered payload.
  const second = [];
  const stopSecond = exposed.nehaDesktop.onNotificationOpen((target) => second.push(target));
  assert.deepEqual(second, []);

  // Live events deliver to active subscribers and stop after unsubscribe.
  dispatch({}, { chat: "chat-live", message: null });
  assert.deepEqual(JSON.parse(JSON.stringify(received)), [
    { chat: "chat-latest", message: "msg-1" },
    { chat: "chat-live", message: null },
  ]);
  assert.deepEqual(JSON.parse(JSON.stringify(second)), [{ chat: "chat-live", message: null }]);

  stop();
  stopSecond();
  dispatch({}, { chat: "chat-after-unsub", message: null });
  assert.equal(received.length, 2);
  assert.equal(second.length, 1);

  // After all listeners unsubscribe, a new click buffers again for the next mount.
  const remounted = [];
  const stopRemount = exposed.nehaDesktop.onNotificationOpen((target) => remounted.push(target));
  assert.deepEqual(JSON.parse(JSON.stringify(remounted)), [
    { chat: "chat-after-unsub", message: null },
  ]);
  stopRemount();
});

test("onAddComputerRequest and onOpenPhoneConnect buffer cold-start events until subscribed", () => {
  const { exposed, listeners } = load("space", "https:");
  const dispatchAdd = listeners.get("desktop:space-open-add-computer");
  const dispatchPhone = listeners.get("desktop:space-open-phone-connect");
  assert.equal(typeof dispatchAdd, "function");
  assert.equal(typeof dispatchPhone, "function");

  // Events fired before the Space page mounts its listener are buffered once
  // and delivered immediately upon subscription.
  dispatchAdd({});
  dispatchAdd({});
  let addCount = 0;
  const stopAdd = exposed.nehaDesktop.onAddComputerRequest(() => {
    addCount += 1;
  });
  assert.equal(addCount, 1);

  // A second subscriber does not replay the already-consumed buffered event.
  let secondAddCount = 0;
  const stopSecondAdd = exposed.nehaDesktop.onAddComputerRequest(() => {
    secondAddCount += 1;
  });
  assert.equal(secondAddCount, 0);

  // Live events deliver to active subscribers and stop after unsubscribe.
  dispatchAdd({});
  assert.equal(addCount, 2);
  assert.equal(secondAddCount, 1);
  stopAdd();
  stopSecondAdd();

  // Phone-connect requests follow the same single-slot buffer.
  dispatchPhone({});
  let phoneCount = 0;
  const stopPhone = exposed.nehaDesktop.onOpenPhoneConnect(() => {
    phoneCount += 1;
  });
  assert.equal(phoneCount, 1);
  stopPhone();
});

test("a companion command before the Space listens is buffered for cold start", () => {
  const page = load("space");
  const onCommand = page.listeners.get("desktop:companion-command");
  onCommand({}, { type: "clearHistory" });
  const received = [];
  const stop = page.exposed.nehaDesktop.onCompanionCommand((command) => received.push(command));
  onCommand({}, { type: "send", text: "next" });
  stop();
  assert.deepEqual(received, [{ type: "clearHistory" }, { type: "send", text: "next" }]);
});

test("the trusted setRemoteAccess preload does not force an undefined proxy list to empty", async () => {
  const page = load("trusted", "neha:");
  await page.exposed.nehaDesktop.setRemoteAccess({
    enabled: true,
    externalOrigin: "https://my-pc.tailnet.ts.net",
    port: 7337,
  });
  const implicit = page.calls.at(-1)[1];
  assert.equal(Object.hasOwn(implicit, "trustedProxies"), true);
  assert.equal(implicit.trustedProxies, undefined, "the saved list stays in place");
  assert.equal(
    Object.hasOwn(implicit, "preventSleep"),
    false,
    "an omitted sleep switch keeps the saved keep-awake tier",
  );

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
