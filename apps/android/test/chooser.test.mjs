// The shell's first screen is a Space chooser, not a form: scanning is the
// primary action, the address field lives in a bottom sheet that is the only
// thing that opens the keyboard, and every panel is one Back away from the
// surface it came from.
//
// These tests drive initChooser (www/chooser.js) and initError (www/error.js)
// directly against a minimal DOM and a fake NehaSpace bridge without vm.
// They assert what a reader can see and what the native side receives, so a
// changed selector, a leaked pairing code, or a lost focus restoration fails
// here.
import assert from "node:assert/strict";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import chooserModule from "../www/chooser.js";
import errorModule from "../www/error.js";

const { initChooser } = chooserModule;
const { initError } = errorModule;

const ANDROID = dirname(dirname(fileURLToPath(import.meta.url)));
const modelSource = readFileSync(join(ANDROID, "www", "chooser-model.js"), "utf8");
const source = readFileSync(join(ANDROID, "www", "chooser.js"), "utf8");
const chooserHtml = readFileSync(join(ANDROID, "www", "index.html"), "utf8");
const errorHtml = readFileSync(join(ANDROID, "www", "error.html"), "utf8");
const styles = readFileSync(join(ANDROID, "www", "styles.css"), "utf8");

const PANEL_IDS = [
  "panel-address",
  "panel-help",
  "panel-settings",
  "panel-version",
  "panel-notifications",
  "panel-manage",
  "panel-remove",
];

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

function createNode(tag, document) {
  const listeners = new Map();
  const classes = new Set();
  const node = {
    tagName: tag,
    hidden: false,
    disabled: false,
    checked: false,
    inert: false,
    textContent: "",
    value: "",
    placeholder: "",
    title: "",
    className: "",
    type: "",
    scrollTop: 0,
    children: [],
    attributes: {},
    focusCount: 0,
    classList: {
      add(name) {
        classes.add(name);
      },
      remove(name) {
        classes.delete(name);
      },
      toggle(name, force) {
        const next = force === undefined ? !classes.has(name) : force;
        if (next) classes.add(name);
        else classes.delete(name);
        return next;
      },
      contains(name) {
        return classes.has(name);
      },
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
    appendChild(child) {
      this.children.push(child);
    },
    replaceChildren(...nodes) {
      this.children = [...nodes];
    },
    setAttribute(name, value) {
      this.attributes[name] = String(value);
    },
    getAttribute(name) {
      return this.attributes[name] ?? null;
    },
    removeAttribute(name) {
      delete this.attributes[name];
    },
    remove() {},
    focus() {
      this.focusCount += 1;
      document.activeElement = this;
    },
    scrollIntoView() {},
    querySelector() {
      return null;
    },
    querySelectorAll() {
      return [];
    },
  };
  return node;
}

/**
 * Seeds the fake elements with the attributes the shipped page declares, so a
 * test starts from the state a reader sees rather than from an all-empty node
 * that quietly disagrees with index.html.
 */
function seedFromHtml(document) {
  const tag = /<([a-zA-Z][\w-]*)(\s[^>]*)?>/g;
  let match = tag.exec(chooserHtml);
  while (match) {
    const attributes = {};
    const attribute = /([\w-]+)(?:="([^"]*)")?/g;
    let found = attribute.exec(match[2] || "");
    while (found) {
      attributes[found[1]] = found[2] ?? "";
      found = attribute.exec(match[2] || "");
    }
    const id = attributes.id;
    if (id) {
      const node = document.getElementById(id);
      node.tagName = match[1].toLowerCase();
      for (const [name, value] of Object.entries(attributes)) {
        if (name === "id") continue;
        node.attributes[name] = value;
      }
      if ("hidden" in attributes) node.hidden = true;
      if ("disabled" in attributes) node.disabled = true;
      if (attributes.placeholder !== undefined) node.placeholder = attributes.placeholder;
      if (attributes.type !== undefined) node.type = attributes.type;
    }
    match = tag.exec(chooserHtml);
  }
}

function openChooser(options = {}) {
  let state = options.state || { origin: null, spaces: [], active: null, limit: 20 };
  let update = options.update || null;
  let pushState = options.pushState || { distributors: [], defaultDistributor: null, spaces: [] };
  let scan = options.scan || (async () => ({ cancelled: true }));
  let nextCheck = options.nextCheck || update;
  let deferCheck = options.checkDeferred === true;
  const calls = {
    connect: [],
    forget: [],
    switch: [],
    push: [],
    distributor: [],
    transport: [],
    realtime: [],
    battery: 0,
    custom: [],
    sync: 0,
    scan: 0,
    checkUpdate: 0,
    startUpdate: 0,
  };
  const elements = new Map();
  const listeners = new Map();
  const documentListeners = new Map();
  const document = {
    hidden: false,
    activeElement: null,
    body: createNode("body", null),
    documentElement: options.documentElement,
    getElementById(id) {
      if (!elements.has(id)) elements.set(id, createNode("div", document));
      return elements.get(id);
    },
    createElement(tag) {
      return createNode(tag, document);
    },
    createElementNS(_namespace, tag) {
      return createNode(tag, document);
    },
    addEventListener(type, listener) {
      const entries = documentListeners.get(type) || [];
      entries.push(listener);
      documentListeners.set(type, entries);
    },
  };
  document.body.ownerDocument = document;
  seedFromHtml(document);

  const plugin = {
    state: async () => state,
    syncCatalog: options.oldShell
      ? undefined
      : async () => {
          calls.sync += 1;
          if (options.syncCatalog) return options.syncCatalog(state);
          return state;
        },
    connect: async ({ address }) => {
      calls.connect.push(address);
      if (options.connectError) throw options.connectError;
    },
    scanQr: () => {
      calls.scan += 1;
      return scan();
    },
    switchSpace: async ({ origin }) => {
      calls.switch.push(origin);
      if (options.switchError) throw options.switchError;
    },
    forget: async ({ origin }) => {
      calls.forget.push(origin);
      state = { ...state, spaces: state.spaces.filter((space) => space.origin !== origin) };
      pushState = {
        ...pushState,
        spaces: pushState.spaces.filter((space) => space.origin !== origin),
      };
      if (options.forgetError) throw options.forgetError;
      return { logoutConfirmed: options.logoutConfirmed !== false };
    },
    updateState: async () => update,
    checkUpdate: async () => {
      calls.checkUpdate += 1;
      if (options.checkError) throw options.checkError;
      if (deferCheck) {
        deferCheck = false;
        return await new Promise((resolve) => {
          resolveCheck = resolve;
        });
      }
      update = nextCheck;
      return update;
    },
    startUpdate: async () => {
      calls.startUpdate += 1;
      if (options.startError) throw options.startError;
    },
    pushState: async () => {
      if (options.pushStateError) throw options.pushStateError;
      return pushState;
    },
    setPushEnabled: async (args) => {
      calls.push.push({
        origin: args.origin,
        enabled: args.enabled,
        transport: args.transport,
      });
      if (options.pushError) throw options.pushError;
      pushState = {
        ...pushState,
        spaces: pushState.spaces.map((space) =>
          space.origin === args.origin
            ? {
                ...space,
                enabled: args.enabled,
                status: args.enabled ? "active" : "off",
                transport: args.enabled ? (args.transport ?? null) : null,
                distributor:
                  args.enabled && args.transport && args.transport !== "builtin"
                    ? args.transport
                    : null,
              }
            : space,
        ),
      };
      return pushState;
    },
    setPushDistributor: async ({ distributor }) => {
      calls.distributor.push(distributor);
      if (options.distributorError) throw options.distributorError;
      pushState = { ...pushState, defaultDistributor: distributor };
      return pushState;
    },
    setPushTransport: async ({ transport }) => {
      calls.transport.push(transport);
      if (options.transportError) throw options.transportError;
      pushState = {
        ...pushState,
        transport,
        defaultDistributor: transport === "builtin" ? pushState.defaultDistributor : transport,
      };
      return pushState;
    },
    setPushRealtime: async ({ enabled }) => {
      calls.realtime.push(enabled);
      if (options.realtimeError) throw options.realtimeError;
      pushState = {
        ...pushState,
        builtIn: { ...(pushState.builtIn || {}), realtime: enabled },
      };
      return pushState;
    },
    openBatterySettings: async () => {
      calls.battery += 1;
      if (options.batteryError) throw options.batteryError;
    },
    setPushCustomRelay: async ({ url, token }) => {
      calls.custom.push({ action: "set", url, token });
      if (options.customError) throw options.customError;
      pushState = {
        ...pushState,
        builtIn: { ...(pushState.builtIn || {}), available: true },
        customRelay: { configured: true, url },
        spaces: pushState.spaces.map((space) => ({ ...space, builtInAvailable: true })),
      };
      return pushState;
    },
    clearPushCustomRelay: async () => {
      calls.custom.push({ action: "clear" });
      if (options.customError) throw options.customError;
      pushState = {
        ...pushState,
        builtIn: { ...(pushState.builtIn || {}), available: false },
        customRelay: { configured: false, url: null },
        spaces: pushState.spaces.map((space) => ({ ...space, builtInAvailable: false })),
      };
      return pushState;
    },
    addListener(event, listener) {
      listeners.set(event, listener);
      return Promise.resolve({ remove() {} });
    },
  };

  const replacedUrls = [];
  let resolveCheck = null;
  const history = {
    replaceState(_state, _title, url) {
      replacedUrls.push(url);
    },
  };
  const location = { href: options.href || "https://localhost/index.html" };
  const navigator = options.locale || { language: "en-US", languages: ["en-US"] };
  const win = {
    Capacitor: { Plugins: { NehaSpace: plugin } },
    document,
    history,
    location,
    navigator,
  };
  const controller = initChooser({ window: win, document, navigator, history, location });

  return {
    body: document.body,
    calls,
    replacedUrls,
    el(id) {
      return document.getElementById(id);
    },
    panel() {
      for (const id of PANEL_IDS) {
        if (!document.getElementById(id).hidden) return id.replace("panel-", "");
      }
      return null;
    },
    sheetOpen() {
      return document.getElementById("shade").hidden === false;
    },
    active() {
      return document.activeElement;
    },
    setUpdate(next) {
      update = next;
      nextCheck = next;
    },
    resolveCheck(value) {
      update = value;
      nextCheck = value;
      const resolve = resolveCheck;
      resolveCheck = null;
      if (resolve) resolve(value);
    },
    emit(event) {
      const listener = listeners.get(event);
      assert.ok(listener, `${event} listener is registered`);
      listener();
    },
    fireDocument(type) {
      for (const listener of documentListeners.get(type) || []) listener();
    },
    setHidden(hidden) {
      document.hidden = hidden;
    },
    scan(handler) {
      scan = handler;
    },
    back() {
      assert.equal(win.nehaChooserBack, controller.back);
      return win.nehaChooserBack();
    },
    escape() {
      let prevented = false;
      for (const listener of documentListeners.get("keydown") || []) {
        listener({
          key: "Escape",
          preventDefault() {
            prevented = true;
          },
        });
      }
      return prevented;
    },
  };
}

