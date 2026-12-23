// The chooser must follow native update state through the push event alone: the
// user can cancel a download in the native dialog without any page visibility
// change, and the footer has to leave "Downloading…" and enable Update/Install.
// A pending QR scan owns the form: submit, cancel, input, and Back must not race
// the scanner, and the lock must be released however the scan settles.
import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import vm from "node:vm";

const ANDROID = dirname(dirname(fileURLToPath(import.meta.url)));
const source = readFileSync(join(ANDROID, "www", "chooser.js"), "utf8");
const errorSource = readFileSync(join(ANDROID, "www", "error.js"), "utf8");
const chooserHtml = readFileSync(join(ANDROID, "www", "index.html"), "utf8");
const errorHtml = readFileSync(join(ANDROID, "www", "error.html"), "utf8");
const styles = readFileSync(join(ANDROID, "www", "styles.css"), "utf8");

function shellTextAssets(directory = join(ANDROID, "www"), prefix = "") {
  const assets = {};
  const entries = readdirSync(directory, { withFileTypes: true }).sort((a, b) =>
    a.name.localeCompare(b.name),
  );
  for (const entry of entries) {
    const path = join(directory, entry.name);
    const name = prefix ? `${prefix}/${entry.name}` : entry.name;
    if (entry.isDirectory()) {
      Object.assign(assets, shellTextAssets(path, name));
    } else if (entry.isFile() && /\.(?:html|js|css)$/i.test(entry.name)) {
      assets[name] = readFileSync(path, "utf8");
    }
  }
  return assets;
}

function element(tag = "div") {
  const listeners = new Map();
  const removedClasses = [];
  return {
    tag,
    hidden: false,
    disabled: false,
    textContent: "",
    value: "",
    title: "",
    className: "",
    type: "",
    children: [],
    attributes: {},
    removedClasses,
    classList: {
      add() {},
      remove(name) {
        removedClasses.push(name);
      },
      toggle() {},
    },
    addEventListener(type, listener) {
      const entries = listeners.get(type) || [];
      entries.push(listener);
      listeners.set(type, entries);
    },
    fire(type, event) {
      for (const listener of listeners.get(type) || []) listener(event);
    },
    append(...nodes) {
      this.children.push(...nodes);
    },
    appendChild(node) {
      this.children.push(node);
    },
    replaceChildren() {
      this.children = [];
    },
    setAttribute(name, value) {
      this.attributes[name] = value;
    },
    removeAttribute() {},
    remove() {},
    focus() {},
    scrollIntoView() {},
    querySelector() {
      return null;
    },
    querySelectorAll() {
      return [];
    },
  };
}

function openChooser(initialUpdate, options = {}) {
  let update = initialUpdate;
  let pushState = options.pushState || { distributors: [], defaultDistributor: null, spaces: [] };
  let scan = options.scan || (async () => ({ cancelled: true }));
  let state = options.state || { origin: null, spaces: [], active: null, limit: 20 };
  const betaCalls = [];
  const connectCalls = [];
  const pushCalls = [];
  const forgetCalls = [];
  const syncCalls = [];
  const elements = new Map();
  const listeners = new Map();
  const docListeners = new Map();
  const intervals = [];
  const document = {
    hidden: false,
    body: element("body"),
    documentElement: options.documentElement,
    getElementById(id) {
      if (!elements.has(id)) elements.set(id, element(id));
      return elements.get(id);
    },
    createElement(tag) {
      return element(tag);
    },
    addEventListener(type, listener) {
      const entries = docListeners.get(type) || [];
      entries.push(listener);
      docListeners.set(type, entries);
    },
  };
  const plugin = {
    state: async () => state,
    syncCatalog: options.oldShell
      ? undefined
      : async () => {
          syncCalls.push("sync");
          if (options.syncCatalog) return options.syncCatalog();
          return state;
        },
    connect: async ({ address }) => {
      connectCalls.push(address);
      if (options.connectError) throw options.connectError;
    },
    forget: async ({ origin }) => {
      forgetCalls.push(origin);
      state = {
        ...state,
        spaces: state.spaces.filter((s) => s.origin !== origin),
      };
      pushState = {
        ...pushState,
        spaces: pushState.spaces.filter((s) => s.origin !== origin),
      };
      return { logoutConfirmed: true };
    },
    scanQr: () => scan(),
    updateState: async () => update,
    addListener(event, listener) {
      listeners.set(event, listener);
      return Promise.resolve({ remove() {} });
    },
    checkUpdate: async () => update,
    startUpdate: async () => {},
    setReceiveBeta: async ({ enabled }) => {
      betaCalls.push(enabled);
      if (options.betaError) throw options.betaError;
      update = { ...update, receiveBeta: enabled };
      return update;
    },
    pushState: async () => pushState,
    setPushEnabled: async (args) => {
      pushCalls.push({
        origin: args.origin,
        enabled: args.enabled,
        distributor: args.distributor,
      });
      if (options.pushError) throw options.pushError;
      pushState = {
        ...pushState,
        spaces: pushState.spaces.map((s) =>
          s.origin === args.origin
            ? {
                ...s,
                enabled: args.enabled,
                status: args.enabled ? "registering" : "off",
                distributor: args.enabled ? args.distributor : null,
              }
            : s,
        ),
      };
      return pushState;
    },
    setPushDistributor: async ({ distributor }) => {
      pushState = { ...pushState, defaultDistributor: distributor };
      return pushState;
    },
  };
  const sandbox = {
    Capacitor: { Plugins: { NehaSpace: plugin } },
    console,
    document,
    history: { replaceState() {} },
    location: { href: "https://localhost/index.html" },
    navigator: options.locale || { language: "en-US", languages: ["en-US"] },
    URL,
    setInterval() {
      intervals.push("timer");
    },
  };
  sandbox.window = sandbox;
  vm.createContext(sandbox);
  vm.runInContext(source, sandbox, { filename: "chooser.js" });
  return {
    body: document.body,
    element(id) {
      return document.getElementById(id);
    },
    hasListener(event) {
      return listeners.has(event);
    },
    update(next) {
      update = next;
    },
    setPushState(next) {
      pushState = next;
    },
    emit(event) {
      const listener = listeners.get(event);
      assert.ok(listener, `${event} listener is registered`);
      listener();
    },
    fireDocument(type) {
      for (const listener of docListeners.get(type) || []) listener();
    },
    setHidden(hidden) {
      document.hidden = hidden;
    },
    intervals,
    betaCalls,
    connectCalls,
    pushCalls,
    forgetCalls,
    syncCalls,
    scan(handler) {
      scan = handler;
    },
    back() {
      return sandbox.nehaChooserBack();
    },
  };
}

