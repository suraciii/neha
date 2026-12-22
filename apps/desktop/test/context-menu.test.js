// The desktop shell's native context menu: the editing, selection, image, and
// link items each click offers, the security boundaries that gate image and
// external-link actions, and the createView wiring that pops the menu only
// when a template has items.
const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const path = require("node:path");
const { test } = require("node:test");

const { buildContextMenuTemplate } = require("../src/context-menu");
const selection = require("../src/selection");
const createWindows = require("../src/windows");

function walk(template, visit) {
  for (const item of template) {
    visit(item);
    if (Array.isArray(item.submenu)) walk(item.submenu, visit);
  }
}

function findItem(template, predicate) {
  let found = null;
  walk(template, (item) => {
    if (found === null && predicate(item)) found = item;
  });
  return found;
}

function itemByLabel(template, label) {
  return findItem(template, (item) => item.label === label);
}

function itemByRole(template, role) {
  return findItem(template, (item) => item.role === role);
}

function labelsOf(template) {
  const labels = [];
  walk(template, (item) => {
    if (typeof item.label === "string") labels.push(item.label);
  });
  return labels;
}

function assertNoDevTools(template) {
  walk(template, (item) => {
    if (typeof item.role === "string") {
      assert.equal(/devtools/i.test(item.role), false, item.role);
    }
    if (typeof item.label === "string") {
      assert.equal(/inspect|devtools|developer tools/i.test(item.label), false, item.label);
    }
  });
}

function buildContext(overrides = {}) {
  return {
    kind: "space",
    locale: "en-US",
    platform: "linux",
    copyImageAt: () => {},
    openExternal: () => {},
    copyText: () => {},
    replaceMisspelling: () => {},
    ...overrides,
  };
}

function makeHarness({ locale = "en-US", platform = "linux", openExternal = null } = {}) {
  const logs = [];
  const popups = [];
  const opened = [];
  const copied = [];
  const imageCopies = [];
  const misspellings = [];
  let currentLocale = locale;
  class FakeWindow extends EventEmitter {
    constructor() {
      super();
      this.contentView = { addChildView() {}, removeChildView() {} };
    }
    isDestroyed() {
      return false;
    }
    isMinimized() {
      return false;
    }
    getContentSize() {
      return [1200, 800];
    }
    setTitle() {}
    hide() {}
    show() {}
    focus() {}
    restore() {}
  }
  class FakeView {
    constructor() {
      this.webContents = new EventEmitter();
      Object.assign(this.webContents, {
        setWindowOpenHandler: () => {},
        loadURL: async () => {},
        isDestroyed: () => false,
        getURL: () => "",
        focus: () => {},
        send: () => {},
        close: () => {},
        executeJavaScript: async () => {},
        copyImageAt: (x, y) => imageCopies.push({ x, y }),
        replaceMisspelling: (text) => misspellings.push(text),
      });
    }
    setBounds() {}
  }
  const electron = {
    app: { isPackaged: false },
    BrowserWindow: FakeWindow,
    WebContentsView: FakeView,
    Menu: {
      buildFromTemplate: (template) => ({
        template,
        popup: (options) => popups.push({ template, options }),
      }),
    },
    nativeTheme: { shouldUseDarkColors: false },
    protocol: {},
    session: {
      defaultSession: {
        setPermissionRequestHandler: () => {},
        setPermissionCheckHandler: () => {},
        cookies: { get: async () => [], remove: async () => {} },
      },
    },
    shell: {
      openExternal: (url) => {
        opened.push(url);
        return openExternal ? openExternal(url) : Promise.resolve();
      },
    },
    clipboard: {
      writeText: (text) => copied.push(text),
    },
  };
  const ctx = {
    REPO_ROOT: "/repo",
    UI_SCHEME: "neha",
    LAUNCHER_URL: "neha://ui/desktop.html",
    SPACES_URL: "neha://ui/spaces.html",
    LAUNCHER_KEY: "launcher",
    appIdentity: { productName: "Neha" },
    model: selection.emptyModel(),
    spaces: new Map(),
    rootActive: false,
    activeKey: null,
    localOrigin: undefined,
    launcherView: undefined,
    pickerView: undefined,
    rootView: undefined,
    errorView: undefined,
    errorTarget: null,
    rootLoadError: null,
    rootOrigin: null,
    rootReturnKey: null,
    pickerOpen: false,
    installMenu: () => {},
    layout: () => {},
    maybeCapture: () => {},
    refreshSystemLocale: () => {},
    setOnline: () => {},
    effectiveLocale: () => currentLocale,
    showMainWindow: () => {},
    log: (...args) => logs.push(args.map(String).join(" ")),
    labelFor: () => "Space",
    writeModel: (next) => {
      ctx.model = next;
      return next;
    },
    markKeepRunningNoticeSeen: () => true,
  };
  const lib = {
    URL,
    hidesOnClose: () => false,
    logs: { redactUrl: String },
    parseSpaceTitle: () => null,
    path,
    process: { platform, env: {} },
    selection,
  };
  const windows = createWindows({ ctx, electron, lib });
  windows.createWindow();
  return {
    windows,
    ctx,
    logs,
    popups,
    opened,
    copied,
    imageCopies,
    misspellings,
    setLocale: (value) => {
      currentLocale = value;
    },
  };
}