function openError(options = {}) {
  const elements = new Map();
  const document = {
    body: createNode("body", null),
    documentElement: options.documentElement,
    getElementById(id) {
      if (!elements.has(id)) elements.set(id, createNode("div", document));
      return elements.get(id);
    },
    addEventListener() {},
  };
  const navigator = options.locale || { language: "en-US", languages: ["en-US"] };
  const win = { document, navigator };
  if (options.plugin) win.Capacitor = { Plugins: { NehaSpace: options.plugin } };
  initError({ window: win, document, navigator });
  return {
    body: document.body,
    el(id) {
      return document.getElementById(id);
    },
  };
}

async function settle() {
  for (let index = 0; index < 12; index++) await Promise.resolve();
}

function savedState(spaces, active = spaces[0]?.origin ?? null) {
  return {
    origin: active,
    spaces: spaces.map((space) => ({ ...space, active: space.origin === active })),
    active,
    limit: 20,
  };
}

const TWO_SPACES = savedState([
  { origin: "https://studio.example.com", label: "studio.example.com" },
  { origin: "https://home.example.com", label: "Home", direct: true },
]);

test("a cold start shows the chooser and leaves the keyboard closed", async () => {
  const chooser = openChooser();
  await settle();

  assert.equal(chooser.el("home").hidden, false);
  assert.equal(chooser.el("saved").hidden, true);
  assert.equal(chooser.el("scan").hidden, false);
  assert.equal(chooser.el("manual").hidden, false);
  assert.equal(chooser.el("help").hidden, false);
  assert.equal(chooser.el("add").hidden, true);
  assert.equal(chooser.el("nav-back").hidden, true);
  assert.equal(chooser.el("lede").textContent, "Connect your Space");
  assert.equal(chooser.sheetOpen(), false);

  // Nothing on the first screen may summon the keyboard: the address field is
  // only created and focused by the sheet that asks for an address.
  assert.equal(chooser.el("address").focusCount, 0);
  assert.equal(chooser.panel(), null);
  assert.equal(chooser.calls.scan, 0);
});

test("a saved list replaces the welcome actions with rows and an add button", async () => {
  const chooser = openChooser({ state: TWO_SPACES });
  await settle();

  assert.equal(chooser.el("saved").hidden, false);
  assert.equal(chooser.el("home").hidden, true);
  assert.equal(chooser.el("spaces-title").textContent, "Choose a Space");
  const rows = chooser.el("spaces").children;
  assert.equal(rows.length, 2);

  const active = rows[0];
  assert.equal(active.attributes["data-origin"], "https://studio.example.com");
  const [open, more] = active.children;
  assert.equal(open.attributes["aria-current"], "true");
  assert.equal(open.attributes["aria-label"], "Open studio.example.com");
  assert.equal(open.children[1].children[0].textContent, "studio.example.com");
  assert.equal(open.children[1].children[0].classList.contains("mono"), true);
  assert.equal(open.children[1].children[1].textContent, "Current");
  assert.equal(more.attributes["aria-label"], "Manage studio.example.com");

  // A direct Space keeps its name and is told apart from a web Space.
  const direct = rows[1];
  assert.equal(direct.children[0].attributes["aria-label"], "Switch to Home");
  assert.equal(direct.children[0].children[1].children[0].textContent, "Home");
  assert.equal(direct.children[0].children[1].children[0].classList.contains("mono"), false);

  assert.equal(chooser.el("add").hidden, false);
  assert.equal(chooser.el("add-label").textContent, "Add a Space");
});

test("the row menu removes a Space only after its own confirmation", async () => {
  const chooser = openChooser({ state: TWO_SPACES });
  await settle();

  const directRow = chooser.el("spaces").children[1];
  const more = directRow.children[1];
  more.fire("click");
  assert.equal(chooser.panel(), "manage");
  assert.equal(chooser.el("sheet-title").textContent, "Home");
  assert.equal(chooser.active(), chooser.el("sheet"));

  chooser.el("manage-remove").fire("click");
  assert.equal(chooser.panel(), "remove");
  assert.equal(chooser.el("sheet-title").textContent, "Remove from this device?");
  assert.equal(chooser.active(), chooser.el("remove-cancel"));
  // A direct Space has no session to end; the wording must not promise one.
  assert.match(chooser.el("remove-text").textContent, /keeps this device paired/);
  assert.doesNotMatch(chooser.el("remove-text").textContent, /signs this device out/);
  assert.deepEqual(chooser.calls.forget, []);

  chooser.el("remove-confirm").fire("click");
  await settle();

  assert.deepEqual(chooser.calls.forget, ["https://home.example.com"]);
  assert.equal(chooser.sheetOpen(), false);
  assert.equal(chooser.el("spaces").children.length, 1);
  assert.equal(chooser.active(), chooser.el("add"));
});

test("a web Space confirms removal with sign-out wording and can be cancelled", async () => {
  const chooser = openChooser({ state: TWO_SPACES });
  await settle();

  chooser.el("spaces").children[0].children[1].fire("click");
  chooser.el("manage-remove").fire("click");
  assert.equal(chooser.active(), chooser.el("remove-cancel"));
  assert.match(chooser.el("remove-text").textContent, /signs this device out/);
  assert.match(chooser.el("remove-text").textContent, /studio\.example\.com/);

  chooser.el("remove-cancel").fire("click");
  assert.equal(chooser.panel(), "manage");
  assert.equal(chooser.active(), chooser.el("manage-remove"));
  assert.deepEqual(chooser.calls.forget, []);
});

test("removing the active Space leaves the reload to the native shell", async () => {
  const chooser = openChooser({
    state: savedState([{ origin: "https://only.example.com", label: "only.example.com" }]),
  });
  await settle();

  chooser.el("spaces").children[0].children[1].fire("click");
  chooser.el("manage-remove").fire("click");
  chooser.el("remove-confirm").fire("click");
  await settle();

  // Removing the active Space makes the shell reload this page with the new
  // list, so the page must not paint a half-removed list over the reload.
  assert.deepEqual(chooser.calls.forget, ["https://only.example.com"]);
  assert.equal(chooser.el("error").hidden, true);
  assert.equal(chooser.el("remove-error").hidden, true);
});

test("adding a Space returns to the list through the nav Back", async () => {
  const chooser = openChooser({ state: TWO_SPACES });
  await settle();

  chooser.el("add").fire("click");
  assert.equal(chooser.el("home").hidden, false);
  assert.equal(chooser.el("saved").hidden, true);
  assert.equal(chooser.el("lede").textContent, "Add another Space");
  assert.equal(chooser.el("nav-back").hidden, false);
  assert.equal(chooser.el("add").hidden, true);

  chooser.el("nav-back").fire("click");
  assert.equal(chooser.el("saved").hidden, false);
  assert.equal(chooser.el("lede").textContent, "Connect your Space");
  assert.equal(chooser.el("nav-back").hidden, true);
  assert.equal(chooser.back(), false);
});

test("the address sheet opens focused, closes with Escape, and restores focus", async () => {
  const chooser = openChooser();
  await settle();

  chooser.el("manual").fire("click");
  assert.equal(chooser.sheetOpen(), true);
  assert.equal(chooser.panel(), "address");
  assert.equal(chooser.el("sheet-title").textContent, "Space address or invitation link");
  assert.equal(chooser.el("address").focusCount, 1);
  assert.equal(chooser.el("address").attributes["aria-labelledby"], "sheet-title");
  assert.equal(chooser.el("address").attributes["aria-describedby"], "hint");

  assert.equal(chooser.escape(), true);
  assert.equal(chooser.sheetOpen(), false);
  assert.equal(chooser.active(), chooser.el("manual"));
});

test("a blank address cannot continue and no connect is attempted", async () => {
  const chooser = openChooser();
  await settle();

  chooser.el("manual").fire("click");
  chooser.el("form").fire("submit", { preventDefault() {} });
  await settle();

  assert.equal(chooser.el("hint").textContent, "Enter a Space address or invitation link.");
  assert.equal(chooser.el("hint").classList.contains("error"), true);
  assert.equal(chooser.el("field").classList.contains("invalid"), true);
  assert.equal(chooser.el("address").attributes["aria-invalid"], "true");
  assert.deepEqual(chooser.calls.connect, []);
  assert.equal(chooser.el("submit").textContent, "Continue");
});

test("a typed address reaches the native connect flow verbatim", async () => {
  const chooser = openChooser();
  await settle();
  const mixed = "https://neha.example.com/space-invite#tok1234567890123456";

  chooser.el("manual").fire("click");
  chooser.el("address").value = mixed;
  chooser.el("address").fire("input");
  assert.equal(chooser.el("clear").hidden, false);
  chooser.el("form").fire("submit", { preventDefault() {} });
  await settle();

  assert.deepEqual(chooser.calls.connect, [mixed]);
  // The fragment is what signs the phone in; a browser would drop it.
  assert.equal(chooser.el("submit").textContent, "Connecting…");
  assert.equal(chooser.el("address").disabled, true);
});