function openError(options = {}) {
  const elements = new Map();
  const document = {
    body: element("body"),
    documentElement: options.documentElement,
    getElementById(id) {
      if (!elements.has(id)) elements.set(id, element(id));
      return elements.get(id);
    },
    addEventListener() {},
  };
  const sandbox = {
    console,
    document,
    navigator: options.locale || { language: "en-US", languages: ["en-US"] },
  };
  if (options.plugin) sandbox.Capacitor = { Plugins: { NehaSpace: options.plugin } };
  sandbox.window = sandbox;
  vm.createContext(sandbox);
  vm.runInContext(errorSource, sandbox, { filename: "error.js" });
  return {
    body: document.body,
    element(id) {
      return document.getElementById(id);
    },
  };
}

async function settle() {
  for (let index = 0; index < 8; index++) await Promise.resolve();
}

test("the chooser follows native update events without polling or visibility changes", async () => {
  const downloading = {
    currentVersion: "2026.12.1",
    channel: "stable",
    status: "downloading",
    supported: true,
    availableVersion: "2026.12.2",
    availableVersionCode: 202612002,
    size: 8812544,
    cached: false,
  };
  const chooser = openChooser(downloading);
  await settle();

  const footer = chooser.element("update-footer");
  const action = chooser.element("update-action");
  assert.equal(chooser.hasListener("updateChanged"), true);
  assert.equal(footer.hidden, false);
  assert.equal(action.textContent, "Downloading…");
  assert.equal(action.disabled, true);

  // The native side cancels the download and reports the available update; the
  // page never becomes hidden and no timer runs.
  chooser.update({ ...downloading, status: "available" });
  chooser.emit("updateChanged");
  await settle();
  assert.equal(action.textContent, "Update to v2026.12.2 (8.4 MB)");
  assert.equal(action.disabled, false);

  // A verified APK that a later cancel kept cached offers Install.
  chooser.update({ ...downloading, status: "ready_to_install", cached: true });
  chooser.emit("updateChanged");
  await settle();
  assert.equal(action.textContent, "Install v2026.12.2");
  assert.equal(action.disabled, false);

  assert.deepEqual(chooser.intervals, []);
});

test("the chooser persists the Beta preference and shows the build's default", async () => {
  const idle = {
    currentVersion: "2026.12.0-beta.1",
    channel: "beta",
    status: "idle",
    supported: true,
    availableVersion: null,
    availableVersionCode: 0,
    size: 0,
    cached: false,
    receiveBeta: true,
    betaBuild: true,
  };
  const chooser = openChooser(idle);
  await settle();

  const toggle = chooser.element("update-beta");
  assert.equal(toggle.checked, true);
  assert.equal(toggle.attributes["aria-checked"], "true");
  assert.equal(toggle.disabled, false);

  // Turning Beta off keeps this Beta install; the next Stable release is the
  // way back and the hint says the app never downgrades.
  toggle.checked = false;
  toggle.fire("change");
  assert.equal(toggle.attributes["aria-checked"], "false");
  await settle();
  assert.deepEqual(chooser.betaCalls, [false]);
  assert.equal(toggle.checked, false);
  assert.equal(toggle.attributes["aria-checked"], "false");
  assert.match(chooser.element("update-beta-hint").textContent, /never downgrades/);
});

