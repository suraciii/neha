// The desktop Spaces picker runs inside a full-window transparent overlay so
// clicking outside the floating panel dismisses it, desktop viewports keep
// their real width, and clicking the chip or shortcut toggles it closed.
const assert = require("node:assert/strict");
const { test } = require("node:test");

const { CHANNELS } = require("../src/ipc-channels");
const { createTestShell } = require("./support/shell-harness");

const LOCAL_ORIGIN = "http://127.0.0.1:41234";

function fakeView(initialUrl = "neha://ui/spaces.html") {
  const listeners = new Map();
  const sent = [];
  const loaded = [];
  let bounds = null;
  let bg = null;
  let focused = 0;
  const mainFrame = {
    url: initialUrl,
    processId: 1,
    routingId: 1,
    isDestroyed: () => false,
  };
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
      mainFrame,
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
        mainFrame.url = url;
        loaded.push(url);
      },
      focus() {
        focused += 1;
      },
    },
  };
}

function eventFrom(view, senderFrame = view.webContents.mainFrame) {
  return { sender: view.webContents, senderFrame };
}

function setupShell(t, options) {
  const app = createTestShell(t, options);
  const { ctx } = app;
  let size = [1200, 800];
  const children = [];
  const spaceView = fakeView(`${LOCAL_ORIGIN}/`);
  const pickerView = fakeView("neha://ui/spaces.html");

  ctx.mainWindow = {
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
  ctx.createView = () => pickerView;
  ctx.activeKey = "local";
  ctx.localOrigin = LOCAL_ORIGIN;
  ctx.spaces.set("local", {
    key: "local",
    origin: LOCAL_ORIGIN,
    view: spaceView,
    waiting: 0,
    online: true,
  });
  ctx.registerIpc();

  return {
    app,
    ctx,
    spaceView,
    pickerView,
    children,
    setSize(w, h) {
      size = [w, h];
    },
  };
}

test("pickerView covers the full window while sending clamped panel coordinates and locale", async (t) => {
  const { app, ctx, spaceView, pickerView, children, setSize } = setupShell(t);

  const openHandler = app.ipc.get(CHANNELS.spaceOpenPicker);
  assert.ok(openHandler, "spaceOpenPicker IPC is registered");

  openHandler(eventFrom(spaceView), { x: 54, y: 13, height: 34 }, "zh-CN");
  await new Promise((resolve) => setImmediate(resolve));

  assert.equal(ctx.pickerOpen, true);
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
  ctx.layout();
  assert.deepEqual(pickerView.bounds(), { x: 0, y: 0, width: 720, height: 520 });
  const lastLayout = pickerView.sent.filter((msg) => msg.channel === CHANNELS.spacesLayout).at(-1);
  assert.ok(lastLayout, "spacesLayout message pushed on resize");
  assert.equal(lastLayout.payload.width, 320);
  assert.equal(lastLayout.payload.height, 455);
});

test("invoking spaceOpenPicker while open toggles the picker closed and restores Space focus", async (t) => {
  const { app, ctx, spaceView, pickerView, children } = setupShell(t);
  const openHandler = app.ipc.get(CHANNELS.spaceOpenPicker);

  openHandler(eventFrom(spaceView), { x: 54, y: 13, height: 34 }, "en-US");
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(ctx.pickerOpen, true);
  assert.ok(children.includes(pickerView));

  const focusBefore = spaceView.focused();
  openHandler(eventFrom(spaceView), { x: 54, y: 13, height: 34 }, "en-US");
  assert.equal(ctx.pickerOpen, false);
  assert.ok(!children.includes(pickerView), "pickerView is removed on toggle close");
  assert.equal(spaceView.focused(), focusBefore + 1);
});

test("rejects non-allowlisted locale strings and guards focus when closed during loadURL", async (t) => {
  const { app, ctx, spaceView, pickerView } = setupShell(t);
  let resolveLoad = () => {};
  pickerView.webContents.loadURL = async (url) => {
    pickerView.webContents.mainFrame.url = url;
    pickerView.loaded.push(url);
    await new Promise((resolve) => {
      resolveLoad = resolve;
    });
  };
  const openHandler = app.ipc.get(CHANNELS.spaceOpenPicker);

  openHandler(eventFrom(spaceView), { x: 54, y: 13, height: Number.NaN }, "fr-FR&evil=1");
  assert.equal(ctx.pickerOpen, true);
  assert.equal(ctx.pickerLocale, null);
  const loadedUrl = new URL(pickerView.loaded[0]);
  assert.equal(loadedUrl.searchParams.get("locale"), null);
  assert.equal(Number.isFinite(Number(loadedUrl.searchParams.get("y"))), true);

  // Closing the picker while loadURL is still pending must not steal focus back
  // once loadURL resolves.
  const pickerFocusBefore = pickerView.focused();
  ctx.closePicker();
  resolveLoad();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(ctx.pickerOpen, false);
  assert.equal(pickerView.focused(), pickerFocusBefore);
});

test("adding a Space from the picker shares the browser sign-in path", async (t) => {
  const app = createTestShell(t);
  const { ctx } = app;
  const calls = [];
  let began;
  const pickerFrame = {
    url: "neha://ui/spaces.html",
    processId: 1,
    routingId: 1,
    isDestroyed: () => false,
  };
  const launcherFrame = {
    url: "neha://ui/desktop.html",
    processId: 2,
    routingId: 1,
    isDestroyed: () => false,
  };
  const picker = { isDestroyed: () => false, mainFrame: pickerFrame };
  const launcher = { isDestroyed: () => false, mainFrame: launcherFrame };
  ctx.launcherView = { webContents: launcher };
  ctx.pickerView = { webContents: picker };
  ctx.pickerOpen = true;
  ctx.closePicker = () => calls.push("closePicker");
  ctx.installMenu = () => calls.push("installMenu");
  ctx.addRemoteSpace = async (target, bootstrap) => calls.push(["add", target, bootstrap]);
  ctx.beginRemoteConnect = async (target) => {
    calls.push(["begin", target]);
    return began;
  };
  ctx.registerIpc();
  const add = app.ipc.get(CHANNELS.spacesAdd);
  const connect = app.ipc.get(CHANNELS.connectRemote);
  const event = { sender: picker, senderFrame: pickerFrame };

  // Waiting leaves the picker open and reports the deployment host.
  began = { status: "waiting", host: "space.example.com" };
  assert.deepEqual(await add(event, "https://space.example.com"), {
    ok: false,
    waiting: true,
    host: "space.example.com",
  });
  assert.deepEqual(calls, [["begin", "https://space.example.com"]]);

  // A browser that did not open reports the failure without closing the picker.
  calls.length = 0;
  began = { status: "failed" };
  assert.deepEqual(await add(event, "https://space.example.com"), {
    ok: false,
    code: "spaces.add.browser_failed",
    message: "the browser did not open",
  });
  assert.deepEqual(calls, [["begin", "https://space.example.com"]]);

  // A runtime failure while beginning the sign-in has the operation-level code.
  calls.length = 0;
  ctx.beginRemoteConnect = async (target) => {
    calls.push(["begin", target]);
    throw new Error("network down");
  };
  assert.deepEqual(await add(event, "https://space.example.com"), {
    ok: false,
    code: "spaces.add.failed",
    message: "network down",
  });
  assert.deepEqual(calls, [["begin", "https://space.example.com"]]);
  ctx.beginRemoteConnect = async (target) => {
    calls.push(["begin", target]);
    return began;
  };

  // Ready saves the Space with the probed bootstrap, then closes the picker.
  calls.length = 0;
  const bootstrap = { addressMode: "subdomain", rootOrigin: "https://example.com" };
  began = { status: "ready", bootstrap };
  assert.deepEqual(await add(event, "https://space.example.com"), { ok: true });
  assert.deepEqual(calls, [
    ["begin", "https://space.example.com"],
    ["add", "https://space.example.com", bootstrap],
    "closePicker",
    "installMenu",
  ]);

  // Connect Remote shares the same handshake without touching the picker.
  calls.length = 0;
  began = { status: "waiting", host: "space.example.com" };
  assert.deepEqual(await connect(event, "https://space.example.com"), {
    ok: false,
    waiting: true,
    host: "space.example.com",
  });
  assert.deepEqual(calls, [["begin", "https://space.example.com"]]);

  // An untrusted sender, subframe, or wrong-scheme frame is refused before any connection starts.
  calls.length = 0;
  assert.deepEqual(
    await add({ sender: { isDestroyed: () => false } }, "https://space.example.com"),
    { ok: false },
  );
  assert.deepEqual(
    await add(
      {
        sender: picker,
        senderFrame: { ...pickerFrame, routingId: 99 },
      },
      "https://space.example.com",
    ),
    { ok: false },
  );
  assert.deepEqual(
    await connect(
      {
        sender: picker,
        senderFrame: { ...pickerFrame, url: "https://evil.example/spaces.html" },
      },
      "https://space.example.com",
    ),
    { ok: false },
  );
  assert.deepEqual(calls, []);
});

test("root views, the local start, and a failed open report stable codes beside the raw message", async (t) => {
  const { app, ctx, spaceView, pickerView } = setupShell(t);
  const launcherFrame = {
    url: "neha://ui/desktop.html",
    processId: 2,
    routingId: 1,
    isDestroyed: () => false,
  };
  const launcherSender = { isDestroyed: () => false, mainFrame: launcherFrame };
  ctx.launcherView = { webContents: launcherSender };
  const launcherEvent = { sender: launcherSender, senderFrame: launcherFrame };
  const spaceEvent = eventFrom(spaceView);

  // No saved root for this sender's Space: the root page is refused with a code.
  ctx.rootForSender = () => null;
  ctx.pickerRoot = () => null;
  assert.deepEqual(await app.ipc.get(CHANNELS.openYourSpaces)(spaceEvent), {
    ok: false,
    code: "spaces.root.missing",
    message: "this page has no deployment root",
  });
  ctx.pickerView = pickerView;
  const pickerEvent = eventFrom(pickerView);
  assert.deepEqual(await app.ipc.get(CHANNELS.spacesOpenRoot)(pickerEvent), {
    ok: false,
    code: "spaces.root.missing",
    message: "this app has no deployment root",
  });

  // Opening a known root from either the Space or the picker targets /console explicitly.
  const openedRoots = [];
  ctx.rootForSender = () => ({ key: "local", root: "https://deploy.example" });
  ctx.pickerRoot = () => ({ key: "local", root: "https://deploy.example" });
  ctx.openRoot = async (...args) => {
    openedRoots.push(args);
  };
  ctx.closePicker = () => {};
  assert.deepEqual(await app.ipc.get(CHANNELS.openYourSpaces)(spaceEvent), { ok: true });
  assert.deepEqual(await app.ipc.get(CHANNELS.spacesOpenRoot)(pickerEvent), { ok: true });
  assert.deepEqual(openedRoots, [
    ["https://deploy.example", "https://deploy.example/console", "local"],
    ["https://deploy.example", "https://deploy.example/console", "local"],
  ]);

  // Subframes and wrong-origin Space frames cannot reach Space IPC handlers.
  const subframe = { ...spaceView.webContents.mainFrame, routingId: 99 };
  const foreignFrame = { ...spaceView.webContents.mainFrame, url: "https://evil.example/" };
  assert.equal(await app.ipc.get(CHANNELS.hostedRoot)(eventFrom(spaceView, subframe)), null);
  assert.equal(await app.ipc.get(CHANNELS.hostedRoot)(eventFrom(spaceView, foreignFrame)), null);
  assert.equal(
    (await app.ipc.get(CHANNELS.openYourSpaces)(eventFrom(spaceView, subframe))).ok,
    false,
  );
  assert.equal(app.ipc.get(CHANNELS.spaceLabel)(eventFrom(spaceView, subframe)), "");
  app.ipc.get(CHANNELS.spaceOpenPicker)(eventFrom(spaceView, subframe), { x: 1, y: 1 }, "en-US");
  assert.equal(ctx.pickerOpen, false);

  // A view that fails while opening a known root keeps the raw message and
  // carries the operation-level code.
  ctx.openRoot = async () => {
    throw new Error("view failed");
  };
  assert.deepEqual(await app.ipc.get(CHANNELS.openYourSpaces)(spaceEvent), {
    ok: false,
    code: "spaces.root.open_failed",
    message: "view failed",
  });
  assert.deepEqual(await app.ipc.get(CHANNELS.spacesOpenRoot)(pickerEvent), {
    ok: false,
    code: "spaces.root.open_failed",
    message: "view failed",
  });

  // The local Space start failure keeps its raw message for diagnostics.
  ctx.openLocalSpace = async () => {
    throw new Error("child failed");
  };
  ctx.stopController = async () => {};
  ctx.stopSpace = async () => {};
  ctx.showLauncher = () => {};
  ctx.showLocalStartFailure = () => {};
  assert.deepEqual(await app.ipc.get(CHANNELS.chooseLocal)(launcherEvent), {
    ok: false,
    code: "local.start_failed",
    message: "child failed",
  });
});

test("a Space add that finishes after its picker closes or is replaced leaves no browser wait", async (t) => {
  const gates = [];
  const { app, ctx, pickerView, spaceView, children } = setupShell(t, {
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
  const added = [];
  ctx.fetchSpaceBootstrap = async () => null;
  ctx.addRemoteSpace = async (...args) => added.push(args);
  ctx.installMenu = () => {};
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
        ctx.waitRemoteLogin(),
        new Promise((resolve) => {
          timer = setTimeout(() => resolve({ status: "still-waiting" }), 50);
        }),
      ]);
    } finally {
      clearTimeout(timer);
    }
  };
  const openPicker = app.ipc.get(CHANNELS.spaceOpenPicker);
  const closePicker = app.ipc.get(CHANNELS.spacesClose);
  const addSpace = app.ipc.get(CHANNELS.spacesAdd);

  // Closing the picker while the Space is still probed cancels the browser wait.
  const first = configGate();
  gates.push(first);
  openPicker(eventFrom(spaceView), { x: 10, y: 10, height: 30 }, "en-US");
  await settle();
  assert.equal(ctx.pickerOpen, true);
  const closedAdd = addSpace(eventFrom(pickerView), "https://space.example.com");
  await first.started;
  closePicker(eventFrom(pickerView));
  assert.equal(ctx.pickerOpen, false);
  first.release();
  assert.deepEqual(await closedAdd, { ok: false });
  assert.deepEqual(app.openedExternal, ["https://space.example.com/device?code=ABCD1234"]);
  assert.deepEqual(added, []);
  assert.equal(ctx.activeKey, "local");
  assert.deepEqual(
    await waitOutcome(),
    { status: "idle" },
    "the cancelled browser sign-in leaves no pending wait",
  );

  // Reopening the picker does not make the old request close or add to it.
  const second = configGate();
  gates.push(second);
  openPicker(eventFrom(spaceView), { x: 10, y: 10, height: 30 }, "en-US");
  await settle();
  assert.equal(ctx.pickerOpen, true);
  const replacedAdd = addSpace(eventFrom(pickerView), "https://space.example.com");
  await second.started;
  closePicker(eventFrom(pickerView));
  openPicker(eventFrom(spaceView), { x: 10, y: 10, height: 30 }, "en-US");
  await settle();
  assert.equal(ctx.pickerOpen, true);
  second.release();
  assert.deepEqual(await replacedAdd, { ok: false });
  assert.equal(app.openedExternal.length, 2);
  assert.equal(ctx.pickerOpen, true, "the stale request leaves the replacement picker open");
  assert.equal(children.includes(pickerView), true);
  assert.deepEqual(added, []);
  assert.deepEqual(await waitOutcome(), { status: "idle" });
});

