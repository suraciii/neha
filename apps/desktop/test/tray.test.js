const assert = require("node:assert/strict");
const { test } = require("node:test");

const selection = require("../src/selection");
const { createTray, createTrayShell } = require("../src/tray");

const FORBIDDEN_EN = /stop|start|reconnect|connect this computer/i;
const FORBIDDEN_ZH = /停止|启动|重新连接|连接这台电脑/;

function fixture(overrides = {}) {
  const instances = [];
  const calls = { show: 0, quit: 0 };
  class Tray {
    constructor(iconPath) {
      this.iconPath = iconPath;
      this.tooltip = "";
      this.menu = null;
      this.destroyCalls = 0;
      this.tooltipUpdates = 0;
      this.menuUpdates = 0;
      instances.push(this);
    }
    setToolTip(value) {
      this.tooltip = value;
      this.tooltipUpdates += 1;
    }
    setContextMenu(value) {
      this.menu = value;
      this.menuUpdates += 1;
    }
    on(name, listener) {
      this.handlers ??= {};
      this.handlers[name] = listener;
    }
    destroy() {
      this.destroyCalls += 1;
    }
  }
  const options = {
    Tray,
    Menu: { buildFromTemplate: (template) => template },
    platform: "darwin",
    iconPath: "/tmp/trayTemplate.png",
    show: () => calls.show++,
    quit: () => calls.quit++,
    ...overrides,
  };
  return { options, instances, calls };
}

/** Every label in a menu template, including nested submenus. */
function labels(menu) {
  const found = [];
  for (const item of menu ?? []) {
    if (typeof item.label === "string") found.push(item.label);
    if (item.submenu) found.push(...labels(item.submenu));
  }
  return found;
}

function assertNoRemovedActions(menu) {
  for (const label of labels(menu)) {
    assert.equal(FORBIDDEN_EN.test(label), false, `unexpected tray action: ${label}`);
  }
}

test("tray is not created on Linux, without Tray, or during capture", () => {
  for (const overrides of [
    { platform: "linux" },
    { Tray: undefined },
    { capture: "/tmp/capture.png" },
  ]) {
    const { options, instances } = fixture(overrides);
    assert.equal(createTray(options), null);
    assert.equal(instances.length, 0);
  }
});

test("the tray is a minimal status menu with no Start, Stop, Reconnect, or Connect this computer actions", () => {
  const { options, instances, calls } = fixture({ status: "Offline" });
  const tray = createTray(options);
  assert.equal(instances.length, 1);
  const native = instances[0];
  assert.equal(native.iconPath, "/tmp/trayTemplate.png");
  assert.equal(native.tooltip, "Neha — Local Computer: Offline");
  assert.deepEqual(
    native.menu.map((item) => item.label ?? item.type),
    [
      "Open Neha",
      "separator",
      "Local Computer: Offline",
      "Remote Access: Off",
      "separator",
      "Quit Neha",
    ],
  );
  const statusLine = native.menu[2];
  assert.equal(statusLine.enabled, false);
  assert.equal(statusLine.click, undefined);
  assert.equal("type" in statusLine, false);
  assert.deepEqual(
    native.menu[3].submenu.map((item) => item.label ?? item.type),
    ["Remote Access Settings…"],
  );
  assertNoRemovedActions(native.menu);

  // Activity states only change the read-only status line and tooltip; they
  // never resurrect a Stop, Start, or Connect action.
  for (const [status, expected] of [
    ["Online", "Local Computer: Online"],
    ["Controlled remotely", "Local Computer: Controlled remotely"],
    ["Online (2 Spaces)", "Local Computer: Online (2 Spaces)"],
    ["In use by your Local Space", "Local Computer: In use by your Local Space"],
  ]) {
    tray.update({ status });
    assert.equal(native.tooltip, `Neha — ${expected}`);
    assert.equal(native.menu[2].label, expected);
    assert.equal(native.menu[2].enabled, false);
    assertNoRemovedActions(native.menu);
  }
  // Legacy update fields from the removed stop controls are ignored.
  tray.update({
    status: "Online",
    canStopComputer: true,
    spaces: [{ label: "Acme", click: () => {} }],
    stopAll: () => {},
  });
  assert.equal(native.menu[2].label, "Local Computer: Online");
  assertNoRemovedActions(native.menu);

  native.menu[0].click();
  native.menu.at(-1).click();
  assert.deepEqual(calls, { show: 1, quit: 1 });
});

test("tray destroy is idempotent and a later update cannot recreate it", () => {
  const { options, instances } = fixture();
  const tray = createTray(options);
  const native = instances[0];
  tray.destroy();
  tray.destroy();
  assert.equal(native.destroyCalls, 1);
  const tooltipUpdates = native.tooltipUpdates;
  const menuUpdates = native.menuUpdates;
  tray.update({ status: "Online" });
  assert.equal(instances.length, 1);
  assert.equal(native.tooltipUpdates, tooltipUpdates);
  assert.equal(native.menuUpdates, menuUpdates);
});