test("editable fields mirror editFlags, localize labels, and protect password fields", () => {
  const flags = {
    canUndo: true,
    canRedo: false,
    canCut: true,
    canCopy: true,
    canPaste: false,
    canSelectAll: true,
  };
  const english = buildContextMenuTemplate({ isEditable: true, editFlags: flags }, buildContext());
  assert.deepEqual(labelsOf(english), [
    "Undo",
    "Redo",
    "Cut",
    "Copy",
    "Paste",
    "Paste and Match Style",
    "Select All",
  ]);
  const roles = [];
  walk(english, (item) => {
    if (typeof item.role === "string") roles.push(item.role);
  });
  assert.deepEqual(roles, [
    "undo",
    "redo",
    "cut",
    "copy",
    "paste",
    "pasteAndMatchStyle",
    "selectAll",
  ]);
  assert.equal(itemByRole(english, "undo").enabled, true);
  assert.equal(itemByRole(english, "redo").enabled, false);
  assert.equal(itemByRole(english, "cut").enabled, true);
  assert.equal(itemByRole(english, "copy").enabled, true);
  assert.equal(itemByRole(english, "paste").enabled, false);
  assert.equal(itemByRole(english, "pasteAndMatchStyle").enabled, false);
  assert.equal(itemByRole(english, "selectAll").enabled, true);
  assert.equal(english[2].type, "separator", "undo/redo and clipboard groups are separated");
  assert.equal(english.filter((item) => item.type === "separator").length, 1);

  const chinese = buildContextMenuTemplate(
    { isEditable: true, editFlags: flags },
    buildContext({ locale: "zh-CN" }),
  );
  assert.deepEqual(labelsOf(chinese), [
    "撤销",
    "重做",
    "剪切",
    "复制",
    "粘贴",
    "粘贴并匹配样式",
    "全选",
  ]);
  assertNoDevTools(english);
  assertNoDevTools(chinese);

  for (const passwordParams of [
    { formControlType: "input-password" },
    { inputFieldType: "password" },
  ]) {
    const password = buildContextMenuTemplate(
      { isEditable: true, editFlags: flags, ...passwordParams },
      buildContext(),
    );
    assert.equal(itemByRole(password, "cut").enabled, false, "password disables cut");
    assert.equal(itemByRole(password, "copy").enabled, false, "password disables copy");
    assert.equal(itemByRole(password, "selectAll").enabled, true);
  }
});

test("a non-editable selection offers only Copy and only while copy is possible", () => {
  const context = buildContext();
  assert.deepEqual(
    buildContextMenuTemplate(
      { isEditable: false, selectionText: "hello", editFlags: { canCopy: true } },
      context,
    ),
    [{ label: "Copy", role: "copy" }],
  );
  assert.deepEqual(labelsOf(buildContextMenuTemplate({ selectionText: "hello" }, context)), [
    "Copy",
  ]);
  assert.deepEqual(buildContextMenuTemplate({ selectionText: " \n " }, context), []);
  assert.deepEqual(
    buildContextMenuTemplate({ selectionText: "hello", editFlags: { canCopy: false } }, context),
    [],
  );
  // An editable selection keeps the full editing menu, with a single Copy.
  const editableSelection = buildContextMenuTemplate(
    { isEditable: true, selectionText: "hello", editFlags: { canCopy: true } },
    context,
  );
  assert.equal(
    editableSelection.filter((item) => item.role === "copy").length,
    1,
    "editing and selection copy do not duplicate each other",
  );
});

