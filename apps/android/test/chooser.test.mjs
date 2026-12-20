// The chooser must follow native update state through the push event alone: the
// user can cancel a download in the native dialog without any page visibility
// change, and the footer has to leave "Downloading…" and enable Update/Install.
// A pending QR scan owns the form: submit, cancel, input, and Back must not race
// the scanner, and the lock must be released however the scan settles.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import vm from "node:vm";

const ANDROID = dirname(dirname(fileURLToPath(import.meta.url)));
const source = readFileSync(join(ANDROID, "www", "chooser.js"), "utf8");

function element(tag = "div") {
  const listeners = new Map();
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
    classList: { add() {}, remove() {}, toggle() {} },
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
    setAttribute() {},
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
  let scan = options.scan || (async () => ({ cancelled: true }));
  const state = options.state || { origin: null, spaces: [], active: null, limit: 20 };
  const betaCalls = [];
  const connectCalls = [];
  const elements = new Map();
  const listeners = new Map();
  const intervals = [];
  const document = {
    hidden: false,
    body: element("body"),
    getElementById(id) {
      if (!elements.has(id)) elements.set(id, element(id));
      return elements.get(id);
    },
    createElement(tag) {
      return element(tag);
    },
    addEventListener() {},
  };
  const plugin = {
    state: async () => state,
    connect: async ({ address }) => {
      connectCalls.push(address);
      if (options.connectError) throw options.connectError;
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
      update = { ...update, receiveBeta: enabled };
      return update;
    },
  };
  const sandbox = {
    Capacitor: { Plugins: { NehaSpace: plugin } },
    console,
    document,
    history: { replaceState() {} },
    location: { href: "https://localhost/index.html" },
    navigator: { language: "en-US", languages: ["en-US"] },
    URL,
    setInterval() {
      intervals.push("timer");
    },
  };
  sandbox.window = sandbox;
  vm.createContext(sandbox);
  vm.runInContext(source, sandbox, { filename: "chooser.js" });
  return {
    element(id) {
      return document.getElementById(id);
    },
    hasListener(event) {
      return listeners.has(event);
    },
    update(next) {
      update = next;
    },
    emit(event) {
      const listener = listeners.get(event);
      assert.ok(listener, `${event} listener is registered`);
      listener();
    },
    intervals,
    betaCalls,
    connectCalls,
    scan(handler) {
      scan = handler;
    },
    back() {
      return sandbox.nehaChooserBack();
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
  assert.equal(toggle.disabled, false);

  // Turning Beta off keeps this Beta install; the next Stable release is the
  // way back and the hint says the app never downgrades.
  toggle.checked = false;
  toggle.fire("change");
  await settle();
  assert.deepEqual(chooser.betaCalls, [false]);
  assert.equal(toggle.checked, false);
  assert.match(chooser.element("update-beta-hint").textContent, /never downgrades/);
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
    connectError: new Error("A remote Space must use https; only a loopback Space may use http."),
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
  assert.match(chooser.element("error").textContent, /must use https/);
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
