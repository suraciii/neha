const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { test } = require("node:test");
const vm = require("node:vm");

const { buildMenuTemplate } = require("../src/menu");
const { hidesOnClose, quitsWhenAllWindowsClosed } = require("../src/lifecycle");

const noop = () => {};

function menuState(overrides = {}) {
  return {
    platform: "darwin",
    driverLabels: {
      installing: "Installing app control driver…",
      installed: "App control driver installed",
      unavailable: "App control driver unavailable",
    },
    rootItem: { label: "Your Spaces", click: noop },
    spaceItems: [
      { label: "This computer", type: "radio", checked: true, click: noop },
      { label: "Acme (2)", type: "radio", checked: false, click: noop },
    ],
    computerStatus: "Online",
    canStopComputer: true,
    onOpenSpaces: noop,
    onAddSpace: noop,
    onOpenLogsFolder: noop,
    onStopLocalComputer: noop,
    onRetryDriver: noop,
    onQuitOnClose: noop,
    ...overrides,
  };
}

test("macOS has one application menu and the five native top-level menus", () => {
  const menu = buildMenuTemplate(menuState());
  assert.deepEqual(
    menu.map((item) => item.label ?? item.role),
    ["Neha", "Spaces", "Local Computer", "editMenu", "Window"],
  );
  assert.equal(menu.filter((item) => item.label === "Neha").length, 1);
  assert.equal(menu.some((item) => item.role === "appMenu"), false);

  const app = menu[0].submenu;
  assert.deepEqual(
    app.map((item) => item.label ?? item.type),
    [
      "About Neha",
      "Quit when window closes",
      "Open Logs Folder",
      "separator",
      "Services",
      "Hide Neha",
      "Hide Others",
      "Show All",
      "separator",
      "Quit Neha",
    ],
  );
  assert.equal(app[0].role, "about");
  assert.equal(app[1].type, "checkbox");
  assert.equal(app[1].checked, false);
  assert.equal(app[4].role, "services");
  assert.equal(app[5].role, "hide");
  assert.equal(app[6].role, "hideOthers");
  assert.equal(app[7].role, "unhide");
  assert.equal(app[9].role, "quit");

  const window = menu[4];
  assert.deepEqual(
    window.submenu.map((item) => item.label ?? item.role ?? item.type),
    ["minimize", "close", "zoom", "separator", "front"],
  );
  assert.equal(window.submenu[1].accelerator, "CommandOrControl+W");
});

test("macOS puts Spaces and the complete Local Computer menu in their own menus", () => {
  let checked;
  const menu = buildMenuTemplate(menuState({
    quitOnClose: true,
    onQuitOnClose: (value) => (checked = value),
  }));
  const app = menu[0].submenu;
  const preference = app.find((item) => item.label === "Quit when window closes");
  assert.equal(preference.checked, true);
  preference.click({ checked: false });
  assert.equal(checked, false);
  assert.equal(app.some((item) => item.label === "Settings"), false);

  const spaces = menu[1].submenu;
  assert.equal(spaces[0].label, "Spaces…");
  assert.equal(spaces[0].accelerator, "CommandOrControl+Shift+K");
  assert.equal(spaces[1].label, "Your Spaces");
  assert.deepEqual(
    spaces.filter((item) => item.type === "radio").map((item) => [item.label, item.checked]),
    [["This computer", true], ["Acme (2)", false]],
  );
  assert.equal(spaces.at(-1).label, "Add a Space…");

  const local = menu[2];
  assert.equal(local.label, "Local Computer");
  assert.deepEqual(
    local.submenu.map((item) => [item.label, item.enabled]),
    [["Online", false], ["Stop Local Computer", true]],
  );
});

test("macOS shows driver Settings only while a driver state exists", () => {
  let retried = false;
  const menu = buildMenuTemplate(menuState({
    driverState: "unavailable",
    onRetryDriver: () => (retried = true),
  }));
  const settings = menu[0].submenu.find((item) => item.label === "Settings");
  assert.ok(settings);
  assert.deepEqual(
    settings.submenu.map((item) => [item.label, item.enabled]),
    [["App control driver unavailable", false], ["Retry driver installation", undefined]],
  );
  settings.submenu[1].click();
  assert.equal(retried, true);
});