test("the tray folds Remote Access into a submenu with only actionable items", () => {
  const calls = { settings: 0, phone: 0, off: 0 };
  const { options, instances } = fixture({
    remoteAccess: { enabled: true, port: 7337, hasLocalSpace: true },
    openRemoteAccessSettings: () => calls.settings++,
    connectPhone: () => calls.phone++,
    turnOffRemoteAccess: () => calls.off++,
  });
  const tray = createTray(options);
  const native = instances[0];
  const remote = native.menu.find((item) => item.label?.startsWith("Remote Access:"));
  assert.equal(remote.label, "Remote Access: On (127.0.0.1:7337)");
  assert.deepEqual(
    remote.submenu.map((item) => item.label ?? item.type),
    ["Connect Phone…", "Remote Access Settings…", "separator", "Turn Off Remote Access"],
  );
  remote.submenu[0].click();
  remote.submenu[1].click();
  remote.submenu[3].click();
  assert.deepEqual(calls, { settings: 1, phone: 1, off: 1 });

  tray.update({ remoteAccess: { enabled: true, mode: "relay", port: 7337, hasLocalSpace: true } });
  const relay = native.menu.find((item) => item.label?.startsWith("Remote Access:"));
  assert.equal(relay.label, "Remote Access: On (relay)");

  tray.update({ remoteAccess: { enabled: false, port: 7337, hasLocalSpace: true } });
  const remoteOff = native.menu.find((item) => item.label?.startsWith("Remote Access:"));
  assert.equal(remoteOff.label, "Remote Access: Off");
  assert.deepEqual(
    remoteOff.submenu.map((item) => item.label ?? item.type),
    ["Remote Access Settings…"],
  );
});

test("Windows keeps the status item, its Remote Access submenu, a click that shows the window, and Quit on close", () => {
  let shows = 0;
  let settings = 0;
  let phone = 0;
  let off = 0;
  const toggled = [];
  const { options, instances } = fixture({
    platform: "win32",
    iconPath: "C:/app/resources/build/icon.ico",
    quitOnClose: false,
    remoteAccess: { enabled: true, port: 7337, hasLocalSpace: true },
    show: () => shows++,
    openRemoteAccessSettings: () => settings++,
    connectPhone: () => phone++,
    turnOffRemoteAccess: () => off++,
    onQuitOnClose: (checked) => toggled.push(checked),
  });
  const tray = createTray(options);
  assert.ok(tray);
  const native = instances[0];
  assert.equal(native.iconPath, "C:/app/resources/build/icon.ico");
  assert.equal(native.tooltip, "Neha — Local Computer: Offline");
  // A left click on the Windows status item brings the window forward.
  assert.equal(typeof native.handlers.click, "function");
  native.handlers.click();
  assert.equal(shows, 1);

  const remote = native.menu.find((item) => item.label === "Remote Access: On (127.0.0.1:7337)");
  assert.ok(remote);
  remote.submenu[0].click();
  remote.submenu[1].click();
  remote.submenu[3].click();
  assert.deepEqual({ settings, phone, off }, { settings: 1, phone: 1, off: 1 });

  const checkbox = () => native.menu.find((item) => item.label === "Quit when window closes");
  assert.ok(checkbox());
  assert.equal(checkbox().type, "checkbox");
  assert.equal(checkbox().checked, false);
  checkbox().click({ checked: true });
  assert.deepEqual(toggled, [true]);
  tray.update({ quitOnClose: true });
  assert.equal(checkbox().checked, true);
  assertNoRemovedActions(native.menu);

  tray.update({ remoteAccess: { enabled: false, port: 7337, hasLocalSpace: true } });
  const remoteOff = native.menu.find((item) => item.label === "Remote Access: Off");
  assert.ok(remoteOff);
  assert.deepEqual(
    remoteOff.submenu.map((item) => item.label),
    ["Remote Access Settings…"],
  );

  tray.destroy();
  tray.destroy();
  assert.equal(native.destroyCalls, 1);

  // The preference stays in the application menu on macOS; the status item
  // does not duplicate it.
  const mac = fixture({ platform: "darwin", quitOnClose: true });
  createTray(mac.options);
  assert.equal(
    mac.instances[0].menu.some((item) => item.label === "Quit when window closes"),
    false,
  );
});

