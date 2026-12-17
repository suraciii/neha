const assert = require("node:assert/strict");
const { test } = require("node:test");

const { createTray } = require("../src/tray");

function fixture(overrides = {}) {
  const instances = [];
  const calls = { show: 0, stop: 0, quit: 0 };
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
    stop: () => calls.stop++,
    quit: () => calls.quit++,
    ...overrides,
  };
  return { options, instances, calls };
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

test("tray omits disabled Stop when offline and shows top-level Stop while active", () => {
  const { options, instances, calls } = fixture({ status: "Offline", canStopComputer: false });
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
  assert.equal(native.menu[2].enabled, false);
  assert.deepEqual(
    native.menu[3].submenu.map((item) => item.label ?? item.type),
    ["Remote Access Settings…"],
  );

  tray.update({ status: "Controlled remotely", canStopComputer: true });
  assert.equal(instances.length, 1);
  assert.equal(native.tooltip, "Neha — Local Computer: Controlled remotely");
  assert.deepEqual(
    native.menu.map((item) => item.label ?? item.type),
    [
      "Open Neha",
      "separator",
      "Local Computer: Controlled remotely",
      "Stop Local Computer",
      "separator",
      "Remote Access: Off",
      "separator",
      "Quit Neha",
    ],
  );
  assert.equal(native.menu[3].enabled, true);
  native.menu[0].click();
  native.menu[3].click();
  native.menu[7].click();
  assert.deepEqual(calls, { show: 1, stop: 1, quit: 1 });

  tray.update({ status: "Online", canStopComputer: false });
  assert.equal(native.tooltip, "Neha — Local Computer: Online");
  assert.equal(native.menu.find((item) => item.label === "Stop Local Computer"), undefined);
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
  tray.update({ status: "Online", canStopComputer: true });
  assert.equal(instances.length, 1);
  assert.equal(native.tooltipUpdates, tooltipUpdates);
  assert.equal(native.menuUpdates, menuUpdates);
});

test("several Spaces get per-Space Stop actions and one Stop All", () => {
  const stopped = [];
  let all = 0;
  const { options, instances } = fixture({
    status: "Online (2 Spaces)",
    canStopComputer: true,
    spaces: [
      { label: "acme.example.com", click: () => stopped.push("acme") },
      { label: "studio.example.com", click: () => stopped.push("studio") },
    ],
    stopAll: () => all++,
  });
  const tray = createTray(options);
  const native = instances[0];
  assert.equal(native.tooltip, "Neha — Local Computer: Online (2 Spaces)");
  assert.deepEqual(
    native.menu.map((item) => item.label ?? item.type),
    [
      "Open Neha",
      "separator",
      "Local Computer: Online (2 Spaces)",
      "Stop for acme.example.com",
      "Stop for studio.example.com",
      "Stop All Local Computers",
      "separator",
      "Remote Access: Off",
      "separator",
      "Quit Neha",
    ],
  );
  native.menu[3].click();
  native.menu[4].click();
  native.menu[5].click();
  assert.deepEqual(stopped, ["acme", "studio"]);
  assert.equal(all, 1);

  tray.update({ status: "Offline", spaces: [], canStopComputer: false });
  assert.equal(native.menu.find((item) => item.label?.startsWith("Stop")), undefined);
});

