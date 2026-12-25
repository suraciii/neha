// The language and time-zone preferences the trusted pages and every Space
// share: cold-start detection, the persisted file, the broadcast boundary, and
// the main-frame-only authorization.
const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");

const { CHANNELS } = require("../src/ipc-channels");
const { createRecordingTray, createTestShell } = require("./support/shell-harness");

function register(main) {
  main.ctx.registerIpc();
  return main.ipc;
}

/**
 * A page the shell itself created, plus the events it received.
 *
 * The returned object is already an IPC event: `sender` is the webContents and
 * `senderFrame` is its main frame.
 */
function page(sent, bucket, processId, routingId, url) {
  const frame = { url, processId, routingId, isDestroyed: () => false };
  const contents = {
    isDestroyed: () => false,
    send: (...args) => sent[bucket].push(args),
    mainFrame: frame,
  };
  return { sender: contents, senderFrame: frame };
}

/** Registers the launcher, picker, root, and one live Space view. */
function wire(main) {
  const sent = { launcher: [], picker: [], root: [], space: [] };
  const launcher = page(sent, "launcher", 41, 1, "neha://ui/desktop.html");
  const picker = page(sent, "picker", 42, 2, "neha://ui/spaces.html");
  const root = page(sent, "root", 43, 3, "https://example.com/");
  const space = page(sent, "space", 44, 4, "http://neha-abc.localhost:7337/");
  main.ctx.launcherView = { webContents: launcher.sender };
  main.ctx.pickerView = { webContents: picker.sender };
  main.ctx.rootView = { webContents: root.sender };
  main.ctx.spaces.set("local", {
    key: "local",
    view: { webContents: space.sender },
    waiting: 0,
    online: true,
  });
  return { sent, launcher, picker, root, space };
}

/** Stubs Electron's OS language readers so a case never depends on the host locale or zone. */
function stubSystemLanguage(main, preferred = ["en-US"], fallback = "en-US") {
  main.electron.app.getPreferredSystemLanguages = () => preferred;
  main.electron.app.getLocale = () => fallback;
}

/** The preference broadcasts one view received. */
function preferenceEvents(list) {
  return list.filter(([channel]) => channel === CHANNELS.preferencesChanged);
}

function savedFile(main) {
  const file = path.join(main.home, "desktop-space.json");
  return fs.existsSync(file) ? JSON.parse(fs.readFileSync(file, "utf8")) : {};
}

/** The first menu item with this label, at any depth. */
function menuItem(menu, label) {
  for (const item of menu) {
    if (item.label === label) return item;
    if (Array.isArray(item.submenu)) {
      const found = menuItem(item.submenu, label);
      if (found) return found;
    }
  }
  return null;
}

test("a cold start reads the system language list before app.getLocale()", (t) => {
  const preferred = createTestShell(t);
  const first = register(preferred);
  const firstPages = wire(preferred);
  stubSystemLanguage(preferred, ["fr-FR", "zh-Hans-CN"], "en-US");
  const zh = first.get(CHANNELS.getPreferences)(firstPages.launcher);
  assert.deepEqual(Object.keys(zh).sort(), [
    "locale",
    "systemLocale",
    "systemTimeZone",
    "theme",
    "timeZone",
  ]);
  assert.equal(zh.locale, null, "nothing is saved yet, so the shell follows the system");
  assert.equal(zh.timeZone, null);
  assert.equal(zh.theme, "system");
  assert.equal(zh.systemLocale, "zh-CN", "the first supported entry in the list wins");
  assert.ok(zh.systemTimeZone === null || typeof zh.systemTimeZone === "string");

  // The order of the list decides, not the fallback locale.
  const ordered = createTestShell(t);
  const second = register(ordered);
  const secondPages = wire(ordered);
  stubSystemLanguage(ordered, ["en-US", "zh-CN"], "zh-Hans-CN");
  assert.equal(second.get(CHANNELS.getPreferences)(secondPages.launcher).systemLocale, "en-US");

  // A missing or throwing preferred list falls back to app.getLocale().
  const fallback = createTestShell(t);
  const third = register(fallback);
  const thirdPages = wire(fallback);
  fallback.electron.app.getPreferredSystemLanguages = () => {
    throw new Error("not ready");
  };
  fallback.electron.app.getLocale = () => "zh-Hans-CN";
  assert.equal(third.get(CHANNELS.getPreferences)(thirdPages.launcher).systemLocale, "zh-CN");
});

