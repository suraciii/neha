// The language and time-zone preferences the trusted pages and every Space
// share: cold-start detection, the persisted file, the broadcast boundary, and
// the main-frame-only authorization.
const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");
const vm = require("node:vm");

const { CHANNELS } = require("../src/ipc-channels");
const createWindows = require("../src/windows");
const { loadMain } = require("./support/main-harness");

/** A VM-realm object as a plain host-realm value for deepEqual. */
function plain(value) {
  return JSON.parse(JSON.stringify(value));
}

function register(main) {
  vm.runInContext("registerIpc()", main.context);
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
  main.context.__launcherPage = launcher.sender;
  main.context.__pickerPage = picker.sender;
  main.context.__rootPage = root.sender;
  main.context.__spacePage = space.sender;
  vm.runInContext(
    `
      launcherView = { webContents: __launcherPage };
      pickerView = { webContents: __pickerPage };
      rootView = { webContents: __rootPage };
      spaces.set("local", {
        key: "local",
        view: { webContents: __spacePage },
        waiting: 0,
        online: true,
      });
    `,
    main.context,
  );
  return { sent, launcher, picker, root, space };
}

/** Stubs Electron's OS language readers so a case never depends on the host locale or zone. */
function stubSystemLanguage(main, preferred = ["en-US"], fallback = "en-US") {
  vm.runInContext(
    `
      app.getPreferredSystemLanguages = () => ${JSON.stringify(preferred)};
      app.getLocale = () => ${JSON.stringify(fallback)};
    `,
    main.context,
  );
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
  const preferred = loadMain(t);
  const first = register(preferred);
  const firstPages = wire(preferred);
  vm.runInContext(
    `
      app.getPreferredSystemLanguages = () => ["fr-FR", "zh-Hans-CN"];
      app.getLocale = () => "en-US";
    `,
    preferred.context,
  );
  const zh = plain(first.get(CHANNELS.getPreferences)(firstPages.launcher));
  assert.deepEqual(Object.keys(zh).sort(), [
    "locale",
    "systemLocale",
    "systemTimeZone",
    "timeZone",
  ]);
  assert.equal(zh.locale, null, "nothing is saved yet, so the shell follows the system");
  assert.equal(zh.timeZone, null);
  assert.equal(zh.systemLocale, "zh-CN", "the first supported entry in the list wins");
  assert.ok(zh.systemTimeZone === null || typeof zh.systemTimeZone === "string");

  // The order of the list decides, not the fallback locale.
  const ordered = loadMain(t);
  const second = register(ordered);
  const secondPages = wire(ordered);
  vm.runInContext(
    `
      app.getPreferredSystemLanguages = () => ["en-US", "zh-CN"];
      app.getLocale = () => "zh-Hans-CN";
    `,
    ordered.context,
  );
  assert.equal(
    plain(second.get(CHANNELS.getPreferences)(secondPages.launcher)).systemLocale,
    "en-US",
  );

  // A missing or throwing preferred list falls back to app.getLocale().
  const fallback = loadMain(t);
  const third = register(fallback);
  const thirdPages = wire(fallback);
  vm.runInContext(
    `
      app.getPreferredSystemLanguages = () => {
        throw new Error("not ready");
      };
      app.getLocale = () => "zh-Hans-CN";
    `,
    fallback.context,
  );
  assert.equal(
    plain(third.get(CHANNELS.getPreferences)(thirdPages.launcher)).systemLocale,
    "zh-CN",
  );
});