test("macOS spelling suggestions show the first five replacements at the top", () => {
  const replaced = [];
  const params = {
    isEditable: true,
    editFlags: { canCopy: true },
    dictionarySuggestions: ["one", "two", "three", "four", "five", "six", "seven"],
  };
  const menu = buildContextMenuTemplate(
    params,
    buildContext({ platform: "darwin", replaceMisspelling: (word) => replaced.push(word) }),
  );
  assert.equal(menu[0].label, "Spelling Suggestions");
  assert.equal(menu[1].type, "separator");
  assert.deepEqual(
    menu[0].submenu.map((item) => item.label),
    ["one", "two", "three", "four", "five"],
  );
  menu[0].submenu[2].click();
  assert.deepEqual(replaced, ["three"]);

  assert.equal(
    itemByLabel(
      buildContextMenuTemplate(params, buildContext({ platform: "linux" })),
      "Spelling Suggestions",
    ),
    null,
    "non-macOS platforms never show macOS suggestions",
  );
  const chinese = buildContextMenuTemplate(
    params,
    buildContext({ platform: "darwin", locale: "zh-CN" }),
  );
  assert.equal(chinese[0].label, "拼写建议");
  assert.deepEqual(
    buildContextMenuTemplate(
      { dictionarySuggestions: ["one"] },
      buildContext({ platform: "darwin" }),
    ),
    [],
    "suggestions require an editable field",
  );
});

test("images copy from space and root views only, while trusted views keep text actions only", () => {
  const copies = [];
  const context = buildContext({ copyImageAt: (x, y) => copies.push({ x, y }) });
  for (const kind of ["space", "root"]) {
    const menu = buildContextMenuTemplate(
      { mediaType: "image", x: 12, y: 34 },
      { ...context, kind },
    );
    assert.deepEqual(
      menu.map((item) => item.label),
      ["Copy Image"],
    );
    menu[0].click();
  }
  assert.deepEqual(copies, [
    { x: 12, y: 34 },
    { x: 12, y: 34 },
  ]);

  assert.deepEqual(
    buildContextMenuTemplate({ mediaType: "image", x: 1, y: 2 }, { ...context, kind: "trusted" }),
    [],
  );
  assert.deepEqual(
    buildContextMenuTemplate({ mediaType: "image", x: 1, y: 2 }, { ...context, kind: undefined }),
    [],
    "an unknown view kind fails closed",
  );
  const trustedEdit = buildContextMenuTemplate(
    { isEditable: true, editFlags: { canCopy: true } },
    { ...context, kind: "trusted" },
  );
  assert.equal(itemByRole(trustedEdit, "copy").enabled, true);
  const trustedSelection = buildContextMenuTemplate(
    { selectionText: "pick me" },
    { ...context, kind: "trusted" },
  );
  assert.deepEqual(trustedSelection, [{ label: "Copy", role: "copy" }]);
  const trustedLink = buildContextMenuTemplate(
    {
      linkURL: "https://example.com/a",
      frameOrigin: "https://space.example",
      frameURL: "https://space.example/page",
    },
    { ...context, kind: "trusted", isAllowedExternalLink: () => true },
  );
  assert.deepEqual(trustedLink, []);
});

