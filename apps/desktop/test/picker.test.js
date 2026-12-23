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

function setupShell(t, options) {
  const app = loadMain(t, options);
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
      pickerOpen = true;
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
    code: "spaces.add.browser_failed",
    message: "the browser did not open",
  });
  assert.deepEqual(plain(calls), [["begin", "https://space.example.com"]]);

  // A runtime failure while beginning the sign-in has the operation-level code.
  calls.length = 0;
  vm.runInContext(
    `beginRemoteConnect = async (target) => {
      __calls.push(["begin", target]);
      throw new Error("network down");
    };`,
    context,
  );
  assert.deepEqual(plain(await add(event, "https://space.example.com")), {
    ok: false,
    code: "spaces.add.failed",
    message: "network down",
  });
  assert.deepEqual(plain(calls), [["begin", "https://space.example.com"]]);
  vm.runInContext(
    `beginRemoteConnect = async (target) => {
      __calls.push(["begin", target]);
      return __began;
    };`,
    context,
  );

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

test("root views, the local start, and a failed open report stable codes beside the raw message", async (t) => {
  const { app, context, pickerView } = setupShell(t);
  const plain = (value) => JSON.parse(JSON.stringify(value));
  const sender = { isDestroyed: () => false };
  context.__launcher = sender;
  vm.runInContext("launcherView = { webContents: __launcher };", context);
  const event = { sender };

  // No saved root for this sender's Space: the root page is refused with a code.
  context.rootForSender = () => null;
  context.pickerRoot = () => null;
  assert.deepEqual(plain(await app.ipc.get(CHANNELS.openYourSpaces)(event)), {
    ok: false,
    code: "spaces.root.missing",
    message: "this page has no deployment root",
  });
  const pickerFrame = {
    url: "neha://ui/spaces.html",
    processId: 1,
    routingId: 1,
    isDestroyed: () => false,
  };
  pickerView.webContents.mainFrame = pickerFrame;
  context.pickerView = pickerView;
  const pickerEvent = { sender: pickerView.webContents, senderFrame: pickerFrame };
  assert.deepEqual(plain(await app.ipc.get(CHANNELS.spacesOpenRoot)(pickerEvent)), {
    ok: false,
    code: "spaces.root.missing",
    message: "this app has no deployment root",
  });

  // A view that fails while opening a known root keeps the raw message and
  // carries the operation-level code.
  context.rootForSender = () => ({ key: "local", root: "https://deploy.example" });
  context.pickerRoot = () => ({ key: "local", root: "https://deploy.example" });
  vm.runInContext("openRoot = async () => { throw new Error('view failed'); };", context);
  assert.deepEqual(plain(await app.ipc.get(CHANNELS.openYourSpaces)(event)), {
    ok: false,
    code: "spaces.root.open_failed",
    message: "view failed",
  });
  assert.deepEqual(plain(await app.ipc.get(CHANNELS.spacesOpenRoot)(pickerEvent)), {
    ok: false,
    code: "spaces.root.open_failed",
    message: "view failed",
  });

  // The local Space start failure keeps its raw message for diagnostics.
  vm.runInContext(
    `
      openLocalSpace = async () => { throw new Error("child failed"); };
      stopController = async () => {};
      stopSpace = async () => {};
      showLauncher = () => {};
      showLocalStartFailure = () => {};
    `,
    context,
  );
  assert.deepEqual(plain(await app.ipc.get(CHANNELS.chooseLocal)(event)), {
    ok: false,
    code: "local.start_failed",
    message: "child failed",
  });
});

