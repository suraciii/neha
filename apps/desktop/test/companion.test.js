const assert = require("node:assert/strict");
const { test } = require("node:test");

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

  // Once re-enabled, orb + Quick Ask bar + Point-and-Chat overlay are created and locked.
  shell.setCompanionSettings({ enabled: true });
  shell.openCompanionBar();
  assert.equal(createdWindows.length, 3);
  assert.equal(createdWindows[1].visible, true);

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