test("macOS shows the updater controls in the app menu and a ready update menu", () => {
  const menu = buildMenuTemplate(menuState({
    updateItems: [
      { label: "Neha v1.2.3", enabled: false },
      { label: "Check for Updates…", click: noop },
    ],
    updateAvailableItems: [{
      label: "Update Available",
      submenu: [{ label: "Restart to Update to v1.3.0", click: noop }],
    }],
  }));
  const app = menu[0].submenu;
  assert.deepEqual(
    app.slice(3, 5).map((item) => item.label),
    ["Neha v1.2.3", "Check for Updates…"],
  );
  assert.equal(menu.at(-1).label, "Update Available");
});

test("non-macOS keeps the existing Neha, Local Computer, Edit structure", () => {
  for (const platform of ["linux", "win32"]) {
    const menu = buildMenuTemplate(menuState({ platform }));
    assert.deepEqual(
      menu.map((item) => item.label ?? item.role),
      ["Neha", "Local Computer", "editMenu"],
    );
    assert.equal(menu.some((item) => item.role === "windowMenu"), false);
    assert.deepEqual(
      menu[0].submenu.map((item) => item.label ?? item.role ?? item.type),
      [
        "Spaces…",
        "Your Spaces",
        "separator",
        "This computer",
        "Acme (2)",
        "separator",
        "Add a Space…",
        "Open Logs Folder",
        "separator",
        "quit",
      ],
    );
    assert.deepEqual(
      menu[1].submenu.map((item) => [item.label, item.enabled]),
      [["Online", false], ["Stop Local Computer", true]],
    );
  }
});

test("window close and all-windows-closed rules cover their truth tables", () => {
  for (const platform of ["darwin", "linux", "win32"]) {
    for (const quitting of [false, true]) {
      for (const quitOnClose of [false, true]) {
        for (const capture of [false, true]) {
          assert.equal(
            hidesOnClose({ platform, quitting, quitOnClose, capture }),
            platform === "darwin" && !quitting && !quitOnClose && !capture,
            JSON.stringify({ platform, quitting, quitOnClose, capture }),
          );
        }
      }
      for (const quitOnClose of [false, true]) {
        assert.equal(
          quitsWhenAllWindowsClosed({ platform, quitting, quitOnClose }),
          platform !== "darwin" || quitOnClose || quitting,
          JSON.stringify({ platform, quitting, quitOnClose }),
        );
      }
    }
  }
});