test("external links open only whitelisted URLs from an origin-matched frame", () => {
  const harness = makeHarness();
  const opened = [];
  const copied = [];
  const context = buildContext({
    isAllowedExternalLink: harness.windows.isAllowedExternalLink,
    openExternal: (url) => opened.push(url),
    copyText: (text) => copied.push(text),
  });
  const frame = { frameOrigin: "https://space.example", frameURL: "https://space.example/page" };

  const menu = buildContextMenuTemplate({ linkURL: "https://example.com/docs", ...frame }, context);
  assert.deepEqual(labelsOf(menu), ["Open in Browser", "Copy Link Address"]);
  itemByLabel(menu, "Open in Browser").click();
  itemByLabel(menu, "Copy Link Address").click();
  assert.deepEqual(opened, ["https://example.com/docs"]);
  assert.deepEqual(copied, ["https://example.com/docs"]);
  assertNoDevTools(menu);

  // Dangerous and non-external links never reach the menu at all.
  for (const url of [
    "javascript:alert(1)",
    "data:text/html,hi",
    "file:///etc/passwd",
    "http://example.com/",
    "https://example.com/\n",
    "not a url",
  ]) {
    assert.deepEqual(buildContextMenuTemplate({ linkURL: url, ...frame }, context), [], url);
  }

  // A whitelisted image wrapped in a whitelisted link keeps both sections.
  const both = buildContextMenuTemplate(
    { mediaType: "image", x: 4, y: 5, linkURL: "http://localhost:3000/preview", ...frame },
    context,
  );
  assert.deepEqual(
    both.map((item) => item.label ?? item.type),
    ["Copy Image", "separator", "Open in Browser", "Copy Link Address"],
  );
  assert.ok(
    itemByLabel(
      buildContextMenuTemplate({ linkURL: "mailto:user@example.com", ...frame }, context),
      "Open in Browser",
    ),
    "mailto links use the same allowlist",
  );

  // A sandboxed, opaque, mismatched, or detached frame keeps Copy only.
  for (const [frameOrigin, frameURL] of [
    [null, "https://space.example/page"],
    ["null", "https://space.example/page"],
    ["://", "https://space.example/page"],
    ["", "https://space.example/page"],
    [undefined, "https://space.example/page"],
    ["https://space.example", "https://other.example/page"],
    ["https://space.example/extra", "https://space.example/page"],
    ["https://space.example", ""],
  ]) {
    const sandboxed = buildContextMenuTemplate(
      { linkURL: "https://example.com/docs", frameOrigin, frameURL },
      context,
    );
    assert.deepEqual(labelsOf(sandboxed), ["Copy Link Address"], String(frameOrigin));
    assert.equal(itemByLabel(sandboxed, "Open in Browser"), null, String(frameOrigin));
    copied.length = 0;
    itemByLabel(sandboxed, "Copy Link Address").click();
    assert.deepEqual(copied, ["https://example.com/docs"]);
  }

  // A missing, rejecting, throwing, or absent allowlist fails closed.
  const withoutAllowlist = buildContext({ ...frame });
  const rejecting = buildContext({ ...frame, isAllowedExternalLink: () => false });
  const throwing = buildContext({
    ...frame,
    isAllowedExternalLink: () => {
      throw new Error("policy unavailable");
    },
  });
  for (const candidate of [withoutAllowlist, rejecting, throwing]) {
    assert.deepEqual(
      buildContextMenuTemplate({ linkURL: "https://example.com/docs", ...frame }, candidate),
      [],
    );
  }
});

test("a click with no applicable action builds an empty template", () => {
  for (const kind of ["space", "root", "trusted"]) {
    assert.deepEqual(
      buildContextMenuTemplate(
        {
          isEditable: false,
          selectionText: "",
          mediaType: "none",
          linkURL: "",
          editFlags: { canCopy: false },
        },
        buildContext({ kind }),
      ),
      [],
    );
  }
  assert.deepEqual(buildContextMenuTemplate({ mediaType: "audio" }, buildContext()), []);
  assert.deepEqual(buildContextMenuTemplate(null, buildContext()), []);
});

