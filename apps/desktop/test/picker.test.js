// The desktop Spaces picker runs inside a full-window transparent overlay so
// clicking outside the floating panel dismisses it, desktop viewports keep
// their real width, and clicking the chip or shortcut toggles it closed.
const assert = require("node:assert/strict");
const { test } = require("node:test");
const vm = require("node:vm");

const { CHANNELS } = require("../src/ipc-channels");
const { loadMain } = require("./support/main-harness");

function fakeView() {
  const listeners = new Map();
  const sent = [];
  const loaded = [];
  let bounds = null;
  let bg = null;
  let focused = 0;
  return {
    bounds: () => bounds,
    bg: () => bg,
    sent,
    loaded,
    focused: () => focused,
    setBounds(next) {
      bounds = next;
    },
    setBackgroundColor(color) {
      bg = color;
    },
    webContents: {
      isDestroyed: () => false,
      on(name, handler) {
        listeners.set(name, handler);
      },
      emit(name, ...args) {
        listeners.get(name)?.(...args);
      },
      send(channel, payload) {
        sent.push({ channel, payload });
      },
      async loadURL(url) {
        loaded.push(url);
      },
      focus() {
        focused += 1;
      },
    },
  };
}

function setupShell(t) {
  const app = loadMain(t);
  const { context } = app;
  let size = [1200, 800];
  const children = [];
  const spaceView = fakeView();
  const pickerView = fakeView();

  context.mainWindow = {
    getContentSize: () => size,
    setTitle: () => {},
    contentView: {
      addChildView(view) {
        if (!children.includes(view)) children.push(view);
      },
      removeChildView(view) {
        const idx = children.indexOf(view);
        if (idx >= 0) children.splice(idx, 1);
      },
    },
  };
  context.createView = () => pickerView;
  context.activeKey = "local";
  context.spaces.set("local", { key: "local", view: spaceView, waiting: 0, online: true });
  context.registerIpc();

  return {
    app,
    context,
    spaceView,
    pickerView,
    children,
    setSize(w, h) {
      size = [w, h];
    },
  };
}

test("pickerView covers the full window while sending clamped panel coordinates and locale", async (t) => {
  const { app, context, pickerView, children, setSize } = setupShell(t);

  const openHandler = app.ipc.get(CHANNELS.spaceOpenPicker);
  assert.ok(openHandler, "spaceOpenPicker IPC is registered");

  openHandler(
    { sender: context.spaces.get("local").view.webContents },
    { x: 54, y: 13, height: 34 },
    "zh-CN",
  );
  await new Promise((resolve) => setImmediate(resolve));

  assert.equal(context.pickerOpen, true);
  assert.ok(children.includes(pickerView), "pickerView is attached above the Space view");
  assert.deepEqual(pickerView.bounds(), { x: 0, y: 0, width: 1200, height: 800 });
  assert.equal(pickerView.bg(), "#00000000");

  // Initial URL carries clamped panel geometry and active locale for zero-flash first paint.
  assert.equal(pickerView.loaded.length, 1);
  const loadedUrl = new URL(pickerView.loaded[0]);
  assert.equal(loadedUrl.pathname, "/spaces.html");
  assert.equal(loadedUrl.searchParams.get("locale"), "zh-CN");
  assert.equal(Number(loadedUrl.searchParams.get("x")), 50);
  assert.equal(Number(loadedUrl.searchParams.get("y")), 53);
  assert.equal(Number(loadedUrl.searchParams.get("w")), 320);

  // Window resize keeps the overlay full-window and pushes updated layout bounds.
  setSize(720, 520);
  context.layout();
  assert.deepEqual(pickerView.bounds(), { x: 0, y: 0, width: 720, height: 520 });
  const lastLayout = pickerView.sent.filter((msg) => msg.channel === CHANNELS.spacesLayout).at(-1);
  assert.ok(lastLayout, "spacesLayout message pushed on resize");
  assert.equal(lastLayout.payload.width, 320);
  assert.equal(lastLayout.payload.height, 455);
});

test("invoking spaceOpenPicker while open toggles the picker closed and restores Space focus", async (t) => {
  const { app, context, spaceView, pickerView, children } = setupShell(t);
  const openHandler = app.ipc.get(CHANNELS.spaceOpenPicker);

  openHandler({ sender: spaceView.webContents }, { x: 54, y: 13, height: 34 }, "en-US");
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(context.pickerOpen, true);
  assert.ok(children.includes(pickerView));

  const focusBefore = spaceView.focused();
  openHandler({ sender: spaceView.webContents }, { x: 54, y: 13, height: 34 }, "en-US");
  assert.equal(context.pickerOpen, false);
  assert.ok(!children.includes(pickerView), "pickerView is removed on toggle close");
  assert.equal(spaceView.focused(), focusBefore + 1);
});

