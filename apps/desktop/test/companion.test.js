const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const { test } = require("node:test");

const { CHANNELS } = require("../src/ipc-channels");
const selection = require("../src/selection");
const {
  ORB_WINDOW_SIZE,
  buildOrbContextMenuTemplate,
  clampOrbPosition,
  companionSupported,
  computeBarBounds,
  createCompanionShell,
  resolveSelectedBotId,
  sanitizeCompanionSnapshot,
} = require("../src/companion");

test("companion shortcut normalization enforces modifiers and preserves explicit disable", () => {
  assert.equal(selection.normalizeCompanionShortcut(""), "");
  assert.equal(selection.normalizeCompanionShortcut("  ctrl + alt + q "), "Control+Alt+Q");
  assert.equal(selection.normalizeCompanionShortcut("Option+Space"), "Alt+Space");
  assert.equal(
    selection.normalizeCompanionShortcut("Shift+CmdOrCtrl+k"),
    "CommandOrControl+Shift+K",
  );
  assert.equal(selection.normalizeCompanionShortcut("Ctrl+F12"), "Control+F12");
  // Reject bare keys, duplicate non-modifiers, or unknown tokens.
  assert.equal(selection.normalizeCompanionShortcut("Q"), null);
  assert.equal(selection.normalizeCompanionShortcut("Control"), null);
  assert.equal(selection.normalizeCompanionShortcut("Control+A+B"), null);
  assert.equal(selection.normalizeCompanionShortcut("Control+Nope"), null);
});

test("companion settings default enabled to false, orbVisible to true, and round-trip cleanly", () => {
  const empty = selection.emptyModel();
  assert.equal(empty.companion.enabled, false);
  assert.equal(empty.companion.orbVisible, true);
  assert.equal(empty.companion.shortcut, null);
  assert.equal(selection.serialize(empty).companion, undefined);

  let updated = selection.setCompanion(empty, {
    enabled: true,
    orbVisible: false,
    shortcut: "Option+Shift+Q",
    orbPosition: { x: 120.4, y: 340.6 },
  });
  updated = selection.setCompanionLastBot(updated, selection.LOCAL_KEY, "bot-primary");

  const reloaded = selection.readModel(selection.serialize(updated));
  assert.equal(reloaded.companion.enabled, true);
  assert.equal(reloaded.companion.orbVisible, false);
  assert.equal(reloaded.companion.shortcut, "Alt+Shift+Q");
  assert.deepEqual(reloaded.companion.orbPosition, { x: 120, y: 341 });
  assert.deepEqual(reloaded.companion.lastBotBySpace, { [selection.LOCAL_KEY]: "bot-primary" });
});

test("orb position clamps to display workArea and snaps near horizontal edges", () => {
  const workArea = { x: 0, y: 24, width: 1440, height: 876 };
  assert.deepEqual(clampOrbPosition({ x: -50, y: -20 }, workArea), { x: 0, y: 24 });
  assert.deepEqual(clampOrbPosition({ x: 2000, y: 2000 }, workArea), {
    x: 1440 - ORB_WINDOW_SIZE,
    y: 24 + 876 - ORB_WINDOW_SIZE,
  });
  assert.deepEqual(clampOrbPosition({ x: 10, y: 300 }, workArea, { snap: true }), { x: 8, y: 300 });
  assert.deepEqual(
    clampOrbPosition({ x: 1440 - ORB_WINDOW_SIZE - 12, y: 300 }, workArea, { snap: true }),
    { x: 1440 - ORB_WINDOW_SIZE - 8, y: 300 },
  );

  const bar = computeBarBounds({ workArea, barHeight: 120 });
  assert.equal(bar.width, 580);
  assert.equal(bar.height, 120);
  assert.equal(bar.x, (1440 - 580) / 2);
});

test("snapshot sanitization bounds Bots, pins Primary Bot first, and resolves selection", () => {
  const clean = sanitizeCompanionSnapshot({
    signedIn: true,
    bots: [
      { id: "b2", name: "Scout", state: "working", waiting: 0, primary: false },
      {
        id: "b1",
        name: "Neha",
        picture: { engine: "vermilion" },
        state: "waiting",
        waiting: 2,
        primary: true,
      },
      { id: "", name: "Invalid" },
    ],
    reply: { status: "streaming", botId: "b1", text: "Hello", pendingKind: "approval" },
    voice: { active: false, canVoice: true, canDictate: true },
  });
  assert.equal(clean.signedIn, true);
  assert.deepEqual(
    clean.bots.map((b) => b.id),
    ["b1", "b2"],
  );
  assert.equal(resolveSelectedBotId(clean.bots, null), "b1");
  assert.equal(resolveSelectedBotId(clean.bots, "b2"), "b2");
  assert.equal(resolveSelectedBotId(clean.bots, "missing"), "b1");
  assert.equal(clean.reply?.pendingKind, "approval");
});

test("orb context menu exposes Quick Ask, Voice, Bot switcher with overflow, Settings, Open, and Hide", () => {
  const bots = Array.from({ length: 10 }, (_, idx) => ({
    id: `b${idx + 1}`,
    name: `Bot ${idx + 1}`,
  }));
  const clicked = [];
  const menu = buildOrbContextMenuTemplate({
    locale: "en-US",
    shortcutLabel: "Alt+Space",
    bots,
    activeBotId: "b2",
    onQuickAsk: () => clicked.push("ask"),
    onStartVoice: () => clicked.push("voice"),
    onSelectBot: (id) => clicked.push(`bot:${id}`),
    onOpenSettings: () => clicked.push("settings"),
    onOpenNeha: () => clicked.push("open"),
    onHideOrb: () => clicked.push("hide"),
  });
  assert.equal(menu[0].label, "Quick Ask…");
  assert.equal(menu[0].accelerator, "Alt+Space");
  const bot2 = menu.find((item) => item.label === "Bot 2");
  assert.equal(bot2?.checked, true);
  const more = menu.find((item) => item.label === "More Bots");
  assert.equal(Array.isArray(more?.submenu), true);
  assert.equal(more?.submenu.length, 2);
  menu.at(-1).click();
  assert.deepEqual(clicked, ["hide"]);
});

test("companion shell registers configurable shortcut, detects conflicts, and dispatches to active Space", () => {
  assert.equal(companionSupported("darwin", undefined), true);
  assert.equal(companionSupported("win32", undefined), true);
  assert.equal(companionSupported("linux", undefined), false);
  assert.equal(companionSupported("darwin", "1"), false);

  const registered = new Map();
  let failNext = false;
  const globalShortcut = {
    register(accel, cb) {
      if (failNext) return false;
      registered.set(accel, cb);
      return true;
    },
    unregister(accel) {
      registered.delete(accel);
    },
  };

  const sentToSpace = [];
  const spaceView = {
    webContents: {
      isDestroyed: () => false,
      send: (channel, payload) => sentToSpace.push({ channel, payload }),
    },
  };

  class FakeWindow {
    constructor(opts) {
      this.bounds = { x: opts.x, y: opts.y, width: opts.width, height: opts.height };
      this.visible = false;
      this.destroyed = false;
      this.handlers = new Map();
      this.webContents = {
        isDestroyed: () => this.destroyed,
        on: (ev, cb) => this.handlers.set(`wc:${ev}`, cb),
        send: () => {},
      };
    }
    on(ev, cb) {
      this.handlers.set(ev, cb);
    }
    setAlwaysOnTop() {}
    setVisibleOnAllWorkspaces() {}
    loadURL() {
      return Promise.resolve();
    }
    show() {
      this.visible = true;
    }
    showInactive() {
      this.visible = true;
    }
    hide() {
      this.visible = false;
    }
    focus() {}
    isVisible() {
      return this.visible;
    }
    isDestroyed() {
      return this.destroyed;
    }
    getBounds() {
      return this.bounds;
    }
    setBounds(b) {
      this.bounds = b;
    }
    destroy() {
      this.destroyed = true;
    }
  }

  const ctx = {
    UI_SCHEME: "neha",
    LAUNCHER_KEY: "launcher",
    activeKey: selection.LOCAL_KEY,
    model: selection.withLocal(selection.emptyModel(), { localComputer: true }),
    spaces: new Map([[selection.LOCAL_KEY, { key: selection.LOCAL_KEY, view: spaceView }]]),
    quitting: false,
    effectiveLocale: () => "en-US",
    labelFor: () => "This computer",
    writeModel(next) {
      this.model = next;
    },
    installMenu() {},
    showMainWindow() {},
    log() {},
  };

  const shell = createCompanionShell({
    ctx,
    electron: {
      BrowserWindow: FakeWindow,
      Menu: { buildFromTemplate: () => ({ popup() {} }) },
      globalShortcut,
      screen: {
        getPrimaryDisplay: () => ({ workArea: { x: 0, y: 0, width: 1440, height: 900 } }),
        getCursorScreenPoint: () => ({ x: 500, y: 400 }),
        getDisplayNearestPoint: () => ({ workArea: { x: 0, y: 0, width: 1440, height: 900 } }),
      },
    },
    lib: {
      path: require("node:path"),
      process: { platform: "darwin", env: {} },
      selection,
      URL,
    },
  });

  // Starts disabled as an experimental feature: no shortcut registered until opted in.
  shell.syncCompanion();
  assert.equal(registered.size, 0);
  assert.equal(shell.companionSettingsView().enabled, false);
  assert.equal(shell.companionSettingsView().shortcutRegistered, false);

  // Opting into the experimental feature registers the shortcut immediately.
  const enabledRes = shell.setCompanionSettings({ enabled: true });
  assert.equal(enabledRes.ok, true);
  assert.equal(enabledRes.settings.enabled, true);
  assert.equal(registered.has("Alt+Space"), true);
  assert.equal(shell.companionSettingsView().shortcutRegistered, true);

  // Update snapshot from Space and send message through companion action.
  shell.updateCompanionSnapshot(selection.LOCAL_KEY, {
    signedIn: true,
    bots: [{ id: "b1", name: "Neha", primary: true }],
  });
  const sendRes = shell.handleCompanionAction({
    type: "sendMessage",
    text: "Check my build",
    requestId: "req-1",
  });
  assert.equal(sendRes.ok, true);
  const commands = sentToSpace.filter((msg) => msg.channel === "desktop:companion-command");
  assert.equal(commands.length, 1);
  assert.equal(commands[0].payload.type, "send");
  assert.equal(commands[0].payload.botId, "b1");
  assert.equal(commands[0].payload.text, "Check my build");

  // Reconfiguring to a conflicting shortcut surfaces shortcutError cleanly.
  failNext = true;
  const conflictRes = shell.setCompanionSettings({ shortcut: "CommandOrControl+Shift+K" });
  assert.equal(conflictRes.ok, true);
  assert.equal(conflictRes.settings.shortcutRegistered, false);
  assert.equal(conflictRes.settings.shortcutError, "conflict");

  // Turning the experimental feature back off clears conflicts and unregisters shortcuts.
  failNext = false;
  const disabledRes = shell.setCompanionSettings({ enabled: false });
  assert.equal(disabledRes.ok, true);
  assert.equal(disabledRes.settings.enabled, false);
  assert.equal(disabledRes.settings.shortcutError, null);
  assert.equal(registered.size, 0);

  // Destroying releases shortcut and windows cleanly.
  shell.destroyCompanion();
  assert.equal(registered.size, 0);
});