test("a neutral OS language uses a Chinese time zone while an explicit en-* stays English", (t) => {
  const main = createTestShell(t);
  const handlers = register(main);
  const pages = wire(main);
  // The pure locale module reads the host's Intl; stand in for the device zone.
  const OriginalDateTimeFormat = Intl.DateTimeFormat;
  let zone = "Asia/Shanghai";
  class HostDateTimeFormat extends OriginalDateTimeFormat {
    constructor(locale, options) {
      if (locale === undefined && options === undefined) {
        super("en-US", { timeZone: zone });
      } else {
        super(locale, options);
      }
    }
  }
  Object.defineProperty(Intl, "DateTimeFormat", {
    configurable: true,
    writable: true,
    value: HostDateTimeFormat,
  });
  try {
    stubSystemLanguage(main, ["C"], "POSIX");
    const chinese = handlers.get(CHANNELS.getPreferences)(pages.launcher);
    assert.equal(chinese.systemLocale, "zh-CN");
    assert.equal(chinese.systemTimeZone, "Asia/Shanghai");

    // An explicit English preference still wins inside the same Chinese zone.
    main.electron.app.getPreferredSystemLanguages = () => ["en-GB"];
    const english = handlers.get(CHANNELS.getPreferences)(pages.launcher);
    assert.equal(english.systemLocale, "en-US");
    assert.equal(english.systemTimeZone, "Asia/Shanghai");

    // A neutral list in a non-Chinese zone still falls back to English.
    zone = "America/New_York";
    main.electron.app.getPreferredSystemLanguages = () => ["POSIX"];
    const neutral = handlers.get(CHANNELS.getPreferences)(pages.launcher);
    assert.equal(neutral.systemLocale, "en-US");
    assert.equal(neutral.systemTimeZone, "America/New_York");
  } finally {
    Object.defineProperty(Intl, "DateTimeFormat", {
      configurable: true,
      writable: true,
      value: OriginalDateTimeFormat,
    });
  }
});

test("setLocale and setTimeZone persist and broadcast to every view but the root", (t) => {
  const main = createTestShell(t);
  stubSystemLanguage(main);
  const handlers = register(main);
  const pages = wire(main);

  assert.deepEqual(handlers.get(CHANNELS.setLocale)(pages.launcher, "zh-CN"), {
    ok: true,
    locale: "zh-CN",
  });
  assert.equal(savedFile(main).locale, "zh-CN");

  // Both trusted pages and the live Space hear the same payload once.
  const viewKeys = Object.keys(handlers.get(CHANNELS.getPreferences)(pages.launcher)).sort();
  for (const list of [pages.sent.launcher, pages.sent.picker, pages.sent.space]) {
    const preferences = preferenceEvents(list);
    assert.equal(preferences.length, 1);
    const payload = preferences[0][1];
    assert.deepEqual(Object.keys(payload).sort(), viewKeys, "the broadcast has the read shape");
    assert.equal(payload.locale, "zh-CN");
    assert.equal(payload.timeZone, null);
    assert.equal(payload.systemLocale, "en-US");
  }
  assert.deepEqual(pages.sent.root, [], "the deployment-root view has no bridge");

  const timeZones = handlers.get(CHANNELS.setTimeZone)(pages.space, "asia/shanghai");
  assert.equal(timeZones.ok, true);
  assert.equal(timeZones.timeZone, "Asia/Shanghai", "the saved name is canonical");
  assert.ok(timeZones.systemTimeZone === null || typeof timeZones.systemTimeZone === "string");
  const saved = savedFile(main);
  assert.equal(saved.version, 3);
  assert.equal(saved.locale, "zh-CN");
  assert.equal(saved.timeZone, "Asia/Shanghai");

  assert.deepEqual(handlers.get(CHANNELS.setTheme)(pages.space, "dark"), {
    ok: true,
    theme: "dark",
  });
  assert.equal(savedFile(main).theme, "dark");
  assert.equal(preferenceEvents(pages.sent.launcher).at(-1)[1].theme, "dark");
  assert.equal(preferenceEvents(pages.sent.picker).at(-1)[1].theme, "dark");
  assert.equal(preferenceEvents(pages.sent.space).at(-1)[1].theme, "dark");

  // Selecting "follow the system" clears all three keys from the file again.
  assert.equal(handlers.get(CHANNELS.setLocale)(pages.space, null).ok, true);
  assert.equal(handlers.get(CHANNELS.setTimeZone)(pages.space, null).ok, true);
  assert.deepEqual(handlers.get(CHANNELS.setTheme)(pages.space, "system"), {
    ok: true,
    theme: "system",
  });
  const cleared = savedFile(main);
  assert.equal("locale" in cleared, false);
  assert.equal("timeZone" in cleared, false);
  assert.equal("theme" in cleared, false);
});