test("the Beta switch rolls back aria-checked when the native update fails", async () => {
  const chooser = openChooser(
    {
      currentVersion: "2026.12.0-beta.1",
      channel: "beta",
      status: "idle",
      supported: true,
      availableVersion: null,
      availableVersionCode: 0,
      size: 0,
      cached: false,
      receiveBeta: true,
      betaBuild: true,
    },
    { betaError: new Error("The Beta preference could not be saved.") },
  );
  await settle();

  const toggle = chooser.element("update-beta");
  assert.equal(toggle.attributes["aria-checked"], "true");
  toggle.checked = false;
  toggle.fire("change");
  assert.equal(toggle.attributes["aria-checked"], "false");
  await settle();

  assert.equal(toggle.checked, true);
  assert.equal(toggle.attributes["aria-checked"], "true");
  assert.equal(chooser.element("error").hidden, false);
  assert.equal(chooser.element("error").textContent, "Could not check for updates");
});

test("the chooser hands an exact scanned address to the connect flow", async () => {
  const chooser = openChooser(undefined);
  await settle();

  const scan = chooser.element("scan");
  assert.equal(scan.textContent, "Scan QR code");
  chooser.scan(async () => ({ value: "https://pc.ts.net/connect?pair=abc" }));
  scan.fire("click");
  await settle();

  // The /connect path and pair query must survive for the phone's ceremony.
  assert.deepEqual(chooser.connectCalls, ["https://pc.ts.net/connect?pair=abc"]);
  assert.equal(chooser.element("address").value, "https://pc.ts.net/connect?pair=abc");
  assert.equal(chooser.element("error").hidden, true);
});

test("a cancelled scan keeps the typed address and explains the note", async () => {
  const chooser = openChooser(undefined);
  await settle();
  const address = chooser.element("address");
  address.value = "https://typed.example.com";

  chooser.scan(async () => ({ cancelled: true }));
  chooser.element("scan").fire("click");
  await settle();

  assert.deepEqual(chooser.connectCalls, []);
  assert.equal(address.value, "https://typed.example.com");
  assert.equal(chooser.element("error").hidden, true);
  assert.equal(chooser.element("note").hidden, false);
  assert.match(chooser.element("note").textContent, /still type the address/);
});

test("a denied camera permission keeps manual entry and shows the native note", async () => {
  const chooser = openChooser(undefined);
  await settle();

  chooser.scan(async () => {
    const refusal = new Error(
      "Camera access is needed to scan a QR code. You can still type the address.",
    );
    refusal.code = "CAMERA_PERMISSION_DENIED";
    throw refusal;
  });
  chooser.element("scan").fire("click");
  await settle();

  assert.deepEqual(chooser.connectCalls, []);
  assert.equal(chooser.element("error").hidden, true);
  assert.match(chooser.element("note").textContent, /Camera access is needed/);
});