test("companion locks window navigation/popups and refuses switching to unsaved Local Space", () => {
  const createdWindows = [];
  const switched = [];

  class GuardWindow {
    constructor(opts) {
      this.bounds = { x: opts.x, y: opts.y, width: opts.width, height: opts.height };
      this.visible = false;
      this.destroyed = false;
      this.wcEvents = new Map();
      this.windowOpenHandler = null;
      this.sent = [];
      this.webContents = {
        isDestroyed: () => this.destroyed,
        on: (ev, cb) => this.wcEvents.set(ev, cb),
        setWindowOpenHandler: (fn) => {
          this.windowOpenHandler = fn;
        },
        send: (ch, payload) => this.sent.push({ ch, payload }),
      };
      createdWindows.push(this);
    }
    on() {}
    setAlwaysOnTop() {}
    setVisibleOnAllWorkspaces() {}
    loadURL() {
      return Promise.resolve();
    }
    show() {
      this.visible = true;
    }
    showInactive() {
      this.visible = true;
    }
    hide() {
      this.visible = false;
    }
    focus() {}
    isVisible() {
      return this.visible;
    }
    isDestroyed() {
      return this.destroyed;
    }
    getBounds() {
      return this.bounds;
    }
    setBounds(b) {
      this.bounds = b;
    }
    destroy() {
      this.destroyed = true;
    }
  }

  // Hosted-only model (local === null): switchSpace("local") must be refused.
  const ctx = {
    UI_SCHEME: "neha",
    LAUNCHER_KEY: "launcher",
    activeKey: "https://acme.example.com",
    model: selection.withRemote(selection.emptyModel(), "https://acme.example.com"),
    spaces: new Map(),
    quitting: false,
    effectiveLocale: () => "en-US",
    labelFor: () => "Acme",
    writeModel(next) {
      this.model = next;
    },
    showSpace: async (key) => {
      switched.push(key);
    },
    installMenu() {},
    showMainWindow() {},
    log() {},
  };

  const shell = createCompanionShell({
    ctx,
    electron: {
      BrowserWindow: GuardWindow,
      Menu: { buildFromTemplate: () => ({ popup() {} }) },
      globalShortcut: { register: () => true, unregister: () => {} },
      screen: {
        getPrimaryDisplay: () => ({ workArea: { x: 0, y: 0, width: 1440, height: 900 } }),
        getCursorScreenPoint: () => ({ x: 500, y: 400 }),
        getDisplayNearestPoint: () => ({ workArea: { x: 0, y: 0, width: 1440, height: 900 } }),
      },
    },
    lib: {
      path: require("node:path"),
      process: { platform: "darwin", env: {} },
      selection,
      URL,
    },
  });

  // While disabled, neither orb nor bar/picker windows are created, and gated
  // actions are refused without starting the picker.
  shell.syncCompanion();
  shell.openCompanionBar();
  assert.deepEqual(shell.handleCompanionAction({ type: "openBar" }), { ok: false });
  assert.deepEqual(shell.handleCompanionAction({ type: "pickerStart" }), { ok: false });
  assert.deepEqual(shell.handleCompanionAction({ type: "pickerToggle" }), { ok: false });
  assert.equal(createdWindows.length, 0);

  // If disabled mid-load before orbWindow fires did-finish-load, the orb stays hidden.
  shell.setCompanionSettings({ enabled: true });
  assert.equal(createdWindows.length, 1);
  const orbWin = createdWindows[0];
  shell.setCompanionSettings({ enabled: false });
  orbWin.wcEvents.get("did-finish-load")?.();
  assert.equal(orbWin.visible, false);

  // Once re-enabled, orb + Quick Ask bar are created without forcing the picker
  // overlay; starting Point and Chat creates and locks the 3rd overlay window.
  shell.setCompanionSettings({ enabled: true });
  shell.openCompanionBar();
  assert.equal(createdWindows.length, 2);
  assert.equal(createdWindows[1].visible, true);
  assert.equal(shell.companionStateView().picker.active, false);
  assert.deepEqual(shell.handleCompanionAction({ type: "pickerStart" }), { ok: true });
  assert.equal(createdWindows.length, 3);
  assert.equal(shell.companionStateView().picker.active, true);

  // Quick Ask drafting state reaches the orb only while visible and clears automatically on close.
  assert.deepEqual(shell.handleCompanionAction({ type: "setBarDrafting", active: true }), {
    ok: true,
  });
  assert.equal(shell.companionStateView().barDrafting, true);
  assert.deepEqual(shell.handleCompanionAction({ type: "closeBar" }), { ok: true });
  assert.equal(shell.companionStateView().barDrafting, false);
  assert.deepEqual(shell.handleCompanionAction({ type: "setBarDrafting", active: true }), {
    ok: true,
  });
  assert.equal(shell.companionStateView().barDrafting, false);
  shell.openCompanionBar();

  // Disabling while bar and picker are open hides them immediately.
  shell.setCompanionSettings({ enabled: false });
  assert.equal(createdWindows[1].visible, false);
  assert.equal(shell.companionStateView().picker.active, false);
  shell.setCompanionSettings({ enabled: true });

  for (const win of createdWindows) {
    assert.deepEqual(win.windowOpenHandler({ url: "https://evil.example" }), { action: "deny" });
    let prevented = false;
    win.wcEvents.get("will-navigate")(
      { preventDefault: () => (prevented = true) },
      "file:///etc/passwd",
    );
    assert.equal(prevented, true);
  }

  // Hosted-only shell refuses switching to unsaved Local Space.
  assert.deepEqual(shell.handleCompanionAction({ type: "switchSpace", key: selection.LOCAL_KEY }), {
    ok: false,
  });
  assert.deepEqual(switched, []);

  // Preferences broadcast reaches both companion windows.
  shell.broadcastCompanionPreferences({ locale: "zh-CN", timeZone: null });
  for (const win of createdWindows) {
    assert.equal(
      win.sent.some((m) => m.ch === "desktop:preferences-changed"),
      true,
    );
  }

  // Prototype-polluting keys are rejected by selection.setCompanionLastBot.
  const polluted = selection.setCompanionLastBot(ctx.model, "__proto__", "b1");
  assert.equal(Object.hasOwn(polluted.companion.lastBotBySpace, "__proto__"), false);

  shell.destroyCompanion();
});

test("companion switching to a refused Local Space opens recovery and broadcasts the state", async () => {
  const calls = [];
  const windows = [];
  class FakeWindow {
    constructor(opts) {
      this.bounds = {
        x: opts.x ?? 0,
        y: opts.y ?? 0,
        width: opts.width ?? 0,
        height: opts.height ?? 0,
      };
      this.visible = false;
      this.destroyed = false;
      this.wcEvents = new Map();
      this.sent = [];
      this.webContents = {
        isDestroyed: () => this.destroyed,
        on: (event, callback) => this.wcEvents.set(event, callback),
        setWindowOpenHandler: () => {},
        send: (channel, payload) => this.sent.push({ channel, payload }),
      };
      windows.push(this);
    }
    on(event, callback) {
      this.wcEvents.set(event, callback);
    }
    setAlwaysOnTop() {}
    setVisibleOnAllWorkspaces() {}
    loadURL() {
      return Promise.resolve();
    }
    show() {
      this.visible = true;
    }
    showInactive() {
      this.visible = true;
    }
    hide() {
      this.visible = false;
    }
    focus() {}
    isVisible() {
      return this.visible;
    }
    isDestroyed() {
      return this.destroyed;
    }
    getBounds() {
      return this.bounds;
    }
    setBounds(bounds) {
      this.bounds = bounds;
    }
    destroy() {
      this.destroyed = true;
    }
  }

  const ctx = {
    UI_SCHEME: "neha",
    LAUNCHER_KEY: "launcher",
    activeKey: selection.LOCAL_KEY,
    model: selection.withLocal(selection.emptyModel(), { localComputer: true }),
    spaces: new Map(),
    quitting: false,
    effectiveLocale: () => "en-US",
    labelFor: () => "This computer",
    writeModel(next) {
      this.model = next;
    },
    installMenu() {},
    showMainWindow() {
      calls.push("main");
    },
    showSpace: async (key) => {
      calls.push(["space", key]);
      ctx.localSpaceRecovery = {
        spaceRefused: true,
        spaceId: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b",
        reason: "previous projection rebuild did not finish",
      };
      const error = new Error("the local Space refused to open its saved data");
      error.spaceRefused = true;
      throw error;
    },
    showLocalRecovery: async () => {
      calls.push("recovery");
    },
    log() {},
  };

  const shell = createCompanionShell({
    ctx,
    electron: {
      BrowserWindow: FakeWindow,
      Menu: { buildFromTemplate: () => ({ popup() {} }) },
      globalShortcut: { register: () => true, unregister: () => {} },
      screen: {
        getPrimaryDisplay: () => ({ workArea: { x: 0, y: 0, width: 1440, height: 900 } }),
        getCursorScreenPoint: () => ({ x: 500, y: 400 }),
        getDisplayNearestPoint: () => ({ workArea: { x: 0, y: 0, width: 1440, height: 900 } }),
      },
    },
    lib: {
      path: require("node:path"),
      process: { platform: "darwin", env: {} },
      selection,
      URL,
    },
  });

  shell.setCompanionSettings({ enabled: true });
  shell.openCompanionBar();
  for (const win of windows) win.sent.length = 0;

  assert.deepEqual(shell.handleCompanionAction({ type: "switchSpace", key: selection.LOCAL_KEY }), {
    ok: true,
  });
  await new Promise((resolve) => setImmediate(resolve));
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(calls, [["space", selection.LOCAL_KEY], "main", "recovery"]);
  assert.equal(
    windows.some((win) =>
      win.sent.some((message) => message.channel === CHANNELS.companionChanged),
    ),
    true,
    "the companion state broadcasts after the failed switch",
  );
  shell.destroyCompanion();
});

test("barSubmitting clears on Space switch, view reload, sending/superseding reply, and timeout", (t) => {
  const OTHER = "https://other.example.com";
  const makeView = () => ({
    webContents: {
      isDestroyed: () => false,
      send: () => {},
    },
  });
  let model = selection.withLocal(selection.emptyModel(), { localComputer: true });
  model = selection.withRemote(model, OTHER);
  model = selection.setCompanion(model, { enabled: true });

  const ctx = {
    UI_SCHEME: "neha",
    LAUNCHER_KEY: "launcher",
    activeKey: selection.LOCAL_KEY,
    model,
    spaces: new Map([
      [selection.LOCAL_KEY, { key: selection.LOCAL_KEY, view: makeView() }],
      [OTHER, { key: OTHER, view: makeView() }],
    ]),
    quitting: false,
    effectiveLocale: () => "en-US",
    labelFor: (key) => (key === selection.LOCAL_KEY ? "This computer" : "Other"),
    writeModel(next) {
      this.model = next;
    },
    async showSpace(key) {
      this.activeKey = key;
    },
    installMenu() {},
    showMainWindow() {},
    log() {},
  };

  const shell = createCompanionShell({
    ctx,
    electron: {
      BrowserWindow: undefined,
      Menu: { buildFromTemplate: () => ({ popup() {} }) },
      globalShortcut: { register: () => true, unregister: () => {} },
      screen: {
        getPrimaryDisplay: () => ({ workArea: { x: 0, y: 0, width: 1440, height: 900 } }),
        getCursorScreenPoint: () => ({ x: 500, y: 400 }),
        getDisplayNearestPoint: () => ({ workArea: { x: 0, y: 0, width: 1440, height: 900 } }),
      },
    },
    lib: {
      path: require("node:path"),
      process: { platform: "darwin", env: {} },
      selection,
      URL,
    },
  });

  t.mock.timers.enable({ apis: ["setTimeout"] });
  try {
    shell.updateCompanionSnapshot(selection.LOCAL_KEY, {
      signedIn: true,
      bots: [{ id: "b1", name: "Neha", primary: true }],
    });

    // 1. Switching active Space via any shell path auto-clears barSubmitting.
    assert.equal(
      shell.handleCompanionAction({ type: "sendMessage", text: "Hi", requestId: "req-switch" }).ok,
      true,
    );
    assert.equal(shell.companionStateView().barSubmitting, true);
    ctx.activeKey = OTHER;
    assert.equal(shell.companionStateView().barSubmitting, false);
    ctx.activeKey = selection.LOCAL_KEY;
    assert.equal(shell.companionStateView().barSubmitting, false);

    // 2. Space view reload (signedIn: false) clears barSubmitting.
    assert.equal(
      shell.handleCompanionAction({ type: "sendMessage", text: "Hi", requestId: "req-reload" }).ok,
      true,
    );
    assert.equal(shell.companionStateView().barSubmitting, true);
    shell.updateCompanionSnapshot(selection.LOCAL_KEY, { signedIn: false, bots: [] });
    assert.equal(shell.companionStateView().barSubmitting, false);

    // 3. Matching reply even with status === "sending" takes over and clears barSubmitting.
    shell.updateCompanionSnapshot(selection.LOCAL_KEY, {
      signedIn: true,
      bots: [{ id: "b1", name: "Neha", primary: true }],
    });
    assert.equal(
      shell.handleCompanionAction({ type: "sendMessage", text: "Hi", requestId: "req-sending" }).ok,
      true,
    );
    assert.equal(shell.companionStateView().barSubmitting, true);
    shell.updateCompanionSnapshot(selection.LOCAL_KEY, {
      signedIn: true,
      bots: [{ id: "b1", name: "Neha", primary: true }],
      reply: { requestId: "req-sending", botId: "b1", status: "sending", text: "" },
    });
    assert.equal(shell.companionStateView().barSubmitting, false);

    // 4. A different superseding reply clears barSubmitting.
    assert.equal(
      shell.handleCompanionAction({ type: "sendMessage", text: "Hi", requestId: "req-old" }).ok,
      true,
    );
    assert.equal(shell.companionStateView().barSubmitting, true);
    shell.updateCompanionSnapshot(selection.LOCAL_KEY, {
      signedIn: true,
      bots: [{ id: "b1", name: "Neha", primary: true }],
      reply: { requestId: "req-newer", botId: "b1", status: "working", text: "" },
    });
    assert.equal(shell.companionStateView().barSubmitting, false);

    // 5. Unanswered submission clears after the bounded 10s fallback timer.
    assert.equal(
      shell.handleCompanionAction({ type: "sendMessage", text: "Hi", requestId: "req-timeout" }).ok,
      true,
    );
    assert.equal(shell.companionStateView().barSubmitting, true);
    t.mock.timers.tick(9_999);
    assert.equal(shell.companionStateView().barSubmitting, true);
    t.mock.timers.tick(1);
    assert.equal(shell.companionStateView().barSubmitting, false);
  } finally {
    shell.destroyCompanion();
    t.mock.timers.reset();
  }
});