test("a neutral OS language uses a Chinese time zone while an explicit en-* stays English", (t) => {
  const main = loadMain(t);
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
    vm.runInContext(
      `
        app.getPreferredSystemLanguages = () => ["C"];
        app.getLocale = () => "POSIX";
      `,
      main.context,
    );
    const chinese = plain(handlers.get(CHANNELS.getPreferences)(pages.launcher));
    assert.equal(chinese.systemLocale, "zh-CN");
    assert.equal(chinese.systemTimeZone, "Asia/Shanghai");

    // An explicit English preference still wins inside the same Chinese zone.
    vm.runInContext('app.getPreferredSystemLanguages = () => ["en-GB"];', main.context);
    const english = plain(handlers.get(CHANNELS.getPreferences)(pages.launcher));
    assert.equal(english.systemLocale, "en-US");
    assert.equal(english.systemTimeZone, "Asia/Shanghai");

    // A neutral list in a non-Chinese zone still falls back to English.
    zone = "America/New_York";
    vm.runInContext('app.getPreferredSystemLanguages = () => ["POSIX"];', main.context);
    const neutral = plain(handlers.get(CHANNELS.getPreferences)(pages.launcher));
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
  const main = loadMain(t);
  stubSystemLanguage(main);
  const handlers = register(main);
  const pages = wire(main);

  assert.deepEqual(plain(handlers.get(CHANNELS.setLocale)(pages.launcher, "zh-CN")), {
    ok: true,
    locale: "zh-CN",
  });
  assert.equal(savedFile(main).locale, "zh-CN");

  // Both trusted pages and the live Space hear the same payload once.
  const viewKeys = Object.keys(plain(handlers.get(CHANNELS.getPreferences)(pages.launcher))).sort();
  for (const list of [pages.sent.launcher, pages.sent.picker, pages.sent.space]) {
    const preferences = preferenceEvents(list);
    assert.equal(preferences.length, 1);
    const payload = plain(preferences[0][1]);
    assert.deepEqual(Object.keys(payload).sort(), viewKeys, "the broadcast has the read shape");
    assert.equal(payload.locale, "zh-CN");
    assert.equal(payload.timeZone, null);
    assert.equal(payload.systemLocale, "en-US");
  }
  assert.deepEqual(pages.sent.root, [], "the deployment-root view has no bridge");

  const timeZones = plain(handlers.get(CHANNELS.setTimeZone)(pages.space, "asia/shanghai"));
  assert.equal(timeZones.ok, true);
  assert.equal(timeZones.timeZone, "Asia/Shanghai", "the saved name is canonical");
  assert.ok(timeZones.systemTimeZone === null || typeof timeZones.systemTimeZone === "string");
  const saved = savedFile(main);
  assert.equal(saved.version, 3);
  assert.equal(saved.locale, "zh-CN");
  assert.equal(saved.timeZone, "Asia/Shanghai");

  // Selecting "follow the system" clears both keys from the file again.
  assert.equal(plain(handlers.get(CHANNELS.setLocale)(pages.space, null)).ok, true);
  assert.equal(plain(handlers.get(CHANNELS.setTimeZone)(pages.space, null)).ok, true);
  const cleared = savedFile(main);
  assert.equal("locale" in cleared, false);
  assert.equal("timeZone" in cleared, false);
});

test("saved preferences survive a restart on a new Local Space port", (t) => {
  const first = loadMain(t);
  const firstHandlers = register(first);
  const firstPages = wire(first);
  firstHandlers.get(CHANNELS.setLocale)(firstPages.launcher, "zh-CN");
  firstHandlers.get(CHANNELS.setTimeZone)(firstPages.launcher, "Europe/Kyiv");
  const persisted = fs.readFileSync(path.join(first.home, "desktop-space.json"), "utf8");

  // A new launch keeps <userData> and gets a new random port, so its page
  // origin differs while the saved file is the same.
  const second = loadMain(t);
  stubSystemLanguage(second);
  fs.writeFileSync(path.join(second.home, "desktop-space.json"), persisted);
  vm.runInContext("model = readModel();", second.context);
  const secondHandlers = register(second);
  const secondPages = wire(second);
  const preferences = plain(secondHandlers.get(CHANNELS.getPreferences)(secondPages.space));
  assert.equal(preferences.locale, "zh-CN");
  assert.equal(preferences.timeZone, "Europe/Kyiv");
  assert.equal(preferences.systemLocale, "en-US");
});

test("preference handlers refuse anything but a trusted page or a Space main frame", (t) => {
  const main = loadMain(t);
  const handlers = register(main);
  const pages = wire(main);
  const get = handlers.get(CHANNELS.getPreferences);
  const setLocale = handlers.get(CHANNELS.setLocale);
  const setTimeZone = handlers.get(CHANNELS.setTimeZone);
  const file = path.join(main.home, "desktop-space.json");

  // A Space view whose webContents has no mainFrame is still one of ours.
  const frameOnly = {
    url: "http://neha-abc.localhost:7337/",
    processId: 45,
    routingId: 5,
    isDestroyed: () => false,
  };
  const frameless = { isDestroyed: () => false, send: () => {} };
  main.context.__frameless = frameless;
  main.context.__frameOnly = frameOnly;
  vm.runInContext(
    'spaces.set("other", { key: "other", view: { webContents: __frameless }, waiting: 0, online: true });',
    main.context,
  );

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
  assert.deepEqual(plain(setLocale(pages.launcher, "zh-CN")), {
    ok: true,
    locale: "zh-CN",
  });
  const before = fs.readFileSync(file, "utf8");
  for (const [name, event] of cases) {
    assert.equal(get(event), null, name);
    assert.deepEqual(plain(setLocale(event, "en-US")), { ok: false }, name);
    assert.deepEqual(plain(setTimeZone(event, "UTC")), { ok: false }, name);
  }
  assert.equal(fs.readFileSync(file, "utf8"), before, "no refused call changes desktop-space.json");

  // An authorized sender still cannot save a value the Space could not use.
  assert.deepEqual(plain(setLocale(pages.space, "fr-FR")), { ok: false });
  assert.deepEqual(plain(setLocale(pages.space, 42)), { ok: false });
  for (const invalid of ["+08:00", "-05:00", "SystemV/EST5", "Not/A_Zone", "", 42]) {
    assert.deepEqual(plain(setTimeZone(pages.space, invalid)), { ok: false }, String(invalid));
  }
  assert.equal(fs.readFileSync(file, "utf8"), before, "invalid values write nothing either");
});