test("the Electron shell hides, restores, recreates, and cleans up its tray", async () => {
  const app = new EventEmitter();
  const windows = [];
  const trays = [];
  let quitCalls = 0;
  Object.assign(app, {
    isPackaged: false,
    requestSingleInstanceLock: () => true,
    whenReady: () => ({ then: () => ({ catch() {} }) }),
    getPath: () => os.tmpdir(),
    quit: () => quitCalls++,
  });
  class BrowserWindow extends EventEmitter {
    constructor() {
      super();
      this.hidden = false;
      this.destroyed = false;
      this.focused = false;
      this.children = [];
      this.contentView = {
        addChildView: (view) => this.children.push(view),
        removeChildView: (view) => {
          const index = this.children.indexOf(view);
          if (index >= 0) this.children.splice(index, 1);
        },
      };
      windows.push(this);
    }
    hide() { this.hidden = true; }
    show() { this.hidden = false; }
    focus() { this.focused = true; }
    isMinimized() { return false; }
    restore() {}
    isDestroyed() { return this.destroyed; }
    getContentSize() { return [1200, 800]; }
    setTitle() {}
  }
  class Tray {
    constructor(iconPath) {
      this.iconPath = iconPath;
      this.destroyCalls = 0;
      trays.push(this);
    }
    setToolTip() {}
    setContextMenu() {}
    destroy() { this.destroyCalls++; }
  }
  const electron = {
    app,
    BrowserWindow,
    Tray,
    Menu: { buildFromTemplate: (template) => template, setApplicationMenu() {} },
    session: { defaultSession: { setPermissionRequestHandler() {} } },
    protocol: { registerSchemesAsPrivileged() {} },
  };
  const src = path.join(__dirname, "../src");
  const context = vm.createContext({
    __dirname: src,
    console: { error() {} },
    process: {
      env: {},
      platform: "darwin",
      stdout: { write() {} },
      stderr: { write() {} },
    },
    URL,
    Response,
    AbortSignal,
    TextDecoder,
    setTimeout,
    clearTimeout,
    require(name) {
      if (name === "electron") return electron;
      if (name === "./logs") {
        return {
          configure: () => ({ info() {}, scope: () => ({ error() {} }) }),
          redactText: String,
        };
      }
      return require(name.startsWith("./") ? path.join(src, name) : name);
    },
  });
  vm.runInContext(fs.readFileSync(path.join(src, "main.js"), "utf8"), context);
  vm.runInContext("createWindow(); installTray();", context);

  const first = windows[0];
  let prevented = false;
  first.emit("close", { preventDefault: () => (prevented = true) });
  assert.equal(prevented, true);
  assert.equal(first.hidden, true);
  assert.equal(trays.length, 1);
  assert.equal(trays[0].iconPath, path.join(src, "../build/trayTemplate.png"));

  app.emit("activate");
  assert.equal(first.hidden, false);
  assert.equal(first.focused, true);
  app.emit("window-all-closed");
  assert.equal(quitCalls, 0);

  first.destroyed = true;
  const view = { setBounds() {}, webContents: { isDestroyed: () => false } };
  context.__view = view;
  vm.runInContext("launcherView = __view", context);
  app.emit("activate");
  assert.equal(windows.length, 2);
  assert.equal(windows[1].children.includes(view), true);

  vm.runInContext("model = selection.setQuitOnClose(model, true)", context);
  app.emit("window-all-closed");
  assert.equal(quitCalls, 1);

  let firstQuit = false;
  let repeated = false;
  let settled = false;
  app.emit("before-quit", { preventDefault: () => (firstQuit = true) });
  app.emit("before-quit", { preventDefault: () => (repeated = true) });
  assert.equal(firstQuit, true);
  assert.equal(repeated, true, "a repeated Quit during cleanup must not skip teardown");
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(quitCalls, 2);
  assert.equal(trays[0].destroyCalls, 0, "the tray leaves on will-quit, not before");
  app.emit("will-quit");
  assert.equal(trays[0].destroyCalls, 1);
  app.emit("before-quit", { preventDefault: () => (settled = true) });
  assert.equal(settled, false, "the exit after cleanup is not prevented");

  // The exit waits for a Space that has not stopped yet, then allows it once
  // the child exits.
  const child = new EventEmitter();
  child.exitCode = null;
  child.signalCode = null;
  const signals = [];
  child.kill = (signal) => signals.push(signal);
  context.__stopChild = child;
  vm.runInContext("server = __stopChild", context);
  let spaceStopped = false;
  const stopping = vm.runInContext("stopSpace()", context).then(() => (spaceStopped = true));
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(spaceStopped, false, "a running Space is not reported stopped early");
  assert.deepEqual(signals, ["SIGTERM"]);
  child.emit("exit", 0, null);
  child.emit("close", 0, null);
  await stopping;
  assert.equal(spaceStopped, true);

  // A failed start and a Quit can stop the same child. The second caller must
  // wait for the first instead of seeing no server and letting the app exit.
  const child2 = new EventEmitter();
  child2.exitCode = null;
  child2.signalCode = null;
  const signals2 = [];
  child2.kill = (signal) => signals2.push(signal);
  context.__stopChild2 = child2;
  vm.runInContext("server = __stopChild2", context);
  let firstStop = false;
  let secondStop = false;
  const stoppingAgain = vm.runInContext("stopSpace()", context).then(() => (firstStop = true));
  const sameStop = vm.runInContext("stopSpace()", context).then(() => (secondStop = true));
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(firstStop, false);
  assert.equal(secondStop, false);
  assert.deepEqual(signals2, ["SIGTERM"], "one child is signalled once");
  child2.emit("exit", 0, null);
  child2.emit("close", 0, null);
  await Promise.all([stoppingAgain, sameStop]);
  assert.equal(firstStop, true);
  assert.equal(secondStop, true);
});
