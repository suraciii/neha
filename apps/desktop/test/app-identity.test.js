// Desktop app identity (`Neha` vs `Neha Dev`), startup ordering before
// Electron's single-instance lock, deep-link isolation, and Bot env scrubbing
// for side-by-side dogfooding.
const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const vm = require("node:vm");
const { test } = require("node:test");

const {
  FLAVORS,
  applyAppIdentity,
  identityForFlavor,
  parseFlavor,
  resolveAppIdentity,
  resolvePackageFlavor,
  resolveUserDataOverride,
} = require("../src/app-identity");
const createDesktopLink = require("../src/desktop-link");
const { messages } = require("../src/i18n");
const { buildMenuTemplate } = require("../src/menu");
const selection = require("../src/selection");
const { formatSpaceTitle, parseSpaceTitle } = require("../src/title");
const { createTray } = require("../src/tray");
const updater = require("../src/updater");
const { loadMain } = require("./support/main-harness");

const SOURCE = path.join(__dirname, "../src");

test("resolves packaged and unpackaged identities with fail-safe Dev default for source runs", () => {
  // Unpackaged source runs default to Neha Dev so they never touch an installed Neha profile.
  assert.equal(resolveAppIdentity({ isPackaged: false, packageJson: {}, env: {} }), FLAVORS.dev);
  assert.equal(
    resolveAppIdentity({
      isPackaged: false,
      packageJson: {},
      env: { NEHA_DESKTOP_FLAVOR: "stable" },
    }),
    FLAVORS.stable,
  );
  assert.equal(
    resolveAppIdentity({ isPackaged: false, packageJson: {}, env: { NEHA_DESKTOP_FLAVOR: "DEV" } }),
    FLAVORS.dev,
  );

  // Packaged builds follow package.json's nehaFlavor and ignore ambient shell env overrides.
  assert.equal(
    resolveAppIdentity({
      isPackaged: true,
      packageJson: {},
      env: { NEHA_DESKTOP_FLAVOR: "dev" },
    }),
    FLAVORS.stable,
  );
  assert.equal(
    resolveAppIdentity({
      isPackaged: true,
      packageJson: { nehaFlavor: "dev" },
      env: { NEHA_DESKTOP_FLAVOR: "stable" },
    }),
    FLAVORS.dev,
  );

  assert.throws(() => parseFlavor("canary"), /unknown NEHA_DESKTOP_FLAVOR/);
  assert.throws(() => identityForFlavor("beta"), /unknown flavor/);
  assert.equal(resolvePackageFlavor(null, {}), FLAVORS.stable);
  assert.equal(resolvePackageFlavor(null, { NEHA_DESKTOP_FLAVOR: "dev" }), FLAVORS.dev);
  assert.equal(resolvePackageFlavor("dev", { NEHA_DESKTOP_FLAVOR: "stable" }), FLAVORS.dev);
});