test("without a saved Local Space, Remote Access hides Connect Phone when on and hides the submenu when off", () => {
  const { options, instances } = fixture({
    remoteAccess: { enabled: true, port: 7337, hasLocalSpace: false },
  });
  const tray = createTray(options);
  const native = instances[0];
  const remote = native.menu.find((item) => item.label === "Remote Access: On (127.0.0.1:7337)");
  assert.ok(remote);
  assert.deepEqual(
    remote.submenu.map((item) => item.label ?? item.type),
    ["Remote Access Settings…", "separator", "Turn Off Remote Access"],
  );

  tray.update({ remoteAccess: { enabled: false, port: 7337, hasLocalSpace: false } });
  assert.deepEqual(
    native.menu.map((item) => item.label ?? item.type),
    ["Open Neha", "separator", "Local Computer: Offline", "separator", "Quit Neha"],
  );
});

test("the tray offers Open Local Space in Browser only with a saved Local Space", () => {
  let opened = 0;
  const { options, instances } = fixture({
    remoteAccess: { enabled: false, port: 7337, hasLocalSpace: true },
    openLocalSpaceInBrowser: () => opened++,
  });
  const tray = createTray(options);
  const native = instances[0];
  const item = native.menu.find((entry) => entry.label === "Open Local Space in Browser");
  assert.ok(item);
  assert.notEqual(item.enabled, false);
  item.click();
  assert.equal(opened, 1);
  assertNoRemovedActions(native.menu);

  tray.update({ remoteAccess: { enabled: false, port: 7337, hasLocalSpace: false } });
  assert.equal(
    native.menu.some((entry) => entry.label === "Open Local Space in Browser"),
    false,
  );
});

test("tray localizes its tooltip, statuses, and submenus when locale changes", () => {
  const { options, instances } = fixture({
    locale: "zh-CN",
    status: "Offline",
    remoteAccess: { enabled: false, port: 7337, hasLocalSpace: true },
  });
  const tray = createTray(options);
  const native = instances[0];
  assert.equal(native.tooltip, "Neha — 本地电脑：离线");
  assert.deepEqual(
    native.menu.map((item) => item.label ?? item.type),
    [
      "打开 Neha",
      "separator",
      "本地电脑：离线",
      "在浏览器中打开",
      "远程访问：未开启",
      "separator",
      "退出 Neha",
    ],
  );
  assert.deepEqual(
    native.menu
      .find((item) => item.label?.startsWith("远程访问："))
      .submenu.map((item) => item.label),
    ["远程访问设置…"],
  );
  for (const label of labels(native.menu)) {
    assert.equal(FORBIDDEN_ZH.test(label), false, `unexpected tray action: ${label}`);
  }

  tray.update({
    status: "In use by your Local Space",
    remoteAccess: { enabled: true, port: 7337, hasLocalSpace: true },
  });
  assert.equal(native.tooltip, "Neha — 本地电脑：正被 本地 Space 使用");
  assert.deepEqual(
    native.menu.map((item) => item.label ?? item.type),
    [
      "打开 Neha",
      "separator",
      "本地电脑：正被 本地 Space 使用",
      "在浏览器中打开",
      "远程访问：已开启 (127.0.0.1:7337)",
      "separator",
      "退出 Neha",
    ],
  );
  assert.deepEqual(
    native.menu
      .find((item) => item.label?.startsWith("远程访问："))
      .submenu.map((item) => item.label ?? item.type),
    ["连接手机…", "远程访问设置…", "separator", "关闭远程访问"],
  );

  tray.update({ status: "Online (2 Spaces)" });
  assert.equal(native.tooltip, "Neha — 本地电脑：在线（2 个 Space）");
  assert.equal(native.menu[2].label, "本地电脑：在线（2 个 Space）");
  assert.equal(native.menu[2].enabled, false);
  for (const label of labels(native.menu)) {
    assert.equal(FORBIDDEN_ZH.test(label), false, `unexpected tray action: ${label}`);
  }

  tray.update({ locale: "en-US", status: "In use by Acme, Studio" });
  assert.equal(native.tooltip, "Neha — Local Computer: In use by Acme, Studio");
  assert.equal(native.menu[0].label, "Open Neha");
  assert.equal(native.menu[2].label, "Local Computer: In use by Acme, Studio");
  assertNoRemovedActions(native.menu);
});

