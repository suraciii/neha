// The trusted load-error page's two exits: only the trusted UI's main frame
// may call them, and the main process owns the failed Space or root target.
const assert = require("node:assert/strict");
const { test } = require("node:test");
const vm = require("node:vm");

const { CHANNELS } = require("../src/ipc-channels");
const { loadMain } = require("./support/main-harness");

function plain(value) {
  return JSON.parse(JSON.stringify(value));
}

function register(main) {
  vm.runInContext("registerIpc()", main.context);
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
  main.context.__launcherPage = launcher.webContents;
  main.context.__pickerPage = picker.webContents;
  main.context.__errorPage = errorPage.webContents;
  main.context.__spacePage = space.webContents;
  main.context.__rootPage = root.webContents;
  vm.runInContext(
    `
      launcherView = { webContents: __launcherPage };
      pickerView = { webContents: __pickerPage };
      errorView = { webContents: __errorPage };
      rootView = { webContents: __rootPage };
      spaces.set("https://down.example", {
        key: "https://down.example",
        view: { webContents: __spacePage },
        waiting: 0,
        online: false,
      });
    `,
    main.context,
  );
  return { launcher, picker, errorPage, space, root };
}

test("the load-error exits refuse Space, root, and non-neha frames", async (t) => {
  const main = loadMain(t);
  const handlers = register(main);
  const pages = wire(main);
  const calls = [];
  main.context.__calls = calls;
  vm.runInContext(
    `
      showSpace = async (key) => __calls.push(["space", key]);
      openRoot = async (...args) => __calls.push(["root", ...args]);
      showLauncher = () => __calls.push(["launcher"]);
      errorTarget = { kind: "space", key: "https://down.example" };
    `,
    main.context,
  );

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
  assert.deepEqual(plain(calls), [], "refused senders never trigger a navigation");
});

test("the trusted exits retry the failed target or return to the Space list", async (t) => {
  const main = loadMain(t);
  const handlers = register(main);
  const pages = wire(main);
  const calls = [];
  main.context.__calls = calls;
  vm.runInContext(
    `
      showSpace = async (key) => __calls.push(["space", key]);
      openRoot = async (...args) => __calls.push(["root", ...args]);
      showLauncher = () => __calls.push(["launcher"]);
      errorTarget = { kind: "space", key: "https://down.example" };
      rootOrigin = "https://root.example";
      rootLoadError = { failedUrl: "https://root.example/login" };
      rootReturnKey = null;
    `,
    main.context,
  );

  assert.deepEqual(await handlers.get(CHANNELS.errorRetry)(pages.errorPage), { ok: true });
  assert.deepEqual(await handlers.get(CHANNELS.errorRetry)(pages.launcher), { ok: true });
  assert.deepEqual(plain(calls), [
    ["space", "https://down.example"],
    ["space", "https://down.example"],
  ]);

  calls.length = 0;
  vm.runInContext(`errorTarget = { kind: "root" };`, main.context);
  assert.deepEqual(await handlers.get(CHANNELS.errorRetry)(pages.errorPage), { ok: true });
  assert.deepEqual(plain(calls), [
    ["root", "https://root.example", "https://root.example/login", null, { rememberRoot: false }],
  ]);

  calls.length = 0;
  assert.deepEqual(await handlers.get(CHANNELS.errorOpenLauncher)(pages.errorPage), { ok: true });
  assert.deepEqual(plain(calls), [["launcher"]]);

  // No active error target: retry refuses instead of guessing a destination.
  calls.length = 0;
  vm.runInContext(`errorTarget = null;`, main.context);
  assert.deepEqual(await handlers.get(CHANNELS.errorRetry)(pages.errorPage), { ok: false });
  assert.deepEqual(plain(calls), []);
});
