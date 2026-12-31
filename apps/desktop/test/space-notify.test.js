// A Space page's native notification: the shell prepares it, shows it, and
// opens its Chat when the User chooses it. The page owns the mute decision, so
// the shell only sees notices that already passed it.
const assert = require("node:assert/strict");
const { test } = require("node:test");

const { CHANNELS } = require("../src/ipc-channels");
const { NOTIFY_INTERVAL_MS } = require("../src/notifications");
const { createTestShell } = require("./support/shell-harness");

const LOCAL_ORIGIN = "http://127.0.0.1:41234";

function makeSender(url = `${LOCAL_ORIGIN}/`, overrides = {}) {
  const mainFrame = {
    url,
    processId: 1,
    routingId: 1,
    isDestroyed: () => false,
  };
  return {
    send() {},
    isDestroyed: () => false,
    mainFrame,
    ...overrides,
  };
}

function space(main, webContents, origin = LOCAL_ORIGIN) {
  // The shell registers its IPC handlers when the app is ready.
  main.ctx.registerIpc();
  main.ctx.localOrigin = origin;
  main.ctx.spaces.set("local", { key: "local", origin, view: { webContents } });
  const focused = [];
  const opened = [];
  main.ctx.showMainWindow = () => focused.push("main");
  main.ctx.showSpace = async (key) => opened.push(key);
  return { focused, opened };
}

function notify(main, sender, payload, senderFrame = sender.mainFrame) {
  const handler = main.ipc.get(CHANNELS.spaceNotify);
  assert.equal(typeof handler, "function");
  return handler({ sender, senderFrame }, payload);
}

test("a Space notice is constructed and shown", (t) => {
  const main = createTestShell(t);
  const sender = makeSender();
  space(main, sender);

  notify(main, sender, { title: "Scout", body: "Scout finished.", chat: "h1", message: "m1" });

  assert.equal(main.notifications.length, 1);
  const notice = main.notifications[0];
  assert.deepEqual(notice.options, { title: "Scout", body: "Scout finished." });
  assert.equal(notice.shown, true, "constructing a Notification never shows it");
});

test("subframes and wrong-origin frames cannot trigger Space notices", (t) => {
  const main = createTestShell(t);
  const sender = makeSender();
  space(main, sender);
  const payload = { title: "Scout", body: "Scout finished.", chat: "h1", message: "m1" };

  // Missing senderFrame is refused.
  notify(main, sender, payload, null);
  // Subframe with a different routingId is refused.
  notify(main, sender, payload, {
    url: `${LOCAL_ORIGIN}/`,
    processId: 1,
    routingId: 2,
    isDestroyed: () => false,
  });
  // Main frame navigated away from the Space origin is refused.
  sender.mainFrame.url = "https://evil.example/";
  notify(main, sender, payload, sender.mainFrame);

  assert.equal(main.notifications.length, 0);
});

test("choosing the notice focuses the shell, opens the Chat, and names the reply", async (t) => {
  const main = createTestShell(t);
  const calls = [];
  const sender = makeSender(`${LOCAL_ORIGIN}/`, {
    send: (...args) => calls.push(args),
  });
  const { focused, opened } = space(main, sender);
  notify(main, sender, { title: "Scout", body: "Scout finished.", chat: "h1", message: "m1" });

  main.notifications[0].emit("click");
  await new Promise((resolve) => setImmediate(resolve));

  assert.deepEqual(focused, ["main"]);
  assert.deepEqual(opened, ["local"]);
  assert.deepEqual(calls, [[CHANNELS.notificationOpen, { chat: "h1", message: "m1" }]]);
});

test("choosing a notice never sends to a destroyed Space view", (t) => {
  const main = createTestShell(t);
  let sent = 0;
  const sender = makeSender(`${LOCAL_ORIGIN}/`, {
    send: () => (sent += 1),
    isDestroyed: () => true,
  });
  space(main, sender);
  notify(main, sender, { title: "Scout", body: "Scout finished.", chat: "h1", message: null });

  main.notifications[0].emit("click");
  assert.equal(sent, 0);
});

test("choosing a notice reopens a recycled Space before naming the Chat", async (t) => {
  const main = createTestShell(t);
  const sender = makeSender();
  const { focused, opened } = space(main, sender);
  const calls = [];
  const reopened = makeSender(`${LOCAL_ORIGIN}/`, {
    send: (...args) => calls.push(args),
  });
  notify(main, sender, { title: "Scout", body: "Scout finished.", chat: "h1", message: "m1" });
  main.ctx.spaces.delete("local");
  main.ctx.showSpace = async (key) => {
    opened.push(key);
    main.ctx.spaces.set(key, { key, origin: LOCAL_ORIGIN, view: { webContents: reopened } });
  };

  main.notifications[0].emit("click");
  await new Promise((resolve) => setImmediate(resolve));

  assert.deepEqual(focused, ["main"]);
  assert.deepEqual(opened, ["local"]);
  assert.deepEqual(calls, [[CHANNELS.notificationOpen, { chat: "h1", message: "m1" }]]);
});