test("Connect Phone is disabled while the relay cannot serve a QR", () => {
  for (const remoteAccess of [
    { enabled: true, mode: "relay", port: 7337, hasLocalSpace: true, relayStatus: "auth_failed" },
    { enabled: true, mode: "relay", port: 7337, hasLocalSpace: true, relayStatus: "disconnected" },
    {
      enabled: true,
      mode: "relay",
      port: 7337,
      hasLocalSpace: true,
      relayStatus: "connected",
      relayProbeStatus: "failed",
    },
  ]) {
    const { options, instances } = fixture({ remoteAccess });
    createTray(options);
    const remote = instances[0].menu.find((item) => item.label?.startsWith("Remote Access:"));
    const phone = remote.submenu.find((item) => item.label === "Connect Phone…");
    assert.ok(phone);
    assert.equal(
      phone.enabled,
      false,
      `${remoteAccess.relayStatus}/${remoteAccess.relayProbeStatus}`,
    );
  }

  // A connected relay keeps the action, and a proxy's status is never gated
  // by a stale relay field.
  let phones = 0;
  const connected = fixture({
    remoteAccess: {
      enabled: true,
      mode: "relay",
      port: 7337,
      hasLocalSpace: true,
      relayStatus: "connected",
    },
    connectPhone: () => phones++,
  });
  createTray(connected.options);
  const connectedRemote = connected.instances[0].menu.find((item) =>
    item.label?.startsWith("Remote Access:"),
  );
  const connectedPhone = connectedRemote.submenu.find((item) => item.label === "Connect Phone…");
  assert.equal(connectedPhone.enabled, undefined);
  connectedPhone.click();
  assert.equal(phones, 1);

  const proxy = fixture({
    remoteAccess: {
      enabled: true,
      mode: "proxy",
      port: 7337,
      hasLocalSpace: true,
      relayStatus: "auth_failed",
    },
  });
  createTray(proxy.options);
  const proxyRemote = proxy.instances[0].menu.find((item) =>
    item.label?.startsWith("Remote Access:"),
  );
  assert.equal(
    proxyRemote.submenu.find((item) => item.label === "Connect Phone…").enabled,
    undefined,
  );
});

test("a Local Computer update state offers the shell's existing update check", () => {
  let checks = 0;
  const { options, instances } = fixture({
    status: "Needs update",
    checkForUpdate: () => checks++,
  });
  const tray = createTray(options);
  const native = instances[0];
  assert.equal(native.menu[2].label, "Local Computer: Needs update");
  const check = native.menu.find((item) => item.label === "Check for Updates…");
  assert.ok(check);
  check.click();
  assert.equal(checks, 1);
  assertNoRemovedActions(native.menu);

  // A healthy or merely offline Computer keeps the tray's minimal status menu.
  for (const status of ["Online", "Offline"]) {
    tray.update({ status });
    assert.equal(
      native.menu.some((item) => item.label === "Check for Updates…"),
      false,
    );
  }

  tray.update({ status: "Space needs update" });
  assert.equal(native.menu[2].label, "Local Computer: Space needs update");
  assert.equal(
    native.menu.some((item) => item.label === "Check for Updates…"),
    false,
    "Space needs update means the Desktop app is already newer than the Space",
  );

  tray.update({ status: "Update available" });
  assert.equal(native.menu[2].label, "Local Computer: Update available");
  const availCheck = native.menu.find((item) => item.label === "Check for Updates…");
  assert.ok(availCheck);
  availCheck.click();
  assert.equal(checks, 2);

  // The same update states read naturally in Chinese.
  tray.update({ locale: "zh-CN", status: "Needs update" });
  assert.equal(native.menu[2].label, "本地电脑：需要更新");
  assert.ok(native.menu.find((item) => item.label === "检查更新…"));
  tray.update({ status: "Space needs update" });
  assert.equal(native.menu[2].label, "本地电脑：需要更新 Space");
  tray.update({ status: "Update available" });
  assert.equal(native.menu[2].label, "本地电脑：有可用更新");
});

test("tray hides desktop companion items while experimental feature is off and reveals them dynamically", () => {
  let asked = 0;
  const toggled = [];
  const { options, instances } = fixture({
    companionEnabled: false,
    companionOrbVisible: true,
    onQuickAsk: () => {
      asked += 1;
    },
    onToggleCompanionOrb: (visible) => toggled.push(visible),
  });
  const tray = createTray(options);
  const native = instances[0];
  assert.equal(
    native.menu.some((item) => item.label === "Quick Ask…"),
    false,
  );
  assert.equal(
    native.menu.some((item) => item.label === "Show on Desktop"),
    false,
  );

  tray.update({ companionEnabled: true, companionOrbVisible: true });
  const quickAsk = native.menu.find((item) => item.label === "Quick Ask…");
  const orbItem = native.menu.find((item) => item.label === "Show on Desktop");
  assert.ok(quickAsk);
  assert.ok(orbItem);
  assert.equal(orbItem.checked, true);
  quickAsk.click();
  orbItem.click({ checked: false });
  assert.equal(asked, 1);
  assert.deepEqual(toggled, [false]);

  tray.update({ companionEnabled: false });
  assert.equal(
    native.menu.some((item) => item.label === "Quick Ask…"),
    false,
  );
});