test("companion Pin state machine, blur auto-dismiss recovery, orb toggle, bar dodge, and openExternal whitelist", () => {
  const createdWindows = [];
  const openedExternal = [];
  let cursor = { x: 500, y: 400 };
  const workArea = { x: 0, y: 0, width: 1440, height: 900 };

  class StateWindow {
    constructor(opts) {
      this.bounds = { x: opts.x ?? 0, y: opts.y ?? 0, width: opts.width, height: opts.height };
      this.visible = false;
      this.focused = false;
      this.opacity = 1;
      this.ignoreMouse = false;
      this.events = new Map();
      this.webContents = {
        isDestroyed: () => false,
        setWindowOpenHandler() {},
        on() {},
        send() {},
      };
      createdWindows.push(this);
    }
    isDestroyed() {
      return false;
    }
    isVisible() {
      return this.visible;
    }
    isFocused() {
      return this.focused;
    }
    show() {
      this.visible = true;
    }
    showInactive() {
      this.visible = true;
    }
    hide() {
      this.visible = false;
      this.focused = false;
    }
    focus() {
      this.focused = true;
    }
    moveTop() {}
    destroy() {}
    setAlwaysOnTop() {}
    setVisibleOnAllWorkspaces() {}
    setContentProtection() {}
    setOpacity(value) {
      this.opacity = value;
    }
    setIgnoreMouseEvents(ignore) {
      this.ignoreMouse = ignore;
    }
    getBounds() {
      return { ...this.bounds };
    }
    setBounds(next) {
      this.bounds = { ...next };
    }
    loadURL() {
      return Promise.resolve();
    }
    on(event, fn) {
      this.events.set(event, fn);
    }
  }

  const ctx = {
    UI_SCHEME: "neha",
    LAUNCHER_KEY: "__launcher__",
    activeKey: selection.LOCAL_KEY,
    model: selection.setCompanion(selection.withLocal(selection.emptyModel()), { enabled: true }),
    spaces: new Map([
      [selection.LOCAL_KEY, { view: { webContents: { isDestroyed: () => false, send() {} } } }],
    ]),
    quitting: false,
    effectiveLocale: () => "en-US",
    labelFor: () => "This computer",
    writeModel(next) {
      this.model = next;
    },
    showSpace: async () => {},
    installMenu() {},
    showMainWindow() {},
    log() {},
  };

  const shell = createCompanionShell({
    ctx,
    electron: {
      BrowserWindow: StateWindow,
      Menu: { buildFromTemplate: () => ({ popup() {} }) },
      globalShortcut: { register: () => true, unregister: () => {} },
      screen: {
        getPrimaryDisplay: () => ({ id: 1, bounds: workArea, workArea }),
        getAllDisplays: () => [{ id: 1, bounds: workArea, workArea }],
        getCursorScreenPoint: () => cursor,
        getDisplayNearestPoint: () => ({ id: 1, bounds: workArea, workArea }),
      },
      shell: {
        openExternal: async (url) => {
          openedExternal.push(url);
        },
      },
    },
    lib: {
      path: require("node:path"),
      process: { platform: "darwin", env: {} },
      selection,
      URL,
    },
  });

  try {
    shell.updateCompanionSnapshot(selection.LOCAL_KEY, {
      signedIn: true,
      bots: [{ id: "b1", name: "Grader", primary: true }],
    });

    // 1. Default open does NOT start picker; blur dismisses when unpinned & idle.
    shell.openCompanionBar();
    const barWin = createdWindows[0];
    assert.equal(barWin.visible, true);
    assert.equal(shell.companionStateView().picker.active, false);
    barWin.events.get("blur")();
    assert.equal(barWin.visible, false);

    // Orb click immediately after blur auto-dismiss does not bounce the bar back open.
    shell.handleCompanionAction({ type: "toggleBarFromOrb" });
    assert.equal(barWin.visible, false);

    // 2. Visible reply keeps unpinned bar open on blur; closing marks terminal reply
    // dismissed so reopening restores clean blur auto-dismiss.
    shell.openCompanionBar();
    shell.updateCompanionSnapshot(selection.LOCAL_KEY, {
      signedIn: true,
      bots: [{ id: "b1", name: "Grader", primary: true }],
      reply: { requestId: "r-1", botId: "b1", status: "done", text: "**Score: 9/12**" },
    });
    assert.equal(shell.companionStateView().reply?.requestId, "r-1");
    barWin.events.get("blur")();
    assert.equal(barWin.visible, true);
    shell.closeCompanionBar();
    assert.equal(barWin.visible, false);
    shell.openCompanionBar();
    assert.equal(shell.companionStateView().reply, null);
    barWin.events.get("blur")();
    assert.equal(barWin.visible, false);

    // 3. Pinned bar stays open on blur, global shortcut toggles picker instead of hiding,
    // pickerCancel exits picker without closing pinned bar, and bar dodges during drag.
    shell.openCompanionBar();
    assert.deepEqual(shell.handleCompanionAction({ type: "setBarPinned", pinned: true }), {
      ok: true,
      pinned: true,
    });
    barWin.events.get("blur")();
    assert.equal(barWin.visible, true);
    shell.toggleCompanionBar();
    assert.equal(shell.companionStateView().picker.active, true);
    assert.equal(barWin.visible, true);

    shell.handleCompanionAction({ type: "setPickerDragging", active: true });
    assert.equal(barWin.opacity, 0.18);
    assert.equal(barWin.ignoreMouse, true);
    shell.handleCompanionAction({ type: "pickerCancel", closeIfEmpty: true });
    assert.equal(shell.companionStateView().picker.active, false);
    assert.equal(barWin.visible, true);
    assert.equal(barWin.opacity, 1);
    assert.equal(barWin.ignoreMouse, false);

    // 4. Dragging stores preferredBarPosition; resizeBar expands upward and returns when shrinking.
    cursor = { x: barWin.bounds.x + 20, y: barWin.bounds.y + 10 };
    shell.handleCompanionAction({ type: "startBarDrag" });
    cursor = { x: 840, y: 780 };
    shell.handleCompanionAction({ type: "moveBar" });
    shell.handleCompanionAction({ type: "endBarDrag" });
    const anchorY = barWin.bounds.y;
    shell.handleCompanionAction({ type: "resizeBar", height: 480 });
    assert.ok(barWin.bounds.y < anchorY);
    shell.handleCompanionAction({ type: "resizeBar", height: 100 });
    assert.equal(barWin.bounds.y, anchorY);

    // 5. openExternal enforces https or loopback http, length/control/credential bounds,
    // and rejects dangerous schemes or mailto.
    assert.deepEqual(
      shell.handleCompanionAction({ type: "openExternal", url: "https://example.com/rubric" }),
      { ok: true },
    );
    assert.deepEqual(
      shell.handleCompanionAction({ type: "openExternal", url: "http://127.0.0.1:8080/docs" }),
      { ok: true },
    );
    assert.deepEqual(
      shell.handleCompanionAction({ type: "openExternal", url: "http://example.com/rubric" }),
      { ok: false },
    );
    assert.deepEqual(
      shell.handleCompanionAction({
        type: "openExternal",
        url: "https://user:pass@example.com/rubric",
      }),
      { ok: false },
    );
    assert.deepEqual(
      shell.handleCompanionAction({
        type: "openExternal",
        url: `https://example.com/${"a".repeat(4100)}`,
      }),
      { ok: false },
    );
    assert.deepEqual(
      shell.handleCompanionAction({ type: "openExternal", url: "https://example.com/\nfoo" }),
      { ok: false },
    );
    assert.deepEqual(
      shell.handleCompanionAction({ type: "openExternal", url: "file:///etc/passwd" }),
      { ok: false },
    );
    assert.deepEqual(
      shell.handleCompanionAction({ type: "openExternal", url: "mailto:teacher@school.edu" }),
      { ok: false },
    );
    assert.deepEqual(openedExternal, ["https://example.com/rubric", "http://127.0.0.1:8080/docs"]);

    // 6. Sign-out resets barPinned, barDodging, and stops any active picker.
    shell.handleCompanionAction({ type: "setBarPinned", pinned: true });
    shell.handleCompanionAction({ type: "pickerStart" });
    shell.handleCompanionAction({ type: "setPickerDragging", active: true });
    assert.equal(shell.companionStateView().picker.active, true);
    assert.equal(barWin.opacity, 0.18);
    assert.equal(barWin.ignoreMouse, true);
    shell.updateCompanionSnapshot(selection.LOCAL_KEY, { signedIn: false, bots: [] });
    assert.equal(shell.companionStateView().barPinned, false);
    assert.equal(shell.companionStateView().picker.active, false);
    assert.equal(barWin.opacity, 1);
    assert.equal(barWin.ignoreMouse, false);

    // 7. focusBarWindow never resurrects a hidden or disabled bar on pickerCancel.
    shell.closeCompanionBar();
    assert.equal(barWin.visible, false);
    shell.handleCompanionAction({ type: "pickerCancel", closeIfEmpty: false });
    assert.equal(barWin.visible, false);
    shell.setCompanionSettings({ enabled: false });
    shell.handleCompanionAction({ type: "pickerCancel", closeIfEmpty: false });
    assert.equal(barWin.visible, false);

    // 8. buildOrbContextMenuTemplate includes Point and Chat when provided.
    const menu = buildOrbContextMenuTemplate({
      locale: "en-US",
      onQuickAsk: () => {},
      onPointAndChat: () => {},
    });
    assert.equal(menu[1]?.label, "Point and Chat…");
  } finally {
    shell.destroyCompanion();
  }
});

test("companion history sanitizes, filters by active Bot, and clears synchronously on close and Space switch", () => {
  const sanitized = sanitizeCompanionSnapshot({
    signedIn: true,
    bots: [{ id: "b1", name: "Grader", primary: true }],
    history: [
      { requestId: "r-1", botId: "b1", prompt: "  Q1  ", replyText: "A1" },
      { requestId: "", botId: "b1", prompt: "bad", replyText: "drop" },
      { requestId: "r-2", botId: "b1", prompt: "Q2", replyText: "A2" },
      { requestId: "r-3", botId: "b2", prompt: "Q3", replyText: "A3" },
      { requestId: "r-4", botId: "b1", prompt: "Q4", replyText: "A4" },
    ],
  });
  assert.deepEqual(
    sanitized.history.map((h) => h.requestId),
    ["r-2", "r-3", "r-4"],
  );
  assert.equal(
    sanitizeCompanionSnapshot({
      signedIn: false,
      bots: [],
      history: [{ requestId: "r-1", botId: "b1", prompt: "Q1", replyText: "A1" }],
    }).history.length,
    0,
  );

  const dispatched = [];
  const workArea = { x: 0, y: 0, width: 1440, height: 900 };
  class FakeWin {
    constructor(opts) {
      this.bounds = { x: 0, y: 0, width: opts.width, height: opts.height };
      this.visible = false;
      this.webContents = {
        isDestroyed: () => false,
        setWindowOpenHandler() {},
        on() {},
        send() {},
      };
    }
    isDestroyed() {
      return false;
    }
    isVisible() {
      return this.visible;
    }
    show() {
      this.visible = true;
    }
    showInactive() {
      this.visible = true;
    }
    hide() {
      this.visible = false;
    }
    focus() {}
    moveTop() {}
    destroy() {}
    setAlwaysOnTop() {}
    setVisibleOnAllWorkspaces() {}
    setContentProtection() {}
    setOpacity() {}
    setIgnoreMouseEvents() {}
    getBounds() {
      return { ...this.bounds };
    }
    setBounds(next) {
      this.bounds = { ...next };
    }
    loadURL() {
      return Promise.resolve();
    }
    on() {}
  }

  const hostedKey = "https://space.example.com";
  let model = selection.withLocal(selection.emptyModel(), { localComputer: true });
  model = selection.withRemote(model, hostedKey, "School");
  model = selection.setCompanion(model, { enabled: true });

  const makeView = (spaceKey) => ({
    webContents: {
      isDestroyed: () => false,
      send(channel, payload) {
        if (channel === CHANNELS.companionCommand) dispatched.push({ spaceKey, payload });
      },
    },
  });

  const ctx = {
    UI_SCHEME: "neha",
    LAUNCHER_KEY: "__launcher__",
    activeKey: selection.LOCAL_KEY,
    model,
    spaces: new Map([
      [selection.LOCAL_KEY, { view: makeView(selection.LOCAL_KEY) }],
      [hostedKey, { view: makeView(hostedKey) }],
    ]),
    quitting: false,
    effectiveLocale: () => "en-US",
    labelFor: (k) => (k === selection.LOCAL_KEY ? "This computer" : "School"),
    writeModel(next) {
      this.model = next;
    },
    showSpace: async (key) => {
      ctx.activeKey = key;
    },
    installMenu() {},
    showMainWindow() {},
    log() {},
  };

  const shell = createCompanionShell({
    ctx,
    electron: {
      BrowserWindow: FakeWin,
      Menu: { buildFromTemplate: () => ({ popup() {} }) },
      globalShortcut: { register: () => true, unregister: () => {} },
      screen: {
        getPrimaryDisplay: () => ({ id: 1, bounds: workArea, workArea }),
        getAllDisplays: () => [{ id: 1, bounds: workArea, workArea }],
        getCursorScreenPoint: () => ({ x: 200, y: 200 }),
        getDisplayNearestPoint: () => ({ id: 1, bounds: workArea, workArea }),
      },
      shell: { openExternal: async () => {} },
    },
    lib: { path: require("node:path"), process: { platform: "darwin", env: {} }, selection, URL },
  });

  try {
    shell.updateCompanionSnapshot(selection.LOCAL_KEY, {
      signedIn: true,
      bots: [
        { id: "b1", name: "Grader", primary: true },
        { id: "b2", name: "Planner", primary: false },
      ],
      history: [
        { requestId: "r-1", botId: "b1", prompt: "Q1", replyText: "A1" },
        { requestId: "r-2", botId: "b2", prompt: "Q2", replyText: "A2" },
      ],
    });
    assert.deepEqual(
      shell.companionStateView().history.map((h) => h.requestId),
      ["r-1"],
    );

    shell.updateCompanionSnapshot(hostedKey, {
      signedIn: true,
      bots: [{ id: "h1", name: "Tutor", primary: true }],
      history: [{ requestId: "r-hosted", botId: "h1", prompt: "QH", replyText: "AH" }],
    });

    shell.openCompanionBar();
    dispatched.length = 0;
    shell.closeCompanionBar();
    assert.deepEqual(shell.companionStateView().history, []);
    // Closing clears history across ALL resident Spaces and cancels active dictation.
    const clearedSpaces = dispatched
      .filter((entry) => entry.payload?.type === "clearHistory")
      .map((entry) => entry.spaceKey);
    assert.deepEqual(new Set(clearedSpaces), new Set([selection.LOCAL_KEY, hostedKey]));
    assert.equal(dispatched.at(-1)?.payload?.type, "cancelDictation");
    ctx.activeKey = hostedKey;
    assert.deepEqual(shell.companionStateView().history, []);
    ctx.activeKey = selection.LOCAL_KEY;

    shell.updateCompanionSnapshot(selection.LOCAL_KEY, {
      signedIn: true,
      bots: [{ id: "b1", name: "Grader", primary: true }],
      history: [{ requestId: "r-3", botId: "b1", prompt: "Q3", replyText: "A3" }],
    });
    shell.handleCompanionAction({ type: "switchSpace", key: hostedKey });
    assert.deepEqual(shell.companionStateView().history, []);
    assert.equal(dispatched.at(-2)?.spaceKey, selection.LOCAL_KEY);
    assert.deepEqual(
      dispatched.slice(-2).map((entry) => entry.payload?.type),
      ["clearHistory", "cancelDictation"],
    );
  } finally {
    shell.destroyCompanion();
  }
});