test("a window focus re-reads the system language and refreshes the native surface", async (t) => {
  const trays = [];
  class RecordingTray {
    constructor(icon) {
      this.icon = icon;
      this.handlers = {};
      trays.push(this);
    }
    setToolTip(value) {
      this.tooltip = value;
    }
    setContextMenu(value) {
      this.menu = value;
    }
    on(name, listener) {
      this.handlers[name] = listener;
    }
    destroy() {}
  }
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
  const main = loadMain(t, {
    Tray: RecordingTray,
    onReady: (callback) => {
      ready = callback;
    },
    modules: {
      "./updater": {
        createDesktopUpdater: () => ({
          subscribe() {},
          start() {},
          stop() {},
          getState: () => null,
        }),
      },
    },
  });
  const platform = main.context.process.platform;
  main.context.process.platform = "win32";
  main.context.__languages = ["zh-Hans-CN"];
  try {
    vm.runInContext(
      `
        app.getPreferredSystemLanguages = () => __languages;
        installUiProtocol = () => {};
        createWindow = () => {};
        openSavedSpace = async () => {};
      `,
      main.context,
    );
    await ready();
    assert.equal(vm.runInContext("lastSystemLocale", main.context), "zh-CN");
    assert.equal(trays[0].tooltip, "Neha — 本地电脑：离线");
    assert.ok(menuItem(main.menu(), "打开日志文件夹"), "the menu starts in Chinese");

    const handlers = main.ipc;
    const pages = wire(main);
    // The real window module registers the focus handler on the real ctx.
    const { createWindow } = createWindows({
      ctx: main.context.__nehaTestBridge.published.ctx,
      electron: {
        BrowserWindow: FakeWindow,
        WebContentsView: class {},
        app: { isPackaged: false },
        protocol: {},
        session: {
          defaultSession: {
            setPermissionRequestHandler: () => {},
            setPermissionCheckHandler: () => {},
          },
        },
        shell: {},
      },
      lib: {
        URL,
        hidesOnClose: () => false,
        path,
        process: main.context.process,
        selection: require("../src/selection"),
      },
    });
    createWindow();

    // The operating system switched its language while Neha was in the
    // background; coming back to the window redraws every native surface.
    main.context.__languages = ["en-US"];
    main.context.mainWindow.emit("focus");
    assert.equal(vm.runInContext("lastSystemLocale", main.context), "en-US");
    assert.equal(trays[0].tooltip, "Neha — Local Computer: Offline");
    assert.ok(menuItem(main.menu(), "Open Logs Folder"), "the native menu is rebuilt");
    const follow = plain(preferenceEvents(pages.sent.launcher).at(-1)[1]);
    assert.equal(follow.systemLocale, "en-US");
    assert.equal(follow.locale, null, "with no saved choice the page follows the system");
    assert.equal(preferenceEvents(pages.sent.space).length, 1);

    // An explicit choice stays pinned; only the reported system value moves.
    handlers.get(CHANNELS.setLocale)(pages.launcher, "en-US");
    main.context.__languages = ["zh-Hans-CN"];
    main.context.mainWindow.emit("focus");
    const pinned = plain(preferenceEvents(pages.sent.launcher).at(-1)[1]);
    assert.equal(pinned.systemLocale, "zh-CN");
    assert.equal(pinned.locale, "en-US");
    assert.ok(menuItem(main.menu(), "Open Logs Folder"), "the pinned language wins");

    // An unchanged system language does not rebuild or broadcast again.
    const counts = ["launcher", "picker", "space"].map(
      (bucket) => preferenceEvents(pages.sent[bucket]).length,
    );
    main.context.mainWindow.emit("focus");
    assert.deepEqual(
      ["launcher", "picker", "space"].map((bucket) => preferenceEvents(pages.sent[bucket]).length),
      counts,
    );

    // A closed window is recreated; the recreated one refreshes as well.
    main.context.__languages = ["en-US"];
    main.context.mainWindow = null;
    createWindow();
    main.context.mainWindow.emit("focus");
    assert.equal(vm.runInContext("lastSystemLocale", main.context), "en-US");
    const recreated = plain(preferenceEvents(pages.sent.launcher).at(-1)[1]);
    assert.equal(recreated.systemLocale, "en-US");
    assert.equal(recreated.locale, "en-US");
  } finally {
    main.context.process.platform = platform;
  }
});