test("a refused scanned address stays editable and shows the native message", async () => {
  const chooser = openChooser(undefined, {
    connectError: new Error(
      "Remote Spaces require an encrypted https:// address; only a local address on this device may use http://.",
    ),
  });
  await settle();

  chooser.scan(async () => ({ value: "http://pc.ts.net/connect?pair=abc" }));
  chooser.element("scan").fire("click");
  await settle();

  const address = chooser.element("address");
  assert.equal(address.value, "http://pc.ts.net/connect?pair=abc");
  assert.equal(address.disabled, false);
  assert.equal(chooser.element("submit").disabled, false);
  assert.equal(chooser.element("submit").textContent, "Continue");
  assert.equal(chooser.element("scan").disabled, false);
  assert.equal(chooser.element("error").hidden, false);
  assert.match(chooser.element("error").textContent, /https:\/\//);
});

test("a pending scan locks the form and consumes Back", async () => {
  const chooser = openChooser(undefined, {
    state: {
      origin: "https://saved.example.com",
      spaces: [{ origin: "https://saved.example.com", label: "saved.example.com", active: true }],
      active: "https://saved.example.com",
      limit: 20,
    },
  });
  await settle();
  chooser.element("add").fire("click");
  const scan = chooser.element("scan");
  const submit = chooser.element("submit");
  const cancel = chooser.element("cancel");
  const address = chooser.element("address");
  const form = chooser.element("form");

  let finishScan;
  chooser.scan(
    () =>
      new Promise((resolve) => {
        finishScan = resolve;
      }),
  );
  scan.fire("click");
  await settle();

  assert.equal(form.hidden, false);
  assert.equal(scan.disabled, true);
  assert.equal(submit.disabled, true);
  assert.equal(cancel.disabled, true);
  assert.equal(address.disabled, true);

  // Back/Escape is consumed without closing the Add another form, and a stray
  // submit or cancel event cannot race the pending scanner.
  assert.equal(chooser.back(), true);
  form.fire("submit", { preventDefault() {} });
  cancel.fire("click");
  await settle();
  assert.equal(form.hidden, false);
  assert.deepEqual(chooser.connectCalls, []);

  finishScan({ cancelled: true });
  await settle();

  assert.equal(form.hidden, false);
  assert.equal(scan.disabled, false);
  assert.equal(submit.disabled, false);
  assert.equal(cancel.disabled, false);
  assert.equal(address.disabled, false);
  assert.equal(chooser.element("note").hidden, false);
  assert.match(chooser.element("note").textContent, /still type the address/);

  // With the lock released, Back closes the Add another form again.
  assert.equal(chooser.back(), true);
  assert.equal(form.hidden, true);
});

test("a synchronous scan failure releases the form lock", async () => {
  const chooser = openChooser(undefined);
  await settle();

  chooser.scan(() => {
    throw new Error("The scanner is unavailable.");
  });
  chooser.element("scan").fire("click");
  await settle();

  assert.equal(chooser.element("scan").disabled, false);
  assert.equal(chooser.element("submit").disabled, false);
  assert.equal(chooser.element("cancel").disabled, false);
  assert.equal(chooser.element("address").disabled, false);
  assert.equal(chooser.element("error").hidden, false);
  assert.match(chooser.element("error").textContent, /scanner is unavailable/);
});

test("a pending successful scan keeps the form busy while connecting", async () => {
  const chooser = openChooser(undefined);
  await settle();
  let finishScan;
  chooser.scan(
    () =>
      new Promise((resolve) => {
        finishScan = resolve;
      }),
  );
  chooser.element("scan").fire("click");
  await settle();

  assert.equal(chooser.element("submit").disabled, true);
  assert.equal(chooser.element("scan").disabled, true);

  finishScan({ value: "https://pc.ts.net/connect?pair=abc" });
  await settle();

  // A successful connect hands off to the Space WebView; the form stays busy
  // instead of re-enabling buttons beside a stale "Connecting…" label.
  assert.deepEqual(chooser.connectCalls, ["https://pc.ts.net/connect?pair=abc"]);
  assert.equal(chooser.element("address").value, "https://pc.ts.net/connect?pair=abc");
  assert.equal(chooser.element("submit").textContent, "Connecting…");
  assert.equal(chooser.element("scan").disabled, true);
  assert.equal(chooser.element("submit").disabled, true);
  assert.equal(chooser.element("address").disabled, true);
  assert.equal(chooser.element("cancel").disabled, true);
});

test("the Chinese chooser localizes its static copy, feedback, and updates", async () => {
  const documentElement = { lang: "" };
  const idle = {
    currentVersion: "2026.12.0",
    channel: "stable",
    status: "available",
    supported: true,
    availableVersion: "2026.12.2",
    availableVersionCode: 202612002,
    size: 8812544,
    cached: false,
  };
  const zh = { language: "zh-CN", languages: ["zh-CN"] };
  const chooser = openChooser(idle, { locale: zh, documentElement });
  await settle();

  assert.equal(documentElement.lang, "zh-CN");
  assert.deepEqual(chooser.body.removedClasses, ["booting"]);
  assert.equal(chooser.element("lede").textContent, "选择一个 Space。");
  assert.equal(chooser.element("spaces-title").textContent, "已保存的 Space");
  assert.equal(chooser.element("address-label").textContent, "Space 地址");
  assert.equal(chooser.element("hint").textContent, "邀请链接或浏览器地址栏中就有这个地址。");
  assert.equal(chooser.element("empty").textContent, "还没有保存的 Space。");
  assert.equal(chooser.element("add").textContent, "添加另一个 Space");
  assert.equal(chooser.element("scan").textContent, "扫码连接");
  assert.equal(chooser.element("submit").textContent, "继续");
  assert.equal(chooser.element("cancel").textContent, "取消");
  assert.equal(chooser.element("update-beta-label").textContent, "接收 Beta 预览版");
  assert.match(chooser.element("update-beta-hint").textContent, /不会降级/);
  assert.equal(chooser.element("update-action").textContent, "更新到 v2026.12.2（8.4 MB）");

  chooser.element("form").fire("submit", { preventDefault() {} });
  assert.equal(chooser.element("error").textContent, "请输入你的 Space 地址。");

  chooser.element("scan").fire("click");
  await settle();
  assert.equal(chooser.element("note").textContent, "已取消扫码。你仍可手动输入地址。");
  assert.equal(chooser.element("error").hidden, true);
});

test("the Chinese chooser localizes saved Space actions and stays in Space wording", async () => {
  const chooser = openChooser(undefined, {
    locale: { language: "zh-CN", languages: ["zh-CN"] },
    state: {
      origin: "https://a.example.com",
      spaces: [
        { origin: "https://a.example.com", label: "a.example.com", active: true },
        { origin: "https://b.example.com", label: "b.example.com" },
      ],
      active: "https://a.example.com",
      limit: 20,
    },
  });
  await settle();

  const [activeRow, idleRow] = chooser.element("spaces").children;
  const activeNameLine = activeRow.children[0].children[0];
  assert.equal(activeNameLine.children[0].textContent, "a.example.com");
  assert.equal(activeNameLine.children[1].textContent, "当前");
  const [open, remove] = activeRow.children[1].children;
  assert.equal(open.textContent, "打开");
  assert.equal(open.attributes["aria-label"], "打开 a.example.com");
  assert.equal(remove.textContent, "移除");
  assert.equal(remove.attributes["aria-label"], "移除并退出登录 a.example.com");

  const [switchButton] = idleRow.children[1].children;
  assert.equal(switchButton.textContent, "切换");
  assert.equal(switchButton.attributes["aria-label"], "切换到 b.example.com");
});

test("the bundled pages carry the ids their localized scripts rewrite", () => {
  assert.match(chooserHtml, /<body class="booting">/);
  assert.match(errorHtml, /<body class="booting">/);
  for (const id of [
    "lede",
    "spaces-title",
    "address-label",
    "hint",
    "empty",
    "add",
    "scan",
    "submit",
    "cancel",
    "push-title",
    "push-distributor-label",
    "update-action",
    "update-beta-label",
    "update-beta-hint",
  ]) {
    assert.match(chooserHtml, new RegExp(`id="${id}"`), `index.html has #${id}`);
  }
  for (const id of ["title", "detail", "retry", "choose"]) {
    assert.match(errorHtml, new RegExp(`id="${id}"`), `error.html has #${id}`);
  }
});

test("the Android shell assets avoid technical leaks and retired Chinese terms", () => {
  const assets = shellTextAssets();
  for (const file of ["index.html", "error.html", "chooser.js", "error.js", "styles.css"]) {
    assert.equal(typeof assets[file], "string", `www/${file} is a discovered text asset`);
  }
  // Runtime Chinese chooser assertions and the Web i18n guard cover structured
  // copy. For raw shell assets, strip only documented non-product compounds
  // before rejecting Space/workspace aliases; Canvas and English domain words
  // stay allowed because these files mix locales, identifiers, and comments.
  const forbidden = [
    ["deployment backup commands", /neha deployment backup/i],
    ["private config paths", /~\/\.config\/neha/i],
    ["raw HTTP status placeholders", /HTTP \{status\}/i],
    ["cookie terminology", /\bcookies?\b/i],
    ["retired Chinese terms", /计算机|凭据|子代理|运维|候选名单/],
  ];
  for (const [file, text] of Object.entries(assets)) {
    assert.equal(typeof text, "string", `${file} is a text asset`);
    for (const [label, pattern] of forbidden) {
      assert.equal(
        pattern.test(text),
        false,
        `${file} contains ${label}: ${text.match(pattern)?.[0]}`,
      );
    }
    const spaceAliases = text.replace(
      /磁盘空间|存储空间|可用空间|清理空间|剩余空间|空间不足/g,
      " ",
    );
    assert.equal(spaceAliases.includes("空间"), false, `${file} contains a retired Space alias`);
    const workspaceAliases = text.replace(/工作区导航/g, " ");
    assert.equal(
      workspaceAliases.includes("工作区"),
      false,
      `${file} contains a retired workspace alias`,
    );
  }
  assert.doesNotMatch(styles, /font-weight:\s*(?:550|650)\s*;/i);
  const betaInput = chooserHtml.match(/<input\b[^>]*\bid="update-beta"[^>]*>/)?.[0];
  assert.ok(betaInput, "index.html has the Beta checkbox");
  assert.match(betaInput, /\brole="switch"/);
  assert.match(betaInput, /\baria-checked="false"/);
});

test("the error page follows the device language for its copy and actions", async () => {
  const english = openError();
  assert.deepEqual(english.body.removedClasses, ["booting"]);
  assert.equal(english.element("title").textContent, "This Space cannot be reached.");
  assert.equal(english.element("detail").textContent, "Check the connection and try again.");
  assert.equal(english.element("retry").textContent, "Try again");
  assert.equal(english.element("choose").textContent, "Change Space");
  english.element("retry").fire("click");
  await settle();
  assert.equal(english.element("error").textContent, "Open this screen in the Neha app to retry.");
  english.element("choose").fire("click");
  await settle();
  assert.equal(
    english.element("error").textContent,
    "Open this screen in the Neha app to change the Space.",
  );

  const documentElement = { lang: "" };
  const chinese = openError({
    locale: { language: "zh-CN", languages: ["zh-CN"] },
    documentElement,
  });
  assert.equal(documentElement.lang, "zh-CN");
  assert.equal(chinese.element("title").textContent, "无法连接这个 Space。");
  assert.equal(chinese.element("detail").textContent, "请检查网络连接后重试。");
  assert.equal(chinese.element("retry").textContent, "重试");
  assert.equal(chinese.element("choose").textContent, "切换 Space");
  chinese.element("retry").fire("click");
  await settle();
  assert.equal(chinese.element("error").textContent, "请在 Neha 应用中打开此页面以重试。");
});

test("the error page restores its localized retry action after a failed retry", async () => {
  const chinese = openError({
    locale: { language: "zh-CN", languages: ["zh-CN"] },
    plugin: {
      retry: async () => {
        throw new Error("");
      },
    },
  });
  chinese.element("retry").fire("click");
  assert.equal(chinese.element("retry").disabled, true);
  assert.equal(chinese.element("retry").textContent, "正在重试…");
  await settle();
  assert.equal(chinese.element("retry").disabled, false);
  assert.equal(chinese.element("retry").textContent, "重试");
  assert.equal(chinese.element("error").textContent, "仍然无法连接这个 Space。");
});

test("UnifiedPush stays completely hidden when zero distributors are installed", async () => {
  const chooser = openChooser(undefined, {
    state: {
      origin: "https://a.example.com",
      spaces: [{ origin: "https://a.example.com", label: "a.example.com", active: true }],
      active: "https://a.example.com",
      limit: 20,
    },
    pushState: {
      distributors: [],
      defaultDistributor: null,
      spaces: [
        { origin: "https://a.example.com", label: "a.example.com", enabled: false, status: "off" },
      ],
    },
  });
  await settle();

  assert.equal(chooser.element("push-section").hidden, true);
});

test("UnifiedPush renders distributor picker and per-Space toggle when a distributor exists", async () => {
  const initialPush = {
    distributors: [
      { pkg: "io.heckel.ntfy", label: "ntfy" },
      { pkg: "org.unifiedpush.distributor.nextpush", label: "NextPush" },
    ],
    defaultDistributor: "io.heckel.ntfy",
    spaces: [
      {
        origin: "https://a.example.com",
        label: "a.example.com",
        enabled: false,
        status: "off",
        distributor: null,
      },
      {
        origin: "https://27loajpwfzhrnydt.p2p.neha.invalid",
        label: "Home",
        enabled: true,
        status: "pending",
        distributor: "io.heckel.ntfy",
      },
    ],
  };
  const chooser = openChooser(undefined, {
    state: {
      origin: "https://a.example.com",
      spaces: [
        { origin: "https://a.example.com", label: "a.example.com", active: true },
        {
          origin: "https://27loajpwfzhrnydt.p2p.neha.invalid",
          label: "Home",
          active: false,
          direct: true,
        },
      ],
      active: "https://a.example.com",
      limit: 20,
    },
    pushState: initialPush,
  });
  await settle();

  assert.equal(chooser.element("push-section").hidden, false);
  assert.equal(chooser.hasListener("pushChanged"), true);
  const select = chooser.element("push-distributor");
  assert.equal(select.children.length, 2);
  assert.equal(select.value, "io.heckel.ntfy");
  assert.equal(chooser.element("push-spaces").children.length, 2);
  const directPushRow = chooser.element("push-spaces").children[1];
  assert.equal(directPushRow.children[0].children[1].textContent, "Home");
  assert.equal(directPushRow.children[1].textContent, "Connecting…");

  const [row] = chooser.element("push-spaces").children;
  const toggle = row.children[0].children[0];
  assert.equal(toggle.attributes.role, "switch");
  assert.equal(toggle.checked, false);
  assert.equal(toggle.attributes["aria-checked"], "false");
  assert.equal(row.children[1].textContent, "Off");

  toggle.checked = true;
  toggle.fire("change");
  assert.equal(toggle.attributes["aria-checked"], "true");
  await settle();

  assert.deepEqual(chooser.pushCalls, [
    { origin: "https://a.example.com", enabled: true, distributor: "io.heckel.ntfy" },
  ]);
  const [updatedRow] = chooser.element("push-spaces").children;
  assert.equal(updatedRow.children[0].children[0].attributes["aria-checked"], "true");
  assert.equal(updatedRow.children[1].textContent, "Connecting…");

  const directToggle = chooser.element("push-spaces").children[1].children[0].children[0];
  assert.equal(directToggle.attributes["aria-checked"], "true");
  directToggle.checked = false;
  directToggle.fire("change");
  assert.equal(directToggle.attributes["aria-checked"], "false");
  await settle();
  assert.deepEqual(chooser.pushCalls[1], {
    origin: "https://27loajpwfzhrnydt.p2p.neha.invalid",
    enabled: false,
    distributor: "io.heckel.ntfy",
  });
  assert.equal(
    chooser.element("push-spaces").children[1].children[0].children[0].attributes["aria-checked"],
    "false",
  );

  // Distributor NEW_ENDPOINT pushes active state via pushChanged.
  chooser.setPushState({
    ...initialPush,
    spaces: [
      {
        origin: "https://a.example.com",
        label: "a.example.com",
        enabled: true,
        status: "active",
        distributor: "io.heckel.ntfy",
      },
    ],
  });
  chooser.emit("pushChanged");
  await settle();
  const [activeRow] = chooser.element("push-spaces").children;
  assert.equal(activeRow.children[1].textContent, "On");
});

test("UnifiedPush permission denial shows a note and restores the toggle", async () => {
  const denied = new Error("Allow notifications to enable UnifiedPush.");
  denied.code = "NOTIFICATION_PERMISSION_DENIED";
  const chooser = openChooser(undefined, {
    locale: { language: "zh-CN", languages: ["zh-CN"] },
    pushError: denied,
    pushState: {
      distributors: [{ pkg: "io.heckel.ntfy", label: "ntfy" }],
      defaultDistributor: "io.heckel.ntfy",
      spaces: [
        { origin: "https://a.example.com", label: "a.example.com", enabled: false, status: "off" },
      ],
    },
  });
  await settle();

  assert.equal(chooser.element("push-title").textContent, "通知（UnifiedPush）");
  const [row] = chooser.element("push-spaces").children;
  const toggle = row.children[0].children[0];
  assert.equal(toggle.attributes["aria-checked"], "false");
  toggle.checked = true;
  toggle.fire("change");
  assert.equal(toggle.attributes["aria-checked"], "true");
  await settle();

  const restoredRow = chooser.element("push-spaces").children[0];
  assert.equal(restoredRow.children[0].children[0].checked, false);
  assert.equal(restoredRow.children[0].children[0].attributes["aria-checked"], "false");
  assert.equal(chooser.element("error").hidden, true);
  assert.match(chooser.element("note").textContent, /Allow notifications/);
});

test("chooser unlocks the connect form on visibilitychange and authEnded after Custom Tabs handoff", async () => {
  const chooser = openChooser(undefined);
  await settle();

  const address = chooser.element("address");
  const submit = chooser.element("submit");
  const scan = chooser.element("scan");
  const form = chooser.element("form");

  address.value = "https://neha.example.com/space-invite#tok1234567890123456";
  form.fire("submit", { preventDefault() {} });
  await settle();

  // Immediately after handoff, the form stays busy while Custom Tabs is opening.
  assert.equal(submit.disabled, true);
  assert.equal(address.disabled, true);
  assert.equal(scan.disabled, true);
  assert.equal(submit.textContent, "Connecting…");

  // Returning from a cancelled/declined Custom Tab fires visibilitychange and unlocks the form.
  chooser.setHidden(false);
  chooser.fireDocument("visibilitychange");
  await settle();

  assert.equal(submit.disabled, false);
  assert.equal(address.disabled, false);
  assert.equal(scan.disabled, false);
  assert.equal(submit.textContent, "Continue");

  // Also test authEnded (e.g. no browser installed, chooser stayed visible the whole time).
  address.value = "https://neha.example.com/space-invite#tok1234567890123456";
  form.fire("submit", { preventDefault() {} });
  await settle();
  assert.equal(submit.disabled, true);

  assert.equal(chooser.hasListener("authEnded"), true);
  chooser.emit("authEnded");
  await settle();

  assert.equal(submit.disabled, false);
  assert.equal(address.disabled, false);
  assert.equal(scan.disabled, false);
  assert.equal(submit.textContent, "Continue");
});

test("forgetting a non-active Space refreshes UnifiedPush rows and removes the forgotten Space", async () => {
  const chooser = openChooser(undefined, {
    state: {
      origin: "https://a.example.com",
      spaces: [
        { origin: "https://a.example.com", label: "a.example.com", active: true },
        { origin: "https://b.example.com", label: "b.example.com", active: false },
      ],
      active: "https://a.example.com",
      limit: 20,
    },
    pushState: {
      distributors: [{ pkg: "io.heckel.ntfy", label: "ntfy" }],
      defaultDistributor: "io.heckel.ntfy",
      spaces: [
        { origin: "https://a.example.com", label: "a.example.com", enabled: false, status: "off" },
        { origin: "https://b.example.com", label: "b.example.com", enabled: false, status: "off" },
      ],
    },
  });
  await settle();

  assert.equal(chooser.element("push-spaces").children.length, 2);

  // Trigger Remove -> confirm Remove on the non-active Space b.example.com.
  const idleRow = chooser.element("spaces").children[1];
  const actions = idleRow.children[1];
  idleRow.querySelector = (sel) => (sel === ".space-actions" ? actions : null);
  const removeBtn = actions.children[1];
  removeBtn.fire("click");
  // Confirmation panel is appended as the 3rd child of idleRow.
  const confirmPanel = idleRow.children[2];
  const confirmRemoveBtn = confirmPanel.children[1].children[1];
  confirmRemoveBtn.fire("click");
  await settle();

  assert.deepEqual(chooser.forgetCalls, ["https://b.example.com"]);
  assert.equal(chooser.element("push-spaces").children.length, 1);
  assert.equal(
    chooser.element("push-spaces").children[0].children[0].children[1].textContent,
    "a.example.com",
  );
});

test("the chooser merges a Hosted catalog sync without changing the active Space", async () => {
  const local = {
    origin: "https://team.example.com",
    spaces: [{ origin: "https://team.example.com", label: "team.example.com", active: true }],
    active: "https://team.example.com",
    limit: 20,
  };
  const merged = {
    origin: "https://team.example.com",
    spaces: [
      { origin: "https://team.example.com", label: "team.example.com", active: true },
      { origin: "https://ops.example.com", label: "ops.example.com", active: false },
    ],
    active: "https://team.example.com",
    limit: 20,
  };
  const chooser = openChooser(undefined, {
    state: local,
    syncCatalog: () => merged,
  });
  await settle();

  assert.deepEqual(chooser.syncCalls, ["sync"]);
  assert.equal(chooser.element("spaces").children.length, 2);
  assert.equal(
    chooser.element("spaces").children[1].children[0].children[0].children[0].textContent,
    "ops.example.com",
  );
});

test("an offline catalog sync keeps the locally saved list", async () => {
  const chooser = openChooser(undefined, {
    state: {
      origin: "https://team.example.com",
      spaces: [{ origin: "https://team.example.com", label: "team.example.com", active: true }],
      active: "https://team.example.com",
      limit: 20,
    },
    syncCatalog: async () => {
      throw new Error("offline");
    },
  });
  await settle();

  assert.equal(chooser.syncCalls.length, 1);
  assert.equal(chooser.element("spaces").children.length, 1);
  assert.equal(chooser.element("error").hidden, true);
});

test("an older shell without catalog sync still loads the saved list", async () => {
  const chooser = openChooser(undefined, {
    oldShell: true,
    state: {
      origin: "https://team.example.com",
      spaces: [{ origin: "https://team.example.com", label: "team.example.com", active: true }],
      active: "https://team.example.com",
      limit: 20,
    },
  });
  await settle();

  assert.equal(chooser.syncCalls.length, 0);
  assert.equal(chooser.element("spaces").children.length, 1);
  assert.equal(chooser.element("error").hidden, true);
});

test("a scanned connect code and a mixed link reach the native connect flow verbatim", async () => {
  const code = "neha-connect/1:AQDtSSjGKNHCxurpAziQWZVhKVknOlxj-TY2wUYUrIc30QE";
  const mixed = `https://pc.ts.net/connect?pair=abc#p2p=${code}`;

  const chooser = openChooser(undefined);
  await settle();

  // The chooser does not interpret the code: the native side confirms, pairs,
  // and saves the direct Space. The exact text must arrive unchanged.
  chooser.scan(async () => ({ value: code }));
  chooser.element("scan").fire("click");
  await settle();
  assert.deepEqual(chooser.connectCalls, [code]);
  assert.equal(chooser.element("address").value, code);
  assert.equal(chooser.element("submit").textContent, "Connecting…");

  // A mixed link keeps its fragment, which a browser would drop.
  chooser.element("form").fire("submit", { preventDefault() {} });
  await settle();
  chooser.element("address").value = mixed;
  chooser.element("form").fire("submit", { preventDefault() {} });
  await settle();
  assert.equal(chooser.connectCalls[chooser.connectCalls.length - 1], mixed);
});

test("a declined direct pairing is a note that unlocks the form, not an error", async () => {
  const cancelled = new Error("");
  cancelled.code = "DIRECT_PAIR_CANCELLED";
  const chooser = openChooser(undefined, { connectError: cancelled });
  await settle();

  const address = chooser.element("address");
  address.value = "neha-connect/1:AQDtSSjGKNHCxurpAziQWZVhKVknOlxj-TY2wUYUrIc30QE";
  chooser.element("form").fire("submit", { preventDefault() {} });
  await settle();

  assert.equal(chooser.element("submit").disabled, false);
  assert.equal(chooser.element("scan").disabled, false);
  assert.equal(address.disabled, false);
  assert.equal(chooser.element("submit").textContent, "Continue");
  assert.equal(chooser.element("error").hidden, true);
  assert.equal(chooser.element("note").hidden, false);
  assert.match(chooser.element("note").textContent, /Connecting was cancelled/);

  // A refused pairing keeps the native words as an error on the address field.
  const refused = openChooser(undefined, {
    connectError: new Error("That connect code is no longer valid or was refused."),
  });
  await settle();
  refused.element("address").value =
    "neha-connect/1:AQDtSSjGKNHCxurpAziQWZVhKVknOlxj-TY2wUYUrIc30QE";
  refused.element("form").fire("submit", { preventDefault() {} });
  await settle();
  assert.equal(refused.element("submit").disabled, false);
  assert.equal(refused.element("error").hidden, false);
  assert.match(refused.element("error").textContent, /no longer valid/);
});

test("a direct Space confirms removal with direct wording and keeps its name", async () => {
  const chooser = openChooser(undefined, {
    locale: { language: "zh-CN", languages: ["zh-CN"] },
    state: {
      origin: "https://a.example.com",
      spaces: [
        { origin: "https://a.example.com", label: "a.example.com", active: true },
        {
          origin: "https://27loajpwfzhrnydt.p2p.neha.invalid",
          label: "家里",
          active: false,
          direct: true,
        },
      ],
      active: "https://a.example.com",
      limit: 20,
    },
  });
  await settle();

  const directRow = chooser.element("spaces").children[1];
  assert.equal(directRow.children[0].children[0].children[0].textContent, "家里");
  const actions = directRow.children[1];
  directRow.querySelector = (sel) => (sel === ".space-actions" ? actions : null);
  actions.children[1].fire("click");
  const panel = directRow.children[2];
  assert.match(panel.children[0].textContent, /移除此设备之前，电脑仍会把它记为已配对/);
  assert.doesNotMatch(panel.children[0].textContent, /退出登录/);

  // An ordinary Space keeps the sign-out wording.
  const webRow = chooser.element("spaces").children[0];
  const webActions = webRow.children[1];
  webRow.querySelector = (sel) => (sel === ".space-actions" ? webActions : null);
  webActions.children[1].fire("click");
  assert.match(webRow.children[2].children[0].textContent, /退出登录/);
});