test("Wave 2: barPosition persists across reopen, resetBarPosition clears it, barDictating blocks blur/shortcut close, stopReply clears submitting, and dictation/attachments validate MIME", () => {
  let cursor = { x: 200, y: 200 };
  const dispatched = [];
  const workArea = { x: 0, y: 0, width: 1440, height: 900 };
  const windows = [];

  class FakeWin {
    constructor(opts) {
      this.bounds = { x: opts.x ?? 0, y: opts.y ?? 0, width: opts.width, height: opts.height };
      this.visible = false;
      this.focused = false;
      this.events = new Map();
      this.webContents = {
        isDestroyed: () => false,
        setWindowOpenHandler() {},
        on() {},
        send() {},
      };
      windows.push(this);
    }
    isDestroyed() {
      return false;
    }
    isVisible() {
      return this.visible;
    }
    isFocused() {
      return this.focused;
    }
    show() {
      this.visible = true;
    }
    showInactive() {
      this.visible = true;
    }
    hide() {
      this.visible = false;
      this.focused = false;
      this.events.get("hide")?.();
    }
    focus() {
      this.focused = true;
    }
    moveTop() {}
    destroy() {}
    setAlwaysOnTop() {}
    setVisibleOnAllWorkspaces() {}
    setContentProtection() {}
    setOpacity() {}
    setIgnoreMouseEvents() {}
    getBounds() {
      return { ...this.bounds };
    }
    setBounds(next) {
      this.bounds = { ...next };
    }
    loadURL() {
      return Promise.resolve();
    }
    on(event, fn) {
      this.events.set(event, fn);
    }
  }

  let model = selection.withLocal(selection.emptyModel(), { localComputer: true });
  model = selection.setCompanion(model, { enabled: true });

  const ctx = {
    UI_SCHEME: "neha",
    LAUNCHER_KEY: "__launcher__",
    activeKey: selection.LOCAL_KEY,
    model,
    spaces: new Map([
      [
        selection.LOCAL_KEY,
        {
          view: {
            webContents: {
              isDestroyed: () => false,
              send(channel, payload) {
                if (channel === CHANNELS.companionCommand) dispatched.push(payload);
              },
            },
          },
        },
      ],
    ]),
    quitting: false,
    effectiveLocale: () => "en-US",
    labelFor: () => "This computer",
    writeModel(next) {
      this.model = next;
    },
    showSpace: async () => {},
    installMenu() {},
    showMainWindow() {},
    log() {},
  };

  const shell = createCompanionShell({
    ctx,
    electron: {
      BrowserWindow: FakeWin,
      Menu: { buildFromTemplate: () => ({ popup() {} }) },
      globalShortcut: { register: () => true, unregister: () => {} },
      screen: {
        getPrimaryDisplay: () => ({ id: 1, bounds: workArea, workArea }),
        getAllDisplays: () => [{ id: 1, bounds: workArea, workArea }],
        getCursorScreenPoint: () => cursor,
        getDisplayNearestPoint: () => ({ id: 1, bounds: workArea, workArea }),
      },
      shell: { openExternal: async () => {} },
    },
    lib: { path: require("node:path"), process: { platform: "darwin", env: {} }, selection, URL },
  });

  try {
    shell.updateCompanionSnapshot(selection.LOCAL_KEY, {
      signedIn: true,
      bots: [{ id: "b1", name: "Grader", primary: true }],
    });

    shell.openCompanionBar();
    const barWin = windows[0];
    assert.equal(shell.companionStateView().barVisible, true);
    assert.equal(shell.isCompanionBarPage(barWin.webContents), true);

    // Click without drag must NOT write barPosition to disk.
    shell.handleCompanionAction({ type: "startBarDrag" });
    shell.handleCompanionAction({ type: "endBarDrag" });
    assert.equal(selection.readCompanion(ctx.model.companion).barPosition, null);

    // Dragging persists barPosition through selection.serialize/readCompanion and survives sign-out.
    cursor = { x: barWin.bounds.x + 12, y: barWin.bounds.y + 8 };
    shell.handleCompanionAction({ type: "startBarDrag" });
    cursor = { x: 860, y: 300 };
    shell.handleCompanionAction({ type: "moveBar" });
    shell.handleCompanionAction({ type: "endBarDrag" });
    const savedPos = selection.readCompanion(ctx.model.companion).barPosition;
    assert.ok(savedPos && savedPos.x > 600);
    const serialized = selection.serialize(ctx.model);
    assert.deepEqual(serialized.companion?.barPosition, savedPos);

    // Sign-out preserves device-level barPosition and reopening honors it.
    shell.updateCompanionSnapshot(selection.LOCAL_KEY, { signedIn: false, bots: [] });
    assert.deepEqual(selection.readCompanion(ctx.model.companion).barPosition, savedPos);
    shell.closeCompanionBar();
    shell.updateCompanionSnapshot(selection.LOCAL_KEY, {
      signedIn: true,
      bots: [{ id: "b1", name: "Grader", primary: true }],
    });
    shell.openCompanionBar();
    assert.equal(barWin.bounds.x, savedPos.x);

    // Double-click resetBarPosition clears persisted position and re-centers.
    shell.handleCompanionAction({ type: "resetBarPosition" });
    assert.equal(selection.readCompanion(ctx.model.companion).barPosition, null);

    // barDictating blocks blur auto-dismiss and shortcut close on terminal reply.
    shell.handleCompanionAction({ type: "setBarDictating", active: true });
    barWin.events.get("blur")?.();
    assert.equal(barWin.visible, true);

    // External window hide clears barDictating and cancels active dictation.
    barWin.hide();
    assert.equal(dispatched.at(-1)?.type, "cancelDictation");
    shell.openCompanionBar();
    shell.handleCompanionAction({ type: "setBarDictating", active: true });

    // transcribeDictation normalizes `;codecs=opus` MIME and rejects unsupported types.
    const dictOk = shell.handleCompanionAction({
      type: "transcribeDictation",
      requestId: "d-1",
      botId: "b1",
      audioBase64: Buffer.from("opus-audio").toString("base64"),
      mimeType: "audio/webm;codecs=opus",
      durationMs: 1200,
    });
    assert.equal(dictOk.ok, true);
    assert.equal(dispatched.at(-1)?.type, "transcribeDictation");
    assert.equal(dispatched.at(-1)?.mimeType, "audio/webm");

    // Android/WebView MediaRecorder can report audio/aac; it is accepted too.
    const dictAac = shell.handleCompanionAction({
      type: "transcribeDictation",
      requestId: "d-aac",
      botId: "b1",
      audioBase64: Buffer.from("aac-audio").toString("base64"),
      mimeType: "audio/aac",
      durationMs: 800,
    });
    assert.equal(dictAac.ok, true);
    assert.equal(dispatched.at(-1)?.type, "transcribeDictation");
    assert.equal(dispatched.at(-1)?.mimeType, "audio/aac");

    const dictBad = shell.handleCompanionAction({
      type: "transcribeDictation",
      requestId: "d-2",
      audioBase64: Buffer.from("nope").toString("base64"),
      mimeType: "video/mp4",
      durationMs: 500,
    });
    assert.equal(dictBad.ok, false);

    // SVG attachment must be stripped by sanitizeAttachment (returns ok:false when no text/contexts).
    const svgSend = shell.handleCompanionAction({
      type: "sendMessage",
      botId: "b1",
      text: "",
      attachment: {
        name: "bad.svg",
        mediaType: "image/svg+xml",
        base64: Buffer.from("<svg/>").toString("base64"),
      },
    });
    assert.equal(svgSend.ok, false);

    // stopReply clears barSubmitting immediately and forwards stopRun.
    shell.handleCompanionAction({ type: "setBarDictating", active: false });
    shell.handleCompanionAction({
      type: "sendMessage",
      botId: "b1",
      text: "Grade Q15",
      requestId: "cmp-stop",
    });
    assert.equal(shell.companionStateView().barSubmitting, true);
    shell.handleCompanionAction({ type: "stopReply", requestId: "cmp-stop" });
    assert.equal(shell.companionStateView().barSubmitting, false);
    assert.equal(dispatched.at(-1)?.type, "stopRun");

    // Focused unpinned bar with terminal reply closes on global shortcut toggle.
    shell.updateCompanionSnapshot(selection.LOCAL_KEY, {
      signedIn: true,
      bots: [{ id: "b1", name: "Grader", primary: true }],
      reply: { requestId: "cmp-done", botId: "b1", status: "done", text: "Score 9/12" },
    });
    barWin.focus();
    shell.toggleCompanionBar();
    assert.equal(barWin.visible, false);
    assert.equal(shell.companionStateView().barVisible, false);
  } finally {
    shell.destroyCompanion();
  }
});

test("companion bar intercepts OS close, tears down on unexpected closed/crash, and delegates openExternal to ctx.isAllowedExternalLink", () => {
  const createdWindows = [];
  const dispatched = [];
  const openedExternal = [];
  const policyCalls = [];
  const workArea = { x: 0, y: 0, width: 1440, height: 900 };

  class LifecycleWindow {
    constructor(opts) {
      this.bounds = { x: opts.x ?? 0, y: opts.y ?? 0, width: opts.width, height: opts.height };
      this.visible = false;
      this.destroyed = false;
      this.opacity = 1;
      this.ignoreMouse = false;
      this.events = new Map();
      this.wcEvents = new Map();
      this.sent = [];
      this.webContents = {
        isDestroyed: () => this.destroyed,
        setWindowOpenHandler() {},
        on: (ev, fn) => this.wcEvents.set(ev, fn),
        send: (ch, payload) => this.sent.push({ ch, payload }),
      };
      createdWindows.push(this);
    }
    isDestroyed() {
      return this.destroyed;
    }
    isVisible() {
      return this.visible;
    }
    show() {
      this.visible = true;
    }
    showInactive() {
      this.visible = true;
    }
    hide() {
      this.visible = false;
    }
    focus() {}
    moveTop() {}
    destroy() {
      if (this.destroyed) return;
      this.destroyed = true;
      this.events.get("closed")?.();
    }
    setAlwaysOnTop() {}
    setVisibleOnAllWorkspaces() {}
    setContentProtection() {}
    setOpacity(v) {
      this.opacity = v;
    }
    setIgnoreMouseEvents(v) {
      this.ignoreMouse = v;
    }
    getBounds() {
      return { ...this.bounds };
    }
    setBounds(next) {
      this.bounds = { ...next };
    }
    loadURL() {
      return Promise.resolve();
    }
    on(ev, fn) {
      this.events.set(ev, fn);
    }
  }

  const hostedKey = "https://space.example.com";
  let model = selection.withLocal(selection.emptyModel(), { localComputer: true });
  model = selection.withRemote(model, hostedKey, "School");
  model = selection.setCompanion(model, { enabled: true });

  const makeView = (spaceKey) => ({
    webContents: {
      isDestroyed: () => false,
      send(channel, payload) {
        if (channel === CHANNELS.companionCommand) dispatched.push({ spaceKey, payload });
      },
    },
  });

  const ctx = {
    UI_SCHEME: "neha",
    LAUNCHER_KEY: "__launcher__",
    activeKey: selection.LOCAL_KEY,
    model,
    spaces: new Map([
      [selection.LOCAL_KEY, { view: makeView(selection.LOCAL_KEY) }],
      [hostedKey, { view: makeView(hostedKey) }],
    ]),
    quitting: false,
    effectiveLocale: () => "en-US",
    labelFor: (k) => (k === selection.LOCAL_KEY ? "This computer" : "School"),
    isAllowedExternalLink: (url) => {
      policyCalls.push(url);
      return url.startsWith("https://allowed.example/") || url.startsWith("mailto:");
    },
    writeModel(next) {
      this.model = next;
    },
    showSpace: async () => {},
    installMenu() {},
    showMainWindow() {},
    log() {},
  };

  const shell = createCompanionShell({
    ctx,
    electron: {
      BrowserWindow: LifecycleWindow,
      Menu: { buildFromTemplate: () => ({ popup() {} }) },
      globalShortcut: { register: () => true, unregister: () => {} },
      screen: {
        getPrimaryDisplay: () => ({ id: 1, bounds: workArea, workArea }),
        getAllDisplays: () => [{ id: 1, bounds: workArea, workArea }],
        getCursorScreenPoint: () => ({ x: 200, y: 200 }),
        getDisplayNearestPoint: () => ({ id: 1, bounds: workArea, workArea }),
      },
      shell: {
        openExternal: async (url) => {
          openedExternal.push(url);
        },
      },
    },
    lib: { path: require("node:path"), process: { platform: "darwin", env: {} }, selection, URL },
  });

  try {
    // openExternal delegates to ctx.isAllowedExternalLink and still rejects mailto.
    assert.deepEqual(
      shell.handleCompanionAction({ type: "openExternal", url: "https://allowed.example/ok" }),
      { ok: true },
    );
    assert.deepEqual(
      shell.handleCompanionAction({ type: "openExternal", url: "https://blocked.example/no" }),
      { ok: false },
    );
    assert.deepEqual(
      shell.handleCompanionAction({ type: "openExternal", url: "mailto:user@example.com" }),
      { ok: false },
    );
    assert.deepEqual(policyCalls, ["https://allowed.example/ok", "https://blocked.example/no"]);
    assert.deepEqual(openedExternal, ["https://allowed.example/ok"]);

    // 1. OS close (Cmd+W / Alt+F4) intercepts, hides bar, stops picker, and clears history.
    shell.updateCompanionSnapshot(selection.LOCAL_KEY, {
      signedIn: true,
      bots: [{ id: "b1", name: "Grader", primary: true }],
      reply: { requestId: "r-close", botId: "b1", status: "done", text: "Done" },
      history: [{ requestId: "h-1", botId: "b1", prompt: "P1", replyText: "R1" }],
    });
    shell.updateCompanionSnapshot(hostedKey, {
      signedIn: true,
      bots: [{ id: "h1", name: "Tutor", primary: true }],
      history: [{ requestId: "h-2", botId: "h1", prompt: "P2", replyText: "R2" }],
    });
    shell.openCompanionBar({ startPicker: true });
    const barWin = createdWindows[0];
    const overlayWin = createdWindows[1];
    shell.handleCompanionAction({ type: "setBarPinned", pinned: true });
    shell.handleCompanionAction({ type: "setBarDrafting", active: true });
    assert.equal(overlayWin.visible, true);

    let prevented = false;
    barWin.events.get("close")({ preventDefault: () => (prevented = true) });
    assert.equal(prevented, true);
    assert.equal(barWin.visible, false);
    assert.equal(overlayWin.visible, false);
    assert.equal(shell.companionStateView().picker.active, false);
    assert.equal(shell.companionStateView().barPinned, false);
    assert.equal(shell.companionStateView().barDrafting, false);
    assert.equal(shell.companionStateView().reply, null);
    assert.deepEqual(shell.companionStateView().history, []);

    // 2. Renderer crash (`render-process-gone`) runs full teardown and destroys crashed window.
    shell.updateCompanionSnapshot(selection.LOCAL_KEY, {
      signedIn: true,
      bots: [{ id: "b1", name: "Grader", primary: true }],
      reply: { requestId: "r-crash", botId: "b1", status: "error", text: "", error: "boom" },
      history: [{ requestId: "h-3", botId: "b1", prompt: "P3", replyText: "R3" }],
    });
    shell.openCompanionBar({ startPicker: true });
    shell.handleCompanionAction({ type: "setBarPinned", pinned: true });
    shell.handleCompanionAction({ type: "setBarDrafting", active: true });
    shell.handleCompanionAction({ type: "setPickerDragging", active: true });
    dispatched.length = 0;

    barWin.wcEvents.get("render-process-gone")();
    assert.equal(barWin.destroyed, true);
    assert.equal(overlayWin.visible, false);
    assert.equal(shell.companionStateView().picker.active, false);
    assert.equal(shell.companionStateView().barPinned, false);
    assert.equal(shell.companionStateView().barDrafting, false);
    assert.equal(shell.companionStateView().reply, null);
    assert.deepEqual(shell.companionStateView().history, []);
    assert.equal(dispatched.filter((d) => d.payload?.type === "clearHistory").length, 2);

    // Next open creates a fresh barWindow cleanly.
    shell.openCompanionBar({ startPicker: true });
    const freshBarWin = createdWindows.at(-1);
    assert.notEqual(freshBarWin, barWin);
    assert.equal(freshBarWin.visible, true);

    // 3. Overlay crash during drag restores barWindow opacity/mouse-events and avoids sending IPC to crashed overlay.
    shell.handleCompanionAction({ type: "setPickerDragging", active: true });
    assert.equal(freshBarWin.opacity, 0.18);
    assert.equal(freshBarWin.ignoreMouse, true);
    const overlaySentBeforeCrash = overlayWin.sent.length;
    overlayWin.wcEvents.get("render-process-gone")();
    assert.equal(overlayWin.destroyed, true);
    assert.equal(overlayWin.sent.length, overlaySentBeforeCrash);
    assert.equal(shell.companionStateView().picker.active, false);
    assert.equal(freshBarWin.opacity, 1);
    assert.equal(freshBarWin.ignoreMouse, false);

    // 4. OS close when quitting does NOT preventDefault.
    ctx.quitting = true;
    let quittingPrevented = false;
    freshBarWin.events.get("close")({ preventDefault: () => (quittingPrevented = true) });
    assert.equal(quittingPrevented, false);
    ctx.quitting = false;

    // 5. Unexpected `closed` tears down overlays, flags, reply, and history.
    shell.handleCompanionAction({ type: "pickerStart" });
    const freshOverlayWin = createdWindows.at(-1);
    assert.equal(freshOverlayWin.visible, true);
    shell.updateCompanionSnapshot(selection.LOCAL_KEY, {
      signedIn: true,
      bots: [{ id: "b1", name: "Grader", primary: true }],
      reply: { requestId: "r-closed", botId: "b1", status: "done", text: "Ok" },
      history: [{ requestId: "h-4", botId: "b1", prompt: "P4", replyText: "R4" }],
    });
    shell.handleCompanionAction({ type: "setBarPinned", pinned: true });
    freshBarWin.events.get("closed")();
    assert.equal(freshOverlayWin.visible, false);
    assert.equal(shell.companionStateView().picker.active, false);
    assert.equal(shell.companionStateView().barPinned, false);
    assert.equal(shell.companionStateView().reply, null);
    assert.deepEqual(shell.companionStateView().history, []);

    // 6. Orb renderer crash destroys it; the next sync lazily creates a fresh Orb.
    shell.syncCompanion();
    const orbWin = createdWindows.at(-1);
    assert.equal(shell.companionWindowRole(orbWin.webContents), "orb");
    orbWin.wcEvents.get("render-process-gone")();
    assert.equal(orbWin.destroyed, true);
    assert.equal(shell.companionWindowRole(orbWin.webContents), null);
    shell.syncCompanion();
    const freshOrbWin = createdWindows.at(-1);
    assert.notEqual(freshOrbWin, orbWin);
    assert.equal(freshOrbWin.destroyed, false);
    assert.equal(shell.companionWindowRole(freshOrbWin.webContents), "orb");
  } finally {
    shell.destroyCompanion();
  }
});