test("tray mirrors dynamic desktop updater states (ready, available, downloading)", () => {
  const actions = { check: 0, download: 0, install: 0 };
  const { options, instances } = fixture({
    status: "Online",
    checkForUpdate: () => actions.check++,
    downloadUpdate: () => actions.download++,
    installUpdate: () => actions.install++,
  });
  const tray = createTray(options);
  const native = instances[0];

  // READY offers Restart to Update and invokes installUpdate.
  tray.update({ updaterState: { status: "ready", availableVersion: "2027.1.1", progress: 100 } });
  const restart = native.menu.find((item) => item.label === "Restart to Update to v2027.1.1…");
  assert.ok(restart);
  assert.notEqual(restart.enabled, false);
  restart.click();
  assert.equal(actions.install, 1);

  // AVAILABLE offers Download Update and invokes downloadUpdate.
  tray.update({
    updaterState: { status: "available", availableVersion: "2027.1.2-beta.1", progress: 0 },
  });
  const download = native.menu.find(
    (item) => item.label === "Download Update to v2027.1.2-beta.1…",
  );
  assert.ok(download);
  assert.notEqual(download.enabled, false);
  download.click();
  assert.equal(actions.download, 1);

  // DOWNLOADING shows disabled progress item.
  tray.update({
    updaterState: { status: "downloading", availableVersion: "2027.1.2-beta.1", progress: 42.4 },
  });
  const downloading = native.menu.find(
    (item) => item.label === "Downloading v2027.1.2-beta.1 (42%)…",
  );
  assert.ok(downloading);
  assert.equal(downloading.enabled, false);

  // CHECKING and INSTALLING show disabled status items.
  tray.update({ updaterState: { status: "checking", availableVersion: null, progress: 0 } });
  const checking = native.menu.find((item) => item.label === "Checking for Updates…");
  assert.ok(checking);
  assert.equal(checking.enabled, false);

  tray.update({
    updaterState: { status: "installing", availableVersion: "2027.1.1", progress: 100 },
  });
  const installing = native.menu.find((item) => item.label === "Installing Update…");
  assert.ok(installing);
  assert.equal(installing.enabled, false);

  // Returning to idle hides the update item while Computer is Online.
  tray.update({ updaterState: { status: "idle", availableVersion: null, progress: 0 } });
  assert.equal(
    native.menu.some((item) => /Update|Downloading/.test(item.label ?? "")),
    false,
  );
});

test("tray shows the ready-to-restart tooltip in both locales and suppresses a dismissed version", () => {
  const { options, instances } = fixture({ status: "Online" });
  const tray = createTray(options);
  const native = instances[0];

  tray.update({ updaterState: { status: "ready", availableVersion: "2027.1.1", progress: 100 } });
  assert.equal(native.tooltip, "Neha — v2027.1.1 ready, choose Restart to Update");
  tray.update({
    locale: "zh-CN",
    updaterState: { status: "ready", availableVersion: "2027.1.1", progress: 100 },
  });
  assert.equal(native.tooltip, "Neha — v2027.1.1 已就绪，选择「重启并更新」");

  const nightlyReady = {
    status: "ready",
    track: "nightly",
    availableVersion: "0.0.71-ci.gc1ba459",
    nightlyRun: 71,
    progress: 100,
  };
  tray.update({ locale: "en-US", updaterState: nightlyReady });
  assert.equal(native.tooltip, "Neha — Nightly #71 ready, choose Restart to Update");
  tray.update({ locale: "zh-CN", updaterState: nightlyReady });
  assert.equal(native.tooltip, "Neha — Nightly #71 已就绪，选择「重启并更新」");

  // The ready notice wins over the status tooltip while the version is live.
  tray.update({
    locale: "en-US",
    updaterState: { status: "ready", availableVersion: "2027.1.1", progress: 100 },
    voiceCall: { active: true, botName: "Neha" },
  });
  assert.equal(native.tooltip, "Neha — v2027.1.1 ready, choose Restart to Update");

  // A dismissed ready version keeps the existing voice/status tooltip.
  tray.update({
    updaterState: {
      status: "ready",
      availableVersion: "2027.1.1",
      dismissedVersion: "2027.1.1",
      progress: 100,
    },
  });
  assert.equal(native.tooltip, "Neha — Local Computer: Online — Voice call with Neha");
  tray.update({ voiceCall: null });
  assert.equal(native.tooltip, "Neha — Local Computer: Online");

  // Non-ready states and a ready state without a version keep the status tooltip.
  tray.update({
    updaterState: { status: "downloading", availableVersion: "2027.1.1", progress: 42 },
  });
  assert.equal(native.tooltip, "Neha — Local Computer: Online");
  tray.update({ updaterState: { status: "ready", availableVersion: "", progress: 100 } });
  assert.equal(native.tooltip, "Neha — Local Computer: Online");
});