test("saved preferences survive a restart on a new Local Space port", (t) => {
  const first = createTestShell(t);
  const firstHandlers = register(first);
  const firstPages = wire(first);
  firstHandlers.get(CHANNELS.setLocale)(firstPages.launcher, "zh-CN");
  firstHandlers.get(CHANNELS.setTimeZone)(firstPages.launcher, "Europe/Kyiv");
  firstHandlers.get(CHANNELS.setTheme)(firstPages.launcher, "dark");
  const persisted = fs.readFileSync(path.join(first.home, "desktop-space.json"), "utf8");

  // A new launch keeps <userData> and gets a new random port, so its page
  // origin differs while the saved file is the same.
  const second = createTestShell(t);
  stubSystemLanguage(second);
  fs.writeFileSync(path.join(second.home, "desktop-space.json"), persisted);
  second.ctx.model = second.ctx.readModel();
  const secondHandlers = register(second);
  const secondPages = wire(second);
  const preferences = secondHandlers.get(CHANNELS.getPreferences)(secondPages.space);
  assert.equal(preferences.locale, "zh-CN");
  assert.equal(preferences.timeZone, "Europe/Kyiv");
  assert.equal(preferences.theme, "dark");
  assert.equal(preferences.systemLocale, "en-US");
});

test("preference handlers refuse anything but a trusted page or a Space main frame", (t) => {
  const main = createTestShell(t);
  const handlers = register(main);
  const pages = wire(main);
  const get = handlers.get(CHANNELS.getPreferences);
  const setLocale = handlers.get(CHANNELS.setLocale);
  const setTimeZone = handlers.get(CHANNELS.setTimeZone);
  const setTheme = handlers.get(CHANNELS.setTheme);
  const file = path.join(main.home, "desktop-space.json");

  // A Space view whose webContents has no mainFrame is still one of ours.
  const frameOnly = {
    url: "http://neha-abc.localhost:7337/",
    processId: 45,
    routingId: 5,
    isDestroyed: () => false,
  };
  const frameless = { isDestroyed: () => false, send: () => {} };
  main.ctx.spaces.set("other", {
    key: "other",
    view: { webContents: frameless },
    waiting: 0,
    online: true,
  });

  const subframe = {
    ...pages.space.senderFrame,
    routingId: pages.space.senderFrame.routingId + 1,
  };
  const destroyed = { ...pages.launcher.senderFrame, isDestroyed: () => true };
  const cases = [
    ["the deployment-root view", pages.root],
    ["an unknown sender", { sender: { isDestroyed: () => false } }],
    ["a trusted page without a frame", { sender: pages.launcher.sender }],
    ["a Space view without a mainFrame", { sender: frameless, senderFrame: frameOnly }],
    ["a Space subframe", { sender: pages.space.sender, senderFrame: subframe }],
    ["a destroyed frame", { sender: pages.launcher.sender, senderFrame: destroyed }],
  ];
  // Seed the file through an authorized channel, so a refused call has saved
  // bytes it must leave untouched.
  assert.deepEqual(setLocale(pages.launcher, "zh-CN"), {
    ok: true,
    locale: "zh-CN",
  });
  const before = fs.readFileSync(file, "utf8");
  for (const [name, event] of cases) {
    assert.equal(get(event), null, name);
    assert.deepEqual(setLocale(event, "en-US"), { ok: false }, name);
    assert.deepEqual(setTimeZone(event, "UTC"), { ok: false }, name);
    assert.deepEqual(setTheme(event, "dark"), { ok: false }, name);
  }
  assert.equal(fs.readFileSync(file, "utf8"), before, "no refused call changes desktop-space.json");

  // An authorized sender still cannot save a value the Space could not use.
  assert.deepEqual(setLocale(pages.space, "fr-FR"), { ok: false });
  assert.deepEqual(setLocale(pages.space, 42), { ok: false });
  for (const invalid of ["+08:00", "-05:00", "SystemV/EST5", "Not/A_Zone", "", 42]) {
    assert.deepEqual(setTimeZone(pages.space, invalid), { ok: false }, String(invalid));
  }
  for (const invalid of ["auto", "blue", "", 42]) {
    assert.deepEqual(setTheme(pages.space, invalid), { ok: false }, String(invalid));
  }
  assert.equal(fs.readFileSync(file, "utf8"), before, "invalid values write nothing either");
});