test("the clear button empties the address and disables Continue", async () => {
  const chooser = openChooser();
  await settle();

  chooser.el("manual").fire("click");
  chooser.el("address").value = "https://typed.example.com";
  chooser.el("address").fire("input");
  chooser.el("clear").fire("click");

  assert.equal(chooser.el("address").value, "");
  assert.equal(chooser.el("clear").hidden, true);
  assert.equal(chooser.el("submit").disabled, true);
  assert.equal(chooser.active(), chooser.el("address"));
});

test("a scan connects the exact text without opening or filling the address field", async () => {
  const chooser = openChooser();
  await settle();
  const scanned = "https://pc.ts.net/connect?pair=abc";

  chooser.scan(async () => ({ value: scanned }));
  chooser.el("scan").fire("click");
  await settle();

  assert.deepEqual(chooser.calls.connect, [scanned]);
  // The pairing link is a credential: it must never reach the field, a draft,
  // or a message the reader can copy.
  assert.equal(chooser.sheetOpen(), false);
  assert.equal(chooser.panel(), null);
  assert.equal(chooser.el("address").value, "");
  assert.equal(chooser.el("note").hidden, true);
  assert.equal(chooser.el("error").hidden, true);
  // A resolved connect is a handoff: the actions stay locked until the Space
  // page reports back.
  assert.equal(chooser.el("submit").textContent, "Connecting…");
  assert.equal(chooser.el("scan").disabled, true);

  chooser.emit("authEnded");
  await settle();
  assert.equal(chooser.el("submit").textContent, "Continue");
  assert.equal(chooser.el("scan").disabled, false);
});

test("a bare direct connect code is handed over untouched and never echoed", async () => {
  const code = "neha-connect/1:AQDtSSjGKNHCxurpAziQWZVhKVknOlxj-TY2wUYUrIc30QE";
  const chooser = openChooser();
  await settle();

  chooser.scan(async () => ({ value: code }));
  chooser.el("scan").fire("click");
  await settle();

  assert.deepEqual(chooser.calls.connect, [code]);
  assert.equal(chooser.el("address").value, "");
  assert.equal(chooser.sheetOpen(), false);
  assert.equal(chooser.el("scan-label").textContent, "Connecting…");
  chooser.emit("authEnded");
  await settle();
  assert.equal(chooser.el("scan-label").textContent, "Scan QR code");
});

test("a refused pairing code shows the native words and keeps the code off screen", async () => {
  const code = "neha-connect/1:AQDtSSjGKNHCxurpAziQWZVhKVknOlxj-TY2wUYUrIc30QE";
  const chooser = openChooser({
    connectError: new Error("That connect code is no longer valid or was refused."),
  });
  await settle();

  chooser.scan(async () => ({ value: code }));
  chooser.el("scan").fire("click");
  await settle();

  assert.equal(chooser.el("error").hidden, false);
  assert.match(chooser.el("error").textContent, /no longer valid/);
  assert.equal(chooser.sheetOpen(), false);
  assert.equal(chooser.el("address").value, "");
  assert.equal(chooser.el("scan").disabled, false);
});