test("tray and menu label Nightly states with the short run format", async () => {
  const { createTrayShell } = require("../src/tray");
  const actions = { check: 0, download: 0, install: 0 };
  const { options, instances } = fixture({
    status: "Online",
    checkForUpdate: () => actions.check++,
    downloadUpdate: () => actions.download++,
    installUpdate: () => actions.install++,
  });
  const tray = createTray(options);
  const native = instances[0];
  const nightlyState = {
    status: "downloading",
    track: "nightly",
    currentVersion: "0.0.70-ci.gaaaaaaa",
    availableVersion: "0.0.71-ci.gc1ba459",
    nightlyRun: 71,
    progress: 42.4,
  };

  tray.update({ updaterState: nightlyState });
  assert.ok(native.menu.find((item) => item.label === "Downloading Nightly #71 (42%)…"));

  tray.update({
    locale: "zh-CN",
    updaterState: { ...nightlyState, status: "ready", progress: 100 },
  });
  assert.ok(native.menu.find((item) => item.label === "重启并更新到每日构建 #71…"));

  const shell = createTrayShell({
    ctx: {
      appIdentity: { productName: "Neha" },
      effectiveLocale: () => "en-US",
      quitting: false,
      log: () => {},
      desktopUpdater: {
        getState: () => ({
          status: "ready",
          track: "nightly",
          currentVersion: "0.0.70-ci.gaaaaaaa",
          availableVersion: "0.0.71-ci.gc1ba459",
          nightlyRun: 71,
          progress: 100,
          dismissedVersion: null,
        }),
        check: async () => ({ ok: true, status: "ready" }),
        openReleaseNotes: async () => {},
        install: async () => ({ ok: true }),
      },
    },
    electron: { app: {}, dialog: { showErrorBox: () => {} }, Menu: {}, shell: {}, Tray: () => {} },
    lib: { path: require("node:path"), process, selection: {}, logs: {}, createTray: () => null },
  });
  const items = shell.desktopUpdateMenuItems();
  assert.equal(items[0].label, "Neha v0.0.70-ci.gaaaaaaa");
  assert.equal(items[1].label, "Restart to Update to Nightly #71…");
  const available = shell.desktopUpdateAvailableMenu();
  assert.equal(available[0].label, "Update Available");
  assert.equal(available[0].submenu[0].label, "Restart to Update to Nightly #71");
  assert.equal(available[0].submenu[1].label, "View Changes");
});

test("checkForUpdateFromMenu explains an unsigned Nightly build and opens its fallback link", async () => {
  const { createTrayShell } = require("../src/tray");
  const dialogs = [];
  let releaseNotesOpened = 0;
  const ctx = {
    appIdentity: { productName: "Neha" },
    effectiveLocale: () => "en-US",
    quitting: false,
    log: () => {},
    desktopUpdater: {
      check: async () => ({ ok: false, supported: false, reason: "nightly", message: "unsigned" }),
      getState: () => ({
        status: "idle",
        track: "nightly",
        currentVersion: "0.0.70-ci.gaaaaaaa",
        availableVersion: null,
        nightlyRun: 70,
        progress: 0,
      }),
      openReleaseNotes: async () => {
        releaseNotesOpened += 1;
      },
    },
    openReleaseNotesFromMenu: async () => {
      releaseNotesOpened += 1;
    },
    showMessageDialog: async (opts) => {
      dialogs.push(opts);
      return { response: 1 };
    },
  };
  const shell = createTrayShell({
    ctx,
    electron: { app: {}, dialog: { showErrorBox: () => {} }, Menu: {}, shell: {}, Tray: () => {} },
    lib: { path: require("node:path"), process, selection: {}, logs: {}, createTray: () => null },
  });
  await shell.checkForUpdateFromMenu();
  assert.equal(dialogs.length, 1);
  assert.equal(dialogs[0].message, "Unsigned Nightly builds do not update automatically.");
  assert.equal(dialogs[0].detail, "Nightly builds are available from the official Nightly feed.");
  assert.deepEqual(dialogs[0].buttons, ["Cancel", "View Nightly builds"]);
  assert.equal(releaseNotesOpened, 1);
});