test("choosing a notice leaves the Chat alone when the shell moved to the root view", async (t) => {
  const main = createTestShell(t);
  let sent = 0;
  const sender = makeSender(`${LOCAL_ORIGIN}/`, {
    send: () => (sent += 1),
  });
  main.ctx.registerIpc();
  main.ctx.localOrigin = LOCAL_ORIGIN;
  main.ctx.spaces.set("local", {
    key: "local",
    origin: LOCAL_ORIGIN,
    view: { webContents: sender },
  });
  main.ctx.showMainWindow = () => {};
  main.ctx.showSpace = async () => {};
  notify(main, sender, { title: "Scout", body: "Scout finished.", chat: "h1", message: "m1" });
  main.ctx.rootActive = true;

  main.notifications[0].emit("click");
  await new Promise((resolve) => setImmediate(resolve));

  assert.equal(sent, 0);
});

test("one Chat and title cannot show notices faster than the interval", (t) => {
  const main = createTestShell(t);
  const sender = makeSender();
  space(main, sender);
  const payload = { title: "Scout", body: "Scout finished.", chat: "h1", message: null };

  notify(main, sender, payload);
  notify(main, sender, payload);
  notify(main, sender, { ...payload, chat: "h2" });
  notify(main, sender, { ...payload, chat: "h1", title: "Quill" });

  assert.equal(main.notifications.length, 3);
  assert.ok(NOTIFY_INTERVAL_MS > 0);
});

test("a notice without a title or Chat is never shown", (t) => {
  const main = createTestShell(t);
  const sender = makeSender();
  space(main, sender);

  notify(main, sender, { title: "", body: "Scout finished.", chat: "h1", message: null });
  notify(main, sender, { title: "Scout", body: "Scout finished.", chat: "", message: null });

  assert.equal(main.notifications.length, 0);
});

test("choosing a Thread notice forwards its thread target to the Space page", async (t) => {
  const main = createTestShell(t);
  const calls = [];
  const sender = makeSender(`${LOCAL_ORIGIN}/`, {
    send: (...args) => calls.push(args),
  });
  space(main, sender);
  notify(main, sender, {
    title: "Launch",
    body: "Dev mentioned you in Launch.",
    chat: "g1",
    thread: "t1",
    message: "m2",
  });

  main.notifications[0].emit("click");
  await new Promise((resolve) => setImmediate(resolve));

  assert.deepEqual(calls, [
    [CHANNELS.notificationOpen, { chat: "g1", thread: "t1", message: "m2" }],
  ]);
});

test("multi-Space background notifications append the Space label without affecting active Space, rate limit, or space-monitor", (t) => {
  const main = createTestShell(t);
  const localSender = makeSender(`${LOCAL_ORIGIN}/`);
  const remoteSender = makeSender("https://team.example/");
  main.ctx.registerIpc();
  main.ctx.localOrigin = LOCAL_ORIGIN;
  main.ctx.spaces.set("local", {
    key: "local",
    origin: LOCAL_ORIGIN,
    view: { webContents: localSender },
  });
  main.ctx.spaces.set("https://team.example", {
    key: "https://team.example",
    origin: "https://team.example",
    view: { webContents: remoteSender },
  });
  main.ctx.spaceEntries = () => ({
    spaces: [
      { key: "local", label: "This computer" },
      { key: "https://team.example", label: "Team Space" },
    ],
  });
  main.ctx.labelFor = (key) => (key === "local" ? "This computer" : "Team Space");
  main.ctx.activeKey = "local";
  main.ctx.rootActive = false;

  // Active Space keeps the clean undecorated title.
  notify(main, localSender, { title: "Scout", body: "Finished.", chat: "h1", message: "m1" });
  // Background Space appends its Space label.
  notify(main, remoteSender, { title: "Scout", body: "Finished.", chat: "h2", message: "m2" });
  // Switching active Space within the rate-limit interval still honors the raw-title rate limit.
  main.ctx.activeKey = "https://team.example";
  notify(main, remoteSender, { title: "Scout", body: "Finished.", chat: "h2", message: "m3" });
  // While on Launcher / Console (rootActive), even the previously active Space appends its label.
  main.ctx.rootActive = true;
  notify(main, localSender, {
    title: "Quill",
    body: "Needs your approval.",
    chat: "h3",
    message: null,
  });
  // Direct showSpaceNotification (used by space-monitor.js) never re-decorates its title.
  main.ctx.showSpaceNotification("https://team.example", {
    title: "Team Space",
    body: "Scout needs your approval.",
    chat: "h4",
    message: null,
  });

  assert.deepEqual(
    main.notifications.map((n) => n.options),
    [
      { title: "Scout", body: "Finished." },
      { title: "Scout · Team Space", body: "Finished." },
      { title: "Quill · This computer", body: "Needs your approval." },
      { title: "Team Space", body: "Scout needs your approval." },
    ],
  );
});