test("a refused plain address from a scan stays editable in the address sheet", async () => {
  const chooser = openChooser({
    connectError: new Error(
      "Remote Spaces require an encrypted https:// address; only a local address on this device may use http://.",
    ),
  });
  await settle();

  chooser.scan(async () => ({ value: "http://pc.ts.net/" }));
  chooser.el("scan").fire("click");
  await settle();

  assert.equal(chooser.panel(), "address");
  assert.equal(chooser.el("address").value, "http://pc.ts.net/");
  assert.equal(chooser.el("address").disabled, false);
  assert.equal(chooser.el("submit").disabled, false);
  assert.match(chooser.el("hint").textContent, /https:\/\//);
  assert.equal(chooser.el("hint").classList.contains("error"), true);
});

test("a refused invitation link with a fragment is not copied into the field", async () => {
  const invite = "https://neha.example.com/space-invite#tok1234567890123456";
  const chooser = openChooser({ connectError: new Error("That invitation was refused.") });
  await settle();

  chooser.scan(async () => ({ value: invite }));
  chooser.el("scan").fire("click");
  await settle();

  assert.equal(chooser.el("address").value, "");
  assert.equal(chooser.sheetOpen(), false);
  assert.match(chooser.el("error").textContent, /invitation was refused/);
});

test("a cancelled scan explains itself under the actions and keeps the typed draft", async () => {
  const chooser = openChooser();
  await settle();
  chooser.el("manual").fire("click");
  chooser.el("address").value = "https://typed.example.com";
  chooser.el("address").fire("input");
  chooser.escape();

  chooser.scan(async () => ({ cancelled: true }));
  chooser.el("scan").fire("click");
  await settle();

  assert.deepEqual(chooser.calls.connect, []);
  assert.equal(chooser.el("note").hidden, false);
  assert.match(chooser.el("note").textContent, /still type the address/);
  assert.equal(chooser.el("error").hidden, true);
  // Reopening the sheet keeps what the reader already typed.
  chooser.el("manual").fire("click");
  assert.equal(chooser.el("address").value, "https://typed.example.com");
});

test("a denied camera permission keeps manual entry and shows the native note", async () => {
  const chooser = openChooser();
  await settle();

  chooser.scan(async () => {
    const refusal = new Error(
      "Camera access is needed to scan a QR code. You can still type the address.",
    );
    refusal.code = "CAMERA_PERMISSION_DENIED";
    throw refusal;
  });
  chooser.el("scan").fire("click");
  await settle();

  assert.deepEqual(chooser.calls.connect, []);
  assert.equal(chooser.el("error").hidden, true);
  assert.match(chooser.el("note").textContent, /Camera access is needed/);
  assert.equal(chooser.el("manual").disabled, false);
});

test("a pending scan owns the screen: one scanner, no form, Back consumed", async () => {
  const chooser = openChooser({ state: TWO_SPACES });
  await settle();
  chooser.el("add").fire("click");
  chooser.el("manual").fire("click");

  let finishScan;
  chooser.scan(
    () =>
      new Promise((resolve) => {
        finishScan = resolve;
      }),
  );
  chooser.el("scan").fire("click");
  await settle();

  // The sheet that was open closes rather than sitting under the scanner.
  assert.equal(chooser.sheetOpen(), false);
  assert.equal(chooser.el("scan").disabled, true);
  assert.equal(chooser.el("manual").disabled, true);
  assert.equal(chooser.el("help").disabled, true);
  assert.equal(chooser.el("scan-label").textContent, "Opening camera…");

  // A second tap and Back cannot start a second scanner or leave the page.
  chooser.el("scan").fire("click");
  assert.equal(chooser.back(), true);
  await settle();
  assert.equal(chooser.calls.scan, 1);

  finishScan({ cancelled: true });
  await settle();
  assert.equal(chooser.el("scan").disabled, false);
  assert.equal(chooser.el("scan-label").textContent, "Scan QR code");
  assert.match(chooser.el("note").textContent, /Scan cancelled/);
});

test("a synchronous scan failure releases the controls", async () => {
  const chooser = openChooser();
  await settle();

  chooser.scan(() => {
    throw new Error("The scanner is unavailable.");
  });
  chooser.el("scan").fire("click");
  await settle();

  assert.equal(chooser.el("scan").disabled, false);
  assert.equal(chooser.el("manual").disabled, false);
  assert.equal(chooser.el("error").hidden, false);
  assert.match(chooser.el("error").textContent, /scanner is unavailable/);
});

test("the help sheet explains both places and hands back to scanning or typing", async () => {
  const chooser = openChooser();
  await settle();

  chooser.el("help").fire("click");
  assert.equal(chooser.panel(), "help");
  assert.equal(chooser.el("sheet-title").textContent, "Where do I find the QR code?");
  assert.match(chooser.el("help-desktop-detail").textContent, /Remote access/);
  assert.match(chooser.el("help-web-detail").textContent, /Connect phone/);

  chooser.el("help-manual").fire("click");
  assert.equal(chooser.panel(), "address");

  // Back walks one layer at a time: address -> help -> closed.
  assert.equal(chooser.back(), true);
  assert.equal(chooser.panel(), "help");
  assert.equal(chooser.active(), chooser.el("help-manual"));
  assert.equal(chooser.back(), true);
  assert.equal(chooser.sheetOpen(), false);
  assert.equal(chooser.active(), chooser.el("help"));
  assert.equal(chooser.back(), false);
});

test("settings with no saved Space opens Version and updates directly", async () => {
  const chooser = openChooser({
    update: {
      currentVersion: "2026.12.1",
      channel: "stable",
      status: "idle",
      supported: true,
      availableVersion: null,
      size: 0,
      cached: false,
      receiveBeta: false,
    },
  });
  await settle();

  chooser.el("settings-open").fire("click");
  assert.equal(chooser.panel(), "version");
  assert.equal(chooser.el("sheet-title").textContent, "Version and updates");
  assert.equal(chooser.el("update-version").textContent, "v2026.12.1");
  assert.equal(chooser.el("settings-notifications").hidden, true);
});

test("settings with a saved Space and no distributor offers the notification guide", async () => {
  const chooser = openChooser({
    state: TWO_SPACES,
    update: {
      currentVersion: "2026.12.1",
      channel: "stable",
      status: "idle",
      supported: true,
      availableVersion: null,
      size: 0,
      cached: false,
      receiveBeta: false,
    },
    pushState: {
      distributors: [],
      defaultDistributor: null,
      spaces: [
        {
          origin: "https://studio.example.com",
          label: "studio.example.com",
          enabled: false,
          status: "off",
        },
        { origin: "https://home.example.com", label: "Home", enabled: false, status: "off" },
      ],
    },
  });
  await settle();

  chooser.el("settings-open").fire("click");
  assert.equal(chooser.panel(), "settings");
  assert.equal(chooser.el("settings-version-value").textContent, "v2026.12.1");
  assert.equal(chooser.el("settings-notifications").hidden, false);

  chooser.el("settings-notifications").fire("click");
  assert.equal(chooser.panel(), "notifications");
  assert.equal(chooser.el("sheet-title").textContent, "Notifications");
  assert.equal(chooser.el("push-guide").hidden, false);
  assert.equal(chooser.el("push-distributor-row").hidden, true);
  assert.equal(chooser.el("push-spaces").children.length, 0);
  assert.equal(chooser.el("push-guide-action").hidden, false);
  const [browserLink] = chooser.el("push-guide-action").children;
  assert.equal(browserLink.tagName, "a");
  assert.equal(browserLink.attributes.href, "https://studio.example.com");
  assert.match(browserLink.textContent, /studio\.example\.com/);
  assert.match(chooser.el("push-guide-browser").textContent, /Web Push/);
  assert.match(chooser.el("push-guide-distributor").textContent, /UnifiedPush/);
  assert.match(chooser.el("push-guide-distributor").textContent, /ntfy/);
});

test("the notification guide hides the browser action when only local or direct Spaces are saved", async () => {
  const chooser = openChooser({
    state: savedState([
      { origin: "https://abc.p2p.neha.invalid", label: "Studio", direct: true },
      { origin: "http://127.0.0.1:7612", label: "127.0.0.1:7612" },
    ]),
    pushState: {
      distributors: [],
      defaultDistributor: null,
      spaces: [
        { origin: "https://abc.p2p.neha.invalid", label: "Studio", enabled: false, status: "off" },
        { origin: "http://127.0.0.1:7612", label: "127.0.0.1:7612", enabled: false, status: "off" },
      ],
    },
  });
  await settle();

  chooser.el("settings-open").fire("click");
  assert.equal(chooser.panel(), "settings");
  chooser.el("settings-notifications").fire("click");
  assert.equal(chooser.panel(), "notifications");
  assert.equal(chooser.el("push-guide").hidden, false);
  assert.equal(chooser.el("push-guide-action").hidden, true);
  assert.equal(chooser.el("push-guide-action").children.length, 0);
  assert.match(chooser.el("push-guide-browser").textContent, /local or direct/);
});

test("a failed push-state read reports an error instead of claiming no distributor is installed", async () => {
  const chooser = openChooser({
    state: TWO_SPACES,
    pushStateError: new Error("Native push state unavailable."),
    pushState: {
      distributors: [{ pkg: "io.heckel.ntfy", label: "ntfy" }],
      defaultDistributor: "io.heckel.ntfy",
      spaces: [
        { origin: "https://studio.example.com", label: "studio.example.com", enabled: false },
      ],
    },
  });
  await settle();

  chooser.el("settings-open").fire("click");
  assert.equal(chooser.panel(), "settings");
  chooser.el("settings-notifications").fire("click");
  assert.equal(chooser.panel(), "notifications");
  assert.equal(chooser.el("push-guide").hidden, true);
  assert.equal(chooser.el("push-note").hidden, false);
  assert.equal(
    chooser.el("push-note").textContent,
    "The notification setting could not be changed.",
  );
});

test("settings lists Notifications with a distributor picker and per-Space switches", async () => {
  const chooser = openChooser({
    state: TWO_SPACES,
    update: {
      currentVersion: "2026.12.1",
      channel: "stable",
      status: "idle",
      supported: true,
      availableVersion: null,
      size: 0,
      cached: false,
      receiveBeta: false,
    },
    pushState: {
      distributors: [{ pkg: "io.heckel.ntfy", label: "ntfy" }],
      defaultDistributor: "io.heckel.ntfy",
      spaces: [
        {
          origin: "https://studio.example.com",
          label: "studio.example.com",
          enabled: false,
          status: "off",
        },
      ],
    },
  });
  await settle();

  chooser.el("settings-open").fire("click");
  assert.equal(chooser.panel(), "settings");
  assert.equal(chooser.el("settings-version-value").textContent, "v2026.12.1");
  assert.equal(chooser.el("settings-notifications").hidden, false);

  chooser.el("settings-notifications").fire("click");
  assert.equal(chooser.panel(), "notifications");
  assert.equal(chooser.el("sheet-title").textContent, "Notifications");
  assert.equal(chooser.el("push-guide").hidden, true);
  const [row] = chooser.el("push-spaces").children;
  const toggle = row.children[0].children[0];
  assert.equal(toggle.attributes.role, "switch");
  assert.equal(toggle.attributes["aria-checked"], "false");
  assert.equal(row.children[1].textContent, "Off");
});

test("a notification refusal reports inside its own panel and rolls the switch back", async () => {
  const denied = new Error("Allow notifications to enable UnifiedPush.");
  denied.code = "NOTIFICATION_PERMISSION_DENIED";
  const chooser = openChooser({
    state: TWO_SPACES,
    update: {
      currentVersion: "2026.12.1",
      channel: "stable",
      status: "idle",
      supported: true,
      availableVersion: null,
      size: 0,
      cached: false,
      receiveBeta: false,
    },
    pushError: denied,
    pushState: {
      distributors: [{ pkg: "io.heckel.ntfy", label: "ntfy" }],
      defaultDistributor: "io.heckel.ntfy",
      spaces: [
        {
          origin: "https://studio.example.com",
          label: "studio.example.com",
          enabled: false,
          status: "off",
        },
      ],
    },
  });
  await settle();

  chooser.el("settings-open").fire("click");
  chooser.el("settings-notifications").fire("click");
  const [row] = chooser.el("push-spaces").children;
  const toggle = row.children[0].children[0];
  toggle.checked = true;
  toggle.fire("change");
  assert.equal(toggle.attributes["aria-checked"], "true");
  await settle();

  assert.equal(chooser.el("push-note").hidden, false);
  assert.equal(chooser.el("push-note").attributes.role, "alert");
  assert.match(chooser.el("push-note").textContent, /Allow notifications/);
  // The panel stays on screen with the switch back where it was.
  assert.equal(chooser.panel(), "notifications");
  const [restored] = chooser.el("push-spaces").children;
  assert.equal(restored.children[0].children[0].checked, false);
  assert.equal(restored.children[0].children[0].attributes["aria-checked"], "false");
  assert.deepEqual(chooser.calls.push, [
    { origin: "https://studio.example.com", enabled: true, transport: "io.heckel.ntfy" },
  ]);
});

test("a distributor change failure also reports inside the notification panel", async () => {
  const chooser = openChooser({
    update: {
      currentVersion: "2026.12.1",
      channel: "stable",
      status: "idle",
      supported: true,
      availableVersion: null,
      size: 0,
      cached: false,
      receiveBeta: false,
    },
    transportError: new Error("That distributor refused the subscription."),
    pushState: {
      distributors: [
        { pkg: "io.heckel.ntfy", label: "ntfy" },
        { pkg: "org.unifiedpush.distributor.nextpush", label: "NextPush" },
      ],
      defaultDistributor: "io.heckel.ntfy",
      spaces: [{ origin: "https://a.example.com", label: "a.example.com", enabled: false }],
    },
  });
  await settle();

  chooser.el("settings-open").fire("click");
  chooser.el("settings-notifications").fire("click");
  const select = chooser.el("push-distributor");
  assert.equal(select.children.length, 2);
  select.value = "org.unifiedpush.distributor.nextpush";
  select.fire("change");
  await settle();

  assert.equal(chooser.el("push-note").hidden, false);
  assert.match(chooser.el("push-note").textContent, /refused the subscription/);
  assert.equal(chooser.panel(), "notifications");
  assert.deepEqual(chooser.calls.transport, ["org.unifiedpush.distributor.nextpush"]);
});

test("built-in notifications are the default method without a distributor", async () => {
  const chooser = openChooser({
    state: TWO_SPACES,
    pushState: {
      distributors: [],
      defaultDistributor: null,
      transport: "builtin",
      builtIn: { available: true, realtime: true, batteryOptimizationIgnored: false },
      spaces: [
        {
          origin: "https://studio.example.com",
          label: "studio.example.com",
          enabled: false,
          status: "off",
          transport: null,
          builtInAvailable: true,
        },
        {
          origin: "https://home.example.com",
          label: "Home",
          enabled: false,
          status: "off",
          transport: null,
          builtInAvailable: false,
        },
      ],
    },
  });
  await settle();

  chooser.el("settings-open").fire("click");
  chooser.el("settings-notifications").fire("click");
  assert.equal(chooser.el("push-guide").hidden, true);
  assert.equal(chooser.el("push-distributor-row").hidden, false);
  const select = chooser.el("push-distributor");
  assert.equal(select.children.length, 1);
  assert.equal(select.children[0].value, "builtin");
  assert.equal(select.children[0].textContent, "Built-in notifications (recommended)");
  assert.equal(select.value, "builtin");
  assert.equal(chooser.el("push-realtime-row").hidden, false);
  assert.equal(chooser.el("push-realtime").checked, true);
  assert.match(chooser.el("push-realtime-hint").textContent, /ongoing notification/);
  assert.equal(chooser.el("push-battery-row").hidden, false);
  assert.match(chooser.el("push-battery-text").textContent, /battery/i);
  assert.equal(chooser.el("push-battery-settings").textContent, "Battery settings");

  const [studio, home] = chooser.el("push-spaces").children;
  const studioToggle = studio.children[0].children[0];
  const homeToggle = home.children[0].children[0];
  assert.equal(studioToggle.disabled, false);
  assert.equal(homeToggle.disabled, true);
  assert.equal(home.children[1].textContent, "Not available for this Space");

  studioToggle.checked = true;
  studioToggle.fire("change");
  await settle();
  assert.deepEqual(chooser.calls.push, [
    { origin: "https://studio.example.com", enabled: true, transport: "builtin" },
  ]);

  chooser.el("push-realtime").checked = false;
  chooser.el("push-realtime").fire("change");
  await settle();
  assert.deepEqual(chooser.calls.realtime, [false]);
  assert.equal(chooser.el("push-battery-row").hidden, true);

  chooser.el("push-realtime").checked = true;
  chooser.el("push-realtime").fire("change");
  await settle();
  chooser.el("push-battery-settings").fire("click");
  await settle();
  assert.equal(chooser.calls.battery, 1);
});

test("the Chinese built-in notification panel localizes its method, mode, and battery copy", async () => {
  const chooser = openChooser({
    locale: { language: "zh-CN", languages: ["zh-CN"] },
    state: TWO_SPACES,
    pushState: {
      distributors: [],
      defaultDistributor: null,
      transport: "builtin",
      builtIn: { available: true, realtime: true, batteryOptimizationIgnored: false },
      spaces: [
        {
          origin: "https://studio.example.com",
          label: "studio.example.com",
          enabled: false,
          status: "off",
          transport: null,
          builtInAvailable: true,
        },
      ],
    },
  });
  await settle();

  chooser.el("settings-open").fire("click");
  chooser.el("settings-notifications").fire("click");
  assert.equal(chooser.el("push-distributor-label").textContent, "通知方式");
  assert.equal(chooser.el("push-distributor").children[0].textContent, "内置通知（推荐）");
  assert.equal(chooser.el("push-realtime-label").textContent, "实时接收");
  assert.match(chooser.el("push-realtime-hint").textContent, /常驻通知/);
  assert.match(chooser.el("push-battery-text").textContent, /电池/);
  assert.equal(chooser.el("push-battery-settings").textContent, "电池优化设置");
  assert.equal(chooser.el("push-custom-summary").textContent, "自定义 Push Relay");
  assert.equal(chooser.el("push-custom-url-label").textContent, "Relay 地址");
  assert.equal(chooser.el("push-custom-token-label").textContent, "邀请令牌");
  assert.equal(chooser.el("push-custom-save").textContent, "保存");
  assert.equal(chooser.el("push-custom-clear").textContent, "清除");
});

test("the Chinese chooser copy keeps the local Space limit wording", () => {
  // The saved-Space limit is a local bookmark cap, not a Space quota.
  assert.ok(source.includes("已达到 Space 数量上限"));
  assert.match(source, /最多可保存 \$\{limit\} 个 Space。/);
});

test("the Chinese Android resources name a live voice conversation", () => {
  const strings = readFileSync(
    join(ANDROID, "android", "app", "src", "main", "res", "values-zh", "strings.xml"),
    "utf8",
  );
  assert.doesNotMatch(strings, /语音通话/);
  assert.match(strings, /语音对话/);
});

test("a custom Push Relay unlocks built-in notifications for a Direct Space", async () => {
  const chooser = openChooser({
    state: TWO_SPACES,
    pushState: {
      distributors: [],
      defaultDistributor: null,
      builtIn: { available: false, realtime: true, batteryOptimizationIgnored: true },
      customRelay: { configured: false, url: null },
      spaces: [
        {
          origin: "https://home.example.com",
          label: "Home",
          enabled: false,
          status: "off",
          transport: null,
          builtInAvailable: false,
        },
      ],
    },
  });
  await settle();

  chooser.el("settings-open").fire("click");
  chooser.el("settings-notifications").fire("click");
  assert.equal(chooser.el("push-guide").hidden, false);
  assert.equal(chooser.el("push-custom").hidden, false);
  assert.equal(chooser.el("push-custom-status").textContent, "No custom relay configured.");
  assert.equal(chooser.el("push-custom-clear").disabled, true);

  chooser.el("push-custom-save").fire("click");
  await settle();
  assert.equal(
    chooser.el("push-note").textContent,
    "Enter an https Push Relay address and invite token.",
  );
  assert.deepEqual(chooser.calls.custom, []);

  chooser.el("push-custom-url").value = "https://relay.example.com/api/push-relay";
  chooser.el("push-custom-token").value = "invite-secret";
  chooser.el("push-custom-save").fire("click");
  await settle();
  assert.deepEqual(chooser.calls.custom, [
    {
      action: "set",
      url: "https://relay.example.com/api/push-relay",
      token: "invite-secret",
    },
  ]);
  assert.equal(
    chooser.el("push-custom-status").textContent,
    "Configured: https://relay.example.com/api/push-relay",
  );
  assert.equal(chooser.el("push-custom-token").value, "");
  assert.equal(chooser.el("push-guide").hidden, true);
  assert.equal(chooser.el("push-distributor").value, "builtin");
  assert.equal(chooser.el("push-spaces").children[0].children[0].children[0].disabled, false);

  chooser.el("push-custom-clear").fire("click");
  await settle();
  assert.deepEqual(chooser.calls.custom[1], { action: "clear" });
  assert.equal(chooser.el("push-custom-status").textContent, "No custom relay configured.");
  assert.equal(chooser.el("push-guide").hidden, false);
});

test("an already-enabled Space stays controllable even when no new transport is offered", async () => {
  const chooser = openChooser({
    state: TWO_SPACES,
    pushState: {
      distributors: [],
      defaultDistributor: null,
      builtIn: { available: false, realtime: true, batteryOptimizationIgnored: false },
      customRelay: { configured: false, url: null },
      spaces: [
        {
          origin: "https://home.example.com",
          label: "Home",
          enabled: true,
          status: "active",
          transport: "builtin",
          builtInAvailable: false,
        },
      ],
    },
  });
  await settle();

  chooser.el("settings-open").fire("click");
  chooser.el("settings-notifications").fire("click");
  assert.equal(chooser.el("push-guide").hidden, true);
  assert.equal(chooser.el("push-distributor-row").hidden, true);
  assert.equal(chooser.el("push-realtime-row").hidden, false);
  assert.equal(chooser.el("push-battery-row").hidden, false);
  const toggle = chooser.el("push-spaces").children[0].children[0].children[0];
  assert.equal(toggle.checked, true);
  assert.equal(toggle.disabled, false);
});

test("a manual update check stays inline and never starts an update transaction", async () => {
  const base = {
    currentVersion: "2026.12.1",
    channel: "stable",
    nightly: false,
    status: "idle",
    failure: "",
    supported: true,
    availableVersion: null,
    size: 0,
    cached: false,
    receiveBeta: false,
  };
  const chooser = openChooser({ update: base, checkDeferred: true });
  await settle();
  chooser.el("settings-open").fire("click");
  assert.equal(chooser.panel(), "version");

  const action = chooser.el("update-action");
  chooser.el("update-action").fire("click");
  assert.equal(chooser.calls.checkUpdate, 1);
  assert.equal(chooser.calls.startUpdate, 0);
  assert.equal(action.hidden, false);
  assert.equal(action.disabled, true);
  assert.equal(action.classList.contains("busy"), true);
  assert.equal(chooser.el("update-action-label").textContent, "Checking");
  assert.equal(action.attributes["aria-label"], "Checking for updates…");
  assert.equal(chooser.el("update-status").hidden, true);

  // A native event while the manual check is pending must not overwrite the
  // local checking state or race the final snapshot.
  chooser.emit("updateChanged");
  await settle();
  assert.equal(chooser.el("update-action-label").textContent, "Checking");

  chooser.resolveCheck({ ...base, status: "up_to_date" });
  await settle();
  assert.equal(chooser.el("update-result").hidden, false);
  assert.equal(chooser.el("update-action").hidden, true);
  assert.equal(chooser.el("update-latest-text").textContent, "Up to date");
  assert.equal(chooser.el("update-refresh").attributes["aria-label"], "Check for updates");
  assert.equal(chooser.el("update-status").hidden, true);
  assert.equal(chooser.calls.startUpdate, 0);

  // The refresh button repeats the same inline check without a dialog.
  chooser.el("update-refresh").fire("click");
  await settle();
  assert.equal(chooser.calls.checkUpdate, 2);
  assert.equal(chooser.calls.startUpdate, 0);
});

test("a failed manual check shows the exact inline failure and offers Retry", async () => {
  const base = {
    currentVersion: "2026.12.1",
    channel: "stable",
    nightly: false,
    status: "idle",
    failure: "",
    supported: true,
    availableVersion: null,
    size: 0,
    cached: false,
  };
  const chooser = openChooser({
    update: base,
    nextCheck: { ...base, status: "error", failure: "check" },
  });
  await settle();
  chooser.el("settings-open").fire("click");
  chooser.el("update-action").fire("click");
  await settle();

  assert.equal(chooser.el("update-action").hidden, false);
  assert.equal(chooser.el("update-action-label").textContent, "Retry");
  assert.equal(chooser.el("update-status").hidden, false);
  assert.equal(chooser.el("update-status").textContent, "Check failed. Check your connection.");
  assert.equal(chooser.el("update-status").attributes.role, "alert");
  assert.equal(chooser.el("update-status").classList.contains("error-banner"), true);
  assert.equal(chooser.el("update-references").hidden, false);
  assert.equal(
    chooser.el("update-link").attributes.href,
    "https://github.com/suraciii/neha/releases",
  );
  assert.equal(chooser.el("update-link-label").textContent, "Release notes");
  assert.equal(chooser.calls.startUpdate, 0);
});

test("an available update names its target and size and starts the update", async () => {
  const available = {
    currentVersion: "2026.12.1",
    channel: "stable",
    nightly: false,
    status: "available",
    failure: "",
    supported: true,
    availableVersion: "2026.12.2",
    size: 8812544,
    cached: false,
    receiveBeta: false,
  };
  const chooser = openChooser({ update: available });
  await settle();

  assert.equal(chooser.el("update-dot").hidden, false);
  chooser.el("settings-open").fire("click");
  assert.equal(chooser.el("update-action").hidden, false);
  assert.equal(chooser.el("update-action-label").textContent, "Update to v2026.12.2");
  assert.equal(chooser.el("update-action-size").textContent, "8.4 MB");
  assert.equal(chooser.el("update-action-size").hidden, false);
  assert.equal(chooser.el("update-action").disabled, false);
  assert.equal(chooser.el("update-references").hidden, false);
  assert.equal(
    chooser.el("update-link").attributes.href,
    "https://github.com/suraciii/neha/releases/tag/v2026.12.2",
  );
  assert.equal(chooser.el("update-link-label").textContent, "Release notes");
  chooser.el("update-action").fire("click");
  await settle();
  assert.equal(chooser.calls.startUpdate, 1);
  assert.equal(chooser.calls.checkUpdate, 0);

  const nightly = openChooser({
    update: {
      ...available,
      currentVersion: "0.0.82-ci.g099e114",
      channel: "nightly",
      nightly: true,
      availableVersion: "0.0.83-ci.g4d2e1ab",
      size: 40265318,
    },
  });
  await settle();
  nightly.el("settings-open").fire("click");
  assert.equal(nightly.el("update-action-label").textContent, "Update to #83");
  assert.equal(nightly.el("update-action-size").textContent, "38.4 MB");
  assert.equal(
    nightly.el("update-link").attributes.href,
    "https://github.com/suraciii/neha/commits/main",
  );
  assert.equal(nightly.el("update-link-label").textContent, "View changes");
});

test("the version panel follows native update events without polling", async () => {
  const downloading = {
    currentVersion: "2026.12.1",
    channel: "stable",
    nightly: false,
    status: "downloading",
    failure: "",
    supported: true,
    availableVersion: "2026.12.2",
    size: 8812544,
    cached: false,
    receiveBeta: false,
  };
  const chooser = openChooser({ update: downloading });
  await settle();
  chooser.el("settings-open").fire("click");

  const action = chooser.el("update-action");
  assert.equal(chooser.el("update-action-label").textContent, "");
  assert.equal(action.attributes["aria-label"], "Downloading…");
  assert.equal(action.disabled, true);
  assert.equal(action.classList.contains("busy"), true);

  chooser.setUpdate({ ...downloading, status: "verifying" });
  chooser.emit("updateChanged");
  await settle();
  assert.equal(action.attributes["aria-label"], "Verifying");
  assert.equal(action.disabled, true);

  chooser.setUpdate({ ...downloading, status: "available" });
  chooser.emit("updateChanged");
  await settle();
  assert.equal(chooser.el("update-action-label").textContent, "Update to v2026.12.2");
  assert.equal(action.disabled, false);
  assert.equal(action.classList.contains("busy"), false);

  chooser.setUpdate({ ...downloading, status: "ready_to_install", cached: true });
  chooser.emit("updateChanged");
  await settle();
  assert.equal(chooser.el("update-action-label").textContent, "Install v2026.12.2");
  assert.equal(chooser.el("update-action-icon").hidden, false);
  assert.equal(chooser.el("update-action-size").hidden, true);
  assert.equal(action.attributes["aria-label"], "Install v2026.12.2, already downloaded");
});

test("the version panel hides the retired Beta switch", async () => {
  const chooser = openChooser({
    update: {
      currentVersion: "2026.12.0-beta.1",
      channel: "beta",
      nightly: false,
      status: "idle",
      failure: "",
      supported: true,
      availableVersion: null,
      size: 0,
      cached: false,
      receiveBeta: true,
      betaBuild: true,
    },
  });
  await settle();
  chooser.el("settings-open").fire("click");

  assert.equal(chooser.panel(), "version");
  assert.equal(chooser.el("sheet-head").hidden, true);
  assert.equal(chooser.el("sheet").attributes["aria-label"], "Version and updates");
  assert.equal(chooser.el("update-version").textContent, "v2026.12.0-beta.1");
  assert.equal(chooser.el("update-action-label").textContent, "Check for updates");
  assert.equal(chooser.el("version-badge").hidden, true);
  assert.equal(chooser.el("version-dev-badge").hidden, true);
  assert.doesNotMatch(chooserHtml, /id="update-beta"/);
  assert.doesNotMatch(source, /setReceiveBeta|update-beta|update-channel/);
});

test("the Nightly badge expands in place and Back or Escape collapses it to the badge", async () => {
  const chooser = openChooser({
    state: TWO_SPACES,
    update: {
      currentVersion: "0.0.82-ci.g099e114",
      channel: "nightly",
      nightly: true,
      status: "idle",
      failure: "",
      supported: true,
      availableVersion: null,
      size: 0,
      cached: false,
    },
  });
  await settle();
  chooser.el("settings-open").fire("click");
  assert.equal(chooser.panel(), "settings");
  assert.equal(chooser.el("settings-version-value").textContent, "Nightly #82");
  assert.equal(chooser.el("settings-version-dot").hidden, true);
  assert.equal(
    chooser.el("settings-version").attributes["aria-label"],
    "Version and updates, Nightly #82",
  );

  chooser.el("settings-version").fire("click");
  assert.equal(chooser.panel(), "version");
  assert.equal(chooser.el("sheet-head").hidden, true);
  assert.equal(chooser.el("sheet").attributes["aria-label"], "Version and updates");
  assert.equal(chooser.el("update-version").textContent, "v0.0.82-ci.g099e114");
  const badge = chooser.el("version-badge");
  assert.equal(badge.hidden, false);
  assert.equal(badge.attributes["aria-label"], "About Nightly");
  assert.equal(badge.attributes["aria-expanded"], "false");
  assert.equal(chooser.el("channel-help").hidden, true);
  assert.equal(chooser.el("version-dev-badge").hidden, true);
  assert.equal(chooser.el("update-link-label").textContent, "View changes");
  assert.equal(
    chooser.el("update-link").attributes.href,
    "https://github.com/suraciii/neha/commits/main",
  );

  badge.fire("click");
  assert.equal(chooser.el("channel-help").hidden, false);
  assert.equal(badge.attributes["aria-expanded"], "true");
  assert.equal(chooser.active(), badge);
  assert.equal(
    chooser.el("channel-help-text").textContent,
    "Receives Nightly updates only; install Release manually. Same-signature installs keep your login and Spaces.",
  );
  assert.equal(
    chooser.el("get-release").attributes.href,
    "https://github.com/suraciii/neha/releases",
  );
  assert.equal(chooser.el("get-release-label").textContent, "Download Release");

  badge.fire("click");
  assert.equal(chooser.el("channel-help").hidden, true);
  assert.equal(badge.attributes["aria-expanded"], "false");
  assert.equal(chooser.active(), badge);

  badge.fire("click");
  assert.equal(chooser.back(), true);
  assert.equal(chooser.panel(), "version");
  assert.equal(chooser.sheetOpen(), true);
  assert.equal(chooser.el("channel-help").hidden, true);
  assert.equal(chooser.active(), badge);

  badge.fire("click");
  assert.equal(chooser.escape(), true);
  assert.equal(chooser.el("channel-help").hidden, true);
  assert.equal(chooser.active(), badge);

  assert.equal(chooser.back(), true);
  assert.equal(chooser.panel(), "settings");
  assert.equal(chooser.sheetOpen(), true);
  assert.equal(chooser.active(), chooser.el("settings-version"));
  assert.equal(chooser.back(), true);
  assert.equal(chooser.sheetOpen(), false);
  assert.equal(chooser.active(), chooser.el("settings-open"));
});

test("unsupported builds offer an outlined manual download instead of a fake check", async () => {
  const dev = openChooser({
    state: TWO_SPACES,
    update: {
      currentVersion: "0.0.0-dev",
      channel: "debug",
      nightly: false,
      status: "idle",
      failure: "",
      supported: false,
      availableVersion: null,
      size: 0,
      cached: false,
    },
  });
  await settle();
  dev.el("settings-open").fire("click");
  assert.equal(dev.el("settings-version-value").textContent, "Dev");
  dev.el("settings-version").fire("click");
  assert.equal(dev.panel(), "version");
  assert.equal(dev.el("update-action").hidden, true);
  assert.equal(dev.el("update-manual").hidden, false);
  assert.equal(dev.el("update-manual").tagName, "a");
  assert.equal(
    dev.el("update-manual").attributes.href,
    "https://github.com/suraciii/neha/releases",
  );
  assert.equal(dev.el("update-manual-label").textContent, "Download manually");
  assert.equal(dev.el("update-status").hidden, false);
  assert.equal(dev.el("update-status").textContent, "Auto-update unavailable");
  assert.equal(dev.el("update-status").attributes.role, "status");
  assert.equal(dev.el("update-status").classList.contains("error-banner"), false);
  assert.equal(dev.el("update-references").hidden, true);
  assert.equal(dev.el("version-badge").hidden, true);
  assert.equal(dev.el("version-dev-badge").hidden, false);
  assert.equal(dev.el("version-dev-badge").textContent, "Dev");
  dev.el("update-action").fire("click");
  await settle();
  assert.equal(dev.calls.checkUpdate, 0);
  assert.equal(dev.calls.startUpdate, 0);

  const nightly = openChooser({
    state: TWO_SPACES,
    update: {
      currentVersion: "0.0.82-ci.g099e114",
      channel: "nightly",
      nightly: true,
      status: "error",
      failure: "unsupported",
      supported: false,
      availableVersion: null,
      size: 0,
      cached: false,
    },
  });
  await settle();
  nightly.el("settings-open").fire("click");
  assert.equal(nightly.el("settings-version-value").textContent, "Nightly #82");
  nightly.el("settings-version").fire("click");
  assert.equal(nightly.el("update-action").hidden, true);
  assert.equal(nightly.el("update-manual").hidden, false);
  assert.equal(
    nightly.el("update-manual").attributes.href,
    "https://github.com/suraciii/neha/blob/main/docs/install.md#release-channels",
  );
  assert.equal(nightly.el("update-manual-label").textContent, "Download manually");
  assert.equal(nightly.el("update-references").hidden, true);
  assert.equal(nightly.el("version-badge").hidden, false);
  assert.equal(nightly.el("version-dev-badge").hidden, true);
  nightly.el("version-badge").fire("click");
  assert.equal(nightly.el("channel-help").hidden, false);
  assert.equal(
    nightly.el("get-release").attributes.href,
    "https://github.com/suraciii/neha/releases",
  );
});

test("all eight failure reasons render their exact inline copy in both languages", async () => {
  const base = {
    currentVersion: "2026.12.3",
    channel: "stable",
    nightly: false,
    status: "error",
    supported: true,
    availableVersion: null,
    size: 0,
    cached: false,
  };
  const candidate = { availableVersion: "2026.12.4", size: 8812544 };
  const cases = [
    {
      failure: "check",
      update: {},
      en: ["Check failed. Check your connection.", "Retry"],
      zh: ["检查失败，请检查网络", "重试"],
    },
    {
      failure: "incompatible",
      update: {},
      en: ["A newer Android version is required.", "Check for updates"],
      zh: ["需要更高版本的 Android", "检查更新"],
    },
    {
      failure: "download",
      update: candidate,
      en: ["Download failed. Check your connection and storage.", "Update to v2026.12.4"],
      zh: ["下载失败，请检查网络和存储空间", "更新到 v2026.12.4"],
    },
    {
      failure: "verify",
      update: candidate,
      en: ["Verification failed. File deleted.", "Update to v2026.12.4"],
      zh: ["校验失败，安装包已删除", "更新到 v2026.12.4"],
    },
    {
      failure: "storage",
      update: { ...candidate, cached: true },
      en: ["Not enough storage", "Install v2026.12.4"],
      zh: ["存储空间不足", "安装 v2026.12.4"],
    },
    {
      failure: "conflict",
      update: {},
      en: ["Signature mismatch. Can’t update in place.", "Retry"],
      zh: ["签名不一致，无法覆盖安装", "重试"],
    },
    {
      failure: "permission",
      update: { ...candidate, cached: true },
      en: ["Can’t open install permission settings", "Install v2026.12.4"],
      zh: ["无法打开安装权限设置", "安装 v2026.12.4"],
    },
    {
      failure: "install",
      update: { ...candidate, cached: true },
      en: ["Installation failed", "Install v2026.12.4"],
      zh: ["安装失败", "安装 v2026.12.4"],
    },
  ];
  for (const [locale, key] of [
    [{ language: "en-US", languages: ["en-US"] }, "en"],
    [{ language: "zh-CN", languages: ["zh-CN"] }, "zh"],
  ]) {
    for (const item of cases) {
      const chooser = openChooser({
        locale,
        update: { ...base, failure: item.failure, ...item.update },
      });
      await settle();
      chooser.el("settings-open").fire("click");
      const [status, label] = item[key];
      assert.equal(chooser.el("update-status").hidden, false, `${key} ${item.failure}`);
      assert.equal(chooser.el("update-status").textContent, status, `${key} ${item.failure}`);
      assert.equal(chooser.el("update-status").attributes.role, "alert");
      assert.equal(chooser.el("update-status").classList.contains("error-banner"), true);
      assert.equal(chooser.el("update-action-label").textContent, label, `${key} ${item.failure}`);
      assert.notEqual(chooser.el("update-status").textContent, "Could not check for updates");
      assert.notEqual(chooser.el("update-status").textContent, "无法检查更新");
    }
  }
});

test("the settings row shows the compact version value and the update dot", async () => {
  const stable = openChooser({
    state: TWO_SPACES,
    update: {
      currentVersion: "2026.12.3",
      channel: "stable",
      nightly: false,
      status: "idle",
      failure: "",
      supported: true,
      availableVersion: null,
      size: 0,
      cached: false,
    },
  });
  await settle();
  stable.el("settings-open").fire("click");
  assert.equal(stable.panel(), "settings");
  assert.equal(stable.el("settings-version-value").textContent, "v2026.12.3");
  assert.equal(stable.el("settings-version-value").hidden, false);
  assert.equal(stable.el("settings-version-dot").hidden, true);
  assert.equal(
    stable.el("settings-version").attributes["aria-label"],
    "Version and updates, v2026.12.3",
  );
  assert.equal(stable.el("settings-open").attributes["aria-label"], "App settings");

  const newer = openChooser({
    state: TWO_SPACES,
    update: {
      currentVersion: "0.0.82-ci.g099e114",
      channel: "nightly",
      nightly: true,
      status: "available",
      failure: "",
      supported: true,
      availableVersion: "0.0.83-ci.g4d2e1ab",
      size: 40265318,
      cached: false,
    },
  });
  await settle();
  assert.equal(newer.el("update-dot").hidden, false);
  newer.el("settings-open").fire("click");
  assert.equal(newer.panel(), "settings");
  assert.equal(newer.el("settings-version-value").hidden, true);
  assert.equal(newer.el("settings-version-dot").hidden, false);
  assert.equal(
    newer.el("settings-version").attributes["aria-label"],
    "Version and updates, update available",
  );
  assert.equal(
    newer.el("settings-open").attributes["aria-label"],
    "App settings, update available",
  );

  const chinese = openChooser({
    locale: { language: "zh-CN", languages: ["zh-CN"] },
    state: TWO_SPACES,
    update: {
      currentVersion: "0.0.0-dev",
      channel: "debug",
      nightly: false,
      status: "idle",
      failure: "",
      supported: false,
      availableVersion: null,
      size: 0,
      cached: false,
    },
  });
  await settle();
  chinese.el("settings-open").fire("click");
  assert.equal(chinese.el("settings-version-value").textContent, "开发版");
  assert.equal(chinese.el("settings-version-dot").hidden, true);
});

test("a switch failure keeps the row usable and shows the native words", async () => {
  const chooser = openChooser({
    state: TWO_SPACES,
    switchError: new Error("That Space is not saved on this device."),
  });
  await settle();

  const row = chooser.el("spaces").children[1];
  row.children[0].fire("click");
  await settle();

  assert.deepEqual(chooser.calls.switch, ["https://home.example.com"]);
  assert.equal(chooser.el("error").hidden, false);
  assert.match(chooser.el("error").textContent, /not saved on this device/);
  assert.equal(chooser.el("spaces").children[1].children[0].disabled, false);
  assert.equal(chooser.active(), chooser.el("spaces").children[1].children[0]);
});

test("the add button refuses a 21st Space and says why", async () => {
  const spaces = Array.from({ length: 20 }, (_, index) => ({
    origin: `https://s${index}.example.com`,
    label: `s${index}.example.com`,
  }));
  const chooser = openChooser({ state: savedState(spaces) });
  await settle();

  assert.equal(chooser.el("add").disabled, true);
  assert.equal(chooser.el("add-label").textContent, "Space limit reached");
  assert.match(chooser.el("add").attributes["aria-label"], /up to 20 Spaces/);
});

test("the chooser merges a Hosted catalog sync and keeps the active Space", async () => {
  const local = savedState([{ origin: "https://team.example.com", label: "team.example.com" }]);
  const merged = savedState([
    { origin: "https://team.example.com", label: "team.example.com" },
    { origin: "https://ops.example.com", label: "ops.example.com" },
  ]);
  let finishSync;
  const sync = new Promise((resolve) => {
    finishSync = resolve;
  });
  const chooser = openChooser({ state: local, syncCatalog: () => sync });
  await settle();

  assert.equal(chooser.calls.sync, 1);
  chooser.el("spaces").children[0].children[1].fire("click");
  finishSync(merged);
  await settle();
  chooser.back();
  assert.equal(chooser.active(), chooser.el("spaces").children[0].children[1]);
  assert.equal(chooser.el("spaces").children.length, 2);
  assert.equal(
    chooser.el("spaces").children[1].children[0].children[1].children[0].textContent,
    "ops.example.com",
  );
});

test("an offline catalog sync and an older shell both keep the saved list", async () => {
  const local = savedState([{ origin: "https://team.example.com", label: "team.example.com" }]);
  const offline = openChooser({
    state: local,
    syncCatalog: async () => {
      throw new Error("offline");
    },
  });
  await settle();
  assert.equal(offline.el("spaces").children.length, 1);
  assert.equal(offline.el("error").hidden, true);

  const oldShell = openChooser({ state: local, oldShell: true });
  await settle();
  assert.equal(oldShell.calls.sync, 0);
  assert.equal(oldShell.el("spaces").children.length, 1);
  assert.equal(oldShell.el("error").hidden, true);
});

test("the chooser unlocks the address sheet after a Custom Tabs handoff", async () => {
  const chooser = openChooser();
  await settle();

  chooser.el("manual").fire("click");
  chooser.el("address").value = "https://neha.example.com/space-invite#tok1234567890123456";
  chooser.el("address").fire("input");
  chooser.el("form").fire("submit", { preventDefault() {} });
  await settle();
  assert.equal(chooser.el("submit").textContent, "Connecting…");
  assert.equal(chooser.el("address").disabled, true);

  // Returning from a cancelled or declined Custom Tab unlocks the sheet.
  chooser.setHidden(false);
  chooser.fireDocument("visibilitychange");
  await settle();
  assert.equal(chooser.el("submit").textContent, "Continue");
  assert.equal(chooser.el("address").disabled, false);

  // authEnded covers the case where the chooser never left the foreground.
  chooser.el("form").fire("submit", { preventDefault() {} });
  await settle();
  assert.equal(chooser.el("submit").disabled, true);
  chooser.emit("authEnded");
  await settle();
  assert.equal(chooser.el("submit").disabled, false);
});

test("a logout-unconfirmed query notice displays once and strips chooser query parameters", async () => {
  const chooser = openChooser({
    href: "https://localhost/index.html?choose=1&notice=logout-unconfirmed",
  });
  await settle();

  assert.deepEqual(chooser.replacedUrls, ["/index.html"]);
  assert.equal(chooser.el("error").hidden, false);
  assert.equal(
    chooser.el("error").textContent,
    "Removed from this device, but sign-out could not be confirmed.",
  );
});

test("the Chinese chooser localizes the first screen, panels, and feedback", async () => {
  const documentElement = { lang: "" };
  const chooser = openChooser({
    locale: { language: "zh-CN", languages: ["zh-CN"] },
    documentElement,
    update: {
      currentVersion: "2026.12.0",
      channel: "stable",
      status: "available",
      supported: true,
      availableVersion: "2026.12.2",
      size: 8812544,
      cached: false,
      receiveBeta: false,
    },
  });
  await settle();

  assert.equal(documentElement.lang, "zh-CN");
  assert.deepEqual(chooser.body.classList.contains("booting"), false);
  assert.equal(chooser.el("lede").textContent, "连接你的 Space");
  assert.equal(chooser.el("scan-label").textContent, "扫码连接");
  assert.equal(chooser.el("manual-label").textContent, "输入地址或邀请链接");
  assert.equal(chooser.el("help-label").textContent, "在哪里找到二维码？");

  chooser.el("help").fire("click");
  assert.equal(chooser.el("sheet-title").textContent, "在哪里找到二维码？");
  assert.match(chooser.el("help-desktop-detail").textContent, /远程访问/);
  assert.equal(chooser.el("help-manual-label").textContent, "我有地址或邀请链接");

  chooser.el("help-manual").fire("click");
  assert.equal(chooser.el("sheet-title").textContent, "Space 地址或邀请链接");
  assert.equal(chooser.el("hint").textContent, "从浏览器地址栏复制，或粘贴邀请链接。");
  assert.equal(chooser.el("submit").textContent, "继续");

  chooser.el("form").fire("submit", { preventDefault() {} });
  assert.equal(chooser.el("hint").textContent, "请输入 Space 地址或邀请链接。");

  chooser.el("sheet-close").fire("click");
  chooser.el("settings-open").fire("click");
  assert.equal(chooser.el("sheet-title").textContent, "版本与更新");
  assert.equal(chooser.el("update-action-label").textContent, "更新到 v2026.12.2");
  assert.equal(chooser.el("update-action-size").textContent, "8.4 MB");
  assert.equal(chooser.el("update-link-label").textContent, "更新说明");
  assert.equal(
    chooser.el("update-link").attributes.href,
    "https://github.com/suraciii/neha/releases/tag/v2026.12.2",
  );
});

test("the Chinese notification guide localizes its copy and browser action", async () => {
  const chooser = openChooser({
    locale: { language: "zh-CN", languages: ["zh-CN"] },
    state: TWO_SPACES,
    pushState: {
      distributors: [],
      defaultDistributor: null,
      spaces: [
        {
          origin: "https://studio.example.com",
          label: "studio.example.com",
          enabled: false,
          status: "off",
        },
      ],
    },
  });
  await settle();

  chooser.el("settings-open").fire("click");
  assert.equal(chooser.panel(), "settings");
  assert.equal(chooser.el("settings-notifications-title").textContent, "通知");
  chooser.el("settings-notifications").fire("click");
  assert.equal(chooser.panel(), "notifications");
  assert.equal(chooser.el("sheet-title").textContent, "通知");
  assert.match(chooser.el("push-guide-browser").textContent, /系统浏览器/);
  const [browserLink] = chooser.el("push-guide-action").children;
  assert.equal(browserLink.textContent, "在浏览器中打开 studio.example.com");
  assert.match(chooser.el("push-guide-distributor").textContent, /UnifiedPush/);
  assert.match(chooser.el("push-guide-distributor").textContent, /ntfy/);
});

test("the Chinese saved list keeps Space wording and the Current marker", async () => {
  const chooser = openChooser({
    locale: { language: "zh-CN", languages: ["zh-CN"] },
    state: TWO_SPACES,
  });
  await settle();

  assert.equal(chooser.el("spaces-title").textContent, "选择 Space");
  assert.equal(chooser.el("add-label").textContent, "添加 Space");
  const [activeRow, idleRow] = chooser.el("spaces").children;
  assert.equal(activeRow.children[0].children[1].children[1].textContent, "当前");
  assert.equal(activeRow.children[1].attributes["aria-label"], "管理 studio.example.com");
  assert.equal(idleRow.children[0].attributes["aria-label"], "切换到 Home");
});

test("the bundled pages keep their strict CSP, ids, and no device chrome", () => {
  for (const html of [chooserHtml, errorHtml]) {
    const csp = html.match(/http-equiv="Content-Security-Policy"\s+content="([^"]+)"/)?.[1];
    assert.ok(csp, "the page declares a Content-Security-Policy");
    assert.match(csp, /default-src 'self'/);
    assert.doesNotMatch(csp, /unsafe-inline|unsafe-eval|\*/);
    assert.doesNotMatch(html, /<script(?![^>]*\bsrc=)[^>]*>/i, "no inline script");
    assert.doesNotMatch(html, /<script\b[^>]*\btype="module"/i, "classic WebView scripts only");
    assert.doesNotMatch(html, /\sstyle="/i, "no inline style attribute");
  }
  const modelScript = chooserHtml.indexOf('<script src="chooser-model.js" defer></script>');
  const chooserScript = chooserHtml.indexOf('<script src="chooser.js" defer></script>');
  assert.ok(modelScript >= 0, "index.html loads chooser-model.js with defer");
  assert.ok(chooserScript > modelScript, "chooser-model.js loads before chooser.js");
  assert.doesNotMatch(source, /\bsetInterval\b/, "chooser.js must not poll");
  assert.doesNotMatch(modelSource, /\bsetInterval\b/, "chooser-model.js must not poll");
  // The page fills the real app window: no drawn status bar, gesture handle,
  // device shell, or demo data.
  assert.doesNotMatch(chooserHtml, /class="(?:os|gesture|device|scan-target)"/);
  assert.doesNotMatch(chooserHtml, /12:42|离线演示|demo/i);
  // The Nightly pill owns the info icon: a sibling svg would render outside the capsule.
  const versionBadge = chooserHtml.match(
    /<button\b[^>]*\bid="version-badge"[\s\S]*?<\/button>/,
  )?.[0];
  assert.ok(versionBadge, "index.html declares the #version-badge button");
  assert.match(
    versionBadge,
    /<span\b[^>]*\bclass="channel"[^>]*>\s*<span\b[^>]*\bid="version-badge-text"[^>]*>[\s\S]*?<\/span>\s*<svg\b[^>]*>[\s\S]*?<use\b[^>]*\bhref="#i-info"[\s\S]*?<\/svg>\s*<\/span>/,
    "#version-badge keeps #version-badge-text and #i-info inside one .channel pill",
  );

  // A fake DOM that fabricates an element for every id would miss broken bindings.
  for (const [, id] of source.matchAll(/(?:getElementById|writeText)\("([\w-]+)"/g)) {
    assert.ok(chooserHtml.includes(`id="${id}"`), `missing #${id} in index.html`);
  }
  // The root note belongs under the three first-screen actions.
  const home = chooserHtml.slice(
    chooserHtml.indexOf('id="home"'),
    chooserHtml.indexOf('id="saved"'),
  );
  assert.ok(home.indexOf('id="note"') > home.indexOf('id="help"'));
  // The address field takes its accessible name from the sheet heading.
  const addressInput = chooserHtml.match(/<input\b[^>]*\bid="address"[^>]*>/)?.[0];
  assert.ok(addressInput);
  assert.match(addressInput, /aria-labelledby="sheet-title"/);
  assert.match(addressInput, /\binputmode="url"/);
  assert.doesNotMatch(addressInput, /\bautofocus\b/);

  for (const id of ["title", "detail", "retry", "choose"]) {
    assert.match(errorHtml, new RegExp(`id="${id}"`), `error.html has #${id}`);
  }
});

test("the Android shell assets avoid technical leaks and retired Chinese terms", () => {
  const assets = shellTextAssets();
  for (const file of [
    "index.html",
    "error.html",
    "chooser-model.js",
    "chooser.js",
    "error.js",
    "styles.css",
  ]) {
    assert.equal(typeof assets[file], "string", `www/${file} is a discovered text asset`);
  }
  const forbidden = [
    ["deployment backup commands", /neha deployment backup/i],
    ["private config paths", /~\/\.config\/neha/i],
    ["raw HTTP status placeholders", /HTTP \{status\}/i],
    ["cookie terminology", /\bcookies?\b/i],
    [
      "retired Chinese terms",
      /计算机|凭据|子代理|运维|候选名单|账户|接管|子智能体|允许规则|每日构建/,
    ],
  ];
  for (const [file, text] of Object.entries(assets)) {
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
  assert.doesNotMatch(chooserHtml, /id="update-beta"/, "index.html hides the retired Beta switch");
  assert.doesNotMatch(source, /setReceiveBeta|update-beta|update-channel/);
});

test("the Android shell resources and updater never use the retired 每日构建 translation", () => {
  const res = join(ANDROID, "android/app/src/main/res");
  const java = join(ANDROID, "android/app/src/main/java/ai/neha/android");
  const files = [
    ...readdirSync(res, { withFileTypes: true })
      .filter((entry) => entry.isDirectory() && entry.name.startsWith("values"))
      .map((entry) => join(res, entry.name, "strings.xml"))
      .filter((file) => existsSync(file)),
    ...readdirSync(java, { withFileTypes: true })
      .filter((entry) => entry.isFile() && entry.name.endsWith(".java"))
      .map((entry) => join(java, entry.name)),
  ];
  assert.ok(
    files.some((file) => file.endsWith("strings.xml")),
    "scans shell strings",
  );
  assert.ok(
    files.some((file) => file.endsWith(".java")),
    "scans shell Java sources",
  );
  for (const file of files) {
    const text = readFileSync(file, "utf8");
    assert.equal(text.includes("每日构建"), false, `${file} contains 每日构建`);
  }
});

test("the error page follows the device language for its copy and actions", async () => {
  const english = openError();
  assert.equal(english.body.classList.contains("booting"), false);
  assert.equal(english.el("title").textContent, "This Space cannot be reached.");
  assert.equal(english.el("detail").textContent, "Check the connection and try again.");
  assert.equal(english.el("retry").textContent, "Try again");
  assert.equal(english.el("choose").textContent, "Change Space");
  english.el("retry").fire("click");
  await settle();
  assert.equal(english.el("error").textContent, "Open this screen in the Neha app to retry.");
  english.el("choose").fire("click");
  await settle();
  assert.equal(
    english.el("error").textContent,
    "Open this screen in the Neha app to change the Space.",
  );

  const documentElement = { lang: "" };
  const chinese = openError({
    locale: { language: "zh-CN", languages: ["zh-CN"] },
    documentElement,
  });
  assert.equal(documentElement.lang, "zh-CN");
  assert.equal(chinese.el("title").textContent, "无法连接这个 Space。");
  assert.equal(chinese.el("detail").textContent, "请检查网络连接后重试。");
  assert.equal(chinese.el("retry").textContent, "重试");
  assert.equal(chinese.el("choose").textContent, "切换 Space");
  chinese.el("retry").fire("click");
  await settle();
  assert.equal(chinese.el("error").textContent, "请在 Neha 应用中打开此页面以重试。");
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
  chinese.el("retry").fire("click");
  assert.equal(chinese.el("retry").disabled, true);
  assert.equal(chinese.el("retry").textContent, "正在重试…");
  await settle();
  assert.equal(chinese.el("retry").disabled, false);
  assert.equal(chinese.el("retry").textContent, "重试");
  assert.equal(chinese.el("error").textContent, "仍然无法连接这个 Space。");
});
