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

test("tray is created once and refreshes its tooltip, status, and Stop action", () => {
  const { options, instances, calls } = fixture({ status: "Offline", canStopComputer: false });
  const tray = createTray(options);
  assert.equal(instances.length, 1);
  const native = instances[0];
  assert.equal(native.iconPath, "/tmp/trayTemplate.png");
  assert.equal(native.tooltip, "Neha — Local Computer: Offline");
  assert.deepEqual(
    native.menu.map((item) => item.label ?? item.type),
    [
      "Show Neha",
      "Local Computer: Offline",
      "Stop Local Computer",
      "separator",
      "Remote access: Off",
      "Remote access settings…",
      "Connect phone…",
      "Turn off Remote Access",
      "separator",
      "Quit Neha",
    ],
  );
  assert.equal(native.menu[1].enabled, false);
  assert.equal(native.menu[2].enabled, false);

  tray.update({ status: "Controlled remotely", canStopComputer: true });
  tray.update({ status: "Controlled remotely", canStopComputer: true });
  assert.equal(instances.length, 1);
  assert.equal(native.tooltip, "Neha — Local Computer: Controlled remotely");
  assert.equal(native.menu[1].label, "Local Computer: Controlled remotely");
  assert.equal(native.menu[2].enabled, true);
  native.menu[0].click();
  native.menu[2].click();
  native.menu[9].click();
  assert.deepEqual(calls, { show: 1, stop: 1, quit: 1 });

  tray.update({ status: "Online", canStopComputer: false });
  assert.equal(native.tooltip, "Neha — Local Computer: Online");
  assert.equal(native.menu[2].enabled, false);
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
      "Show Neha",
      "Local Computer: Online (2 Spaces)",
      "Stop for acme.example.com",
      "Stop for studio.example.com",
      "Stop All Local Computers",
      "separator",
      "Remote access: Off",
      "Remote access settings…",
      "Connect phone…",
      "Turn off Remote Access",
      "separator",
      "Quit Neha",
    ],
  );
  native.menu[2].click();
  native.menu[3].click();
  native.menu[4].click();
  assert.deepEqual(stopped, ["acme", "studio"]);
  assert.equal(all, 1);

  tray.update({ status: "Controlled remotely", spaces: [], canStopComputer: false });
  assert.equal(native.menu[2].label, "Stop Local Computer");
  assert.equal(native.menu[2].enabled, false);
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
  assert.equal(native.menu[1].label, "Local Computer: In use by acme.example.com");
  const stop = native.menu[2];
  assert.equal(stop.label, "Stop for acme.example.com");
  assert.equal(stop.enabled, true);
  stop.click();
  assert.deepEqual(stopped, ["acme"]);

  tray.update({
    status: "Online",
    canStopComputer: true,
    spaces: [{ label: "acme.example.com", click: () => stopped.push("idle") }],
  });
  assert.equal(native.menu[1].label, "Local Computer: Online");
  assert.equal(native.menu[2].label, "Stop Local Computer");
  assert.equal(native.menu[2].enabled, true);
});

test("the tray shows Remote Access and its actions only when it is on", () => {
  const calls = { settings: 0, phone: 0, off: 0 };
  const { options, instances } = fixture({
    remoteAccess: { enabled: true, port: 7337 },
    openRemoteAccessSettings: () => calls.settings++,
    connectPhone: () => calls.phone++,
    turnOffRemoteAccess: () => calls.off++,
  });
  const tray = createTray(options);
  const native = instances[0];
  const start = native.menu.findIndex((item) => item.label?.startsWith("Remote access:"));
  assert.deepEqual(
    native.menu.slice(start, start + 4).map((item) => [item.label, item.enabled]),
    [
      ["Remote access: On (127.0.0.1:7337)", false],
      ["Remote access settings…", undefined],
      ["Connect phone…", true],
      ["Turn off Remote Access", true],
    ],
  );
  native.menu[start + 1].click();
  native.menu[start + 2].click();
  native.menu[start + 3].click();
  assert.deepEqual(calls, { settings: 1, phone: 1, off: 1 });

  tray.update({ remoteAccess: { enabled: false, port: 7337 } });
  assert.equal(native.menu[start].label, "Remote access: Off");
  assert.equal(native.menu[start + 2].enabled, false);
  assert.equal(native.menu[start + 3].enabled, false);
});

test("Windows keeps the status item, its Remote Access actions, and a click that shows the window", () => {
  let shows = 0;
  let settings = 0;
  let phone = 0;
  let off = 0;
  const { options, instances, calls } = fixture({
    platform: "win32",
    iconPath: "C:/app/resources/build/icon.ico",
    remoteAccess: { enabled: true, port: 7337 },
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

  const labels = native.menu.map((item) => item.label ?? item.type);
  assert.ok(labels.includes("Remote access: On (127.0.0.1:7337)"));
  const start = labels.findIndex((label) => label.startsWith("Remote access:"));
  assert.equal(native.menu[start].enabled, false);
  native.menu[start + 1].click();
  native.menu[start + 2].click();
  native.menu[start + 3].click();
  assert.deepEqual({ settings, phone, off }, { settings: 1, phone: 1, off: 1 });

  tray.update({ remoteAccess: { enabled: false, port: 7337 } });
  assert.equal(native.menu[start].label, "Remote access: Off");
  assert.equal(native.menu[start + 2].enabled, false);

  tray.destroy();
  tray.destroy();
  assert.equal(native.destroyCalls, 1);
});

test("the tray disables Connect phone without a saved Local Space", () => {
  const { options, instances } = fixture({
    remoteAccess: { enabled: true, port: 7337, hasLocalSpace: false },
  });
  createTray(options);
  const native = instances[0];
  const labels = native.menu.map((item) => item.label ?? item.type);
  const start = labels.findIndex((label) => label.startsWith("Remote access:"));
  assert.equal(native.menu[start].label, "Remote access: On (127.0.0.1:7337)");
  assert.equal(native.menu[start + 2].enabled, false, "no Local Space entry to open");
  assert.equal(native.menu[start + 3].enabled, true, "turning off still works");
});