test("screen point bounds, display lookup fallback, resizeBar dedup, and explicit empty contexts on sendMessage", async () => {
  // 1. selection.readCompanion and setCompanion reject extreme coordinates (> 1_000_000).
  const loaded = selection.readCompanion({
    enabled: true,
    orbPosition: { x: 2_000_000, y: 100 },
    barPosition: { x: 50, y: -1_500_000 },
  });
  assert.equal(loaded.orbPosition, null);
  assert.equal(loaded.barPosition, null);

  let model = selection.withLocal(selection.emptyModel(), { localComputer: true });
  model = selection.setCompanion(model, {
    enabled: true,
    orbPosition: { x: 400, y: 300 },
    barPosition: { x: 500, y: 200 },
  });
  assert.deepEqual(model.companion.orbPosition, { x: 400, y: 300 });
  assert.deepEqual(model.companion.barPosition, { x: 500, y: 200 });
  const rejected = selection.setCompanion(model, {
    orbPosition: { x: 1_000_001, y: 0 },
    barPosition: { x: 0, y: -1_000_001 },
  });
  assert.deepEqual(rejected.companion.orbPosition, { x: 400, y: 300 });
  assert.deepEqual(rejected.companion.barPosition, { x: 500, y: 200 });

  // 2. displayWorkAreaFor falls back to primaryWorkArea on throw, resizeBar skips identical setBounds,
  // and sendMessage preserves explicit contexts: [] instead of falling back to picker contexts.
  const workArea = { x: 0, y: 0, width: 1440, height: 900 };
  const dispatched = [];
  const windows = [];
  let throwDisplayLookup = true;

  class BoundsTrackWindow {
    constructor(opts) {
      this.bounds = { x: opts.x ?? 0, y: opts.y ?? 0, width: opts.width, height: opts.height };
      this.visible = false;
      this.destroyed = false;
      this.setBoundsCalls = 0;
      this.webContents = {
        isDestroyed: () => this.destroyed,
        setWindowOpenHandler() {},
        on() {},
        send() {},
      };
      windows.push(this);
    }
    isDestroyed() {
      return this.destroyed;
    }
    isVisible() {
      return this.visible;
    }
    show() {
      this.visible = true;
    }
    showInactive() {
      this.visible = true;
    }
    hide() {
      this.visible = false;
    }
    focus() {}
    moveTop() {}
    destroy() {
      this.destroyed = true;
    }
    setAlwaysOnTop() {}
    setVisibleOnAllWorkspaces() {}
    setContentProtection() {}
    getBounds() {
      return { ...this.bounds };
    }
    setBounds(next) {
      this.setBoundsCalls += 1;
      this.bounds = { ...next };
    }
    loadURL() {
      return Promise.resolve();
    }
    on() {}
  }

  const screen = new EventEmitter();
  Object.assign(screen, {
    getPrimaryDisplay: () => ({ id: 1, bounds: workArea, workArea }),
    getAllDisplays: () => [{ id: 1, bounds: workArea, workArea }],
    getCursorScreenPoint: () => ({ x: 500, y: 200 }),
    getDisplayNearestPoint: () => {
      if (throwDisplayLookup) throw new Error("invalid screen point");
      return { id: 1, bounds: workArea, workArea };
    },
  });

  const fakeSpawn = () => {
    const proc = new EventEmitter();
    proc.pid = 4242;
    proc.killed = false;
    proc.exitCode = null;
    proc.signalCode = null;
    proc.stdout = new EventEmitter();
    proc.stdout.setEncoding = () => {};
    proc.stderr = new EventEmitter();
    proc.stdin = new EventEmitter();
    proc.stdin.destroyed = false;
    proc.stdin.write = (line) => {
      const req = JSON.parse(String(line).trim());
      let result = null;
      if (req.cmd === "permissions") {
        result = { supported: true, accessibility: true, screen_recording: true };
      } else if (req.cmd === "hit_test") {
        result = {
          pid: 99,
          app_name: "Chrome",
          window_title: "Paper",
          role: "article",
          label: "Problem 1",
          text_preview: "Solve x",
          bounds: { x: 20, y: 20, width: 100, height: 80 },
          is_password: false,
          level: 0,
          max_level: 0,
        };
      } else if (req.cmd === "capture_region") {
        result = { media_type: "image/png", base64: "iVBORw0KGgo=", width: 100, height: 80 };
      }
      queueMicrotask(() => {
        proc.stdout.emit("data", `${JSON.stringify({ id: req.id, ok: true, result })}\n`);
      });
      return true;
    };
    proc.kill = () => {
      proc.killed = true;
    };
    return proc;
  };

  const ctx = {
    UI_SCHEME: "neha",
    LAUNCHER_KEY: "__launcher__",
    activeKey: selection.LOCAL_KEY,
    model,
    spaces: new Map([
      [
        selection.LOCAL_KEY,
        {
          view: {
            webContents: {
              isDestroyed: () => false,
              send(channel, payload) {
                if (channel === CHANNELS.companionCommand) dispatched.push(payload);
              },
            },
          },
        },
      ],
    ]),
    quitting: false,
    effectiveLocale: () => "en-US",
    labelFor: () => "This computer",
    binaryPath: () => "/fake/neha",
    writeModel(next) {
      this.model = next;
    },
    showSpace: async () => {},
    installMenu() {},
    showMainWindow() {},
    log() {},
  };

  const shell = createCompanionShell({
    ctx,
    electron: {
      BrowserWindow: BoundsTrackWindow,
      Menu: { buildFromTemplate: () => ({ popup() {} }) },
      globalShortcut: { register: () => true, unregister: () => {} },
      screen,
      shell: { openExternal: async () => {} },
    },
    lib: {
      path: require("node:path"),
      process: { platform: "darwin", env: {} },
      selection,
      URL,
      spawn: fakeSpawn,
      cliInvocation: (binary, args) => ({ command: binary, args, env: {} }),
    },
  });

  try {
    shell.updateCompanionSnapshot(selection.LOCAL_KEY, {
      signedIn: true,
      bots: [{ id: "b1", name: "Grader", primary: true }],
    });

    // Electron's screen API is unavailable until startup calls syncCompanion.
    assert.equal(screen.listenerCount("display-removed"), 0);
    // openCompanionBar succeeds even if screen.getDisplayNearestPoint throws.
    shell.openCompanionBar();
    const barWin = windows[0];
    assert.equal(barWin.visible, true);
    throwDisplayLookup = false;

    // resizeBar updates bounds once and skips identical subsequent resizeBar calls.
    barWin.setBoundsCalls = 0;
    shell.handleCompanionAction({ type: "resizeBar", height: 220 });
    assert.equal(barWin.setBoundsCalls, 1);
    shell.handleCompanionAction({ type: "resizeBar", height: 220 });
    assert.equal(barWin.setBoundsCalls, 1);
    shell.handleCompanionAction({ type: "resizeBar", height: 260 });
    assert.equal(barWin.setBoundsCalls, 2);

    // Populate a live picker context chip, then verify explicit contexts: [] preserves empty array
    // instead of leaking the picker context, whereas omitting contexts falls back to picker contexts.
    shell.handleCompanionAction({ type: "pickerStart" });
    const captured = await shell.handleCompanionAction({
      type: "pickerSelectRect",
      bounds: { x: 20, y: 20, width: 100, height: 80 },
    });
    assert.equal(captured.ok, true);
    assert.equal(shell.companionStateView().contexts.length, 1);

    const resEmpty = shell.handleCompanionAction({
      type: "sendMessage",
      botId: "b1",
      text: "Retry text-only",
      contexts: [],
      requestId: "req-empty-ctx",
    });
    assert.equal(resEmpty.ok, true);
    assert.deepEqual(dispatched.find((cmd) => cmd.requestId === "req-empty-ctx")?.contexts, []);

    shell.handleCompanionAction({ type: "pickerStart" });
    const capturedAgain = await shell.handleCompanionAction({
      type: "pickerSelectRect",
      bounds: { x: 20, y: 20, width: 100, height: 80 },
    });
    assert.equal(capturedAgain.ok, true);
    assert.equal(shell.companionStateView().contexts.length, 1);

    const resOmitted = shell.handleCompanionAction({
      type: "sendMessage",
      botId: "b1",
      text: "Use picker context",
      requestId: "req-fallback-ctx",
    });
    assert.equal(resOmitted.ok, true);
    assert.equal(
      dispatched.find((cmd) => cmd.requestId === "req-fallback-ctx")?.contexts.length,
      1,
    );

    // 3. A display geometry change re-clamps the Orb and Bar and rebuilds the active Picker.
    shell.handleCompanionAction({ type: "pickerStart" });
    const overlayWin = windows.at(-1);
    shell.syncCompanion();
    const orbWin = windows.at(-1);
    orbWin.bounds = { x: 1400, y: 850, width: 80, height: 80 };
    workArea.width = 900;
    workArea.height = 700;
    screen.emit("display-metrics-changed", {}, { id: 1 }, ["bounds", "workArea"]);
    assert.equal(orbWin.bounds.x, 900 - 80);
    assert.equal(orbWin.bounds.y, 700 - 80);
    assert.equal(barWin.bounds.x, 900 - barWin.bounds.width - 16);
    assert.equal(barWin.bounds.y, 200);
    assert.equal(overlayWin.destroyed, true);
    assert.notEqual(windows.at(-1), overlayWin);
    assert.equal(windows.at(-1).visible, true);
    assert.equal(shell.companionStateView().picker.active, true);
  } finally {
    shell.destroyCompanion();
  }
  assert.equal(screen.listenerCount("display-removed"), 0);
  assert.equal(screen.listenerCount("display-metrics-changed"), 0);
});