test("checkForUpdateFromMenu prompts to restart when a manual check finishes ready", async () => {
  const { createTrayShell } = require("../src/tray");
  const dialogs = [];
  const installedCalls = [];
  let dismissed = 0;
  const ctx = {
    appIdentity: { productName: "Neha" },
    effectiveLocale: () => "en-US",
    quitting: false,
    log: () => {},
    desktopUpdater: {
      check: async () => ({ ok: true, status: "ready", version: "2027.1.1" }),
      getState: () => ({ status: "ready", availableVersion: "2027.1.1" }),
      confirmation: () => ({ required: true, remoteSession: false }),
      install: async (opts) => {
        installedCalls.push(opts);
        return { ok: true };
      },
      dismiss: () => {
        dismissed += 1;
      },
    },
    showMessageDialog: async (opts) => {
      dialogs.push(opts);
      return { response: dialogs.length === 1 ? 1 : 0 };
    },
  };
  const shell = createTrayShell({
    ctx,
    electron: { app: {}, dialog: { showErrorBox: () => {} }, Menu: {}, shell: {}, Tray: () => {} },
    lib: { path: require("node:path"), process, selection: {}, logs: {}, createTray: () => null },
  });

  // Choosing Restart installs with confirmed: true.
  await shell.checkForUpdateFromMenu();
  assert.equal(dialogs.length, 1);
  assert.equal(dialogs[0].message, "Restart Neha to install v2027.1.1?");
  assert.deepEqual(installedCalls, [{ confirmed: true }]);
  assert.equal(dismissed, 0);

  // Choosing Not now dismisses without installing.
  await shell.checkForUpdateFromMenu();
  assert.equal(dialogs.length, 2);
  assert.equal(installedCalls.length, 1);
  assert.equal(dismissed, 1);

  // While the ready confirmation dialog is open, a concurrent tray click on
  // installUpdateFromMenu must not open a second overlapping confirmation.
  /** @type {(value: { response: number }) => void} */
  let resolveDialog = () => {};
  ctx.showMessageDialog = (opts) => {
    dialogs.push(opts);
    return new Promise((resolve) => {
      resolveDialog = resolve;
    });
  };
  const pendingCheck = shell.checkForUpdateFromMenu();
  await Promise.resolve();
  assert.equal(ctx.confirmingInstall, true);
  await shell.installUpdateFromMenu();
  assert.equal(dialogs.length, 3, "no second dialog while confirmingInstall is true");
  ctx.quitting = true;
  resolveDialog({ response: 0 });
  await pendingCheck;
  assert.equal(ctx.confirmingInstall, false);
  assert.equal(dismissed, 1, "quitting does not persist a dismiss");
});

test("tray shows a live voice call, hangs up from its menu, and returns to the unchanged no-call menu", () => {
  let hangUps = 0;
  const { options, instances } = fixture({
    status: "Online",
    onHangUpVoice: () => {
      hangUps += 1;
    },
  });
  const tray = createTray(options);
  const native = instances[0];
  const baselineMenu = native.menu.map((item) => item.label ?? item.type);
  assert.equal(
    native.menu.some((item) => /voice/i.test(item.label ?? "")),
    false,
  );

  tray.update({ voiceCall: { active: true, botName: "Neha" } });
  assert.equal(native.tooltip, "Neha — Local Computer: Online — Voice call with Neha");
  const statusLine = native.menu.find((item) => item.label === "Voice call with Neha");
  assert.ok(statusLine);
  assert.equal(statusLine.enabled, false);
  const hangUp = native.menu.find((item) => item.label === "Hang up voice");
  assert.ok(hangUp);
  hangUp.click();
  assert.equal(hangUps, 1);
  assertNoRemovedActions(native.menu);

  // The locale switch also localizes the call row, tooltip, and hang-up item.
  tray.update({ locale: "zh-CN" });
  assert.equal(native.tooltip, "Neha — 本地电脑：在线 — 与 Neha 语音对话中");
  assert.ok(
    native.menu.find((item) => item.label === "与 Neha 语音对话中" && item.enabled === false),
  );
  assert.ok(native.menu.find((item) => item.label === "挂断语音"));

  // A call without a known Bot name still has a clear generic label.
  tray.update({ voiceCall: { active: true, botName: null } });
  assert.equal(native.tooltip, "Neha — 本地电脑：在线 — 语音对话进行中");
  assert.ok(native.menu.find((item) => item.label === "挂断语音"));

  // Clearing the call restores the exact pre-call menu and tooltip.
  tray.update({ locale: "en-US", voiceCall: null });
  assert.equal(native.tooltip, "Neha — Local Computer: Online");
  assert.deepEqual(
    native.menu.map((item) => item.label ?? item.type),
    baselineMenu,
  );
});