test("resolves userData override before single-instance lock for source and NEHA_DESKTOP_HOME runs", (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "neha-identity-order-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const appData = path.join(root, "appData");
  const customHome = path.join(root, "custom-home");

  // Packaged app without NEHA_DESKTOP_HOME leaves Electron's native userData alone.
  assert.equal(
    resolveUserDataOverride({ isPackaged: true, getPath: () => appData }, FLAVORS.stable, {}),
    null,
  );
  // Packaged app with NEHA_DESKTOP_HOME uses the explicit directory.
  assert.equal(
    resolveUserDataOverride({ isPackaged: true, getPath: () => appData }, FLAVORS.stable, {
      NEHA_DESKTOP_HOME: customHome,
    }),
    path.resolve(customHome),
  );
  // Unpackaged source run without NEHA_DESKTOP_HOME isolates under <appData>/Neha Dev.
  assert.equal(
    resolveUserDataOverride({ isPackaged: false, getPath: () => appData }, FLAVORS.dev, {}),
    path.join(appData, "Neha Dev"),
  );

  // Verify real main.js boot applies identity and userData strictly before
  // logs.configure(app) and app.requestSingleInstanceLock().
  const order = [];
  let userDataAtLogConfigure = null;
  let userDataAtLock = null;
  let currentUserData = path.join(appData, "Neha");
  const app = {
    isPackaged: false,
    getVersion: () => "0.0.0",
    getLocale: () => "en-US",
    getPreferredSystemLanguages: () => ["en-US"],
    setName(name) {
      order.push(`setName:${name}`);
    },
    setAppUserModelId(id) {
      order.push(`setAppUserModelId:${id}`);
    },
    getPath(name) {
      if (name === "appData") return appData;
      return currentUserData;
    },
    setPath(name, value) {
      if (name === "userData") {
        currentUserData = value;
        order.push(`setPath:userData:${value}`);
      }
    },
    requestSingleInstanceLock() {
      userDataAtLock = currentUserData;
      order.push("requestSingleInstanceLock");
      return false;
    },
    on() {},
    once() {},
    whenReady: () => new Promise(() => {}),
    quit() {
      order.push("quit");
    },
    exit() {},
  };
  const electron = {
    app,
    BrowserWindow: class {},
    WebContentsView: class {},
    Menu: { buildFromTemplate: (value) => value, setApplicationMenu() {} },
    dialog: { showErrorBox() {}, showMessageBox: async () => ({ response: 0 }) },
    ipcMain: { handle() {} },
    net: { fetch: async () => new Response("Not found", { status: 404 }) },
    protocol: { registerSchemesAsPrivileged() {}, handle() {} },
    session: { defaultSession: { cookies: { get: async () => [], remove: async () => {} } } },
    shell: { openExternal: async () => {} },
  };
  const context = vm.createContext({
    __nehaTestBridge: {},
    __dirname: SOURCE,
    console: { error() {} },
    process: {
      env: { NEHA_DESKTOP_HOME: customHome },
      platform: "win32",
      stdout: { write() {} },
      stderr: { write() {} },
    },
    URL,
    Response,
    AbortController,
    AbortSignal,
    fetch,
    TextDecoder,
    Date,
    setTimeout,
    clearTimeout,
    setInterval,
    clearInterval,
    setImmediate,
    require(name) {
      if (name === "electron") return electron;
      if (name === "./logs") {
        return {
          configure(a) {
            userDataAtLogConfigure = a.getPath("userData");
            order.push("logs.configure");
            return { info() {}, scope: () => ({ error() {} }) };
          },
          redactText: String,
          redactUrl: String,
        };
      }
      if (name.startsWith("./")) return require(path.join(SOURCE, name.slice(2)));
      return require(name);
    },
  });
  vm.runInContext(fs.readFileSync(path.join(SOURCE, "main.js"), "utf8"), context);

  assert.equal(userDataAtLogConfigure, path.resolve(customHome));
  assert.equal(userDataAtLock, path.resolve(customHome));
  assert.ok(fs.existsSync(customHome), "userData directory is created before locking");
  assert.deepEqual(order, [
    "setName:Neha Dev",
    "setAppUserModelId:ai.neha.desktop.dev",
    `setPath:userData:${path.resolve(customHome)}`,
    "logs.configure",
    "requestSingleInstanceLock",
    "quit",
  ]);

  // applyAppIdentity skips Windows AppUserModelId on non-Windows hosts.
  const darwinCalls = [];
  applyAppIdentity(
    {
      isPackaged: false,
      getPath: () => appData,
      setName: (name) => darwinCalls.push(`name:${name}`),
      setAppUserModelId: (id) => darwinCalls.push(`id:${id}`),
      setPath: (key, value) => darwinCalls.push(`path:${key}:${path.basename(value)}`),
    },
    FLAVORS.dev,
    { env: {}, platform: "darwin", fs },
  );
  assert.deepEqual(darwinCalls, ["name:Neha Dev", "path:userData:Neha Dev"]);
});