test("companion shell reports live voice to the bar/tray and routes stopVoice to the Space holding the call", () => {
  const sent = [];
  const trayUpdates = [];
  const localView = {
    webContents: {
      isDestroyed: () => false,
      send: (channel, payload) => sent.push({ key: selection.LOCAL_KEY, channel, payload }),
    },
  };
  const hostedKey = "https://hosted.example";
  const hostedView = {
    webContents: {
      isDestroyed: () => false,
      send: (channel, payload) => sent.push({ key: hostedKey, channel, payload }),
    },
  };
  const ctx = {
    UI_SCHEME: "neha",
    LAUNCHER_KEY: "launcher",
    activeKey: selection.LOCAL_KEY,
    model: selection.emptyModel(),
    spaces: new Map([
      [selection.LOCAL_KEY, { key: selection.LOCAL_KEY, view: localView }],
      [hostedKey, { key: hostedKey, view: hostedView }],
    ]),
    tray: {
      update: (patch) => trayUpdates.push(patch),
    },
    quitting: false,
    effectiveLocale: () => "en-US",
    labelFor: (key) => (key === selection.LOCAL_KEY ? "This computer" : "Hosted"),
    writeModel(next) {
      this.model = next;
    },
    installMenu() {},
    showMainWindow() {},
    log() {},
  };
  const shell = createCompanionShell({
    ctx,
    electron: {
      BrowserWindow: class {},
      Menu: { buildFromTemplate: () => ({ popup() {} }) },
      globalShortcut: { register: () => true, unregister() {} },
      screen: {
        getPrimaryDisplay: () => ({ workArea: { x: 0, y: 0, width: 1440, height: 900 } }),
        getCursorScreenPoint: () => ({ x: 0, y: 0 }),
        getDisplayNearestPoint: () => ({ workArea: { x: 0, y: 0, width: 1440, height: 900 } }),
      },
    },
    lib: {
      path: require("node:path"),
      process: { platform: "darwin", env: {} },
      selection,
      URL,
    },
  });

  const voice = {
    active: true,
    botId: "b1",
    phase: "speaking",
    muted: true,
    canVoice: true,
    canDictate: true,
  };
  shell.updateCompanionSnapshot(selection.LOCAL_KEY, {
    signedIn: true,
    bots: [{ id: "b1", name: "Neha", primary: true }],
  });
  assert.deepEqual(trayUpdates, [], "an idle snapshot keeps the existing tray menu and tooltip");

  shell.updateCompanionSnapshot(selection.LOCAL_KEY, {
    signedIn: true,
    bots: [{ id: "b1", name: "Neha", primary: true }],
    voice,
  });
  assert.deepEqual(trayUpdates.at(-1), { voiceCall: { active: true, botName: "Neha" } });
  assert.deepEqual(shell.companionStateView().voice, {
    ...voice,
    botName: "Neha",
    spaceKey: selection.LOCAL_KEY,
    spaceLabel: "This computer",
  });

  // Switching to Space B keeps the call in Space A visible and hang-upable:
  // the projected voice card names the calling Space even though B is active.
  ctx.activeKey = hostedKey;
  shell.updateCompanionSnapshot(hostedKey, {
    signedIn: true,
    bots: [{ id: "b2", name: "Scout", primary: true }],
    voice: { ...voice, active: false, botId: null, phase: "idle", muted: false },
  });
  assert.deepEqual(trayUpdates.at(-1), { voiceCall: { active: true, botName: "Neha" } });
  const projected = shell.companionStateView().voice;
  assert.equal(projected?.active, true);
  assert.equal(projected?.botId, "b1");
  assert.equal(projected?.botName, "Neha");
  assert.equal(projected?.phase, "speaking");
  assert.equal(projected?.muted, true);
  assert.equal(projected?.spaceKey, selection.LOCAL_KEY);
  assert.equal(projected?.spaceLabel, "This computer");
  assert.equal(projected?.canVoice, true);
  assert.equal(projected?.canDictate, true);

  // A call started from Space B's own page takes the microphone: the shell
  // stops Space A's call and moves the tray/Bar card to B.
  sent.length = 0;
  shell.updateCompanionSnapshot(hostedKey, {
    signedIn: true,
    bots: [{ id: "b2", name: "Scout", primary: true }],
    voice: { ...voice, botId: "b2", phase: "listening", muted: false },
  });
  assert.deepEqual(
    sent.map((entry) => ({ key: entry.key, channel: entry.channel, payload: entry.payload })),
    [
      {
        key: selection.LOCAL_KEY,
        channel: CHANNELS.companionCommand,
        payload: { type: "stopVoice" },
      },
    ],
  );
  assert.deepEqual(trayUpdates.at(-1), { voiceCall: { active: true, botName: "Scout" } });
  const hostedVoice = shell.companionStateView().voice;
  assert.equal(hostedVoice?.active, true);
  assert.equal(hostedVoice?.botId, "b2");
  assert.equal(hostedVoice?.botName, "Scout");
  assert.equal(hostedVoice?.phase, "listening");
  assert.equal(hostedVoice?.muted, false);
  assert.equal(hostedVoice?.spaceKey, hostedKey);
  assert.equal(hostedVoice?.spaceLabel, "Hosted");

  // Space A's late inactive snapshot does not disturb Space B's call.
  shell.updateCompanionSnapshot(selection.LOCAL_KEY, {
    signedIn: true,
    bots: [{ id: "b1", name: "Neha", primary: true }],
    voice: { ...voice, active: false, botId: null, phase: "idle", muted: false },
  });
  assert.deepEqual(trayUpdates.at(-1), { voiceCall: { active: true, botName: "Scout" } });

  // stopVoice from any companion surface targets the calling Space, not the
  // active Space (which has no call).
  ctx.activeKey = selection.LOCAL_KEY;
  sent.length = 0;
  assert.deepEqual(shell.handleCompanionAction({ type: "stopVoice" }), { ok: true });
  assert.deepEqual(
    sent.map((entry) => ({ key: entry.key, channel: entry.channel, payload: entry.payload })),
    [{ key: hostedKey, channel: CHANNELS.companionCommand, payload: { type: "stopVoice" } }],
  );

  // Removing the Space holding the call clears the tray; with no live call,
  // stopVoice falls back to the active Space and stays idempotent.
  shell.updateCompanionSnapshot(hostedKey, {
    signedIn: true,
    bots: [{ id: "b2", name: "Scout", primary: true }],
    voice: { ...voice, active: true, botId: "b2" },
  });
  assert.deepEqual(trayUpdates.at(-1), { voiceCall: { active: true, botName: "Scout" } });
  shell.forgetCompanionSnapshot(hostedKey);
  assert.deepEqual(trayUpdates.at(-1), { voiceCall: null });
  sent.length = 0;
  assert.deepEqual(shell.handleCompanionAction({ type: "stopVoice" }), { ok: true });
  assert.deepEqual(
    sent.map((entry) => ({ key: entry.key, channel: entry.channel, payload: entry.payload })),
    [
      {
        key: selection.LOCAL_KEY,
        channel: CHANNELS.companionCommand,
        payload: { type: "stopVoice" },
      },
    ],
  );
});

test("companion snapshot drops voice when signed out and ignores destroyed Space views for tray voice state", () => {
  const signedOut = sanitizeCompanionSnapshot({
    signedIn: false,
    bots: [{ id: "b1", name: "Neha", primary: true }],
    voice: { active: true, botId: "b1", phase: "speaking", muted: false },
  });
  assert.equal(signedOut.voice, null);

  let destroyed = false;
  const sent = [];
  const trayUpdates = [];
  const localView = {
    webContents: {
      isDestroyed: () => destroyed,
      send: (channel, payload) => sent.push({ channel, payload }),
    },
  };
  const ctx = {
    UI_SCHEME: "neha",
    LAUNCHER_KEY: "launcher",
    activeKey: selection.LOCAL_KEY,
    model: selection.emptyModel(),
    spaces: new Map([[selection.LOCAL_KEY, { key: selection.LOCAL_KEY, view: localView }]]),
    tray: { update: (patch) => trayUpdates.push(patch) },
    quitting: false,
    effectiveLocale: () => "en-US",
    labelFor: () => "This computer",
    writeModel(next) {
      this.model = next;
    },
    installMenu() {},
    showMainWindow() {},
    log() {},
  };
  const shell = createCompanionShell({
    ctx,
    electron: {
      BrowserWindow: class {},
      Menu: { buildFromTemplate: () => ({ popup() {} }) },
      globalShortcut: { register: () => true, unregister() {} },
      screen: {
        getPrimaryDisplay: () => ({ workArea: { x: 0, y: 0, width: 1440, height: 900 } }),
        getCursorScreenPoint: () => ({ x: 0, y: 0 }),
        getDisplayNearestPoint: () => ({ workArea: { x: 0, y: 0, width: 1440, height: 900 } }),
      },
    },
    lib: {
      path: require("node:path"),
      process: { platform: "darwin", env: {} },
      selection,
      URL,
    },
  });

  shell.updateCompanionSnapshot(selection.LOCAL_KEY, {
    signedIn: true,
    bots: [{ id: "b1", name: "Neha", primary: true }],
    voice: { active: true, botId: "b1", phase: "listening", muted: false },
  });
  assert.deepEqual(trayUpdates.at(-1), { voiceCall: { active: true, botName: "Neha" } });

  // Once the Space view is destroyed, stopVoice syncs the tray indicator clear
  // instead of leaving Hang up stuck against a dead webContents.
  destroyed = true;
  assert.deepEqual(shell.handleCompanionAction({ type: "stopVoice" }), { ok: true });
  assert.deepEqual(trayUpdates.at(-1), { voiceCall: null });
  assert.deepEqual(sent, []);
});

function createPlatformOrbHarness(platform, options = {}) {
  const primaryWorkArea = options.primaryWorkArea ?? { x: 0, y: 0, width: 1440, height: 900 };
  const displays = options.displays ?? [
    { id: 1, bounds: primaryWorkArea, workArea: primaryWorkArea },
  ];
  let cursor = options.initialCursor ?? { x: 1360, y: 760 };
  /** @type {Array<{ opts: Record<string, unknown>, bounds: { x: number, y: number, width: number, height: number }, visible: boolean, focused: boolean, showCalls: number, showInactiveCalls: number, setBoundsCalls: number, moveTopCalls: number, opacity: number, ignoreMouse: boolean, emitBlurOnShow: boolean, events: Map<string, () => void>, wcEvents: Map<string, () => void> }>} */
  const windows = [];

  class PlatformWindow {
    constructor(opts) {
      this.opts = opts;
      this.bounds = { x: opts.x, y: opts.y, width: opts.width, height: opts.height };
      this.visible = false;
      this.focused = false;
      this.destroyed = false;
      this.showCalls = 0;
      this.showInactiveCalls = 0;
      this.setBoundsCalls = 0;
      this.moveTopCalls = 0;
      this.opacity = 1;
      this.ignoreMouse = false;
      this.emitBlurOnShow = false;
      this.events = new Map();
      this.wcEvents = new Map();
      this.webContents = {
        isDestroyed: () => this.destroyed,
        on: (ev, cb) => this.wcEvents.set(ev, cb),
        setWindowOpenHandler: () => {},
        send: () => {},
      };
      windows.push(this);
    }
    on(ev, cb) {
      this.events.set(ev, cb);
    }
    isDestroyed() {
      return this.destroyed;
    }
    isVisible() {
      return this.visible;
    }
    isFocused() {
      return this.focused;
    }
    getBounds() {
      return { ...this.bounds };
    }
    setBounds(next) {
      this.setBoundsCalls += 1;
      this.bounds = { ...next };
    }
    setAlwaysOnTop() {}
    setVisibleOnAllWorkspaces() {}
    setContentProtection() {}
    show() {
      this.showCalls += 1;
      this.visible = true;
      if (this.emitBlurOnShow) {
        this.focused = false;
        this.events.get("blur")?.();
      }
    }
    showInactive() {
      this.showInactiveCalls += 1;
      this.visible = true;
    }
    hide() {
      this.visible = false;
      this.focused = false;
    }
    setOpacity(next) {
      this.opacity = next;
    }
    setIgnoreMouseEvents(next) {
      this.ignoreMouse = next;
    }
    moveTop() {
      this.moveTopCalls += 1;
    }
    focus() {
      this.focused = true;
    }
    destroy() {
      this.destroyed = true;
      this.visible = false;
    }
    loadURL() {
      return Promise.resolve();
    }
  }

  let model = selection.setCompanion(selection.emptyModel(), { enabled: true });
  const ctx = {
    UI_SCHEME: "neha",
    LAUNCHER_KEY: "__launcher__",
    activeKey: selection.LOCAL_KEY,
    model,
    spaces: new Map([[selection.LOCAL_KEY, { key: selection.LOCAL_KEY, view: null }]]),
    quitting: false,
    effectiveLocale: () => "en-US",
    labelFor: () => "This computer",
    writeModel(next) {
      model = next;
      this.model = next;
    },
    installMenu() {},
    showMainWindow() {},
    log() {},
  };
  const shell = createCompanionShell({
    ctx,
    electron: {
      BrowserWindow: PlatformWindow,
      Menu: options.Menu ?? { buildFromTemplate: () => ({ popup() {} }) },
      globalShortcut: { register: () => true, unregister() {} },
      powerSaveBlocker: options.powerSaveBlocker,
      screen: {
        getPrimaryDisplay: () => displays[0],
        getAllDisplays: () => displays,
        getCursorScreenPoint: () => cursor,
        getDisplayNearestPoint: (pt) =>
          displays.find(
            (display) =>
              pt &&
              pt.x >= display.workArea.x &&
              pt.x < display.workArea.x + display.workArea.width &&
              pt.y >= display.workArea.y &&
              pt.y < display.workArea.y + display.workArea.height,
          ) ?? displays[0],
      },
    },
    lib: {
      path: require("node:path"),
      process: { platform, env: {} },
      selection,
      URL,
    },
  });
  return {
    shell,
    ctx,
    windows,
    getModel: () => model,
    setCursor: (next) => {
      cursor = next;
    },
  };
}

test("orb window uses focusable toolbar with showInactive on Windows and non-focusable acceptFirstMouse on macOS", () => {
  const winRuntime = createPlatformOrbHarness("win32");
  try {
    winRuntime.shell.syncCompanion();
    const winOrb = winRuntime.windows.at(-1);
    assert.equal(winOrb.opts.focusable, true);
    assert.equal(winOrb.opts.type, "toolbar");
    assert.equal(winOrb.opts.skipTaskbar, true);
    assert.equal(winOrb.opts.acceptFirstMouse, undefined);
    winOrb.wcEvents.get("did-finish-load")?.();
    assert.equal(winOrb.showInactiveCalls, 1);
    assert.equal(winOrb.showCalls, 0);
  } finally {
    winRuntime.shell.destroyCompanion();
  }

  const macRuntime = createPlatformOrbHarness("darwin");
  try {
    macRuntime.shell.syncCompanion();
    const macOrb = macRuntime.windows.at(-1);
    assert.equal(macOrb.opts.focusable, false);
    assert.equal(macOrb.opts.type, undefined);
    assert.equal(macOrb.opts.acceptFirstMouse, true);
  } finally {
    macRuntime.shell.destroyCompanion();
  }
});

