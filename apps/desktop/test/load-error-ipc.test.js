// The trusted load-error page's two exits: only the trusted UI's main frame
// may call them, and the main process owns the failed Space or root target.
const assert = require("node:assert/strict");
const { test } = require("node:test");

const { CHANNELS } = require("../src/ipc-channels");
const { createTestShell } = require("./support/shell-harness");

function register(main) {
  main.ctx.registerIpc();
  return main.ipc;
}

function fakePage(url, processId, routingId) {
  const frame = { url, processId, routingId, isDestroyed: () => false };
  const webContents = {
    isDestroyed: () => false,
    send: () => {},
    getURL: () => url,
    mainFrame: frame,
  };
  return { sender: webContents, senderFrame: frame, webContents };
}

function wire(main) {
  const launcher = fakePage("neha://ui/desktop.html", 41, 1);
  const picker = fakePage("neha://ui/spaces.html", 42, 2);
  const errorPage = fakePage("neha://ui/desktop.html?load-error=1&locale=en-US", 43, 3);
  const space = fakePage("http://neha-abc.localhost:7337/", 44, 4);
  const root = fakePage("https://root.example/", 45, 5);
  main.ctx.launcherView = { webContents: launcher.webContents };
  main.ctx.pickerView = { webContents: picker.webContents };
  main.ctx.errorView = { webContents: errorPage.webContents };
  main.ctx.rootView = { webContents: root.webContents };
  main.ctx.spaces.set("https://down.example", {
    key: "https://down.example",
    view: { webContents: space.webContents },
    waiting: 0,
    online: false,
  });
  return { launcher, picker, errorPage, space, root };
}

test("the load-error exits refuse Space, root, and non-neha frames", async (t) => {
  const main = createTestShell(t);
  const handlers = register(main);
  const pages = wire(main);
  const calls = [];
  main.ctx.showSpace = async (key) => calls.push(["space", key]);
  main.ctx.openRoot = async (...args) => calls.push(["root", ...args]);
  main.ctx.showLauncher = () => calls.push(["launcher"]);
  main.ctx.errorTarget = { kind: "space", key: "https://down.example" };

  for (const sender of [pages.launcher, pages.errorPage]) {
    // These trusted senders are allowed to leave the error page.
    assert.deepEqual(await handlers.get(CHANNELS.errorOpenLauncher)(sender), { ok: true });
  }
  calls.length = 0;

  for (const sender of [pages.space, pages.root]) {
    assert.deepEqual(await handlers.get(CHANNELS.errorRetry)(sender), { ok: false });
    assert.deepEqual(await handlers.get(CHANNELS.errorOpenLauncher)(sender), { ok: false });
  }
  const forgedFrame = {
    sender: pages.launcher.sender,
    senderFrame: {
      url: "https://evil.example/",
      processId: 41,
      routingId: 1,
      isDestroyed: () => false,
    },
  };
  assert.deepEqual(await handlers.get(CHANNELS.errorRetry)(forgedFrame), { ok: false });
  assert.deepEqual(await handlers.get(CHANNELS.errorOpenLauncher)(forgedFrame), { ok: false });
  assert.deepEqual(await handlers.get(CHANNELS.errorRetry)({ sender: pages.launcher.sender }), {
    ok: false,
  });
  assert.deepEqual(calls, [], "refused senders never trigger a navigation");
});

test("the trusted exits retry the failed target or return to the Space list", async (t) => {
  const main = createTestShell(t);
  const handlers = register(main);
  const pages = wire(main);
  const calls = [];
  main.ctx.showSpace = async (key) => calls.push(["space", key]);
  main.ctx.openRoot = async (...args) => calls.push(["root", ...args]);
  main.ctx.showLauncher = () => calls.push(["launcher"]);
  main.ctx.errorTarget = { kind: "space", key: "https://down.example" };
  main.ctx.rootOrigin = "https://root.example";
  main.ctx.rootLoadError = { failedUrl: "https://root.example/login" };
  main.ctx.rootReturnKey = null;

  assert.deepEqual(await handlers.get(CHANNELS.errorRetry)(pages.errorPage), { ok: true });
  assert.deepEqual(await handlers.get(CHANNELS.errorRetry)(pages.launcher), { ok: true });
  assert.deepEqual(calls, [
    ["space", "https://down.example"],
    ["space", "https://down.example"],
  ]);

  calls.length = 0;
  main.ctx.errorTarget = { kind: "root" };
  assert.deepEqual(await handlers.get(CHANNELS.errorRetry)(pages.errorPage), { ok: true });
  assert.deepEqual(calls, [
    ["root", "https://root.example", "https://root.example/login", null, { rememberRoot: false }],
  ]);

  calls.length = 0;
  assert.deepEqual(await handlers.get(CHANNELS.errorOpenLauncher)(pages.errorPage), { ok: true });
  assert.deepEqual(calls, [["launcher"]]);

  // No active error target: retry refuses instead of guessing a destination.
  calls.length = 0;
  main.ctx.errorTarget = null;
  assert.deepEqual(await handlers.get(CHANNELS.errorRetry)(pages.errorPage), { ok: false });
  assert.deepEqual(calls, []);
});