test("Neha Dev isolates Workspace root, deep links, titles, menus, tray, icons, and updater", async (t) => {
  const main = loadMain(t, { flavor: undefined });
  assert.equal(main.context.appIdentity, FLAVORS.dev);
  assert.equal(main.context.DEEP_LINK_SCHEME, "neha-dev");
  assert.equal(main.context.UI_SCHEME, "neha");

  // Workspace root defaults to ~/.neha-dev when NEHA_WORKSPACE_BASE is unset.
  const savedBase = main.context.process.env.NEHA_WORKSPACE_BASE;
  delete main.context.process.env.NEHA_WORKSPACE_BASE;
  try {
    assert.equal(
      vm.runInContext("localComputerWorkspace()", main.context),
      path.join(os.homedir(), ".neha-dev", "local"),
    );
  } finally {
    main.context.process.env.NEHA_WORKSPACE_BASE = savedBase;
  }

  // Packaged Dev builds always report automatic updates unsupported.
  const devUpdater = updater.createDesktopUpdater({
    app: { isPackaged: true, getVersion: () => "2026.12.1", getPath: () => main.home },
    env: {},
    identity: FLAVORS.dev,
    autoUpdater: null,
    electronAutoUpdater: null,
    userDataDir: () => main.home,
    spaceHome: () => path.join(main.home, "space"),
    quiesce: async () => {},
    getQuitState: () => ({ quitting: false, cleanupDone: false, userQuitting: false }),
    setQuitState: () => {},
    log: () => {},
  });
  assert.equal(devUpdater.getState().supported, false);
  assert.equal(devUpdater.getState().reason, "development");

  const stableUpdater = updater.createDesktopUpdater({
    app: { isPackaged: true, getVersion: () => "2026.12.1", getPath: () => main.home },
    env: {},
    identity: FLAVORS.stable,
    autoUpdater: null,
    electronAutoUpdater: null,
    userDataDir: () => main.home,
    spaceHome: () => path.join(main.home, "space"),
    quiesce: async () => {},
    getQuitState: () => ({ quitting: false, cleanupDone: false, userQuitting: false }),
    setQuitState: () => {},
    log: () => {},
  });
  assert.equal(stableUpdater.getState().supported, true);
  assert.equal(stableUpdater.getState().reason, null);

  // Titles, i18n, menus, and tray carry the Neha Dev brand without mutating
  // default Neha or rewriting dynamic user arguments/paths containing "Neha".
  assert.equal(formatSpaceTitle("Acme", 2, "Neha Dev"), "(2) Acme — Neha Dev");
  assert.deepEqual(parseSpaceTitle("(2) Acme — Neha Dev"), { label: "Acme", waiting: 2 });
  assert.equal(messages("en-US", "Neha Dev").windowRootTitle, "Console — Neha Dev");
  assert.equal(messages("zh-CN", "Neha Dev").windowRootTitle, "控制台 — Neha Dev");
  assert.equal(messages("zh-CN", "Neha Dev").openNeha, "打开 Neha Dev");
  assert.equal(messages("en-US").windowRootTitle, "Console — Neha");
  assert.equal(
    messages("en-US", "Neha Dev").logsLabel("/Users/Neha/logs/neha-desktop.log"),
    "Logs: /Users/Neha/logs/neha-desktop.log",
  );
  assert.equal(messages("en-US", "Neha Dev").menuBackTo("Neha"), "Back to Neha");
  assert.equal(
    messages("en-US", "Neha Dev").trayTooltip("In use by Neha"),
    "Neha Dev — Local Computer: In use by Neha",
  );
  const pairDetail = messages("en-US", "Neha Dev").pairDetail(
    "https://neha.example",
    "/Users/Neha/work",
  );
  assert.ok(pairDetail.includes("Working directory: /Users/Neha/work"));
  assert.ok(pairDetail.includes("Only Bots you allow"));
  assert.ok(pairDetail.includes("Quitting Neha Dev takes this computer offline."));

  // Update menu version row carries the Dev brand too.
  const updateItems = vm.runInContext("desktopUpdateMenuItems()", main.context);
  assert.equal(updateItems[0].label, "Neha Dev v0.0.0");

  const menu = buildMenuTemplate({ platform: "darwin", appName: "Neha Dev", locale: "en-US" });
  assert.equal(menu[0].label, "Neha Dev");
  assert.equal(menu[0].submenu[0].label, "About Neha Dev");

  const trays = [];
  class FakeTray extends EventEmitter {
    constructor(iconPath) {
      super();
      this.iconPath = iconPath;
      trays.push(this);
    }
    setToolTip(value) {
      this.tooltip = value;
    }
    setContextMenu(value) {
      this.menu = value;
    }
    destroy() {}
  }
  createTray({
    Tray: FakeTray,
    Menu: { buildFromTemplate: (value) => value },
    platform: "darwin",
    appName: "Neha Dev",
    iconPath: "/tmp/dev-tray.png",
    locale: "zh-CN",
    status: "Offline",
  });
  assert.equal(trays[0].tooltip, "Neha Dev — 本地电脑：离线");
  assert.equal(trays[0].menu[0].label, "打开 Neha Dev");

  // Deep-link handler for Neha Dev accepts neha-dev://join and rejects neha://join.
  const code = "e".repeat(43);
  const opened = [];
  const devLink = createDesktopLink({
    ctx: {
      DEEP_LINK_SCHEME: "neha-dev",
      appIdentity: FLAVORS.dev,
      addRemoteSpace: async (url) => opened.push(url),
      showMainWindow: () => {},
      log: () => {},
    },
    electron: {
      dialog: { showMessageBox: async () => ({ response: 1 }) },
      session: {
        defaultSession: {
          fetch: async () => ({
            ok: true,
            status: 200,
            json: async () => ({ url: "https://dev.acme.example/" }),
          }),
        },
      },
    },
    lib: { URL, selection },
  });
  devLink.markDesktopLinkReady();
  await devLink.handleDesktopLink(`neha://join?code=${code}&origin=https%3A%2F%2Facme.example`);
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(opened, [], "Neha Dev ignores stable neha:// join links");
  await devLink.handleDesktopLink(`neha-dev://join?code=${code}&origin=https%3A%2F%2Facme.example`);
  for (let i = 0; i < 6; i += 1) await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(opened, ["https://dev.acme.example/"]);
});