test("cursor-anchored orb drag tracks cursor coordinates directly, snaps on drop, and resets grab on orb click", () => {
  const runtime = createPlatformOrbHarness("win32");
  try {
    runtime.shell.syncCompanion();
    const orb = runtime.windows.at(-1);
    const startBounds = orb.getBounds();

    // Dragging from the initial press point keeps the exact cursor grab offset.
    runtime.setCursor({ x: startBounds.x + 24, y: startBounds.y + 24 });
    assert.deepEqual(runtime.shell.handleCompanionAction({ type: "startOrbDrag" }), { ok: true });
    runtime.setCursor({ x: 420, y: 260 });
    runtime.shell.handleCompanionAction({ type: "moveOrb", dx: 0, dy: 0 });
    assert.deepEqual(orb.getBounds(), { x: 396, y: 236, width: 80, height: 80 });

    runtime.setCursor({ x: 34, y: 260 });
    const saved = runtime.shell.handleCompanionAction({ type: "saveOrbPosition", dx: 0, dy: 0 });
    assert.equal(saved.ok, true);
    assert.deepEqual(saved.position, { x: 8, y: 236 });
    assert.deepEqual(runtime.getModel().companion.orbPosition, { x: 8, y: 236 });

    // A plain click clears the grab anchor acquired on pointerdown so later dx/dy moves stay clean.
    runtime.setCursor({ x: 32, y: 260 });
    runtime.shell.handleCompanionAction({ type: "startOrbDrag" });
    runtime.shell.handleCompanionAction({ type: "toggleBarFromOrb" });
    runtime.setCursor({ x: 900, y: 500 });
    runtime.shell.handleCompanionAction({ type: "moveOrb", dx: 20, dy: 10 });
    assert.deepEqual(orb.getBounds(), { x: 28, y: 246, width: 80, height: 80 });
  } finally {
    runtime.shell.destroyCompanion();
  }
});

test("Windows guards open-time and orb blur races and raises an unfocused bar without teleporting across displays", (t) => {
  t.mock.timers.enable({ apis: ["Date"] });
  const display1 = {
    id: 1,
    bounds: { x: 0, y: 0, width: 1440, height: 900 },
    workArea: { x: 0, y: 0, width: 1440, height: 900 },
  };
  const display2 = {
    id: 2,
    bounds: { x: 1440, y: 0, width: 1440, height: 900 },
    workArea: { x: 1440, y: 0, width: 1440, height: 900 },
  };
  const runtime = createPlatformOrbHarness("win32", {
    displays: [display1, display2],
    initialCursor: { x: 300, y: 300 },
  });
  try {
    runtime.shell.syncCompanion();
    runtime.shell.openCompanionBar();
    const barWin = runtime.windows.at(-1);
    const display1Bounds = barWin.getBounds();

    // 1. Both synchronous blur during show() and async blur within BAR_OPEN_BLUR_GUARD_MS stay open.
    barWin.hide();
    barWin.emitBlurOnShow = true;
    runtime.shell.handleCompanionAction({ type: "toggleBarFromOrb" });
    assert.equal(barWin.visible, true);
    assert.equal(barWin.focused, true);

    barWin.emitBlurOnShow = false;
    t.mock.timers.tick(100);
    barWin.events.get("blur")?.();
    assert.equal(barWin.visible, true);

    // 2. Once past BAR_OPEN_BLUR_GUARD_MS, blur auto-dismisses and ORB_BLUR_GUARD_MS (350ms)
    // prevents clicking the orb from immediately bouncing the bar back open.
    t.mock.timers.tick(200);
    barWin.events.get("blur")?.();
    assert.equal(barWin.visible, false);

    t.mock.timers.tick(300);
    runtime.shell.handleCompanionAction({ type: "toggleBarFromOrb" });
    assert.equal(barWin.visible, false);

    t.mock.timers.tick(100);
    runtime.shell.handleCompanionAction({ type: "toggleBarFromOrb" });
    assert.equal(barWin.visible, true);

    // 3. Clicking the orb on Display 2 while an already-visible bar on Display 1 is unfocused
    // raises and focuses it in place without teleporting its bounds to Display 2.
    runtime.setCursor({ x: 2000, y: 400 });
    barWin.focused = false;
    const showsBefore = barWin.showCalls;
    const boundsBefore = barWin.setBoundsCalls;
    runtime.shell.handleCompanionAction({ type: "toggleBarFromOrb" });
    assert.equal(barWin.visible, true);
    assert.equal(barWin.focused, true);
    assert.equal(barWin.showCalls, showsBefore + 1);
    assert.equal(barWin.setBoundsCalls, boundsBefore);
    assert.deepEqual(barWin.getBounds(), display1Bounds);
  } finally {
    runtime.shell.destroyCompanion();
  }
});

test("Windows bar stays beneath focusable overlay only while dodging and re-raises on drag end", () => {
  const runtime = createPlatformOrbHarness("win32");
  try {
    runtime.shell.syncCompanion();
    runtime.shell.openCompanionBar({ startPicker: true });
    const barWin = runtime.windows.find((w) => w.bounds.width !== 80 && w.bounds.width < 1000);
    const overlayWin = runtime.windows.find((w) => w.bounds.width === 1440);
    assert.ok(barWin && overlayWin);

    // While not dodging, focusing the overlay re-raises barWindow above it.
    const topBeforeFocus = barWin.moveTopCalls;
    overlayWin.events.get("focus")?.();
    assert.equal(barWin.moveTopCalls, topBeforeFocus + 1);

    // While dodging during a drag, focusing the overlay does not re-raise barWindow.
    runtime.shell.handleCompanionAction({ type: "setPickerDragging", active: true });
    assert.equal(barWin.opacity, 0.18);
    assert.equal(barWin.ignoreMouse, true);
    const topDuringDrag = barWin.moveTopCalls;
    overlayWin.events.get("focus")?.();
    assert.equal(barWin.moveTopCalls, topDuringDrag);

    // Exiting drag dodge restores opacity, mouse events, and re-raises barWindow on top.
    runtime.shell.handleCompanionAction({ type: "setPickerDragging", active: false });
    assert.equal(barWin.opacity, 1);
    assert.equal(barWin.ignoreMouse, false);
    assert.equal(barWin.moveTopCalls, topDuringDrag + 1);
  } finally {
    runtime.shell.destroyCompanion();
  }
});

test("companion voice controls stay in the Bar while Neha is hidden and target the calling Space", () => {
  const sent = [];
  const localKey = selection.LOCAL_KEY;
  const hostedKey = "https://hosted.example";
  const makeSpaceView = (key) => ({
    webContents: {
      isDestroyed: () => false,
      send: (channel, payload) => sent.push({ key, channel, payload }),
    },
  });
  const localView = makeSpaceView(localKey);
  const hostedView = makeSpaceView(hostedKey);
  const menus = [];
  const runtime = createPlatformOrbHarness("darwin", {
    Menu: {
      buildFromTemplate: (template) => {
        menus.push(template);
        return { popup() {} };
      },
    },
  });
  const { shell, ctx } = runtime;
  ctx.spaces.get(localKey).view = localView;
  ctx.spaces.set(hostedKey, { key: hostedKey, view: hostedView });
  let mainShown = 0;
  ctx.showMainWindow = () => {
    mainShown += 1;
  };

  try {
    shell.updateCompanionSnapshot(localKey, {
      signedIn: true,
      bots: [{ id: "b1", name: "Neha", primary: true }],
    });
    shell.updateCompanionSnapshot(hostedKey, {
      signedIn: true,
      bots: [{ id: "b2", name: "Scout", primary: true }],
    });

    // The Bar owns the call: starting voice leaves it open and keeps the main
    // window hidden while the Space view receives the command.
    shell.openCompanionBar();
    const barWindow = runtime.windows.at(-1);
    assert.equal(barWindow.visible, true);
    sent.length = 0;
    assert.deepEqual(shell.handleCompanionAction({ type: "startVoice", botId: "b1" }), {
      ok: true,
    });
    assert.equal(mainShown, 0);
    assert.equal(barWindow.visible, true);
    assert.equal(shell.companionStateView().barVisible, true);
    assert.deepEqual(
      sent.map(({ key, channel, payload }) => ({ key, channel, payload })),
      [
        {
          key: localKey,
          channel: CHANNELS.companionCommand,
          payload: { type: "startVoice", botId: "b1" },
        },
      ],
    );

    // The Orb menu takes the same path: no main window, no closed Bar.
    sent.length = 0;
    shell.syncCompanion();
    shell.handleCompanionAction({ type: "openOrbMenu" });
    const voiceItem = menus.at(-1)?.find((item) => item.label === "Start Voice Chat");
    assert.ok(voiceItem);
    voiceItem.click();
    assert.equal(mainShown, 0);
    assert.equal(barWindow.visible, true);
    assert.deepEqual(
      sent.map(({ key, payload }) => ({ key, payload })),
      [{ key: localKey, payload: { type: "startVoice", botId: "b1" } }],
    );

    // A live call in the Bar's Space keeps the Bar open on blur so its mute and
    // hang-up controls stay reachable while the main window is hidden.
    shell.updateCompanionSnapshot(localKey, {
      signedIn: true,
      bots: [{ id: "b1", name: "Neha", primary: true }],
      voice: { active: true, botId: "b1", phase: "listening", muted: false },
    });
    barWindow.events.get("blur")?.();
    assert.equal(barWindow.visible, true);
    shell.updateCompanionSnapshot(localKey, {
      signedIn: true,
      bots: [{ id: "b1", name: "Neha", primary: true }],
      voice: { active: false, botId: null, phase: "idle", muted: false },
    });

    // Mute follows the Space holding the call, never the active Space (local).
    shell.updateCompanionSnapshot(hostedKey, {
      signedIn: true,
      bots: [{ id: "b2", name: "Scout", primary: true }],
      voice: {
        active: true,
        botId: "b2",
        phase: "listening",
        muted: false,
        canVoice: true,
        canDictate: true,
      },
    });
    // The call in the other Space still projects into the Bar, so a blur
    // cannot hide its mute/hang-up controls either.
    const crossSpaceVoice = shell.companionStateView().voice;
    assert.equal(crossSpaceVoice?.active, true);
    assert.equal(crossSpaceVoice?.spaceKey, hostedKey);
    assert.equal(crossSpaceVoice?.botName, "Scout");
    barWindow.events.get("blur")?.();
    assert.equal(barWindow.visible, true);
    sent.length = 0;
    assert.deepEqual(shell.handleCompanionAction({ type: "setVoiceMuted", muted: true }), {
      ok: true,
      muted: true,
    });
    assert.deepEqual(
      sent.map(({ key, payload }) => ({ key, payload })),
      [{ key: hostedKey, payload: { type: "setVoiceMuted", muted: true } }],
    );
    sent.length = 0;
    assert.deepEqual(shell.handleCompanionAction({ type: "setVoiceMuted", muted: false }), {
      ok: true,
      muted: false,
    });
    assert.deepEqual(
      sent.map(({ key, payload }) => ({ key, payload })),
      [{ key: hostedKey, payload: { type: "setVoiceMuted", muted: false } }],
    );

    // Hang up keeps routing to the calling Space as well.
    sent.length = 0;
    assert.deepEqual(shell.handleCompanionAction({ type: "stopVoice" }), { ok: true });
    assert.deepEqual(
      sent.map(({ key, payload }) => ({ key, payload })),
      [{ key: hostedKey, payload: { type: "stopVoice" } }],
    );

    // With no live call, mute is a no-op and never falls back to the active Space.
    shell.updateCompanionSnapshot(hostedKey, {
      signedIn: true,
      bots: [{ id: "b2", name: "Scout", primary: true }],
      voice: { active: false, botId: null, phase: "idle", muted: false },
    });
    sent.length = 0;
    assert.deepEqual(shell.handleCompanionAction({ type: "setVoiceMuted", muted: true }), {
      ok: false,
    });
    assert.deepEqual(shell.handleCompanionAction({ type: "setVoiceMuted", muted: "yes" }), {
      ok: false,
    });
    assert.deepEqual(sent, []);

    // When the active Space cannot receive the command, the Bar stays and
    // Neha opens so the User can start the call there.
    ctx.spaces.get(localKey).view = null;
    assert.deepEqual(shell.handleCompanionAction({ type: "startVoice", botId: "b1" }), {
      ok: false,
    });
    assert.equal(barWindow.visible, true);
    assert.equal(mainShown, 1);
    assert.deepEqual(sent, []);
  } finally {
    shell.destroyCompanion();
  }
});

