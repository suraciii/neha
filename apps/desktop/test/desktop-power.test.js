// Device-local desktop power tiers, their live blockers, tray/menu status,
// daemon control events, and the trusted launcher IPC.
const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");

const { CHANNELS } = require("../src/ipc-channels");
const { emptyModel } = require("../src/selection");
const { createRecordingTray, createTestShell, fakePid } = require("./support/shell-harness");

for (const pid of [1, 2]) fakePid(pid);

function fakePower({ battery = false } = {}) {
  const calls = [];
  const running = new Set();
  let nextId = 1;
  let onBattery = battery;
  const powerSaveBlocker = {
    start(type) {
      const id = nextId;
      nextId += 1;
      running.add(id);
      calls.push(["start", type, id]);
      return id;
    },
    isStarted(id) {
      return running.has(id);
    },
    stop(id) {
      running.delete(id);
      calls.push(["stop", id]);
    },
  };
  const powerMonitor = new EventEmitter();
  powerMonitor.isOnBatteryPower = () => onBattery;
  return {
    calls,
    powerMonitor,
    powerSaveBlocker,
    starts(type) {
      return calls.filter(([kind, value]) => kind === "start" && value === type).length;
    },
    setBattery(value) {
      onBattery = value;
      powerMonitor.emit(value ? "on-battery" : "on-ac");
    },
  };
}

function createPowerShell(t, power, options = {}) {
  const main = createTestShell(t, {
    autoStart: false,
    electron: {
      powerMonitor: power.powerMonitor,
      powerSaveBlocker: power.powerSaveBlocker,
    },
    ...options,
  });
  main.ctx.resumeLocalComputer = () => {};
  return main;
}

function pairedController(online) {
  const events = [];
  const daemon = {
    exitCode: null,
    signalCode: null,
    stdin: {
      writable: true,
      destroyed: false,
      write(chunk) {
        events.push(JSON.parse(String(chunk)));
        return true;
      },
    },
  };
  return { controller: { daemon }, events, daemon, online };
}

test("tier 1 stays awake for a paired Space on AC, pauses on battery, and forwards session events", (t) => {
  const power = fakePower();
  const main = createPowerShell(t, power);
  const { controller, events, online } = pairedController(true);
  main.ctx.model = emptyModel();
  main.ctx.computerControllers.set("acme", controller);
  main.ctx.controllerDaemonLive = (candidate) => Boolean(candidate.daemon);
  main.ctx.controllerOnline = () => online;
  main.ctx.pairingFor = () => ({ workspace: main.home });

  // Remote Access is off, yet a paired Space that is online keeps this
  // computer awake while the tier is on and power is connected.
  main.ctx.updateDesktopPower();
  assert.equal(power.starts("prevent-app-suspension"), 1);
  assert.equal(power.starts("prevent-display-sleep"), 0);
  assert.deepEqual(events.at(-1), {
    event: "desktop_power",
    keep_awake: true,
    prevent_auto_lock: false,
  });
  assert.equal(main.ctx.desktopPowerView().keepAwakeActive, true);

  // Unplugging releases the blocker and tells the daemon the tier paused.
  power.setBattery(true);
  assert.equal(main.ctx.desktopPowerView().keepAwakeActive, false);
  assert.equal(main.ctx.desktopPowerView().onAc, false);
  assert.deepEqual(events.at(-1), {
    event: "desktop_power",
    keep_awake: false,
    prevent_auto_lock: false,
  });

  // Plugging back in resumes it; the session events reach the same daemon.
  power.setBattery(false);
  assert.equal(power.starts("prevent-app-suspension"), 2);
  power.powerMonitor.emit("unlock-screen");
  assert.deepEqual(events.at(-1), { event: "desktop_unlocked" });
  power.powerMonitor.emit("lock-screen");
  assert.deepEqual(events.at(-1), { event: "desktop_locked" });

  // Switching the local keep-awake tier off releases it and mirrors the old
  // Remote Access sleep switch.
  const result = main.ctx.setDesktopPower({ keepAwake: false });
  assert.equal(result.ok, true);
  assert.equal(result.view.keepAwakeActive, false);
  assert.equal(result.view.keepAwake, false);
  assert.equal(main.ctx.model.remoteAccess.preventSleep, false);
  const saved = JSON.parse(fs.readFileSync(path.join(main.home, "desktop-space.json"), "utf8"));
  assert.equal(saved.desktopPower.keepAwake, false);
  assert.equal(saved.remoteAccess.preventSleep, false);
});