test("createView pops the menu only for non-empty templates and runs its actions", () => {
  const harness = makeHarness({ platform: "darwin" });
  const view = harness.windows.createView("https://space.example/", null, "space");
  const contents = view.webContents;

  contents.emit(
    "context-menu",
    {},
    { mediaType: "none", linkURL: "", selectionText: "", isEditable: false },
  );
  assert.equal(harness.popups.length, 0, "a blank click opens no menu");

  contents.emit("context-menu", {}, { mediaType: "image", x: 7, y: 8 });
  assert.equal(harness.popups.length, 1);
  assert.equal(harness.popups[0].options.window, harness.ctx.mainWindow);
  itemByLabel(harness.popups[0].template, "Copy Image").click();
  assert.deepEqual(harness.imageCopies, [{ x: 7, y: 8 }]);

  contents.emit(
    "context-menu",
    {},
    {
      linkURL: "https://example.com/docs",
      frameURL: "https://space.example/page",
      frame: { origin: "https://space.example", url: "https://space.example/page" },
    },
  );
  assert.equal(harness.popups.length, 2);
  const linkMenu = harness.popups[1].template;
  itemByLabel(linkMenu, "Open in Browser").click();
  itemByLabel(linkMenu, "Copy Link Address").click();
  assert.deepEqual(harness.opened, ["https://example.com/docs"]);
  assert.deepEqual(harness.copied, ["https://example.com/docs"]);

  contents.emit(
    "context-menu",
    {},
    {
      isEditable: true,
      editFlags: { canCopy: true },
      dictionarySuggestions: ["fixed", "fixing"],
    },
  );
  const spellingMenu = harness.popups[2].template;
  itemByLabel(spellingMenu, "fixed").click();
  assert.deepEqual(harness.misspellings, ["fixed"]);

  for (const url of ["javascript:alert(1)", "data:text/html,hi", "file:///etc/passwd"]) {
    contents.emit(
      "context-menu",
      {},
      {
        linkURL: url,
        frameURL: "https://space.example/page",
        frame: { origin: "https://space.example", url: "https://space.example/page" },
      },
    );
  }
  assert.equal(harness.popups.length, 3, "dangerous schemes never build a menu");

  contents.emit(
    "context-menu",
    {},
    {
      linkURL: "https://example.com/docs",
      frameURL: "https://space.example/sandbox",
      frame: { origin: "null", url: "https://space.example/sandbox" },
    },
  );
  assert.equal(harness.popups.length, 4);
  const sandboxMenu = harness.popups[3].template;
  assert.equal(itemByLabel(sandboxMenu, "Open in Browser"), null);
  assert.ok(itemByLabel(sandboxMenu, "Copy Link Address"));
  assert.equal(harness.opened.length, 1, "a sandboxed frame never opens the browser");
});

test("a failing context-menu browser open is logged through the shell log", async () => {
  const harness = makeHarness({
    openExternal: async () => {
      throw new Error("no browser");
    },
  });
  const view = harness.windows.createView("https://space.example/", null, "space");
  view.webContents.emit(
    "context-menu",
    {},
    {
      linkURL: "https://example.com/docs",
      frameURL: "https://space.example/page",
      frame: { origin: "https://space.example", url: "https://space.example/page" },
    },
  );
  assert.equal(harness.popups.length, 1);
  itemByLabel(harness.popups[0].template, "Open in Browser").click();
  await new Promise((resolve) => setImmediate(resolve));
  assert.ok(harness.logs.some((line) => line.includes("could not open the external link")));
  assert.deepEqual(harness.opened, ["https://example.com/docs"]);
});

test("trusted views allow only text actions and the menu follows the active locale", () => {
  const harness = makeHarness();
  const trusted = harness.windows.createView("neha://ui/desktop.html", null, "trusted");
  trusted.webContents.emit(
    "context-menu",
    {},
    {
      mediaType: "image",
      x: 1,
      y: 2,
      linkURL: "https://example.com/docs",
      frameURL: "https://ui.example/page",
      frame: { origin: "https://ui.example", url: "https://ui.example/page" },
    },
  );
  assert.equal(harness.popups.length, 0, "trusted views get no image or link menu");

  trusted.webContents.emit("context-menu", {}, { isEditable: true, editFlags: { canCopy: true } });
  assert.equal(harness.popups.length, 1);
  assert.deepEqual(labelsOf(harness.popups[0].template), [
    "Undo",
    "Redo",
    "Cut",
    "Copy",
    "Paste",
    "Paste and Match Style",
    "Select All",
  ]);

  harness.setLocale("zh-CN");
  trusted.webContents.emit("context-menu", {}, { isEditable: true, editFlags: { canCopy: true } });
  assert.equal(harness.popups.length, 2);
  assert.deepEqual(labelsOf(harness.popups[1].template), [
    "撤销",
    "重做",
    "剪切",
    "复制",
    "粘贴",
    "粘贴并匹配样式",
    "全选",
  ]);
  assertNoDevTools(harness.popups[1].template);
});