test("a disk failure is a refusal, not an uncaught IPC rejection", (t) => {
  const main = loadMain(t);
  const handlers = register(main);
  const pages = wire(main);
  vm.runInContext("writeModel = () => { throw new Error('disk full'); };", main.context);

  assert.deepEqual(plain(handlers.get(CHANNELS.setLocale)(pages.launcher, "zh-CN")), {
    ok: false,
  });
  assert.deepEqual(plain(handlers.get(CHANNELS.setTimeZone)(pages.launcher, "Asia/Shanghai")), {
    ok: false,
  });
  assert.equal(vm.runInContext("model.locale", main.context), null);
  assert.equal(vm.runInContext("model.timeZone", main.context), null);
  assert.equal(fs.existsSync(path.join(main.home, "desktop-space.json")), false);
});

test("an old Space's initial sync never overrides a saved language", (t) => {
  const main = loadMain(t);
  const handlers = register(main);
  const pages = wire(main);
  handlers.get(CHANNELS.setLocale)(pages.launcher, "zh-CN");

  assert.deepEqual(
    plain(handlers.get(CHANNELS.setLocale)(pages.space, "en-US", { initial: true })),
    { ok: true, locale: "zh-CN" },
  );
  assert.equal(savedFile(main).locale, "zh-CN");
  assert.deepEqual(plain(handlers.get(CHANNELS.setLocale)(pages.space, null, { initial: true })), {
    ok: true,
    locale: "zh-CN",
  });
  assert.equal(savedFile(main).locale, "zh-CN");

  // With no saved choice yet, the same legacy sync may establish the language.
  const fresh = loadMain(t);
  const freshHandlers = register(fresh);
  const freshPages = wire(fresh);
  assert.deepEqual(
    plain(freshHandlers.get(CHANNELS.setLocale)(freshPages.space, "zh-CN", { initial: true })),
    { ok: true, locale: "zh-CN" },
  );
  assert.equal(savedFile(fresh).locale, "zh-CN");
});

test("native update prompts follow the effective language", async (t) => {
  const main = loadMain(t);
  vm.runInContext('app.getPreferredSystemLanguages = () => ["zh-Hans-CN"];', main.context);

  main.context.__unsupported = {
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
  vm.runInContext("desktopUpdater = __unsupported;", main.context);
  await vm.runInContext("checkForUpdateFromMenu()", main.context);
  const unsupported = main.dialogs.at(-1);
  assert.deepEqual(plain(unsupported.buttons), ["取消", "查看发布页"]);
  assert.equal(unsupported.noLink, true);
  assert.equal(unsupported.defaultId, 0);
  assert.equal(unsupported.cancelId, 0);
  assert.equal(unsupported.message, "这是开发版，无法使用自动更新。");
  assert.equal(unsupported.detail, "Neha 的正式版本发布在 GitHub 上。");

  main.context.__upToDate = { check: async () => ({ ok: true, status: "upToDate" }) };
  vm.runInContext("desktopUpdater = __upToDate;", main.context);
  await vm.runInContext("checkForUpdateFromMenu()", main.context);
  assert.equal(main.dialogs.at(-1).message, "Neha 已是最新版本。");
  assert.deepEqual(plain(main.dialogs.at(-1).buttons), ["好"]);
  assert.equal(main.dialogs.at(-1).noLink, true);

  main.context.__available = {
    check: async () => ({ ok: true, status: "available" }),
    getState: () => ({ availableVersion: "2026.12.0-beta.1" }),
    download: async () => ({ ok: true }),
    dismiss: () => {},
  };
  vm.runInContext("desktopUpdater = __available;", main.context);
  main.setDialogResponse(0);
  await vm.runInContext("checkForUpdateFromMenu()", main.context);
  const available = main.dialogs.at(-1);
  assert.deepEqual(plain(available.buttons), ["暂不更新", "下载更新"]);
  assert.equal(available.noLink, true);
  assert.equal(available.cancelId, 0);
  assert.equal(available.defaultId, 1);

  main.context.__install = {
    install: async () => ({ ok: false, confirmationRequired: true }),
    getState: () => ({ availableVersion: "2026.12.0-beta.1" }),
  };
  vm.runInContext("desktopUpdater = __install;", main.context);
  main.setDialogResponse(0);
  await vm.runInContext("installUpdateFromMenu()", main.context);
  const confirm = main.dialogs.at(-1);
  assert.deepEqual(plain(confirm.buttons), ["取消", "重启并更新"]);
  assert.equal(confirm.noLink, true);
  assert.equal(confirm.message, "重启 Neha 以安装 v2026.12.0-beta.1？");
  assert.equal(confirm.detail, "本地 Space 和本地电脑将临时停止。");
});