test("tier 2 is off by default, only active on AC, and the tray shows both states", (t) => {
  const power = fakePower();
  const { trays, Tray } = createRecordingTray();
  const main = createPowerShell(t, power, { Tray, platform: "win32" });
  main.ctx.model = emptyModel();
  main.ctx.updateDesktopPower();
  assert.equal(power.starts("prevent-display-sleep"), 0);

  main.ctx.installTray();
  assert.equal(trays.length, 1);
  assert.equal(trays[0].tooltip.includes("Preventing auto-lock"), false);

  const enabled = main.ctx.setDesktopPower({ preventAutoLock: true });
  assert.equal(enabled.ok, true);
  assert.equal(enabled.view.preventAutoLockActive, true);
  assert.equal(power.starts("prevent-display-sleep"), 1);
  assert.ok(trays[0].tooltip.endsWith(" — Preventing auto-lock"), trays[0].tooltip);
  const checked = trays[0].menu.find(
    (item) => item.label === "Keep desktop unlocked while plugged in",
  );
  assert.equal(checked.checked, true);
  assert.ok(
    trays[0].menu.some((item) => item.label === "Preventing auto-lock" && item.enabled === false),
  );

  // Battery pauses the display blocker and names the pause in the tray.
  power.setBattery(true);
  const paused = main.ctx.desktopPowerView();
  assert.equal(paused.preventAutoLockActive, false);
  assert.equal(paused.batteryPaused, true);
  assert.equal(trays[0].tooltip.includes("Preventing auto-lock"), false);
  assert.ok(trays[0].menu.some((item) => item.label === "Paused on battery"));
  assert.equal(main.ctx.desktopPowerEnv().NEHA_DESKTOP_PREVENT_AUTO_LOCK, "0");

  power.setBattery(false);
  assert.equal(main.ctx.desktopPowerView().preventAutoLockActive, true);
  assert.equal(main.ctx.desktopPowerEnv().NEHA_DESKTOP_PREVENT_AUTO_LOCK, "1");
});

test("the launcher IPC reads and saves power only for the trusted launcher page", (t) => {
  const power = fakePower();
  const main = createPowerShell(t, power);
  main.ctx.model = emptyModel();
  main.ctx.registerIpc();

  const read = main.ipc.get(CHANNELS.desktopPower);
  const write = main.ipc.get(CHANNELS.desktopPowerSet);
  assert.ok(read && write);
  const sent = [];
  const frame = {
    url: "neha://ui/desktop.html",
    processId: 1,
    routingId: 1,
    isDestroyed: () => false,
  };
  const contents = {
    mainFrame: frame,
    isDestroyed: () => false,
    send: (...args) => sent.push(args),
  };
  main.ctx.launcherView = { webContents: contents };
  const trusted = { sender: contents, senderFrame: frame };

  const initial = read(trusted);
  assert.deepEqual(initial, {
    keepAwake: true,
    preventAutoLock: false,
    onAc: true,
    keepAwakeActive: false,
    preventAutoLockActive: false,
    batteryPaused: false,
  });
  const saved = write(trusted, { preventAutoLock: true });
  assert.equal(saved.ok, true);
  assert.equal(saved.view.preventAutoLock, true);
  assert.deepEqual(sent.at(-2), [CHANNELS.desktopPowerChanged, saved.view]);
  assert.equal(sent.at(-1)[0], CHANNELS.remoteAccessChanged);
  assert.equal(sent.at(-1)[1].preventSleep, true);

  // A Space page, a subframe, or a non-launcher sender cannot read or change
  // these device-local switches.
  const spaceSender = { mainFrame: frame };
  assert.equal(read({ sender: spaceSender, senderFrame: frame }), null);
  assert.deepEqual(write({ sender: spaceSender, senderFrame: frame }, { keepAwake: false }), {
    ok: false,
    code: "desktop_power.forbidden",
    message: "this page cannot change desktop power settings",
  });
  const subframe = { ...frame, routingId: 99 };
  assert.equal(read({ sender: contents, senderFrame: subframe }), null);
  assert.equal(write(trusted, []).code, "desktop_power.invalid");
});