test("same-origin and internal Space links never offer Open in Browser", () => {
  const harness = makeHarness();
  const hosted = harness.windows.createView("https://space.example/", null, "space");
  hosted.webContents.emit(
    "context-menu",
    {},
    {
      linkURL: "https://space.example/api/files/f1",
      frameURL: "https://space.example/chat/c1",
      frame: { origin: "https://space.example", url: "https://space.example/chat/c1" },
    },
  );
  assert.equal(harness.popups.length, 1);
  assert.deepEqual(labelsOf(harness.popups[0].template), ["Copy Link Address"]);

  // A Local Space loopback-to-canonical link is also internal to the Space.
  const local = harness.windows.createView("http://127.0.0.1:7337/", null, "space");
  local.webContents.emit(
    "context-menu",
    {},
    {
      linkURL: "http://neha-a1b2c3d4.localhost:7337/api/files/f2",
      frameURL: "http://127.0.0.1:7337/chat/c1",
      frame: { origin: "http://127.0.0.1:7337", url: "http://127.0.0.1:7337/chat/c1" },
    },
  );
  assert.equal(harness.popups.length, 2);
  assert.deepEqual(labelsOf(harness.popups[1].template), ["Copy Link Address"]);

  // The reverse canonical-to-loopback direction and a deployment root link are internal too.
  const canonical = harness.windows.createView(
    "http://neha-a1b2c3d4.localhost:7337/",
    null,
    "space",
  );
  canonical.webContents.emit(
    "context-menu",
    {},
    {
      linkURL: "http://127.0.0.1:7337/api/files/f3",
      frameURL: "http://neha-a1b2c3d4.localhost:7337/chat/c1",
      frame: {
        origin: "http://neha-a1b2c3d4.localhost:7337",
        url: "http://neha-a1b2c3d4.localhost:7337/chat/c1",
      },
    },
  );
  assert.equal(harness.popups.length, 3);
  assert.deepEqual(labelsOf(harness.popups[2].template), ["Copy Link Address"]);

  const root = harness.windows.createView("https://console.example/spaces", null, "root");
  root.webContents.emit(
    "context-menu",
    {},
    {
      linkURL: "https://console.example/account",
      frameURL: "https://console.example/spaces",
      frame: { origin: "https://console.example", url: "https://console.example/spaces" },
    },
  );
  assert.equal(harness.popups.length, 4);
  assert.deepEqual(labelsOf(harness.popups[3].template), ["Copy Link Address"]);

  // A genuine external link in the same Space still opens in the browser.
  hosted.webContents.emit(
    "context-menu",
    {},
    {
      linkURL: "https://docs.example.org/guide",
      frameURL: "https://space.example/chat/c1",
      frame: { origin: "https://space.example", url: "https://space.example/chat/c1" },
    },
  );
  assert.equal(harness.popups.length, 5);
  assert.deepEqual(labelsOf(harness.popups[4].template), ["Open in Browser", "Copy Link Address"]);
});

test("broken images omit Copy Image and destroyed views skip menu callbacks", () => {
  const broken = buildContextMenuTemplate(
    { mediaType: "image", hasImageContents: false, x: 5, y: 6 },
    buildContext(),
  );
  assert.deepEqual(broken, []);

  const harness = makeHarness({ platform: "darwin" });
  let destroyed = false;
  const view = harness.windows.createView("https://space.example/", null, "space");
  view.webContents.isDestroyed = () => destroyed;
  view.webContents.emit(
    "context-menu",
    {},
    {
      isEditable: true,
      dictionarySuggestions: ["hello"],
      mediaType: "image",
      hasImageContents: true,
      x: 10,
      y: 20,
    },
  );
  assert.equal(harness.popups.length, 1);
  destroyed = true;
  itemByLabel(harness.popups[0].template, "Copy Image").click();
  itemByLabel(harness.popups[0].template, "hello").click();
  assert.deepEqual(harness.imageCopies, []);
  assert.deepEqual(harness.misspellings, []);
});