test("a window focus re-reads the system language and refreshes the native surface", async (t) => {
  const { trays, Tray: RecordingTray } = createRecordingTray();
  class FakeWindow extends EventEmitter {
    constructor() {
      super();
      this.contentView = { addChildView() {}, removeChildView() {} };
    }
    setTitle(value) {
      this.title = value;
    }
    isDestroyed() {
      return false;
    }
    show() {}
    hide() {}
    focus() {}
    isMinimized() {
      return false;
    }
  }
  let ready;
  let languages = ["zh-Hans-CN"];
  const main = createTestShell(t, {
    BrowserWindow: FakeWindow,
    Tray: RecordingTray,
    platform: "win32",
    onReady: (callback) => {
      ready = callback;
    },
    lib: {
      updater: {
        createDesktopUpdater: () => ({
          subscribe() {},
          start() {},
          stop() {},
          getState: () => null,
        }),
      },
    },
  });
  const realCreateWindow = main.ctx.createWindow;
  main.electron.app.getPreferredSystemLanguages = () => languages;
  main.ctx.installUiProtocol = () => {};
  main.ctx.createWindow = () => {};
  main.ctx.openSavedSpace = async () => {};

  await ready();
  assert.equal(main.ctx.lastSystemLocale, "zh-CN");
  assert.equal(trays[0].tooltip, "Neha — 本地电脑：离线");
  assert.ok(menuItem(main.menu(), "打开日志文件夹"), "the menu starts in Chinese");

  const handlers = main.ipc;
  const pages = wire(main);
  // The real window module registers the focus handler on the real ctx.
  realCreateWindow();

  // The operating system switched its language while Neha was in the
  // background; coming back to the window redraws every native surface.
  languages = ["en-US"];
  main.ctx.mainWindow.emit("focus");
  assert.equal(main.ctx.lastSystemLocale, "en-US");
  assert.equal(trays[0].tooltip, "Neha — Local Computer: Offline");
  assert.ok(menuItem(main.menu(), "Open Logs Folder"), "the native menu is rebuilt");
  const follow = preferenceEvents(pages.sent.launcher).at(-1)[1];
  assert.equal(follow.systemLocale, "en-US");
  assert.equal(follow.locale, null, "with no saved choice the page follows the system");
  assert.equal(preferenceEvents(pages.sent.space).length, 1);

  // An explicit choice stays pinned; only the reported system value moves.
  handlers.get(CHANNELS.setLocale)(pages.launcher, "en-US");
  languages = ["zh-Hans-CN"];
  main.ctx.mainWindow.emit("focus");
  const pinned = preferenceEvents(pages.sent.launcher).at(-1)[1];
  assert.equal(pinned.systemLocale, "zh-CN");
  assert.equal(pinned.locale, "en-US");
  assert.ok(menuItem(main.menu(), "Open Logs Folder"), "the pinned language wins");

  // An unchanged system language does not rebuild or broadcast again.
  const counts = ["launcher", "picker", "space"].map(
    (bucket) => preferenceEvents(pages.sent[bucket]).length,
  );
  main.ctx.mainWindow.emit("focus");
  assert.deepEqual(
    ["launcher", "picker", "space"].map((bucket) => preferenceEvents(pages.sent[bucket]).length),
    counts,
  );

  // A closed window is recreated; the recreated one refreshes as well.
  languages = ["en-US"];
  main.ctx.mainWindow = null;
  realCreateWindow();
  main.ctx.mainWindow.emit("focus");
  assert.equal(main.ctx.lastSystemLocale, "en-US");
  const recreated = preferenceEvents(pages.sent.launcher).at(-1)[1];
  assert.equal(recreated.systemLocale, "en-US");
  assert.equal(recreated.locale, "en-US");
});