test("a Space add that becomes ready after its picker closed adds nothing", async (t) => {
  const { app, ctx, pickerView, spaceView } = setupShell(t);
  const calls = [];
  let resolveBegin;
  const began = new Promise((resolve) => {
    resolveBegin = resolve;
  });
  ctx.beginRemoteConnect = async (target) => {
    calls.push(["begin", target]);
    return began;
  };
  ctx.cancelRemoteLogin = () => {
    calls.push("cancelRemoteLogin");
    return { status: "cancelled" };
  };
  ctx.addRemoteSpace = async (target, bootstrap) => calls.push(["add", target, bootstrap]);
  ctx.installMenu = () => calls.push("installMenu");
  const openPicker = app.ipc.get(CHANNELS.spaceOpenPicker);
  const closePicker = app.ipc.get(CHANNELS.spacesClose);
  const addSpace = app.ipc.get(CHANNELS.spacesAdd);
  openPicker(eventFrom(spaceView), { x: 10, y: 10, height: 30 }, "en-US");
  await new Promise((resolve) => setImmediate(resolve));
  const pending = addSpace(eventFrom(pickerView), "https://space.example.com");
  assert.deepEqual(calls, [["begin", "https://space.example.com"]]);
  closePicker(eventFrom(pickerView));
  assert.equal(ctx.pickerOpen, false);
  resolveBegin({
    status: "ready",
    bootstrap: { addressMode: "subdomain", rootOrigin: "https://example.com" },
  });
  assert.deepEqual(await pending, { ok: false });
  assert.deepEqual(calls, [["begin", "https://space.example.com"]]);
  assert.equal(ctx.pickerOpen, false);
  assert.equal(ctx.activeKey, "local");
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
  const { app, ctx, pickerView, spaceView } = setupShell(t, {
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
  const added = [];
  ctx.fetchSpaceBootstrap = async () => null;
  ctx.addRemoteSpace = async (...args) => added.push(args);
  ctx.installMenu = () => {};
  const openPicker = app.ipc.get(CHANNELS.spaceOpenPicker);
  const closePicker = app.ipc.get(CHANNELS.spacesClose);
  const addSpace = app.ipc.get(CHANNELS.spacesAdd);
  const waitLogin = app.ipc.get(CHANNELS.remoteLoginWait);
  const cancelLogin = app.ipc.get(CHANNELS.remoteLoginCancel);
  const uiEvent = eventFrom(pickerView);
  const settle = () => new Promise((resolve) => setImmediate(resolve));

  // The old picker starts an add whose probe hangs on the config read.
  openPicker(eventFrom(spaceView), { x: 10, y: 10, height: 30 }, "en-US");
  await settle();
  const oldAdd = addSpace(uiEvent, "https://old.example");
  await oldConfigStarted;

  // The picker closes and reopens; the new request finishes and waits first.
  closePicker(uiEvent);
  openPicker(eventFrom(spaceView), { x: 10, y: 10, height: 30 }, "en-US");
  await settle();
  assert.equal(ctx.pickerOpen, true);
  assert.deepEqual(await addSpace(uiEvent, "https://new.example"), {
    ok: false,
    waiting: true,
    host: "new.example",
  });
  const waiter = waitLogin(uiEvent);

  // Releasing the old probe does not replace or cancel the new browser wait.
  releaseOldConfig();
  assert.deepEqual(await oldAdd, { ok: false });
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
  assert.deepEqual(cancelLogin(uiEvent), { status: "cancelled" });
  assert.deepEqual(await waiter, { status: "cancelled" });
  assert.deepEqual(await ctx.waitRemoteLogin(), { status: "idle" });
  assert.deepEqual(added, []);
});

test("closing the picker onto a refused Local Space opens the recovery page", async (t) => {
  const app = createTestShell(t);
  const ctx = app.ctx;
  const calls = [];
  ctx.pickerOpen = true;
  ctx.pickerView = { webContents: { isDestroyed: () => false } };
  ctx.pickerGeneration = 0;
  ctx.pickerAnchor = null;
  ctx.activeKey = null;
  ctx.rootActive = false;
  ctx.errorTarget = null;
  ctx.model = require("../src/selection").withLocal(require("../src/selection").emptyModel(), {
    localComputer: false,
  });
  ctx.removeView = () => {};
  ctx.showSpace = async (key) => {
    calls.push(["space", key]);
    ctx.localSpaceRecovery = {
      spaceRefused: true,
      spaceId: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b",
      reason: "previous projection rebuild did not finish",
    };
    const error = new Error("the local Space refused to open its saved data");
    error.spaceRefused = true;
    throw error;
  };
  ctx.showMainWindow = () => calls.push("main");
  ctx.showLocalRecovery = () => {
    calls.push("recovery");
    return Promise.resolve();
  };

  ctx.closePicker();
  await new Promise((resolve) => setImmediate(resolve));
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(calls, [["space", "local"], "main", "recovery"]);
});
