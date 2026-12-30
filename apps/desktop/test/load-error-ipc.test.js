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

test("the recovery channels refuse Space, root, and forged senders", async (t) => {
  const main = createTestShell(t);
  const handlers = register(main);
  const pages = wire(main);
  const calls = [];
  const confirmations = [];
  const status = { refused: true, backupAvailable: true, restoring: false };
  main.ctx.localRecoveryState = () => {
    calls.push("state");
    return status;
  };
  main.ctx.restoreLocalSpaceBackup = async (confirmation) => {
    calls.push("restore");
    confirmations.push(confirmation);
    return { ok: true };
  };
  main.ctx.openLogsFolder = async () => {
    calls.push("logs");
    return { ok: true };
  };

  for (const sender of [pages.space, pages.root]) {
    assert.equal(await handlers.get(CHANNELS.localRecoveryState)(sender), null);
    assert.deepEqual(await handlers.get(CHANNELS.localRecoveryRestore)(sender), {
      ok: false,
      code: "local_recovery.forbidden",
    });
    assert.deepEqual(await handlers.get(CHANNELS.localRecoveryOpenLogs)(sender), {
      ok: false,
      code: "local_recovery.forbidden",
    });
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
  assert.equal(await handlers.get(CHANNELS.localRecoveryState)(forgedFrame), null);
  assert.deepEqual(await handlers.get(CHANNELS.localRecoveryRestore)(forgedFrame), {
    ok: false,
    code: "local_recovery.forbidden",
  });
  assert.deepEqual(await handlers.get(CHANNELS.localRecoveryOpenLogs)(forgedFrame), {
    ok: false,
    code: "local_recovery.forbidden",
  });
  // A trusted sender must name its main frame; a missing frame never passes.
  assert.equal(
    await handlers.get(CHANNELS.localRecoveryState)({ sender: pages.launcher.sender }),
    null,
  );
  const confirmation = { hostRestore: true, backupTimeIso: "2026-12-01T10:30:00.000Z" };
  assert.deepEqual(
    await handlers.get(CHANNELS.localRecoveryRestore)(pages.launcher, confirmation),
    { ok: true },
  );
  assert.deepEqual(confirmations, [confirmation]);
  assert.deepEqual(calls, ["restore"], "refused senders never reach the recovery engine");

  calls.length = 0;
  assert.deepEqual(await handlers.get(CHANNELS.localRecoveryState)(pages.launcher), status);
  assert.deepEqual(await handlers.get(CHANNELS.localRecoveryOpenLogs)(pages.launcher), {
    ok: true,
  });
  assert.deepEqual(calls, ["state", "logs"]);
});

test("a refused Local Space opens recovery instead of a blank launcher", async (t) => {
  const main = createTestShell(t);
  const handlers = register(main);
  const pages = wire(main);
  const calls = [];
  main.ctx.closePicker = () => {};
  main.ctx.showLocalRecovery = () => calls.push("recovery");
  main.ctx.showLauncher = () => calls.push("launcher");
  main.ctx.showLocalStartFailure = () => calls.push("failure");
  main.ctx.showSpace = async () => {
    main.ctx.localSpaceRecovery = {
      spaceRefused: true,
      spaceId: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b",
      reason: "previous projection rebuild did not finish",
    };
    throw new Error("the local Space refused to open its saved data");
  };

  await handlers.get(CHANNELS.spacesOpen)(pages.launcher, "local");
  assert.deepEqual(calls, ["recovery"]);

  // A Local Space failure that is not a store refusal still shows its error
  // and returns to the chooser.
  calls.length = 0;
  main.ctx.localSpaceRecovery = null;
  main.ctx.showSpace = async () => {
    throw new Error("the local Space did not start");
  };
  await handlers.get(CHANNELS.spacesOpen)(pages.launcher, "local");
  assert.deepEqual(calls, ["failure", "launcher"]);

  calls.length = 0;
  main.ctx.openLocalSpace = async () => {
    main.ctx.localSpaceRecovery = {
      spaceRefused: true,
      spaceId: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b",
      reason: "previous projection rebuild did not finish",
    };
    throw new Error("the local Space refused to open its saved data");
  };
  main.ctx.stopController = async () => {
    calls.push("stop-controller");
  };
  main.ctx.stopSpace = async () => {
    calls.push("stop-space");
  };
  const answer = await handlers.get(CHANNELS.chooseLocal)(pages.launcher);
  assert.equal(answer.ok, false);
  assert.equal(answer.code, "local.start_failed");
  assert.deepEqual(calls, ["stop-controller", "stop-space", "recovery"]);
});

test("a recovery page retry keeps the refusal inline instead of reloading the page", async (t) => {
  const main = createTestShell(t);
  const handlers = register(main);
  const recoveryPage = fakePage("neha://ui/desktop.html?recovery=1&locale=en-US", 41, 1);
  main.ctx.launcherView = { webContents: recoveryPage.webContents };
  const calls = [];
  main.ctx.showLocalRecovery = () => calls.push("recovery");
  main.ctx.showLauncher = () => calls.push("launcher");
  main.ctx.stopController = async () => {
    calls.push("stop-controller");
  };
  main.ctx.stopSpace = async () => {
    calls.push("stop-space");
  };
  main.ctx.openLocalSpace = async () => {
    main.ctx.localSpaceRecovery = {
      spaceRefused: true,
      spaceId: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b",
      reason: "previous projection rebuild did not finish",
    };
    throw new Error("the local Space refused to open its saved data");
  };

  const answer = await handlers.get(CHANNELS.chooseLocal)(recoveryPage);
  assert.equal(answer.ok, false);
  assert.equal(answer.code, "local.start_failed");
  assert.deepEqual(calls, ["stop-controller", "stop-space"]);
});