test("rejects non-allowlisted locale strings and guards focus when closed during loadURL", async (t) => {
  const { app, context, spaceView, pickerView } = setupShell(t);
  let resolveLoad = () => {};
  pickerView.webContents.loadURL = async (url) => {
    pickerView.loaded.push(url);
    await new Promise((resolve) => {
      resolveLoad = resolve;
    });
  };
  const openHandler = app.ipc.get(CHANNELS.spaceOpenPicker);

  openHandler(
    { sender: spaceView.webContents },
    { x: 54, y: 13, height: Number.NaN },
    "fr-FR&evil=1",
  );
  assert.equal(context.pickerOpen, true);
  assert.equal(context.pickerLocale, null);
  const loadedUrl = new URL(pickerView.loaded[0]);
  assert.equal(loadedUrl.searchParams.get("locale"), null);
  assert.equal(Number.isFinite(Number(loadedUrl.searchParams.get("y"))), true);

  // Closing the picker while loadURL is still pending must not steal focus back
  // once loadURL resolves.
  const pickerFocusBefore = pickerView.focused();
  context.closePicker();
  resolveLoad();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(context.pickerOpen, false);
  assert.equal(pickerView.focused(), pickerFocusBefore);
});

test("adding a Space from the picker shares the browser sign-in path", async (t) => {
  const app = loadMain(t);
  const { context } = app;
  const calls = [];
  const picker = { isDestroyed: () => false };
  const launcher = { isDestroyed: () => false };
  context.__calls = calls;
  context.__picker = picker;
  context.__launcher = launcher;
  vm.runInContext(
    `
      launcherView = { webContents: __launcher };
      pickerView = { webContents: __picker };
      closePicker = () => __calls.push("closePicker");
      installMenu = () => __calls.push("installMenu");
      addRemoteSpace = async (target, bootstrap) => __calls.push(["add", target, bootstrap]);
      beginRemoteConnect = async (target) => {
        __calls.push(["begin", target]);
        return __began;
      };
      registerIpc();
    `,
    context,
  );
  const plain = (value) => JSON.parse(JSON.stringify(value));
  const add = app.ipc.get(CHANNELS.spacesAdd);
  const connect = app.ipc.get(CHANNELS.connectRemote);
  const event = { sender: picker };

  // Waiting leaves the picker open and reports the deployment host.
  context.__began = { status: "waiting", host: "space.example.com" };
  assert.deepEqual(plain(await add(event, "https://space.example.com")), {
    ok: false,
    waiting: true,
    host: "space.example.com",
  });
  assert.deepEqual(plain(calls), [["begin", "https://space.example.com"]]);

  // A browser that did not open reports the failure without closing the picker.
  calls.length = 0;
  context.__began = { status: "failed" };
  assert.deepEqual(plain(await add(event, "https://space.example.com")), {
    ok: false,
    message: "the browser did not open",
  });
  assert.deepEqual(plain(calls), [["begin", "https://space.example.com"]]);

  // Ready saves the Space with the probed bootstrap, then closes the picker.
  calls.length = 0;
  const bootstrap = { addressMode: "subdomain", rootOrigin: "https://example.com" };
  context.__began = { status: "ready", bootstrap };
  assert.deepEqual(plain(await add(event, "https://space.example.com")), { ok: true });
  assert.deepEqual(plain(calls), [
    ["begin", "https://space.example.com"],
    ["add", "https://space.example.com", bootstrap],
    "closePicker",
    "installMenu",
  ]);

  // Connect Remote shares the same handshake without touching the picker.
  calls.length = 0;
  context.__began = { status: "waiting", host: "space.example.com" };
  assert.deepEqual(plain(await connect(event, "https://space.example.com")), {
    ok: false,
    waiting: true,
    host: "space.example.com",
  });
  assert.deepEqual(plain(calls), [["begin", "https://space.example.com"]]);

  // An untrusted sender is refused before any connection starts.
  calls.length = 0;
  assert.deepEqual(
    plain(await add({ sender: { isDestroyed: () => false } }, "https://space.example.com")),
    {
      ok: false,
    },
  );
  assert.deepEqual(plain(calls), []);
});