test("an in-use Space names the single Stop action in the tray", () => {
  const stopped = [];
  const { options, instances } = fixture({
    status: "In use by acme.example.com",
    canStopComputer: true,
    spaces: [{ label: "acme.example.com", inUse: true, click: () => stopped.push("acme") }],
  });
  const tray = createTray(options);
  const native = instances[0];
  assert.equal(native.tooltip, "Neha — Local Computer: In use by acme.example.com");
  assert.equal(native.menu[2].label, "Local Computer: In use by acme.example.com");
  const stop = native.menu[3];
  assert.equal(stop.label, "Stop for acme.example.com");
  assert.equal(stop.enabled, true);
  stop.click();
  assert.deepEqual(stopped, ["acme"]);

  tray.update({
    status: "Online",
    canStopComputer: true,
    spaces: [{ label: "acme.example.com", click: () => stopped.push("idle") }],
  });
  assert.equal(native.menu[2].label, "Local Computer: Online");
  assert.equal(native.menu[3].label, "Stop Local Computer");
  assert.equal(native.menu[3].enabled, true);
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

test("Windows keeps the status item, its Remote Access submenu, and a click that shows the window", () => {
  let shows = 0;
  let settings = 0;
  let phone = 0;
  let off = 0;
  const { options, instances } = fixture({
    platform: "win32",
    iconPath: "C:/app/resources/build/icon.ico",
    remoteAccess: { enabled: true, port: 7337, hasLocalSpace: true },
    show: () => shows++,
    openRemoteAccessSettings: () => settings++,
    connectPhone: () => phone++,
    turnOffRemoteAccess: () => off++,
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

  tray.update({ remoteAccess: { enabled: false, port: 7337, hasLocalSpace: true } });
  const remoteOff = native.menu.find((item) => item.label === "Remote Access: Off");
  assert.ok(remoteOff);
  assert.deepEqual(remoteOff.submenu.map((item) => item.label), ["Remote Access Settings…"]);

  tray.destroy();
  tray.destroy();
  assert.equal(native.destroyCalls, 1);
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

test("tray localizes its tooltip, statuses, and submenus when locale changes", () => {
  const { options, instances } = fixture({
    locale: "zh-CN",
    status: "Offline",
    canStopComputer: false,
    remoteAccess: { enabled: false, port: 7337, hasLocalSpace: true },
  });
  const tray = createTray(options);
  const native = instances[0];
  assert.equal(native.tooltip, "Neha — 本地计算机：离线");
  assert.deepEqual(
    native.menu.map((item) => item.label ?? item.type),
    [
      "打开 Neha",
      "separator",
      "本地计算机：离线",
      "远程访问：未开启",
      "separator",
      "退出 Neha",
    ],
  );
  assert.deepEqual(
    native.menu[3].submenu.map((item) => item.label),
    ["远程访问设置…"],
  );

  tray.update({
    status: "In use by your Local Space",
    canStopComputer: true,
    spaces: [{ label: "这台计算机", inUse: true, click: () => {} }],
    remoteAccess: { enabled: true, port: 7337, hasLocalSpace: true },
  });
  assert.equal(native.tooltip, "Neha — 本地计算机：正被 本地 Space 使用");
  assert.deepEqual(
    native.menu.map((item) => item.label ?? item.type),
    [
      "打开 Neha",
      "separator",
      "本地计算机：正被 本地 Space 使用",
      "为 这台计算机 停止",
      "separator",
      "远程访问：已开启 (127.0.0.1:7337)",
      "separator",
      "退出 Neha",
    ],
  );
  assert.deepEqual(
    native.menu[5].submenu.map((item) => item.label ?? item.type),
    ["连接手机…", "远程访问设置…", "separator", "关闭远程访问"],
  );

  tray.update({ locale: "en-US", status: "Online (2 Spaces)", spaces: [], canStopComputer: true });
  assert.equal(native.tooltip, "Neha — Local Computer: Online (2 Spaces)");
  assert.equal(native.menu[0].label, "Open Neha");
  assert.equal(native.menu[2].label, "Local Computer: Online (2 Spaces)");
  assert.equal(native.menu[3].label, "Stop Local Computer");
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
    assert.equal(phone.enabled, false, `${remoteAccess.relayStatus}/${remoteAccess.relayProbeStatus}`);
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
  const connectedRemote = connected.instances[0].menu.find(
    (item) => item.label?.startsWith("Remote Access:"),
  );
  const connectedPhone = connectedRemote.submenu.find(
    (item) => item.label === "Connect Phone…",
  );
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
  const proxyRemote = proxy.instances[0].menu.find(
    (item) => item.label?.startsWith("Remote Access:"),
  );
  assert.equal(
    proxyRemote.submenu.find((item) => item.label === "Connect Phone…").enabled,
    undefined,
  );
});

test("the Windows status item offers a synced Quit when window closes checkbox", () => {
  const toggled = [];
  const { options, instances } = fixture({
    platform: "win32",
    quitOnClose: false,
    onQuitOnClose: (checked) => toggled.push(checked),
  });
  const tray = createTray(options);
  const native = instances[0];
  const checkbox = () =>
    native.menu.find((item) => item.label === "Quit when window closes");
  assert.ok(checkbox());
  assert.equal(checkbox().type, "checkbox");
  assert.equal(checkbox().checked, false);
  checkbox().click({ checked: true });
  assert.deepEqual(toggled, [true]);
  tray.update({ quitOnClose: true });
  assert.equal(checkbox().checked, true);

  // The preference stays in the application menu on macOS; the status item
  // does not duplicate it.
  const mac = fixture({ platform: "darwin", quitOnClose: true });
  createTray(mac.options);
  assert.equal(
    mac.instances[0].menu.some((item) => item.label === "Quit when window closes"),
    false,
  );
});