test("tray shell wires Hang up voice to the existing companion stopVoice action", () => {
  const handled = [];
  let captured = null;
  const ctx = {
    REPO_ROOT: "/tmp",
    appIdentity: { productName: "Neha", iconDir: "build" },
    effectiveLocale: () => "en-US",
    quitting: false,
    model: selection.emptyModel(),
    aggregateComputerStatus: () => "Online",
    remoteAccessStatus: () => ({ enabled: false, port: 7337, hasLocalSpace: true }),
    companionSettingsView: () => ({ supported: false, enabled: false, orbVisible: false }),
    handleCompanionAction: (action) => {
      handled.push(action);
      return { ok: true };
    },
    log() {},
  };
  const shell = createTrayShell({
    ctx,
    electron: {
      app: { isPackaged: false },
      Menu: { buildFromTemplate: (template) => template },
      shell: {},
      Tray: function Tray() {},
    },
    lib: {
      path: require("node:path"),
      process,
      selection,
      logs: {},
      createTray: (options) => {
        captured = options;
        return { update() {}, destroy() {} };
      },
    },
  });
  shell.installTray();
  assert.ok(captured);
  captured.onHangUpVoice();
  assert.deepEqual(handled, [{ type: "stopVoice" }]);
});

test("the tray shows the automatic-update checkbox only on supported builds and reports clicks", () => {
  const toggles = [];
  const { options, instances } = fixture({
    updaterState: { status: "idle", supported: true, autoInstall: false },
    onToggleAutoInstall: (checked) => toggles.push(checked),
  });
  const tray = createTray(options);
  const native = instances[0];
  const item = native.menu.find((entry) => entry.label === "Install updates automatically");
  assert.ok(item);
  assert.equal(item.type, "checkbox");
  assert.equal(item.checked, false);
  item.click({ checked: true });
  assert.deepEqual(toggles, [true]);

  tray.update({ updaterState: { status: "idle", supported: true, autoInstall: true } });
  assert.equal(
    native.menu.find((entry) => entry.label === "Install updates automatically").checked,
    true,
  );

  tray.update({ updaterState: { status: "idle", supported: false, autoInstall: true } });
  assert.equal(
    native.menu.some((entry) => entry.label === "Install updates automatically"),
    false,
    "unsupported builds hide the automatic-update switch",
  );
});

test("the application menu places the automatic-update checkbox beside the update item", () => {
  const { buildMenuTemplate } = require("../src/menu");
  const clicks = [];
  const autoInstallItem = {
    label: "Install updates automatically",
    type: "checkbox",
    checked: true,
    click: (item) => clicks.push(item.checked === true),
  };
  for (const platform of ["darwin", "win32"]) {
    const template = buildMenuTemplate({
      platform,
      autoInstallItem,
      updateItems: [{ label: "Check for Updates…", click: () => {} }],
    });
    const submenu = template[0].submenu;
    const updateIndex = submenu.findIndex((entry) => entry.label === "Check for Updates…");
    const autoIndex = submenu.findIndex((entry) => entry.label === "Install updates automatically");
    assert.ok(updateIndex >= 0, platform);
    assert.equal(autoIndex, updateIndex + 1, platform);
    assert.equal(submenu[autoIndex].type, "checkbox");
    assert.equal(submenu[autoIndex].checked, true);
    submenu[autoIndex].click({ checked: false });
  }
  assert.deepEqual(clicks, [false, false]);

  const without = buildMenuTemplate({ platform: "win32" });
  assert.equal(
    without[0].submenu.some((entry) => entry.label === "Install updates automatically"),
    false,
  );
});

test("the tray shell writes automatic-update toggles back to the updater and resyncs on refusal", () => {
  const calls = [];
  const menus = [];
  let refuse = false;
  const ctx = {
    REPO_ROOT: "/tmp",
    appIdentity: { productName: "Neha", iconDir: "build" },
    effectiveLocale: () => "en-US",
    quitting: false,
    model: selection.emptyModel(),
    aggregateComputerStatus: () => "Online",
    remoteAccessStatus: () => ({ enabled: false, port: 7337, hasLocalSpace: true }),
    companionSettingsView: () => ({ supported: false, enabled: false, orbVisible: false }),
    installMenu: () => menus.push("install"),
    desktopUpdater: {
      getState: () => ({ status: "idle", supported: true, autoInstall: false }),
      setAutoInstall: (checked) => {
        calls.push(checked);
        if (refuse) {
          return { ok: false, reason: "auto-install-busy", message: "busy", autoInstall: false };
        }
        return { ok: true, autoInstall: checked };
      },
    },
    log() {},
  };
  const shell = createTrayShell({
    ctx,
    electron: { app: { isPackaged: false }, dialog: {}, Menu: {}, shell: {}, Tray: () => {} },
    lib: { path: require("node:path"), process, selection, logs: {}, createTray: () => null },
  });
  shell.setAutoInstall(true);
  shell.setAutoInstall(false);
  assert.deepEqual(calls, [true, false]);
  assert.deepEqual(menus, []);
  refuse = true;
  shell.setAutoInstall(true);
  assert.deepEqual(calls, [true, false, true]);
  assert.deepEqual(menus, ["install"]);
});