test("a disk failure is a refusal, not an uncaught IPC rejection", (t) => {
  const main = createTestShell(t);
  const handlers = register(main);
  const pages = wire(main);
  main.ctx.writeModel = () => {
    throw new Error("disk full");
  };

  assert.deepEqual(handlers.get(CHANNELS.setLocale)(pages.launcher, "zh-CN"), { ok: false });
  assert.deepEqual(handlers.get(CHANNELS.setTimeZone)(pages.launcher, "Asia/Shanghai"), {
    ok: false,
  });
  assert.deepEqual(handlers.get(CHANNELS.setTheme)(pages.launcher, "dark"), { ok: false });
  assert.equal(main.ctx.model.locale, null);
  assert.equal(main.ctx.model.timeZone, null);
  assert.equal(main.ctx.model.theme, null);
  assert.equal(fs.existsSync(path.join(main.home, "desktop-space.json")), false);
});

test("an old Space's initial sync never overrides a saved language", (t) => {
  const main = createTestShell(t);
  const handlers = register(main);
  const pages = wire(main);
  handlers.get(CHANNELS.setLocale)(pages.launcher, "zh-CN");

  assert.deepEqual(handlers.get(CHANNELS.setLocale)(pages.space, "en-US", { initial: true }), {
    ok: true,
    locale: "zh-CN",
  });
  assert.equal(savedFile(main).locale, "zh-CN");
  assert.deepEqual(handlers.get(CHANNELS.setLocale)(pages.space, null, { initial: true }), {
    ok: true,
    locale: "zh-CN",
  });
  assert.equal(savedFile(main).locale, "zh-CN");

  // With no saved choice yet, the same legacy sync may establish the language.
  const fresh = createTestShell(t);
  const freshHandlers = register(fresh);
  const freshPages = wire(fresh);
  assert.deepEqual(
    freshHandlers.get(CHANNELS.setLocale)(freshPages.space, "zh-CN", { initial: true }),
    { ok: true, locale: "zh-CN" },
  );
  assert.equal(savedFile(fresh).locale, "zh-CN");
});

test("native update prompts follow the effective language", async (t) => {
  const main = createTestShell(t);
  main.electron.app.getPreferredSystemLanguages = () => ["zh-Hans-CN"];

  main.ctx.desktopUpdater = {
    check: async () => ({
      ok: false,
      supported: false,
      reason: "development",
      message: "This is a development build. Automatic updates are unavailable.",
    }),
    getState: () => ({ availableVersion: "2026.12.0-beta.1" }),
    dismiss: () => {},
    openReleaseNotes: async () => {},
  };
  await main.ctx.checkForUpdateFromMenu();
  const unsupported = main.dialogs.at(-1);
  assert.deepEqual(unsupported.buttons, ["取消", "查看发布页"]);
  assert.equal(unsupported.noLink, true);
  assert.equal(unsupported.defaultId, 0);
  assert.equal(unsupported.cancelId, 0);
  assert.equal(unsupported.message, "这是开发版，无法使用自动更新。");
  assert.equal(unsupported.detail, "Neha 的正式版本发布在 GitHub 上。");

  main.ctx.desktopUpdater = { check: async () => ({ ok: true, status: "upToDate" }) };
  await main.ctx.checkForUpdateFromMenu();
  assert.equal(main.dialogs.at(-1).message, "Neha 已是最新版本。");
  assert.deepEqual(main.dialogs.at(-1).buttons, ["好"]);
  assert.equal(main.dialogs.at(-1).noLink, true);

  main.ctx.desktopUpdater = {
    check: async () => ({ ok: true, status: "available" }),
    getState: () => ({ availableVersion: "2026.12.0-beta.1" }),
    download: async () => ({ ok: true }),
    dismiss: () => {},
  };
  main.setDialogResponse(0);
  await main.ctx.checkForUpdateFromMenu();
  const available = main.dialogs.at(-1);
  assert.deepEqual(available.buttons, ["暂不更新", "下载更新"]);
  assert.equal(available.noLink, true);
  assert.equal(available.cancelId, 0);
  assert.equal(available.defaultId, 1);

  main.ctx.desktopUpdater = {
    install: async () => ({ ok: false, confirmationRequired: true }),
    getState: () => ({ availableVersion: "2026.12.0-beta.1" }),
  };
  main.setDialogResponse(0);
  await main.ctx.installUpdateFromMenu();
  const confirm = main.dialogs.at(-1);
  assert.deepEqual(confirm.buttons, ["取消", "重启并更新"]);
  assert.equal(confirm.noLink, true);
  assert.equal(confirm.message, "重启 Neha 以安装 v2026.12.0-beta.1？");
  assert.equal(confirm.detail, "本地 Space 和本地电脑将临时停止。");
});