test("a Space add that finishes after its picker closes or is replaced leaves no browser wait", async (t) => {
  const gates = [];
  const { app, context, pickerView, spaceView, children } = setupShell(t, {
    sessionFetch: async (url) => {
      const text = String(url);
      if (text.endsWith("/api/host/config")) {
        const entry = gates.shift();
        entry.markStarted();
        await entry.gate;
        return new Response(
          JSON.stringify({ initialized: true, account: null, address_mode: "single_origin" }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      if (text.endsWith("/api/host/connect/start")) {
        return new Response(
          JSON.stringify({ device: "device-1", code: "ABCD1234", expires_in: 60, interval: 0.001 }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      return new Response("{}", { status: 404 });
    },
  });
  context.__added = [];
  vm.runInContext(
    `
      fetchSpaceBootstrap = async () => null;
      addRemoteSpace = async (...args) => __added.push(args);
      installMenu = () => {};
    `,
    context,
  );
  const configGate = () => {
    let markStarted;
    let release;
    const started = new Promise((resolve) => {
      markStarted = resolve;
    });
    const gate = new Promise((resolve) => {
      release = resolve;
    });
    return { started, gate, markStarted, release };
  };
  const settle = () => new Promise((resolve) => setImmediate(resolve));
  const waitOutcome = async () => {
    let timer;
    try {
      return await Promise.race([
        context.waitRemoteLogin(),
        new Promise((resolve) => {
          timer = setTimeout(() => resolve({ status: "still-waiting" }), 50);
        }),
      ]);
    } finally {
      clearTimeout(timer);
    }
  };
  const plain = (value) => JSON.parse(JSON.stringify(value));
  const openPicker = app.ipc.get(CHANNELS.spaceOpenPicker);
  const closePicker = app.ipc.get(CHANNELS.spacesClose);
  const addSpace = app.ipc.get(CHANNELS.spacesAdd);

  // Closing the picker while the Space is still probed cancels the browser wait.
  const first = configGate();
  gates.push(first);
  openPicker({ sender: spaceView.webContents }, { x: 10, y: 10, height: 30 }, "en-US");
  await settle();
  assert.equal(context.pickerOpen, true);
  const closedAdd = addSpace({ sender: pickerView.webContents }, "https://space.example.com");
  await first.started;
  closePicker({ sender: pickerView.webContents });
  assert.equal(context.pickerOpen, false);
  first.release();
  assert.deepEqual(plain(await closedAdd), { ok: false });
  assert.deepEqual(app.openedExternal, ["https://space.example.com/device?code=ABCD1234"]);
  assert.deepEqual(plain(context.__added), []);
  assert.equal(context.activeKey, "local");
  assert.deepEqual(
    plain(await waitOutcome()),
    { status: "idle" },
    "the cancelled browser sign-in leaves no pending wait",
  );

  // Reopening the picker does not make the old request close or add to it.
  const second = configGate();
  gates.push(second);
  openPicker({ sender: spaceView.webContents }, { x: 10, y: 10, height: 30 }, "en-US");
  await settle();
  assert.equal(context.pickerOpen, true);
  const replacedAdd = addSpace({ sender: pickerView.webContents }, "https://space.example.com");
  await second.started;
  closePicker({ sender: pickerView.webContents });
  openPicker({ sender: spaceView.webContents }, { x: 10, y: 10, height: 30 }, "en-US");
  await settle();
  assert.equal(context.pickerOpen, true);
  second.release();
  assert.deepEqual(plain(await replacedAdd), { ok: false });
  assert.equal(app.openedExternal.length, 2);
  assert.equal(context.pickerOpen, true, "the stale request leaves the replacement picker open");
  assert.equal(children.includes(pickerView), true);
  assert.deepEqual(plain(context.__added), []);
  assert.deepEqual(plain(await waitOutcome()), { status: "idle" });
});

test("a Space add that becomes ready after its picker closed adds nothing", async (t) => {
  const { app, context, pickerView, spaceView } = setupShell(t);
  const calls = [];
  let resolveBegin;
  context.__calls = calls;
  context.__began = new Promise((resolve) => {
    resolveBegin = resolve;
  });
  vm.runInContext(
    `
      beginRemoteConnect = async (target) => {
        __calls.push(["begin", target]);
        return __began;
      };
      cancelRemoteLogin = () => {
        __calls.push("cancelRemoteLogin");
        return { status: "cancelled" };
      };
      addRemoteSpace = async (target, bootstrap) => __calls.push(["add", target, bootstrap]);
      installMenu = () => __calls.push("installMenu");
    `,
    context,
  );
  const plain = (value) => JSON.parse(JSON.stringify(value));
  const openPicker = app.ipc.get(CHANNELS.spaceOpenPicker);
  const closePicker = app.ipc.get(CHANNELS.spacesClose);
  const addSpace = app.ipc.get(CHANNELS.spacesAdd);
  openPicker({ sender: spaceView.webContents }, { x: 10, y: 10, height: 30 }, "en-US");
  await new Promise((resolve) => setImmediate(resolve));
  const pending = addSpace({ sender: pickerView.webContents }, "https://space.example.com");
  assert.deepEqual(plain(calls), [["begin", "https://space.example.com"]]);
  closePicker({ sender: pickerView.webContents });
  assert.equal(context.pickerOpen, false);
  resolveBegin({
    status: "ready",
    bootstrap: { addressMode: "subdomain", rootOrigin: "https://example.com" },
  });
  assert.deepEqual(plain(await pending), { ok: false });
  assert.deepEqual(plain(calls), [["begin", "https://space.example.com"]]);
  assert.equal(context.pickerOpen, false);
  assert.equal(context.activeKey, "local");
});

test("a delayed older picker add cannot overwrite or cancel the newer browser wait", async (t) => {
  let releaseOldConfig;
  let markOldConfig;
  const oldConfigStarted = new Promise((resolve) => {
    markOldConfig = resolve;
  });
  const oldConfigGate = new Promise((resolve) => {
    releaseOldConfig = resolve;
  });
  let newPolls = 0;
  const { app, context, pickerView, spaceView } = setupShell(t, {
    sessionFetch: async (url) => {
      const text = String(url);
      if (text.endsWith("/api/host/config")) {
        if (text.startsWith("https://old.example/")) {
          markOldConfig();
          await oldConfigGate;
        }
        return new Response(
          JSON.stringify({ initialized: true, account: null, address_mode: "single_origin" }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      if (text.endsWith("/api/host/connect/start")) {
        if (text.startsWith("https://new.example/")) {
          return new Response(
            JSON.stringify({ device: "new-device", code: "NEW1", expires_in: 60, interval: 0.001 }),
            { status: 200, headers: { "content-type": "application/json" } },
          );
        }
        return new Response(
          JSON.stringify({ device: "old-device", code: "OLD1", expires_in: 60, interval: 0.001 }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      if (text.endsWith("/api/host/connect/new-device/poll")) {
        newPolls += 1;
        return new Response(JSON.stringify({ status: newPolls === 1 ? "pending" : "approved" }), {
          status: 200,
          headers: { "content-type": "application/json" },
        });
      }
      return new Response("{}", { status: 404 });
    },
  });
  context.__added = [];
  vm.runInContext(
    `
      fetchSpaceBootstrap = async () => null;
      addRemoteSpace = async (...args) => __added.push(args);
      installMenu = () => {};
    `,
    context,
  );
  const plain = (value) => JSON.parse(JSON.stringify(value));
  const openPicker = app.ipc.get(CHANNELS.spaceOpenPicker);
  const closePicker = app.ipc.get(CHANNELS.spacesClose);
  const addSpace = app.ipc.get(CHANNELS.spacesAdd);
  const waitLogin = app.ipc.get(CHANNELS.remoteLoginWait);
  const cancelLogin = app.ipc.get(CHANNELS.remoteLoginCancel);
  const frame = {
    url: "neha://ui/spaces.html",
    processId: 1,
    routingId: 1,
    isDestroyed: () => false,
  };
  pickerView.webContents.mainFrame = frame;
  const uiEvent = { sender: pickerView.webContents, senderFrame: frame };
  const settle = () => new Promise((resolve) => setImmediate(resolve));

  // The old picker starts an add whose probe hangs on the config read.
  openPicker({ sender: spaceView.webContents }, { x: 10, y: 10, height: 30 }, "en-US");
  await settle();
  const oldAdd = addSpace({ sender: pickerView.webContents }, "https://old.example");
  await oldConfigStarted;

  // The picker closes and reopens; the new request finishes and waits first.
  closePicker({ sender: pickerView.webContents });
  openPicker({ sender: spaceView.webContents }, { x: 10, y: 10, height: 30 }, "en-US");
  await settle();
  assert.equal(context.pickerOpen, true);
  assert.deepEqual(
    plain(await addSpace({ sender: pickerView.webContents }, "https://new.example")),
    {
      ok: false,
      waiting: true,
      host: "new.example",
    },
  );
  const waiter = waitLogin(uiEvent);

  // Releasing the old probe does not replace or cancel the new browser wait.
  releaseOldConfig();
  assert.deepEqual(plain(await oldAdd), { ok: false });
  assert.deepEqual(app.openedExternal, ["https://new.example/device?code=NEW1"]);
  let timer;
  const early = await Promise.race([
    waiter.then(() => "settled"),
    new Promise((resolve) => {
      timer = setTimeout(() => resolve("waiting"), 20);
    }),
  ]);
  clearTimeout(timer);
  assert.equal(early, "waiting");

  // The new picker's Cancel stops its own wait and settles its waiter.
  assert.deepEqual(plain(cancelLogin(uiEvent)), { status: "cancelled" });
  assert.deepEqual(plain(await waiter), { status: "cancelled" });
  assert.deepEqual(plain(await context.waitRemoteLogin()), { status: "idle" });
  assert.deepEqual(plain(context.__added), []);
});