test("companion clears ended voice ephemera on Bar close and stops another Space's live call before starting a new one", () => {
  const sent = [];
  const localKey = selection.LOCAL_KEY;
  const hostedKey = "https://hosted.example";
  const makeSpaceView = (key) => ({
    webContents: {
      isDestroyed: () => false,
      send: (channel, payload) => sent.push({ key, channel, payload }),
    },
  });
  const menus = [];
  const hookCalls = [];
  const powerCalls = [];
  let nextBlockerId = 51;
  const powerSaveBlocker = {
    start(type) {
      const id = nextBlockerId;
      nextBlockerId += 1;
      powerCalls.push(["start", type, id]);
      return id;
    },
    isStarted: () => true,
    stop(id) {
      powerCalls.push(["stop", id]);
    },
  };
  const runtime = createPlatformOrbHarness("darwin", {
    Menu: {
      buildFromTemplate: (template) => {
        menus.push(template);
        return { popup() {} };
      },
    },
    powerSaveBlocker,
  });
  const { shell, ctx } = runtime;
  ctx.spaces.get(localKey).view = makeSpaceView(localKey);
  ctx.spaces.set(hostedKey, { key: hostedKey, view: makeSpaceView(hostedKey) });
  ctx.setSpaceVoiceActive = (key, active) => {
    hookCalls.push([key, active]);
    return true;
  };
  let mainShown = 0;
  ctx.showMainWindow = () => {
    mainShown += 1;
  };

  try {
    // 1. Closing the Bar resets non-active "failed" and "closed" voice phases
    // to "idle" while preserving capabilities and leaving active calls alone.
    for (const endedPhase of ["failed", "closed"]) {
      shell.updateCompanionSnapshot(localKey, {
        signedIn: true,
        bots: [{ id: "b1", name: "Neha", primary: true }],
        voice: {
          active: false,
          botId: null,
          phase: endedPhase,
          muted: false,
          canVoice: true,
          canDictate: true,
        },
      });
      shell.openCompanionBar();
      assert.equal(shell.companionStateView().voice?.phase, endedPhase);
      shell.closeCompanionBar();
      assert.deepEqual(shell.companionStateView().voice, {
        active: false,
        botId: null,
        phase: "idle",
        muted: false,
        canVoice: true,
        canDictate: true,
      });
    }

    // Active voice calls stay active across closeCompanionBar.
    shell.updateCompanionSnapshot(localKey, {
      signedIn: true,
      bots: [{ id: "b1", name: "Neha", primary: true }],
      voice: {
        active: true,
        botId: "b1",
        phase: "listening",
        muted: false,
        canVoice: true,
        canDictate: true,
      },
    });
    shell.openCompanionBar();
    shell.closeCompanionBar();
    assert.equal(shell.companionStateView().voice?.active, true);
    assert.equal(shell.companionStateView().voice?.phase, "listening");
    assert.deepEqual(hookCalls, [[localKey, true]]);
    assert.deepEqual(powerCalls, [["start", "prevent-app-suspension", 51]]);

    // 2. Starting voice in Space B (hostedKey) stops a live call in Space A
    // (localKey) first and releases its background keep-alive, through both
    // the Bar action and the Orb context menu.
    shell.updateCompanionSnapshot(hostedKey, {
      signedIn: true,
      bots: [{ id: "b2", name: "Scout", primary: true }],
      voice: {
        active: false,
        botId: null,
        phase: "idle",
        muted: false,
        canVoice: true,
        canDictate: true,
      },
    });
    ctx.activeKey = hostedKey;
    sent.length = 0;
    assert.deepEqual(shell.handleCompanionAction({ type: "startVoice", botId: "b2" }), {
      ok: true,
    });
    assert.deepEqual(
      sent.map(({ key, payload }) => ({ key, payload })),
      [
        { key: localKey, payload: { type: "stopVoice" } },
        { key: hostedKey, payload: { type: "startVoice", botId: "b2" } },
      ],
    );
    assert.deepEqual(hookCalls, [
      [localKey, true],
      [localKey, false],
    ]);
    assert.deepEqual(powerCalls, [
      ["start", "prevent-app-suspension", 51],
      ["stop", 51],
    ]);

    sent.length = 0;
    shell.syncCompanion();
    shell.handleCompanionAction({ type: "openOrbMenu" });
    const voiceItem = menus.at(-1)?.find((item) => item.label === "Start Voice Chat");
    assert.ok(voiceItem);
    voiceItem.click();
    assert.deepEqual(
      sent.map(({ key, payload }) => ({ key, payload })),
      [
        { key: localKey, payload: { type: "stopVoice" } },
        { key: hostedKey, payload: { type: "startVoice", botId: "b2" } },
      ],
    );
    assert.deepEqual(hookCalls, [
      [localKey, true],
      [localKey, false],
    ]);
    assert.equal(powerCalls.length, 2);

    // 3. When the target Space B has a missing/dead view, starting voice fails
    // without killing the live call in Space A.
    ctx.spaces.get(hostedKey).view = null;
    sent.length = 0;
    assert.deepEqual(shell.handleCompanionAction({ type: "startVoice", botId: "b2" }), {
      ok: false,
    });
    assert.equal(mainShown, 1);
    assert.deepEqual(sent, []);
  } finally {
    shell.destroyCompanion();
  }
});

test("companion voice keep-alive follows live snapshots, restores throttling, and isolates its sleep blocker", () => {
  const localKey = selection.LOCAL_KEY;
  const hostedKey = "https://hosted.example";
  let localDestroyed = false;
  const hookCalls = [];
  const powerCalls = [];
  let nextBlockerId = 31;
  const powerSaveBlocker = {
    start(type) {
      const id = nextBlockerId;
      nextBlockerId += 1;
      powerCalls.push(["start", type, id]);
      return id;
    },
    isStarted: () => true,
    stop(id) {
      powerCalls.push(["stop", id]);
    },
  };
  const remoteBlockerCalls = [];
  const makeSpaceView = (isDestroyed) => ({
    webContents: { isDestroyed, send: () => {} },
  });
  const ctx = {
    UI_SCHEME: "neha",
    LAUNCHER_KEY: "launcher",
    activeKey: localKey,
    model: selection.emptyModel(),
    spaces: new Map([
      [localKey, { key: localKey, view: makeSpaceView(() => localDestroyed) }],
      [hostedKey, { key: hostedKey, view: makeSpaceView(() => false) }],
    ]),
    tray: { update() {} },
    quitting: false,
    effectiveLocale: () => "en-US",
    labelFor: () => "Space",
    writeModel(next) {
      this.model = next;
    },
    installMenu() {},
    showMainWindow() {},
    setSpaceVoiceActive: (key, active) => {
      hookCalls.push([key, active]);
      return true;
    },
    sleepBlocker: {
      apply: (...args) => remoteBlockerCalls.push(["apply", ...args]),
      release: () => remoteBlockerCalls.push(["release"]),
    },
    log() {},
  };
  const shell = createCompanionShell({
    ctx,
    electron: {
      BrowserWindow: class {},
      Menu: { buildFromTemplate: () => ({ popup() {} }) },
      globalShortcut: { register: () => true, unregister() {} },
      screen: {
        getPrimaryDisplay: () => ({ workArea: { x: 0, y: 0, width: 1440, height: 900 } }),
        getCursorScreenPoint: () => ({ x: 0, y: 0 }),
        getDisplayNearestPoint: () => ({ workArea: { x: 0, y: 0, width: 1440, height: 900 } }),
      },
      powerSaveBlocker,
    },
    lib: {
      path: require("node:path"),
      process: { platform: "darwin", env: {} },
      selection,
      URL,
    },
  });
  const bots = [
    { id: "b1", name: "Neha", primary: true },
    { id: "b2", name: "Scout", primary: true },
  ];
  const voice = (active) => ({
    active,
    botId: active ? "b1" : null,
    phase: active ? "listening" : "idle",
    muted: false,
    canVoice: true,
    canDictate: true,
  });

  try {
    // An idle snapshot changes nothing.
    shell.updateCompanionSnapshot(localKey, { signedIn: true, bots, voice: voice(false) });
    assert.deepEqual(hookCalls, []);
    assert.deepEqual(powerCalls, []);

    // One live call relaxes its Space view once and starts the voice blocker.
    shell.updateCompanionSnapshot(localKey, { signedIn: true, bots, voice: voice(true) });
    assert.deepEqual(hookCalls, [[localKey, true]]);
    assert.deepEqual(powerCalls, [["start", "prevent-app-suspension", 31]]);
    assert.deepEqual(remoteBlockerCalls, []);

    // Repeated snapshots are no-ops.
    shell.updateCompanionSnapshot(localKey, { signedIn: true, bots, voice: voice(true) });
    assert.deepEqual(hookCalls, [[localKey, true]]);

    // A call reported from another Space preempts the first: its view is
    // restored immediately while the single sleep blocker stays held.
    shell.updateCompanionSnapshot(hostedKey, { signedIn: true, bots, voice: voice(true) });
    assert.deepEqual(hookCalls, [
      [localKey, true],
      [localKey, false],
      [hostedKey, true],
    ]);
    assert.equal(powerCalls.length, 1);

    // The preempted Space's late inactive snapshot is a no-op, and ending the
    // owning call restores its view and releases the blocker.
    shell.updateCompanionSnapshot(localKey, { signedIn: true, bots, voice: voice(false) });
    assert.equal(hookCalls.length, 3);
    assert.equal(powerCalls.length, 1);
    shell.updateCompanionSnapshot(hostedKey, { signedIn: true, bots, voice: voice(false) });
    assert.deepEqual(hookCalls.at(-1), [hostedKey, false]);
    assert.deepEqual(powerCalls.at(-1), ["stop", 31]);
    const settledHookCalls = hookCalls.length;
    const settledPowerCalls = powerCalls.length;
    shell.updateCompanionSnapshot(hostedKey, { signedIn: true, bots, voice: voice(false) });
    assert.equal(hookCalls.length, settledHookCalls);
    assert.equal(powerCalls.length, settledPowerCalls);

    // Signing out drops live voice even if the page still reports it.
    shell.updateCompanionSnapshot(localKey, { signedIn: true, bots, voice: voice(true) });
    assert.deepEqual(hookCalls.at(-1), [localKey, true]);
    shell.updateCompanionSnapshot(localKey, {
      signedIn: false,
      bots,
      voice: voice(true),
    });
    assert.deepEqual(hookCalls.at(-1), [localKey, false]);
    assert.deepEqual(powerCalls.at(-1), ["stop", 32]);

    // A destroyed view releases its keep-alive even before a new snapshot.
    shell.updateCompanionSnapshot(localKey, { signedIn: true, bots, voice: voice(true) });
    assert.deepEqual(hookCalls.at(-1), [localKey, true]);
    localDestroyed = true;
    shell.updateCompanionSnapshot(localKey, { signedIn: true, bots, voice: voice(true) });
    assert.deepEqual(hookCalls.at(-1), [localKey, false]);
    assert.deepEqual(powerCalls.at(-1), ["stop", 33]);
    localDestroyed = false;

    // Forgetting a snapshot (navigation, removal) releases the call as well.
    shell.updateCompanionSnapshot(localKey, { signedIn: true, bots, voice: voice(true) });
    assert.deepEqual(hookCalls.at(-1), [localKey, true]);
    shell.forgetCompanionSnapshot(localKey);
    assert.deepEqual(hookCalls.at(-1), [localKey, false]);
    assert.deepEqual(powerCalls.at(-1), ["stop", 34]);

    // Teardown restores throttling, releases the voice blocker, and is
    // idempotent; Remote Access's blocker is never touched.
    shell.updateCompanionSnapshot(hostedKey, { signedIn: true, bots, voice: voice(true) });
    assert.deepEqual(hookCalls.at(-1), [hostedKey, true]);
    shell.destroyCompanion();
    assert.deepEqual(hookCalls.at(-1), [hostedKey, false]);
    assert.deepEqual(powerCalls.at(-1), ["stop", 35]);
    const finalHookCalls = hookCalls.length;
    const finalPowerCalls = powerCalls.length;
    shell.destroyCompanion();
    assert.equal(hookCalls.length, finalHookCalls);
    assert.equal(powerCalls.length, finalPowerCalls);
    assert.deepEqual(remoteBlockerCalls, []);
  } finally {
    shell.destroyCompanion();
  }
});

test("starting a voice call retires bar dictation before the start command", () => {
  const localKey = selection.LOCAL_KEY;
  const events = [];
  const localView = {
    webContents: {
      isDestroyed: () => false,
      send: (channel, payload) => events.push({ target: "space", channel, payload }),
    },
  };
  const runtime = createPlatformOrbHarness("darwin", {});
  const { shell, ctx } = runtime;
  ctx.spaces.get(localKey).view = localView;
  ctx.showMainWindow = () => {};
  try {
    shell.updateCompanionSnapshot(localKey, {
      signedIn: true,
      bots: [{ id: "b1", name: "Neha", primary: true }],
    });
    shell.openCompanionBar();
    const bar = runtime.windows.at(-1);
    bar.webContents.send = (channel, payload) => events.push({ target: "bar", channel, payload });
    shell.handleCompanionAction({ type: "setBarDictating", active: true });
    const before = shell.companionStateView().barDictationCancelSeq;
    events.length = 0;
    assert.deepEqual(shell.handleCompanionAction({ type: "startVoice", botId: "b1" }), {
      ok: true,
    });
    const seq = shell.companionStateView().barDictationCancelSeq;
    assert.ok(seq > before, "the cancel sequence advances on every call start");
    const barIndex = events.findIndex(
      (event) =>
        event.target === "bar" &&
        event.channel === CHANNELS.companionChanged &&
        event.payload.barDictationCancelSeq === seq,
    );
    const startIndex = events.findIndex(
      (event) =>
        event.target === "space" &&
        event.channel === CHANNELS.companionCommand &&
        event.payload.type === "startVoice",
    );
    assert.ok(
      barIndex >= 0 && startIndex >= 0 && barIndex < startIndex,
      `the Bar receives the cancel signal before the Space starts: ${JSON.stringify(events)}`,
    );
  } finally {
    shell.destroyCompanion();
  }
});

test("a renderer start intent takes ownership even when its old active snapshot is still stored", () => {
  const sent = [];
  const localKey = selection.LOCAL_KEY;
  const hostedKey = "https://hosted.example";
  const makeView = (key) => ({
    webContents: {
      isDestroyed: () => false,
      send: (channel, payload) => sent.push({ key, channel, payload }),
    },
  });
  const runtime = createPlatformOrbHarness("darwin", {});
  const { shell, ctx } = runtime;
  ctx.spaces.get(localKey).view = makeView(localKey);
  ctx.spaces.set(hostedKey, { key: hostedKey, view: makeView(hostedKey) });
  ctx.showMainWindow = () => {};
  try {
    shell.updateCompanionSnapshot(localKey, {
      signedIn: true,
      bots: [{ id: "b1", name: "Neha", primary: true }],
      voice: { active: true, botId: "b1", phase: "listening", muted: false },
    });
    // The hosted call took the owner while the local Space's previous active
    // snapshot was still stored.
    shell.updateCompanionSnapshot(hostedKey, {
      signedIn: true,
      bots: [{ id: "b2", name: "Scout", primary: true }],
      voice: { active: true, botId: "b2", phase: "listening", muted: false },
    });
    assert.equal(shell.companionStateView().voice?.spaceKey, hostedKey);
    sent.length = 0;

    shell.updateCompanionSnapshot(localKey, {
      signedIn: true,
      bots: [{ id: "b1", name: "Neha", primary: true }],
      voiceStart: true,
      voice: { active: true, botId: "b1", phase: "starting", muted: false },
    });
    assert.equal(shell.companionStateView().voice?.spaceKey, localKey);
    assert.deepEqual(
      sent.map(({ key, payload }) => ({ key, payload })),
      [{ key: hostedKey, payload: { type: "stopVoice" } }],
      "the previous owner is stopped before the new Space starts",
    );
  } finally {
    shell.destroyCompanion();
  }
});