test("dev desktop child environments strip parent Bot session variables", (t) => {
  const main = loadMain(t, { flavor: "dev" });
  Object.assign(main.context.process.env, {
    NEHA_BOT_TOKEN: "prod-bot-token",
    NEHA_SPACE_URL: "http://neha-prod.localhost:7337",
    NEHA_CHAT: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b",
    NEHA_BOT_HOST: "neha-prod.localhost",
  });
  for (const fn of ["spaceEnv()", "computerEnv()"]) {
    const childEnv = vm.runInContext(fn, main.context);
    for (const key of ["NEHA_BOT_TOKEN", "NEHA_SPACE_URL", "NEHA_CHAT", "NEHA_BOT_HOST"]) {
      assert.equal(Object.hasOwn(childEnv, key), false, `${fn} must scrub ${key}`);
    }
  }

  // Pairing CLI helpers also scrub parent Bot session variables.
  const localComputer = require("../src/local-computer");
  const prev = {};
  const injected = {
    NEHA_BOT_TOKEN: "prod-bot-token",
    NEHA_SPACE_URL: "http://neha-prod.localhost:7337",
    NEHA_CHAT: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b",
    NEHA_BOT_HOST: "neha-prod.localhost",
  };
  for (const [k, v] of Object.entries(injected)) {
    prev[k] = process.env[k];
    process.env[k] = v;
  }
  const probeDir = fs.mkdtempSync(path.join(os.tmpdir(), "neha-pairing-env-"));
  t.after(() => fs.rmSync(probeDir, { recursive: true, force: true }));
  const probeScript = path.join(probeDir, "probe.js");
  fs.writeFileSync(
    probeScript,
    'for (const k of ["NEHA_BOT_TOKEN","NEHA_SPACE_URL","NEHA_CHAT","NEHA_BOT_HOST"]) { if (process.env[k]) { process.stderr.write("leaked " + k); process.exit(1); } }\nprocess.stdout.write(JSON.stringify({ version: 2, spaces: [] }));\n',
  );
  try {
    const table = localComputer.readPairings(probeScript, path.join(probeDir, "computer.json"));
    assert.deepEqual(table.spaces, []);
  } finally {
    for (const [k, v] of Object.entries(prev)) {
      if (v === undefined) delete process.env[k];
      else process.env[k] = v;
    }
  }
});

test("dev icon assets exist in apps/desktop/build/dev", () => {
  const dir = path.join(__dirname, "..", FLAVORS.dev.iconDir);
  for (const file of [
    "icon.png",
    "icon.ico",
    "icon.icns",
    "trayTemplate.png",
    "trayTemplate@2x.png",
  ]) {
    assert.ok(fs.statSync(path.join(dir, file)).isFile(), `missing dev icon asset: ${file}`);
  }
});
