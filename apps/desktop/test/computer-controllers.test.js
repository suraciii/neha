// Multi-Space Local Computer controllers, the native consent gate, and the
// aggregation the menu, tray, and updater read.
const assert = require("node:assert/strict");
const childProcess = require("node:child_process");
const { createHash } = require("node:crypto");
const fs = require("node:fs");
const http = require("node:http");
const path = require("node:path");
const { test } = require("node:test");

const { readPairings } = require("../src/local-computer");
const selection = require("../src/selection");
const { createTestShell, fakeComputerChild, flush } = require("./support/shell-harness");

const FAKE_CLI = path.join(__dirname, "support", "fake-neha.js");
// The CLI's view of the table, which keeps tokens out; `raw` reads the file
// itself for what only the writer knows.
const read = (file) => readPairings(FAKE_CLI, file);
const raw = (file) => JSON.parse(fs.readFileSync(file, "utf8"));
const IDS = {
  "p-acme": "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b",
  "p-studio": "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a6c",
  "p-local": "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a7d",
};
const computerId = (name) => IDS[name] ?? "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a8e";

const ACME = "https://acme.example.com";
const STUDIO = "https://studio.example.com";

/** The CLI's own words, after the launcher a configured script needs. */
function cliArgs(call) {
  return call.args[0] === FAKE_CLI ? call.args.slice(1) : call.args;
}

function pair(home, key, name, workspace) {
  const file = path.join(home, "computer", "computer.json");
  const spaces = fs.existsSync(file) ? raw(file).spaces : [];
  const record = {
    space_key: key,
    space_url: key,
    computer: computerId(name),
    token: `token-${name}`,
    workspace,
  };
  const index = spaces.findIndex((space) => (space.space_key ?? space.space_url) === key);
  if (index >= 0) spaces[index] = record;
  else spaces.push(record);
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, JSON.stringify({ version: 2, spaces }, null, 2), { mode: 0o600 });
}

function fromSender(webContents, senderFrame = webContents.mainFrame) {
  return { sender: webContents, senderFrame };
}

function seedSpace(main, key) {
  const sent = [];
  let closes = 0;
  const mainFrame = {
    url: `${key}/`,
    processId: 1,
    routingId: 1,
    isDestroyed: () => false,
  };
  const webContents = {
    mainFrame,
    isDestroyed: () => false,
    send: (...args) => sent.push(args),
    close: () => {
      closes += 1;
    },
    loadURL: async () => {},
    getURL: () => `${key}/`,
  };
  const entry = {
    key,
    view: { webContents },
    waiting: 0,
    lastUsed: 0,
    url: `${key}/`,
    origin: key,
    online: true,
  };
  main.ctx.spaces.set(entry.key, entry);
  main.ctx.model = selection.withRemote(main.ctx.model, entry.url);
  return { entry, webContents, sent, closes: () => closes };
}

function seedLocalSpace(main, origin) {
  const sent = [];
  const mainFrame = {
    url: `${origin}/`,
    processId: 2,
    routingId: 1,
    isDestroyed: () => false,
  };
  const webContents = {
    mainFrame,
    isDestroyed: () => false,
    send: (...args) => sent.push(args),
    close: () => {},
    loadURL: async () => {},
    getURL: () => `${origin}/`,
  };
  main.ctx.spaces.set("local", {
    key: "local",
    view: { webContents },
    waiting: 0,
    lastUsed: 0,
    url: `${origin}/`,
    origin,
    online: true,
  });
  main.ctx.localOrigin = origin;
  main.ctx.localListening = origin;
  main.ctx.model.local = { localComputer: true };
  return { webContents, sent };
}

function fakeSpawn({ failFirstRun = false } = {}) {
  const calls = [];
  const pairingCalls = [];
  const children = [];
  let runs = 0;
  return {
    calls,
    pairingCalls,
    children,
    spawn(binary, args, options) {
      if (args[0] === "computer" && (args[1] === "pairings" || args[1] === "unpair")) {
        pairingCalls.push({ binary, args: [...args], options });
        return childProcess.spawn(binary, args, options);
      }
      const fail = failFirstRun && runs === 0;
      runs += 1;
      const child = fakeComputerChild({ pid: 4000 + children.length, spawn: !fail });
      if (fail) setImmediate(() => child.emit("error", new Error("spawn ENOENT")));
      const call = { binary, args: [...args], options, child };
      calls.push(call);
      children.push(child);
      return child;
    },
  };
}

function installVerifiedDriver(home) {
  const directory = path.join(home, "computer", "agent-desktop", "1.4.1");
  fs.mkdirSync(directory, { recursive: true });
  const files = ["agent-desktop", "agent-desktop-linux-clipboard-owner"];
  const sums = [];
  for (const name of files) {
    const file = path.join(directory, name);
    fs.writeFileSync(file, name);
    fs.chmodSync(file, 0o700);
    sums.push(`${createHash("sha256").update(name).digest("hex")}  ${name}`);
  }
  fs.writeFileSync(path.join(directory, "SHA256SUMS"), `${sums.join("\n")}\n`);
}

function createControllerShell(t, options = {}) {
  const main = createTestShell(t, options);
  main.ctx.binaryPath = () => FAKE_CLI;
  return main;
}

/** An in-memory ticket and pairing command for the explicit reconnect. */
function stubTicketPipeline(main) {
  const counts = { tickets: 0, pairs: 0 };
  main.ctx.requestTicket = async () => {
    counts.tickets += 1;
    return "ticket";
  };
  main.ctx.writeTicketFile = async () => "/tmp/local-computer.ticket";
  main.ctx.runPairing = async () => {
    counts.pairs += 1;
    return true;
  };
  return counts;
}

function closeAll(t, spawned) {
  t.after(() => {
    for (const child of spawned.children) child.emit("close", 0, null);
  });
}

function run(main, key) {
  main.ctx.runLocalComputer(main.ctx.computerController(key), key);
}

/** Writes one control event on the daemon's stdout pipe, as the daemon does. */
async function publish(child, event, fields = {}) {
  child.stdout.write(`${JSON.stringify({ event, ...fields })}\n`);
  await flush();
  await flush();
}

/** Reports one Space connection the saved credential could not open. */
async function publishConnectFailure(child, reason = "credential") {
  await publish(child, "connect_failed", { reason });
}

/** Reports one Action phase from the daemon's stdout control pipe. */
async function publishAction(child, botId, status = "success", phase = "finished") {
  await publish(child, "action", { phase, bot_id: botId, status });
}

async function until(check, message, timeoutMs = 4000) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  while (Date.now() < deadline) {
    try {
      if (check()) return;
    } catch (error) {
      last = error;
    }
    await flush();
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
  assert.fail(`${message}${last === null ? "" : `: ${last.message}`}`);
}

/**
 * Waits until `count` daemons have been spawned and the latest one has
 * delivered its async `spawn` event, so a subsequent `close` exercises the
 * post-start lifecycle instead of racing libuv's timer vs check phases.
 */
function waitSpawned(spawned, count, message) {
  return until(
    () => spawned.calls.length === count && Boolean(spawned.children[count - 1]?.spawned),
    message,
  );
}

function controllerState(main, key, property) {
  return main.ctx.computerControllers.get(key)?.[property];
}

function menuSubmenu(main) {
  const menu = main.menu();
  return menu?.find((item) => item.label === "Local Computer")?.submenu ?? [];
}

function menuItem(template, label) {
  for (const item of template ?? []) {
    if (item.label === label && typeof item.click === "function") return item;
    const nested = menuItem(item.submenu, label);
    if (nested) return nested;
  }
  return null;
}

function registerIpc(main) {
  main.ctx.registerIpc();
}

test("cold start keeps every paired Space online and switching stops none", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  const origin = "http://neha-0123456789abcdef.localhost:7444";
  seedLocalSpace(main, origin);
  seedSpace(main, ACME);
  seedSpace(main, STUDIO);
  pair(main.home, ACME, "p-acme", path.join(main.home, "workspaces", "acme"));
  pair(main.home, STUDIO, "p-studio", path.join(main.home, "workspaces", "studio"));
  pair(
    main.home,
    "http://neha-0123456789abcdef.localhost",
    "p-local",
    path.join(main.home, "workspace"),
  );
  main.electron.session.defaultSession.cookies.get = async () => [
    { name: "neha_host", value: "session-token" },
  ];
  registerIpc(main);

  // The Local Space's own computer starts with its Space's login watcher.
  main.ctx.watchForLocalLogin(origin);
  await waitSpawned(spawned, 1, "the Local Space watcher starts its computer");
  // Every saved remote Space this computer was paired with starts on its own.
  main.ctx.startSavedComputerControllers();
  await waitSpawned(spawned, 3, "every saved paired Space started its daemon");
  assert.equal(
    spawned.calls.some((call) => cliArgs(call)[1] === "pair"),
    false,
    "cold start never pairs a Space",
  );
  const bySpace = new Map(spawned.calls.map((call) => [cliArgs(call)[3], call]));
  assert.deepEqual(
    [...bySpace.keys()].sort(),
    [ACME, STUDIO, "http://neha-0123456789abcdef.localhost"].sort(),
  );
  assert.deepEqual(cliArgs(bySpace.get(ACME)), ["computer", "run", "--space", ACME]);
  assert.equal(
    bySpace.get(ACME).binary,
    process.execPath,
    "a configured script runs under this Node",
  );
  assert.equal(bySpace.get(ACME).options.env.NEHA_COMPUTER_HOME, path.join(main.home, "computer"));
  assert.equal(bySpace.get(ACME).options.env.NEHA_DESKTOP_MANAGED, "1");
  assert.equal(bySpace.get(ACME).options.env.NEHA_DESKTOP_AUTO_INSTALL, "0");
  assert.equal(bySpace.get(ACME).options.env.NEHA_DESKTOP_KEEP_AWAKE, "0");
  assert.equal(bySpace.get(ACME).options.env.NEHA_DESKTOP_PREVENT_AUTO_LOCK, "0");
  assert.equal(bySpace.get(ACME).options.env.NEHA_DESKTOP_SPACE_URL, ACME);
  assert.equal(bySpace.get(STUDIO).options.env.NEHA_DESKTOP_SPACE_URL, STUDIO);
  assert.equal(
    bySpace.get("http://neha-0123456789abcdef.localhost").options.env.NEHA_DESKTOP_SPACE_URL,
    origin,
  );

  for (const call of spawned.calls) await publish(call.child, "connected");
  assert.equal(controllerState(main, ACME, "status"), "Online");
  assert.equal(controllerState(main, STUDIO, "status"), "Online");
  assert.equal(controllerState(main, "local", "status"), "Online");
  assert.equal(menuSubmenu(main)[0].label, "Online (3 Spaces)");
  assert.deepEqual(
    menuSubmenu(main).filter((item) => /Stop|Start|Connect/.test(item.label ?? "")),
    [],
  );

  const updates = [];
  const updater = {
    getState: () => ({ status: "idle", currentVersion: "0.0.0", progress: 0 }),
    subscribe: () => () => {},
    applySpaceUpdate: async (request) => {
      updates.push(request);
      return { ok: true };
    },
  };
  main.ctx.desktopUpdater = updater;
  const handoff = {
    event: "desktop_update",
    space_key: ACME,
    computer_id: computerId("p-acme"),
    space_url: ACME,
    request_id: "update-1",
    target_version: "2027.1.1",
    target_build_id: null,
    manifest_path: "/api/computer/update/manifest",
    expected_sha256: "ab".repeat(32),
    desktop_feed_ticket: "stdout-only-ticket",
  };
  bySpace.get(ACME).child.stdout.write(`${JSON.stringify(handoff)}\n`);
  await until(() => updates.length === 1, "stdout hands the update to the shell");
  assert.equal(updates[0].desktop_feed_ticket, "stdout-only-ticket");
  assert.equal(updates[0].auto_install, false);
  assert.equal(main.stdoutWrites.join("").includes("stdout-only-ticket"), false);
  assert.equal(main.logLines.join("\n").includes("stdout-only-ticket"), false);

  // The same record on stderr is only a redacted log line, never a second
  // handoff and never a ticket in the log file.
  bySpace.get(ACME).child.stderr.write(`${JSON.stringify(handoff)}\n`);
  await until(
    () => main.logLines.some((line) => line.includes("[redacted]")),
    "stderr redacts the ticket before logging",
  );
  assert.equal(updates.length, 1);
  assert.equal(main.logLines.join("\n").includes("stdout-only-ticket"), false);

  // Malformed, truncated, or prefixed update records are not control events;
  // they reach ordinary output and logs only after their ticket is redacted,
  // and they never reach the updater.
  for (const leak of [
    `{"event":"desktop_update","request_id":"u-trunc","desktop_feed_ticket":"truncated-ticket`,
    `prefix {"event":"desktop_update","request_id":"u-prefix","desktop_feed_ticket":"prefixed-ticket"} suffix`,
    "desktop_feed_ticket=text-ticket",
    `{"event":"unknown","request_id":"u-unknown","desktop_feed_ticket":"unknown-ticket"}`,
  ]) {
    bySpace.get(ACME).child.stdout.write(`${leak}\n`);
  }
  for (const leak of [
    `{"event":"desktop_update","desktop_feed_ticket":"err-truncated-ticket`,
    "desktop_feed_ticket=err-text-ticket",
  ]) {
    bySpace.get(ACME).child.stderr.write(`${leak}\n`);
  }
  await flush();
  await flush();
  assert.equal(updates.length, 1, "malformed records never reach the updater");
  for (const secret of [
    "truncated-ticket",
    "prefixed-ticket",
    "text-ticket",
    "unknown-ticket",
    "err-truncated-ticket",
    "err-text-ticket",
  ]) {
    assert.equal(main.stdoutWrites.join("").includes(secret), false, secret);
    assert.equal(main.logLines.join("\n").includes(secret), false, secret);
  }

  // A control event written to stderr is a diagnostic log line only; the
  // shell reads control events from the stdout pipe.
  bySpace.get(ACME).child.stderr.write(`${JSON.stringify({ event: "disconnected" })}\n`);
  await flush();
  await flush();
  assert.equal(controllerState(main, ACME, "status"), "Online");

  // An already-in-progress Space-triggered update logs quietly without popping
  // an error dialog over an active download/install.
  const dialogs = [];
  main.ctx.showMessageDialog = (opts) => {
    dialogs.push(opts);
    return Promise.resolve({ response: 0 });
  };
  updater.applySpaceUpdate = async () => ({
    ok: false,
    status: "downloading",
    message: "Another update operation is in progress.",
  });
  bySpace.get(ACME).child.stdout.write(`${JSON.stringify({ ...handoff, request_id: "u-busy" })}\n`);
  await until(
    () => main.logLines.some((line) => line.includes("the Space-triggered update did not finish:")),
    "logs in-progress refusal without popping an error dialog",
  );
  assert.equal(dialogs.length, 0);

  // A Space-triggered update that genuinely fails or throws surfaces a concise
  // dialog instead of failing silently in logs.
  updater.applySpaceUpdate = async () => ({
    ok: false,
    reason: "download-failed",
    error: "network down",
  });
  bySpace.get(ACME).child.stdout.write(`${JSON.stringify({ ...handoff, request_id: "u-fail" })}\n`);
  await until(
    () => dialogs.length === 1,
    "surfaces a dialog when applySpaceUpdate returns a real failure",
  );
  assert.equal(dialogs[0].type, "error");
  assert.equal(dialogs[0].message, "Neha update failed");

  updater.applySpaceUpdate = async () => {
    throw new Error("boom");
  };
  bySpace
    .get(ACME)
    .child.stdout.write(`${JSON.stringify({ ...handoff, request_id: "u-throw" })}\n`);
  await until(() => dialogs.length === 2, "surfaces a dialog when applySpaceUpdate throws");
  assert.equal(dialogs[1].type, "error");
  assert.equal(dialogs[1].message, "Neha update failed");

  // Switching to another Space, or to the Local Space, stops no daemon.
  main.ctx.showMainWindow = () => {};
  main.ctx.showSpace = async () => {};
  main.ctx.openLocalSpace = async () => {};
  const items = main.menu();
  menuItem(items, "studio.example.com").click();
  menuItem(items, "This computer").click();
  await flush();
  assert.equal(spawned.calls.length, 3, "switching Spaces starts no replacement daemon");
  assert.equal(controllerState(main, ACME, "daemon"), bySpace.get(ACME).child);
  assert.equal(controllerState(main, STUDIO, "daemon"), bySpace.get(STUDIO).child);
  assert.equal(
    controllerState(main, "local", "daemon"),
    bySpace.get("http://neha-0123456789abcdef.localhost").child,
  );
  assert.equal(controllerState(main, ACME, "status"), "Online");

  // The Spaces list marks each joined Space as this computer and reports the
  // local daemon's online state.
  const entries = main.ctx.spaceEntries().spaces;
  const rows = new Map(entries.map((entry) => [entry.key, entry]));
  assert.deepEqual(
    entries.map((entry) => [entry.key, entry.thisComputer, entry.computerOnline]).sort(),
    [
      ["local", true, true],
      [ACME, true, true],
      [STUDIO, true, true],
    ].sort(),
  );
  assert.equal(rows.get(ACME).kind, "remote");
  assert.equal(rows.get(ACME).online, true, "the existing view fields stay");
});

test("a Space update streams progress to the originating daemon and waits for its ack", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  seedSpace(main, ACME);
  seedSpace(main, STUDIO);
  pair(main.home, ACME, "p-acme", path.join(main.home, "workspaces", "acme"));
  pair(main.home, STUDIO, "p-studio", path.join(main.home, "workspaces", "studio"));
  run(main, ACME);
  run(main, STUDIO);
  await waitSpawned(spawned, 2, "both daemons started");
  const acmeChild = spawned.children[0];
  const studioChild = spawned.children[1];
  const acmeStdin = [];
  const studioStdin = [];
  acmeChild.stdin.on("data", (chunk) => acmeStdin.push(String(chunk)));
  studioChild.stdin.on("data", (chunk) => studioStdin.push(String(chunk)));
  let request;
  let hooks;
  main.ctx.desktopUpdater = {
    getState: () => ({ status: "idle", currentVersion: "0.0.0", progress: 0 }),
    subscribe: () => () => {},
    applySpaceUpdate: async (updateRequest, updateHooks) => {
      request = updateRequest;
      hooks = updateHooks;
      return { ok: true, status: "ready" };
    },
  };
  acmeChild.stdout.write(
    `${JSON.stringify({
      event: "desktop_update",
      space_key: ACME,
      computer_id: computerId("p-acme"),
      space_url: ACME,
      request_id: "update-auto",
      target_version: "2027.1.1",
      target_build_id: null,
      manifest_path: "/api/computer/update/manifest",
      expected_sha256: "ab".repeat(32),
      desktop_feed_ticket: "ticket-auto",
      auto_install: true,
    })}\n`,
  );
  await until(() => hooks !== undefined, "the updater receives the request");
  assert.equal(request.request_id, "update-auto");
  assert.equal(request.auto_install, true);
  assert.equal(typeof hooks.progress, "function");
  assert.equal(typeof hooks.waitForDesktopUpdateAck, "function");

  hooks.progress({ stage: "downloading", progress_pct: 42.4, message: "fetching" });
  hooks.progress({ stage: "verifying", progress_pct: null, message: null });
  await until(
    () => acmeStdin.join("").includes("verifying"),
    "progress reaches the originating daemon stdin",
  );
  assert.deepEqual(
    acmeStdin
      .join("")
      .trim()
      .split("\n")
      .map((line) => JSON.parse(line)),
    [
      {
        event: "desktop_update_progress",
        request_id: "update-auto",
        stage: "downloading",
        progress_pct: 42,
        message: "fetching",
      },
      {
        event: "desktop_update_progress",
        request_id: "update-auto",
        stage: "verifying",
        progress_pct: null,
        message: null,
      },
    ],
  );
  assert.equal(studioStdin.join(""), "", "another daemon's stdin is untouched");

  const acked = hooks.waitForDesktopUpdateAck("update-auto", 1500);
  await publish(acmeChild, "desktop_update_ack", { request_id: "update-auto" });
  assert.equal(await acked, true);

  // A missing ack resolves on the timeout instead of rejecting.
  assert.equal(await hooks.waitForDesktopUpdateAck("missing", 5), false);

  // A closed stdin is not written and never throws into the update.
  acmeChild.stdin.end();
  const beforeClosed = acmeStdin.join("");
  assert.doesNotThrow(() =>
    hooks.progress({ stage: "failed", progress_pct: null, message: "closed" }),
  );
  assert.equal(acmeStdin.join(""), beforeClosed);
});

test("a saved Space without a pairing record is never started or paired", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  seedSpace(main, ACME);
  seedSpace(main, STUDIO);
  pair(main.home, STUDIO, "p-studio", path.join(main.home, "workspaces", "studio"));

  main.ctx.startSavedComputerControllers();
  await waitSpawned(spawned, 1, "the paired Space started");
  await flush();
  assert.deepEqual(
    spawned.calls.map((call) => cliArgs(call)[3]),
    [STUDIO],
  );
  assert.equal(controllerState(main, ACME, "daemon"), undefined);
  assert.equal(
    spawned.calls.some((call) => cliArgs(call)[1] === "pair"),
    false,
    "an unpaired Space is never silently paired",
  );
  const entries = main.ctx.spaceEntries().spaces;
  const unpaired = entries.find((entry) => entry.key === ACME);
  assert.equal(unpaired.thisComputer, false);
  assert.equal(unpaired.computerOnline, false);
  const paired = entries.find((entry) => entry.key === STUDIO);
  assert.equal(paired.thisComputer, true);
  assert.equal(paired.computerOnline, false, "the daemon spawned but has not connected yet");
});

test("a daemon waiting on an update reports the state without a short restart", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  main.ctx.COMPUTER_CONNECT_TIMEOUT_MS = 25;
  seedSpace(main, ACME);
  pair(main.home, ACME, "p-acme", path.join(main.home, "workspaces", "acme"));
  t.mock.timers.enable({ apis: ["setTimeout"] });
  try {
    run(main, ACME);
    await flush();
    const child = spawned.children[0];

    // The maintenance daemon reports update_required on its stdout pipe.
    child.stdout.write(
      `${JSON.stringify({
        event: "update_required",
        reason: "version_mismatch",
      })}\n`,
    );
    await flush();
    await flush();
    assert.equal(controllerState(main, ACME, "status"), "Needs update");
    assert.equal(menuSubmenu(main)[0].label, "Needs update");
    assert.equal(main.ctx.aggregateComputerStatus(), "Needs update");
    // The start watchdog would stop a daemon that missed its greeting; an
    // update state is a live daemon handling its own retry and must survive it.
    t.mock.timers.tick(60);
    await flush();
    assert.equal(
      main.logLines.some((line) => line.includes("did not connect")),
      false,
    );
    assert.equal(controllerState(main, ACME, "daemon"), child);
    assert.equal(controllerState(main, ACME, "status"), "Needs update");

    await publishConnectFailure(child, "version_mismatch");
    assert.equal(controllerState(main, ACME, "status"), "Needs update");
    await publishConnectFailure(child, "space_outdated");
    assert.equal(controllerState(main, ACME, "status"), "Space needs update");
    assert.equal(menuSubmenu(main)[0].label, "Space needs update");
    assert.equal(main.ctx.aggregateComputerStatus(), "Space needs update");

    await publish(child, "connected");
    assert.equal(controllerState(main, ACME, "status"), "Online");
    assert.equal(main.ctx.aggregateComputerStatus(), "Online");
  } finally {
    t.mock.timers.reset();
  }
});

test("a paired remote Space stops retrying after the Space rejects its credential", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  main.ctx.COMPUTER_RESTART_BASE_MS = 5;
  main.ctx.COMPUTER_RESTART_MAX_MS = 20;
  const acme = seedSpace(main, ACME);
  pair(main.home, ACME, "p-acme", path.join(main.home, "workspaces", "acme"));

  main.ctx.startSavedComputerControllers();
  await waitSpawned(spawned, 1, "the paired remote Space started");
  await publishConnectFailure(spawned.children[0], "credential");
  assert.equal(controllerState(main, ACME, "credentialRejected"), true);
  const failed = acme.sent.find(
    ([event, payload]) => event === "desktop:local-computer-state" && payload.phase === "failed",
  );
  assert.ok(failed, "the page learns why it stopped");
  assert.match(failed[1].message, /Remove this computer.*add it again/i);
  assert.match(controllerState(main, ACME, "lastFailure"), /Remove this computer.*add it again/i);

  // The rejection is terminal: a close, a driver restart, or the keep-alive
  // loop must not bring the daemon back.
  spawned.children[0].emit("close", 1, null);
  main.ctx.restartControllerDaemon(main.ctx.computerController(ACME));
  await new Promise((resolve) => setTimeout(resolve, 40));
  assert.equal(spawned.calls.length, 1, "a rejected credential is never restarted automatically");
  const entries = main.ctx.spaceEntries().spaces;
  const row = entries.find((entry) => entry.key === ACME);
  assert.equal(
    row.thisComputer,
    false,
    "a Space that rejected this computer's credential no longer shows the This computer marker",
  );
  assert.equal(row.computerOnline, false);
  assert.deepEqual(
    read(path.join(main.home, "computer", "computer.json")).spaces.map((entry) => entry.space_key),
    [ACME],
    "the pairing stays for the user's explicit repair",
  );
});

test("an explicit Add replaces a pairing record the Space has dropped", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const repaired = "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a9f";
  const fetches = [];
  const main = createControllerShell(t, {
    childProcess: { spawn: spawned.spawn },
    dialogResponse: 1,
    fetch: async (url, options) => {
      fetches.push({ url, body: options?.body ? JSON.parse(options.body) : null });
      if (url.endsWith("/api/computers/pair")) {
        return new Response(
          JSON.stringify({
            device: Buffer.alloc(16, 9).toString("base64url"),
            code: "ABCD2345",
            expires_in: 60,
            interval: 1,
          }),
          { status: 200 },
        );
      }
      return new Response(
        JSON.stringify({
          state: "approved",
          computer: repaired,
        }),
        { status: 200 },
      );
    },
  });
  const acme = seedSpace(main, ACME);
  const workspace = path.join(main.home, "workspaces", "acme");
  pair(main.home, ACME, "p-acme", workspace);
  const pushedVisibility = [];
  main.ctx.refreshSpaceLists = () => {
    const row = main.ctx.spaceEntries().spaces.find((entry) => entry.key === ACME);
    pushedVisibility.push({
      thisComputer: row?.thisComputer,
      computerOnline: row?.computerOnline,
      rejected: controllerState(main, ACME, "credentialRejected"),
    });
  };
  registerIpc(main);

  // The saved pairing was refused by the Space (for example after a Remove
  // from another client), so its daemon stopped and waits for an explicit Add.
  main.ctx.startSavedComputerControllers();
  await waitSpawned(spawned, 1, "the saved pairing started");
  await publishConnectFailure(spawned.children[0], "credential");
  assert.equal(controllerState(main, ACME, "credentialRejected"), true);
  assert.deepEqual(pushedVisibility.at(-1), {
    thisComputer: false,
    computerOnline: false,
    rejected: true,
  });

  // The old daemon is still alive when the User explicitly adds the Space
  // again: the repair must stop it without cancelling its own request.
  const connecting = main.ipc.get("desktop:local-computer-connect")(fromSender(acme.webContents));
  await until(
    () => controllerState(main, ACME, "generation") === 1,
    "the live daemon is asked to stop before the new pairing",
  );
  spawned.children[0].emit("close", 0, null);
  const result = await connecting;
  assert.equal(result.ok, true, JSON.stringify(result));
  assert.equal(result.code, "ABCD2345");
  assert.equal(main.dialogs.length, 1, "the repair still needs the native consent dialog");
  assert.equal(main.dialogs[0].message, "Add this computer to this Space?");
  assert.deepEqual(main.dialogs[0].buttons, ["Cancel", "Add this computer"]);
  assert.ok(
    fetches.some((item) => item.url === `${ACME}/api/computers/pair`),
    "a saved pairing record does not block an explicit repair",
  );

  await until(() => {
    const file = path.join(main.home, "computer", "computer.json");
    return fs.existsSync(file) && read(file).spaces.some((space) => space.computer === repaired);
  }, "the fresh pairing replaced the saved record");
  const saved = read(path.join(main.home, "computer", "computer.json"));
  assert.equal(saved.spaces.length, 1);
  assert.equal(saved.spaces[0].computer, repaired);
  assert.equal(
    saved.spaces[0].workspace,
    workspace,
    "the repair keeps the Workspace already saved for this Space, not the new default",
  );
  await waitSpawned(spawned, 2, "the repaired pairing starts its daemon");
  assert.deepEqual(cliArgs(spawned.calls[1]), ["computer", "run", "--space", ACME]);
  await until(
    () => controllerState(main, ACME, "credentialRejected") === false,
    "the repaired pairing clears the refused credential state",
  );
  assert.equal(main.ctx.model.remotes[0]?.localComputer, true);
  // The refresh pushed during finishLocalComputerPairing must fire *after*
  // clearing credentialRejected so picker/launcher lists see thisComputer: true
  // right away instead of staying stuck on false until the daemon connects.
  assert.deepEqual(pushedVisibility.at(-1), {
    thisComputer: true,
    computerOnline: false,
    rejected: false,
  });
});

test("the crash backoff is exponential and bounded", (t) => {
  const main = createControllerShell(t);
  assert.deepEqual(
    [0, 1, 2, 6, 20].map((attempt) => main.ctx.computerRestartDelay(attempt)),
    [1_000, 2_000, 4_000, 60_000, 60_000],
  );
  main.ctx.COMPUTER_RESTART_BASE_MS = 100;
  main.ctx.COMPUTER_RESTART_MAX_MS = 400;
  assert.deepEqual(
    [0, 1, 2, 3, 10].map((attempt) => main.ctx.computerRestartDelay(attempt)),
    [100, 200, 400, 400, 400],
  );
});

test("Quit cleanup cancels a crash restart that has not fired yet", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  main.ctx.COMPUTER_RESTART_BASE_MS = 500;
  main.ctx.COMPUTER_RESTART_MAX_MS = 1_000;
  seedSpace(main, ACME);
  pair(main.home, ACME, "p-acme", path.join(main.home, "workspaces", "acme"));
  main.ctx.startSavedComputerControllers();
  await waitSpawned(spawned, 1, "the paired remote Space started");

  t.mock.timers.enable({ apis: ["setTimeout"] });
  try {
    spawned.children[0].emit("close", 1, null);
    for (
      let attempt = 0;
      attempt < 50 && controllerState(main, ACME, "restartTimer") === undefined;
      attempt += 1
    ) {
      await flush();
    }
    assert.notEqual(
      controllerState(main, ACME, "restartTimer"),
      undefined,
      "the crashed daemon queued a restart",
    );
    await main.ctx.stopAllLocalComputers({ force: true });
    t.mock.timers.tick(1_000);
    await flush();
    assert.equal(spawned.calls.length, 1, "Quit cleanup leaves no pending restart behind");
    assert.equal(controllerState(main, ACME, "restartTimer"), undefined);
  } finally {
    t.mock.timers.reset();
  }
});

test("the native consent dialog gates pairing and no renderer URL is accepted", async (t) => {
  const spawned = fakeSpawn();
  const fetches = [];
  const main = createControllerShell(t, {
    childProcess: { spawn: spawned.spawn },
    dialogResponse: 0,
    fetch: async (url, options) => {
      fetches.push({ url, options });
      return new Response("{}", { status: 500 });
    },
  });
  const { webContents } = seedSpace(main, ACME);
  registerIpc(main);

  const cancelled = await main.ipc.get("desktop:local-computer-connect")(fromSender(webContents));
  assert.equal(cancelled.ok, false);
  assert.equal(cancelled.cancelled, true);
  assert.equal(main.dialogs.length, 1);
  assert.match(main.dialogs[0].detail, /acme\.example\.com/);
  assert.match(main.dialogs[0].detail, /workspaces/);
  assert.equal(fetches.length, 0, "Cancel sends no pairing request");
  assert.equal(fs.existsSync(path.join(main.home, "computer", "computer.json")), false);
  assert.equal(spawned.calls.length, 0);

  main.setDialogResponse(1);
  const accepted = await main.ipc.get("desktop:local-computer-connect")(fromSender(webContents));
  assert.equal(accepted.ok, false, "the refused start request reports its failure");
  assert.equal(fetches.length, 1);
  assert.equal(fetches[0].url, "https://acme.example.com/api/computers/pair");
  assert.equal(fetches[0].options.headers.authorization, undefined);
  assert.equal(spawned.calls.length, 0, "a refused pairing leaves no daemon");
  assert.equal(fs.existsSync(path.join(main.home, "computer", "computer.json")), false);
});

test("a pairing refuses an unavailable Workspace before creating its directory", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const fetches = [];
  const main = createControllerShell(t, {
    childProcess: { spawn: spawned.spawn },
    dialogResponse: 1,
    fetch: async (url) => {
      fetches.push(url);
      return new Response("{}", { status: 500 });
    },
  });
  const acme = seedSpace(main, ACME);
  main.ctx.workspaceMountProblem = () => "The disk /mnt/usb is not connected.";
  registerIpc(main);
  const workspaceDir = path.join(main.home, "workspaces", "acme-example-com-c737c17900f285ac");

  const result = await main.ipc.get("desktop:local-computer-connect")(fromSender(acme.webContents));
  assert.equal(result.ok, false);
  assert.equal(fetches.length, 0, "the pairing request never leaves this computer");
  assert.equal(
    fs.existsSync(workspaceDir),
    false,
    "no Workspace directory is created for an unavailable disk",
  );
  assert.equal(spawned.calls.length, 0);

  // A conflicting Workspace is refused before the directory is created too.
  main.ctx.workspaceMountProblem = () => null;
  main.ctx.workspaceConflict = () => true;
  const conflicted = await main.ipc.get("desktop:local-computer-connect")(
    fromSender(acme.webContents),
  );
  assert.equal(conflicted.ok, false);
  assert.equal(fetches.length, 0);
  assert.equal(fs.existsSync(workspaceDir), false);
});

test("the sender chooses the Space, and the code is approved for that one only", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const fetches = [];
  const driverCalls = [];
  const main = createControllerShell(t, {
    childProcess: { spawn: spawned.spawn },
    dialogResponse: 1,
    fetch: async (url, options) => {
      fetches.push({ url, body: JSON.parse(options.body) });
      if (url.endsWith("/api/computers/pair")) {
        const acme = url.includes("acme");
        return new Response(
          JSON.stringify({
            device: Buffer.alloc(16, acme ? 7 : 8).toString("base64url"),
            code: acme ? "ABCD2345" : "WXYZ6789",
            expires_in: 60,
            interval: 1,
          }),
          { status: 200 },
        );
      }
      return new Response(
        JSON.stringify({
          state: "approved",
          computer: url.includes("acme") ? computerId("p-acme") : computerId("p-studio"),
        }),
        { status: 200 },
      );
    },
  });
  const acme = seedSpace(main, ACME);
  const studio = seedSpace(main, STUDIO);
  main.ctx.installDriver = (controller) => driverCalls.push(controller.key);
  registerIpc(main);

  const [acmeResult, studioResult] = await Promise.all([
    main.ipc.get("desktop:local-computer-connect")(
      fromSender(acme.webContents),
      "https://evil.example.com",
    ),
    main.ipc.get("desktop:local-computer-connect")(fromSender(studio.webContents)),
  ]);
  assert.equal(acmeResult.ok, true, JSON.stringify(acmeResult));
  assert.equal(studioResult.ok, true, JSON.stringify(studioResult));
  assert.equal(acmeResult.code, "ABCD2345");
  assert.equal(studioResult.code, "WXYZ6789");
  assert.deepEqual(driverCalls.sort(), [ACME, STUDIO]);
  assert.deepEqual(
    fetches
      .filter((item) => item.url.endsWith("/api/computers/pair"))
      .map((item) => item.url)
      .sort(),
    [
      "https://acme.example.com/api/computers/pair",
      "https://studio.example.com/api/computers/pair",
    ],
  );
  assert.equal(main.dialogs.length, 2);
  assert.match(main.dialogs[0].detail, /acme\.example\.com/);
  assert.match(main.dialogs[1].detail, /studio\.example\.com/);

  const computerFile = path.join(main.home, "computer", "computer.json");
  await until(
    () => fs.existsSync(computerFile) && read(computerFile).spaces.length === 2,
    "both pairings were saved",
  );
  const saved = read(computerFile);
  assert.deepEqual(saved.spaces.map((entry) => [entry.space_key, entry.computer]).sort(), [
    [ACME, computerId("p-acme")],
    [STUDIO, computerId("p-studio")],
  ]);
  assert.equal(
    saved.spaces.every((entry) => !Object.hasOwn(entry, "token")),
    true,
    "the CLI's answer keeps tokens out of the shell's reads",
  );
  const tokens = raw(computerFile).spaces.map((entry) => entry.token);
  for (const entry of saved.spaces) {
    assert.equal(entry.workspace.startsWith(path.join(main.home, "workspaces") + path.sep), true);
  }
  assert.equal(
    saved.spaces[0].workspace.startsWith(path.join(main.home, "workspace") + path.sep),
    false,
    "Hosted Workspaces are siblings of the Local Workspace",
  );
  const answer = JSON.stringify([acmeResult, studioResult]);
  for (const token of tokens) {
    assert.equal(token.length, 43);
    assert.equal(answer.includes(token), false, "the token never returns to a renderer");
  }
  await waitSpawned(spawned, 2, "both approved daemons started");
  assert.deepEqual(spawned.calls.map((call) => cliArgs(call)).sort(), [
    ["computer", "run", "--space", ACME],
    ["computer", "run", "--space", STUDIO],
  ]);
  assert.deepEqual(
    main.ctx.model.remotes
      .map((entry) => [entry.url.replace(/\/$/, ""), entry.localComputer === true])
      .sort(),
    [
      [ACME, true],
      [STUDIO, true],
    ],
  );
});

test("removing a Space stops its daemon and forgets only its pairing", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  const acme = seedSpace(main, ACME);
  seedSpace(main, STUDIO);
  pair(main.home, ACME, "p-acme", path.join(main.home, "workspaces", "acme"));
  pair(main.home, STUDIO, "p-studio", path.join(main.home, "workspaces", "studio"));
  run(main, ACME);
  run(main, STUDIO);
  main.ctx.showSpace = async () => {};
  main.ctx.showLauncher = async () => {};

  const removing = main.ctx.removeSpace(ACME);
  await flush();
  spawned.children[0].emit("close", 0, null);
  const result = await removing;
  assert.equal(result.ok, true);
  assert.equal(controllerState(main, ACME, "daemon"), undefined);
  assert.equal(controllerState(main, STUDIO, "daemon"), spawned.children[1]);
  const saved = read(path.join(main.home, "computer", "computer.json"));
  assert.deepEqual(
    saved.spaces.map((entry) => entry.space_key),
    [STUDIO],
  );
  assert.deepEqual(
    main.ctx.model.remotes.map((entry) => entry.url.replace(/\/$/, "")),
    [STUDIO],
  );
  assert.equal(acme.closes(), 1, "the removed Space's view closed");
});

test("the menu, tray summary, and updater read every controller", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  seedSpace(main, ACME);
  seedSpace(main, STUDIO);
  pair(main.home, ACME, "p-acme", path.join(main.home, "workspaces", "acme"));
  pair(main.home, STUDIO, "p-studio", path.join(main.home, "workspaces", "studio"));
  run(main, ACME);
  run(main, STUDIO);
  await publish(spawned.children[0], "connected");
  await publish(spawned.children[1], "connected");

  assert.equal(menuSubmenu(main)[0].label, "Online (2 Spaces)");
  assert.equal(main.ctx.aggregateComputerStatus(), "Online (2 Spaces)");
  assert.equal(main.ctx.updaterLocalState().computerRunning, true);
  assert.equal(main.ctx.updaterLocalState().remoteSession, false);
  assert.equal(main.ctx.hasLocalServices(), true);

  await publish(spawned.children[0], "screen", {
    change: "control_changed",
    viewers: 1,
    controlled: true,
  });
  assert.equal(menuSubmenu(main)[0].label, "Controlled remotely");
  assert.equal(main.ctx.aggregateComputerStatus(), "Controlled remotely");
  assert.equal(main.ctx.updaterLocalState().remoteSession, true);

  const cleanup = main.ctx.cleanup();
  await flush();
  for (const child of spawned.children) child.emit("close", 0, null);
  await cleanup;
  assert.equal(main.ctx.hasLocalServices(), false);
  assert.equal(main.ctx.updaterLocalState().computerRunning, false);
  assert.equal(main.ctx.cleanupDone, true);
});

test("updaterLocalState reports remote actions and a live voice call across controllers", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  seedSpace(main, ACME);
  seedSpace(main, STUDIO);
  pair(main.home, ACME, "p-acme", path.join(main.home, "workspaces", "acme"));
  pair(main.home, STUDIO, "p-studio", path.join(main.home, "workspaces", "studio"));
  run(main, ACME);
  run(main, STUDIO);
  await waitSpawned(spawned, 2, "both daemons started");
  await publish(spawned.children[0], "connected");
  await publish(spawned.children[1], "connected");

  assert.equal(main.ctx.updaterLocalState().activeActions, false);
  assert.equal(main.ctx.updaterLocalState().voiceCallActive, false);
  assert.equal(typeof main.ctx.activeVoiceCallState, "function");
  assert.equal(main.ctx.activeVoiceCallState().active, false);

  // An Action in any paired Space keeps the computer busy.
  await publishAction(spawned.children[1], computerId("p-studio"), "running", "started");
  assert.equal(main.ctx.updaterLocalState().activeActions, true);
  await publishAction(spawned.children[1], computerId("p-studio"), "success", "finished");
  assert.equal(main.ctx.updaterLocalState().activeActions, false);

  const realVoiceState = main.ctx.activeVoiceCallState;
  main.ctx.activeVoiceCallState = () => ({ active: true });
  assert.equal(main.ctx.updaterLocalState().voiceCallActive, true);
  main.ctx.activeVoiceCallState = realVoiceState;
  assert.equal(main.ctx.updaterLocalState().voiceCallActive, false);
});

test("a remote Action names its Space in the read-only menu", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  seedSpace(main, ACME);
  seedSpace(main, STUDIO);
  pair(main.home, ACME, "p-acme", path.join(main.home, "workspaces", "acme"));
  pair(main.home, STUDIO, "p-studio", path.join(main.home, "workspaces", "studio"));
  main.ctx.activeKey = ACME;
  run(main, ACME);
  run(main, STUDIO);
  // The managed daemon reports control events on stdout, not by forcing
  // tracing targets onto stderr.
  assert.equal(spawned.calls[0].options.env.NEHA_LOG, "info");
  await publish(spawned.children[0], "connected");
  await publish(spawned.children[1], "connected");
  assert.equal(menuSubmenu(main)[0].label, "Online");
  assert.equal(main.ctx.aggregateComputerStatus(), "Online (2 Spaces)");

  await publishAction(spawned.children[0], computerId("p-acme"), "running", "started");
  assert.equal(menuSubmenu(main)[0].label, "In use by acme.example.com");
  assert.equal(main.ctx.aggregateComputerStatus(), "In use by acme.example.com");
  assert.equal(main.ctx.controllerInUse(main.ctx.computerController(ACME)), true);
  assert.deepEqual(
    menuSubmenu(main).filter((item) => /Stop|Start|Connect/.test(item.label ?? "")),
    [],
    "the menu never offers Start, Stop, or Connect",
  );

  await publishAction(spawned.children[1], computerId("p-studio"), "running", "started");
  assert.equal(
    main.ctx.aggregateComputerStatus(),
    "In use by acme.example.com, studio.example.com",
  );
  assert.equal(menuSubmenu(main)[0].label, "In use by acme.example.com");

  await publishAction(spawned.children[1], computerId("p-studio"), "cancelled", "cancelled");
  assert.equal(controllerState(main, STUDIO, "activity"), undefined);
  assert.equal(main.ctx.aggregateComputerStatus(), "In use by acme.example.com");
  await publish(spawned.children[0], "disconnected");
  await publish(spawned.children[1], "disconnected");
  assert.equal(controllerState(main, ACME, "activity"), undefined);
  assert.equal(main.ctx.aggregateComputerStatus(), "Offline");
});

test("a Local Space pairing follows the new port without pairing again", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  const origin = "http://neha-0123456789abcdef.localhost:7444";
  const workspace = path.join(main.home, "workspace");
  pair(main.home, "http://neha-0123456789abcdef.localhost", "p-local", workspace);
  const file = path.join(main.home, "computer", "computer.json");
  const before = raw(file).spaces[0];
  assert.equal(before.space_url, "http://neha-0123456789abcdef.localhost");
  main.ctx.localOrigin = origin;
  main.ctx.model.local = { localComputer: true };
  await main.ctx.startLocalComputer(
    main.ctx.computerController("local"),
    origin,
    { value: "cookie" },
    new AbortController().signal,
  );
  const saved = raw(file).spaces[0];
  assert.equal(saved.space_url, origin);
  assert.equal(saved.computer, computerId("p-local"));
  assert.equal(saved.token, before.token);
  assert.deepEqual(cliArgs(spawned.calls[0]), [
    "computer",
    "run",
    "--space",
    "http://neha-0123456789abcdef.localhost",
  ]);
  assert.equal(
    spawned.calls.some((call) => cliArgs(call)[1] === "pair"),
    false,
  );
});

test("a pairing for another Space is not treated as this Local Space's", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const spawn = spawned.spawn;
  let call = 0;
  const main = createControllerShell(t, {
    childProcess: {
      spawn: (binary, args, options) => {
        const child = spawn(binary, args, options);
        call += 1;
        if (call === 1) setImmediate(() => child.emit("exit", 0, null));
        return child;
      },
    },
  });
  pair(main.home, ACME, "p-acme", path.join(main.home, "workspaces", "acme"));
  const origin = "http://neha-0123456789abcdef.localhost:7444";
  let ticketUrl;
  main.ctx.localOrigin = origin;
  main.ctx.localListening = "http://127.0.0.1:7337";
  main.ctx.model.local = { localComputer: true };
  main.ctx.requestTicket = async (url) => {
    ticketUrl = url;
    return "ticket";
  };
  main.ctx.writeTicketFile = async () => "/tmp/local-computer.ticket";

  await main.ctx.startLocalComputer(
    main.ctx.computerController("local"),
    origin,
    { value: "cookie" },
    new AbortController().signal,
  );
  assert.equal(spawned.calls.length, 1, "the other Space's record is not this Local Space's");
  const pairing = cliArgs(spawned.calls[0]);
  assert.equal(pairing[1], "pair");
  assert.equal(pairing[4], origin);
  assert.equal(controllerState(main, "local", "daemon"), undefined);
  assert.equal(
    ticketUrl,
    origin,
    "the ticket request uses the canonical origin so sendSpaceRequest preserves its Host header",
  );
});

test("startLocalComputer requests a ticket with the canonical .localhost Host against SingleOrigin", async (t) => {
  const seen = [];
  const server = http.createServer((request, response) => {
    seen.push({
      method: request.method,
      url: request.url,
      host: request.headers.host,
      authorization: request.headers.authorization,
    });
    const expectedHost = `neha-0123456789abcdef.localhost:${server.address().port}`;
    if (request.headers.host !== expectedHost) {
      response.writeHead(307, { location: `http://${expectedHost}${request.url}` });
      response.end();
      return;
    }
    response.writeHead(200, { "content-type": "application/json" });
    response.end(JSON.stringify({ ticket: "local-ticket-ok" }));
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => {
    server.closeAllConnections?.();
    return new Promise((resolve) => server.close(resolve));
  });

  const port = server.address().port;
  const origin = `http://neha-0123456789abcdef.localhost:${port}`;
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  const config = path.join(main.home, "config");
  main.process.env.XDG_CONFIG_HOME = config;
  main.process.env.LOCALAPPDATA = config;
  main.process.env.APPDATA = config;
  main.ctx.localOrigin = origin;
  main.ctx.localListening = `http://127.0.0.1:${port}`;
  main.ctx.model.local = { localComputer: true };
  let pairedSpace;
  let pairedTicketFile;
  main.ctx.runPairing = async (_controller, spaceUrl, file) => {
    pairedSpace = spaceUrl;
    pairedTicketFile = file;
    return true;
  };
  await main.ctx.startLocalComputer(
    main.ctx.computerController("local"),
    origin,
    { value: "session-token" },
    new AbortController().signal,
  );
  assert.deepEqual(seen, [
    {
      method: "POST",
      url: "/api/computer/ticket",
      host: `neha-0123456789abcdef.localhost:${port}`,
      authorization: "Bearer session-token",
    },
  ]);
  assert.equal(pairedSpace, origin);
  assert.deepEqual(JSON.parse(fs.readFileSync(pairedTicketFile, "utf8")), {
    ticket: "local-ticket-ok",
    url: origin,
  });
});

test("watchForLocalLogin skips a 401 stale cookie across polls until a fresh login cookie lands", async (t) => {
  let cookies = [{ name: "neha_host", value: "expired-cookie" }];
  let waitCalls = 0;
  let done;
  const finished = new Promise((resolve) => {
    done = resolve;
  });
  const attempts = [];
  const main = createControllerShell(t);
  main.electron.session.defaultSession.cookies.get = async () => cookies;
  const origin = "http://neha-0123456789abcdef.localhost:7444";
  main.ctx.localOrigin = origin;
  main.ctx.localListening = "http://127.0.0.1:7444";
  main.ctx.model.local = { localComputer: true };
  main.ctx.wait = async () => {
    waitCalls += 1;
    // Keep the stale cookie alone across polls 1 and 2 so a regression that
    // retries rejected cookies fails here, then include both cookies with the
    // stale one first to prove it cannot shadow the fresh login cookie.
    if (waitCalls === 3) {
      cookies = [
        { name: "neha_host", value: "expired-cookie" },
        { name: "neha_host", value: "fresh-cookie" },
      ];
    }
  };
  main.ctx.startLocalComputer = async (_controller, _origin, cookie) => {
    attempts.push(cookie.value);
    if (cookie.value === "expired-cookie") {
      return {
        ok: false,
        status: 401,
        message: "The Local Space did not issue a Local Computer ticket (401).",
      };
    }
    done();
    return { ok: true };
  };
  main.ctx.watchForLocalLogin(origin);
  await finished;
  assert.equal(waitCalls, 3);
  assert.deepEqual(attempts, ["expired-cookie", "fresh-cookie"]);
});

test("watchForLocalLogin survives pre-setup 503 retries on a stale cookie and pairs after setup", async (t) => {
  let activeCookie = "pre-setup-stale-cookie";
  let waitCalls = 0;
  let done;
  const finished = new Promise((resolve) => {
    done = resolve;
  });
  const attempts = [];
  const main = createControllerShell(t);
  main.electron.session.defaultSession.cookies.get = async () => [
    { name: "neha_host", value: activeCookie },
  ];
  const origin = "http://neha-0123456789abcdef.localhost:7444";
  main.ctx.localOrigin = origin;
  main.ctx.localListening = "http://127.0.0.1:7444";
  main.ctx.model.local = { localComputer: true };
  main.ctx.wait = async () => {
    waitCalls += 1;
    // Exhaust all 10 503 retries plus two idle polls before setup lands a fresh cookie.
    if (waitCalls === 13) activeCookie = "post-setup-cookie";
  };
  main.ctx.startLocalComputer = async (_controller, _origin, cookie) => {
    attempts.push(cookie.value);
    if (cookie.value === "pre-setup-stale-cookie") {
      return {
        ok: false,
        status: 503,
        message: "The Local Space did not issue a Local Computer ticket (503).",
      };
    }
    done();
    return { ok: true };
  };
  main.ctx.watchForLocalLogin(origin);
  await finished;
  assert.equal(waitCalls, 13);
  assert.equal(
    attempts.filter((value) => value === "pre-setup-stale-cookie").length,
    11,
    "initial attempt plus 10 retries, then retired without ending the watcher",
  );
  assert.equal(attempts.at(-1), "post-setup-cookie");
});

test("a failed login attempt tells the Local Space page why, instead of only logging", async (t) => {
  const main = createControllerShell(t);
  const origin = "http://neha-0123456789abcdef.localhost:7444";
  const local = seedLocalSpace(main, origin);
  main.electron.session.defaultSession.cookies.get = async () => [
    { name: "neha_host", value: "session-token" },
  ];
  main.ctx.startLocalComputer = async () => ({
    ok: false,
    message: "The saved Local Computer pairing could not be read.",
  });

  main.ctx.watchForLocalLogin(origin);
  await until(
    () => local.sent.some(([event]) => event === "desktop:local-computer-state"),
    "the page hears the failed start",
  );
  const [event, payload] = local.sent.find(([name]) => name === "desktop:local-computer-state");
  assert.equal(event, "desktop:local-computer-state");
  assert.equal(payload.phase, "failed");
  assert.equal(payload.message, "The saved Local Computer pairing could not be read.");
});

test("the Local Space retry starts this machine's Local Computer without a pairing code", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  const origin = "http://neha-0123456789abcdef.localhost:7444";
  // A pairing this shell creates uses the new Local Space default.
  const workspace = path.join(main.home, "workspaces", "local");
  const local = seedLocalSpace(main, origin);
  main.electron.session.defaultSession.cookies.get = async () => [
    { name: "neha_host", value: "session-token" },
  ];
  registerIpc(main);
  const counts = stubTicketPipeline(main);
  let paired = false;
  main.ctx.pairingFor = () =>
    paired
      ? {
          computer: "p-local",
          workspace,
          space_key: "http://neha-0123456789abcdef.localhost",
          space_url: origin,
        }
      : null;
  main.ctx.runPairing = async () => {
    counts.pairs += 1;
    paired = true;
    return true;
  };

  const result = await main.ipc.get("desktop:local-computer-retry")(fromSender(local.webContents));
  assert.equal(result.ok, true, JSON.stringify(result));
  assert.equal(counts.tickets, 1, "the explicit retry asks for a fresh ticket");
  assert.equal(counts.pairs, 1, "…and rebuilds the pairing");
  assert.equal(spawned.calls.length, 1);
  assert.deepEqual(cliArgs(spawned.calls[0]), [
    "computer",
    "run",
    "--space",
    "http://neha-0123456789abcdef.localhost",
  ]);
  const answer = JSON.stringify(result);
  assert.equal(answer.includes("session-token"), false, "the renderer never sees the cookie");
  assert.equal(
    local.sent.some(
      ([event, payload]) =>
        event === "desktop:local-computer-state" && payload.phase === "connected",
    ),
    false,
    "a spawned daemon is not Connected yet",
  );
  await publish(spawned.children[0], "connected");
  assert.equal(
    local.sent.some(
      ([event, payload]) =>
        event === "desktop:local-computer-state" && payload.phase === "connected",
    ),
    true,
    "the daemon's own report turns the page Connected",
  );
});

test("the Local Space retry refuses a page without its signed-in session", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  const origin = "http://neha-0123456789abcdef.localhost:7444";
  const local = seedLocalSpace(main, origin);
  const acme = seedSpace(main, ACME);
  registerIpc(main);
  const retry = main.ipc.get("desktop:local-computer-retry");

  const unknownPage = await retry({ sender: {} });
  assert.equal(unknownPage.ok, false);
  assert.match(unknownPage.message, /not a Space/);

  // Subframes and navigated wrong-origin frames are refused on all 4 computer IPCs.
  const localSubframe = { ...local.webContents.mainFrame, routingId: 99 };
  const localForeignFrame = { ...local.webContents.mainFrame, url: "https://evil.example/" };
  for (const badEvent of [
    fromSender(local.webContents, null),
    fromSender(local.webContents, localSubframe),
    fromSender(local.webContents, localForeignFrame),
  ]) {
    assert.equal((await main.ipc.get("desktop:local-computer-connect")(badEvent)).ok, false);
    assert.equal((await retry(badEvent)).ok, false);
    assert.equal(await main.ipc.get("desktop:local-computer-status")(badEvent), null);
    assert.equal(await main.ipc.get("desktop:local-computer-id")(badEvent), null);
  }

  const unpairedHosted = await retry(fromSender(acme.webContents));
  assert.equal(unpairedHosted.ok, false);
  assert.equal(unpairedHosted.needsRePair, true);
  assert.match(unpairedHosted.message, /not paired/i);

  // The harness cookie store holds no `neha_host`: the page is not signed in.
  const signedOut = await retry(fromSender(local.webContents));
  assert.equal(signedOut.ok, false);
  assert.match(signedOut.message, /sign in/i);
  assert.equal(
    await main.ipc.get("desktop:local-computer-status")(fromSender(acme.webContents)),
    null,
    "a Hosted Space page may not read this machine's own Computer status",
  );
  const status = await main.ipc.get("desktop:local-computer-status")(fromSender(local.webContents));
  assert.equal(status.paired, false);
  assert.equal(status.online, false);
  assert.equal(status.message, null);
  assert.equal(spawned.calls.length, 0);
  assert.equal(local.sent.length, 0);
});

test("a Hosted Space retry restarts an existing paired daemon and asks to re-pair when rejected", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  const acme = seedSpace(main, ACME);
  pair(main.home, ACME, "c-acme", path.join(main.home, "workspace"));
  registerIpc(main);
  const retry = main.ipc.get("desktop:local-computer-retry");

  const started = await retry(fromSender(acme.webContents));
  assert.equal(started.ok, true);
  assert.equal(spawned.calls.length, 1);
  assert.deepEqual(spawned.calls[0].args.slice(1, 3), ["computer", "run"]);
  await publish(spawned.children[0], "connected");
  assert.equal(
    acme.sent.some(
      ([event, payload]) =>
        event === "desktop:local-computer-state" && payload.phase === "connected",
    ),
    true,
    "the restarted Hosted daemon's connected report reaches the page",
  );

  // A Space rejection stops automatic reconnect and tells the page to re-pair.
  await publishConnectFailure(spawned.children[0], "credential");
  const rejected = await retry(fromSender(acme.webContents));
  assert.equal(rejected.ok, false);
  assert.equal(rejected.needsRePair, true);
  assert.match(rejected.message, /refused/i);
  assert.equal(spawned.calls.length, 1, "a rejected pairing must not respawn without re-pairing");
});

test("a failed Local Space retry sends the page a reason with no path or secret", async (t) => {
  const spawned = fakeSpawn({ failFirstRun: true });
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  const origin = "http://neha-0123456789abcdef.localhost:7444";
  const local = seedLocalSpace(main, origin);
  pair(
    main.home,
    "http://neha-0123456789abcdef.localhost",
    "p-local",
    path.join(main.home, "workspace"),
  );
  main.electron.session.defaultSession.cookies.get = async () => [
    { name: "neha_host", value: "session-token" },
  ];
  registerIpc(main);
  stubTicketPipeline(main);

  const result = await main.ipc.get("desktop:local-computer-retry")(fromSender(local.webContents));
  assert.equal(result.ok, false);
  assert.match(result.message, /could not start/);
  for (const secret of [main.home, "session-token", "cookie", "ticket"]) {
    assert.equal(result.message.includes(secret), false, result.message);
  }
  const failed = local.sent.find(
    ([event, payload]) => event === "desktop:local-computer-state" && payload.phase === "failed",
  );
  assert.ok(failed, "the page hears the failure");
  assert.equal(failed[1].message, result.message);
});

test("an explicit retry reuses a saved pairing and only restarts the daemon", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  const origin = "http://neha-0123456789abcdef.localhost:7444";
  const local = seedLocalSpace(main, origin);
  pair(
    main.home,
    "http://neha-0123456789abcdef.localhost",
    "p-local",
    path.join(main.home, "workspace"),
  );
  main.electron.session.defaultSession.cookies.get = async () => [
    { name: "neha_host", value: "session-token" },
  ];
  const counts = stubTicketPipeline(main);
  registerIpc(main);

  // The automatic path starts the saved pairing: no ticket, no new pairing.
  main.ctx.watchForLocalLogin(origin);
  await waitSpawned(spawned, 1, "the watcher starts the saved pairing");
  assert.equal(counts.tickets, 0);
  assert.equal(counts.pairs, 0);

  // The daemon is gone by the time the User asks from the page.
  spawned.children[0].emit("close", 0, null);
  await flush();
  const result = await main.ipc.get("desktop:local-computer-retry")(fromSender(local.webContents));
  assert.equal(result.ok, true, JSON.stringify(result));
  assert.equal(counts.tickets, 0, "a saved pairing that was not refused is reused");
  assert.equal(counts.pairs, 0);
  assert.equal(spawned.calls.length, 2, "the retry starts the saved pairing again");
});

test("a daemon that exits unexpectedly comes back on its own", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  main.ctx.COMPUTER_RESTART_BASE_MS = 5;
  main.ctx.COMPUTER_RESTART_MAX_MS = 20;
  const origin = "http://neha-0123456789abcdef.localhost:7444";
  const local = seedLocalSpace(main, origin);
  pair(
    main.home,
    "http://neha-0123456789abcdef.localhost",
    "p-local",
    path.join(main.home, "workspace"),
  );
  main.electron.session.defaultSession.cookies.get = async () => [
    { name: "neha_host", value: "session-token" },
  ];
  registerIpc(main);

  main.ctx.watchForLocalLogin(origin);
  await waitSpawned(spawned, 1, "the saved pairing started");
  await until(() => controllerState(main, "local", "watcher") === undefined, "the watcher ended");
  spawned.children[0].emit("close", 1, null);
  await waitSpawned(spawned, 2, "the crashed daemon is restarted by the bounded backoff");
  assert.equal(controllerState(main, "local", "restartAttempt"), 1);
  assert.equal(
    local.sent.some(
      ([event, payload]) => event === "desktop:local-computer-state" && payload.phase === "failed",
    ),
    false,
    "a crash that is being retried is not a terminal failure for the page",
  );
  await publish(spawned.children[1], "connected");
  assert.equal(
    controllerState(main, "local", "restartAttempt"),
    0,
    "a connected daemon resets the backoff",
  );
  assert.equal(controllerState(main, "local", "status"), "Online");
});

test("a retry after a silent spawn restarts the live daemon", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  const origin = "http://neha-0123456789abcdef.localhost:7444";
  const local = seedLocalSpace(main, origin);
  pair(
    main.home,
    "http://neha-0123456789abcdef.localhost",
    "p-local",
    path.join(main.home, "workspace"),
  );
  main.electron.session.defaultSession.cookies.get = async () => [
    { name: "neha_host", value: "session-token" },
  ];
  registerIpc(main);
  const counts = stubTicketPipeline(main);
  const retry = main.ipc.get("desktop:local-computer-retry");

  const first = await retry(fromSender(local.webContents));
  assert.equal(first.ok, true, JSON.stringify(first));
  assert.equal(spawned.calls.length, 1);

  // The daemon spawned but never reported Connected. Pressing Reconnect again
  // must not be an empty success: it restarts the daemon with a new wait.
  const second = retry(fromSender(local.webContents));
  await flush();
  spawned.children[0].emit("close", 0, null);
  const result = await second;
  assert.equal(result.ok, true, JSON.stringify(result));
  assert.equal(spawned.calls.length, 2, "the retry restarts the live daemon");
  assert.equal(counts.tickets, 0);
  assert.equal(counts.pairs, 0);
});

test("a rejected credential waits for the User to repair the pairing", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  const origin = "http://neha-0123456789abcdef.localhost:7444";
  const local = seedLocalSpace(main, origin);
  pair(
    main.home,
    "http://neha-0123456789abcdef.localhost",
    "p-local",
    path.join(main.home, "workspace"),
  );
  main.electron.session.defaultSession.cookies.get = async () => [
    { name: "neha_host", value: "session-token" },
  ];
  const counts = stubTicketPipeline(main);
  registerIpc(main);

  main.ctx.watchForLocalLogin(origin);
  await waitSpawned(spawned, 1, "the saved pairing started");
  await publishConnectFailure(spawned.children[0], "credential");
  assert.equal(controllerState(main, "local", "credentialRejected"), true);
  const failed = local.sent.find(
    ([event, payload]) => event === "desktop:local-computer-state" && payload.phase === "failed",
  );
  assert.ok(failed, "the page hears the rejection");
  assert.match(failed[1].message, /Connect this computer again/i);

  // Neither a driver restart nor the daemon's close may revive it.
  main.ctx.computerController("local").restartRequested = true;
  main.ctx.restartControllerDaemon(main.ctx.computerController("local"));
  spawned.children[0].emit("close", 0, null);
  await flush();
  assert.equal(spawned.calls.length, 1, "a rejected credential is never restarted automatically");

  // A fresh watcher, such as returning to the Local Space, stays idle.
  main.ctx.watchForLocalLogin(origin);
  await flush();
  assert.equal(spawned.calls.length, 1);

  const cached = await main.ipc.get("desktop:local-computer-status")(fromSender(local.webContents));
  assert.equal(cached.paired, true);
  assert.equal(cached.online, false);
  assert.match(
    cached.message,
    /Connect this computer again/i,
    "a page that opens later still reads the reason",
  );

  // Only the explicit Local Space connect repairs the rejected pairing.
  const retried = await main.ipc.get("desktop:local-computer-retry")(fromSender(local.webContents));
  assert.equal(retried.ok, true, JSON.stringify(retried));
  assert.equal(counts.tickets, 1);
  assert.equal(counts.pairs, 1);
  assert.equal(controllerState(main, "local", "credentialRejected"), false);

  // The daemon's own connected report, not its spawn, turns the page online.
  const started = await main.ipc.get("desktop:local-computer-status")(
    fromSender(local.webContents),
  );
  assert.equal(started.online, false);
  assert.equal(
    local.sent.some(
      ([event, payload]) =>
        event === "desktop:local-computer-state" && payload.phase === "connected",
    ),
    false,
    "the reconnect alone does not show Connected",
  );
  await publish(spawned.children[1], "connected");
  assert.equal(
    local.sent.some(
      ([event, payload]) =>
        event === "desktop:local-computer-state" && payload.phase === "connected",
    ),
    true,
    "the daemon's own report shows Connected",
  );
  const online = await main.ipc.get("desktop:local-computer-status")(fromSender(local.webContents));
  assert.equal(online.online, true);
  assert.equal(online.message, null);
});

test("the Local Space retry ignores the saved local preference and the menu offers no controls", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  const origin = "http://neha-0123456789abcdef.localhost:7444";
  const local = seedLocalSpace(main, origin);
  const counts = stubTicketPipeline(main);
  main.electron.session.defaultSession.cookies.get = async () => [
    { name: "neha_host", value: "session-token" },
  ];
  registerIpc(main);
  const retry = main.ipc.get("desktop:local-computer-retry");

  main.ctx.model = selection.withLocal(main.ctx.model, { localComputer: false });
  main.ctx.activeKey = "local";
  const active = main.ctx.activeComputerState();
  assert.deepEqual(Object.keys(active).sort(), ["inUse", "key", "label", "status"]);
  main.ctx.installMenu();
  assert.deepEqual(
    menuSubmenu(main).filter((item) => /Start|Stop|Connect/.test(item.label ?? "")),
    [],
    "the native menu has no manual Start, Stop, or Connect",
  );

  const started = await retry(fromSender(local.webContents));
  assert.notEqual(
    started.message,
    "This computer was stopped from the menu. Start it there.",
    "a stale stop or preference no longer dead-ends the page",
  );
  assert.equal(counts.pairs, 1, "the retry attempted to pair this computer");
});

test("the Local Space retry re-checks the page after reading its session", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  const origin = "http://neha-0123456789abcdef.localhost:7444";
  const local = seedLocalSpace(main, origin);
  registerIpc(main);
  const retry = main.ipc.get("desktop:local-computer-retry");
  const nextOrigin = "http://neha-ffffffffffffffff.localhost:7444";
  const mutations = [
    () => {
      main.ctx.localOrigin = nextOrigin;
    },
    () => {
      local.webContents.mainFrame.url = "https://evil.example/";
    },
    () => {
      main.ctx.spaces.delete("local");
    },
  ];
  main.electron.session.defaultSession.cookies.get = async () => {
    mutations.shift()?.();
    return [{ name: "neha_host", value: "session-token" }];
  };

  const moved = await retry(fromSender(local.webContents));
  assert.equal(moved.ok, false);
  assert.match(moved.message, /no longer the Local Space/);

  main.ctx.localOrigin = origin;
  const navigated = await retry(fromSender(local.webContents));
  assert.equal(navigated.ok, false);
  assert.match(navigated.message, /no longer the Local Space/);

  local.webContents.mainFrame.url = `${origin}/`;
  const gone = await retry(fromSender(local.webContents));
  assert.equal(gone.ok, false);
  assert.equal(spawned.calls.length, 0);
});

test("the pairing ticket file holds the issued ticket and the Space origin", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  const origin = "http://neha-0123456789abcdef.localhost:7444";
  const config = path.join(main.home, "config");
  main.process.env.XDG_CONFIG_HOME = config;
  main.process.env.LOCALAPPDATA = config;
  main.process.env.APPDATA = config;
  main.ctx.localOrigin = origin;
  main.ctx.localListening = null;
  main.ctx.model.local = { localComputer: true };
  main.ctx.requestTicket = async () => "issued-ticket";
  main.ctx.runPairing = async () => true;

  await main.ctx.startLocalComputer(
    main.ctx.computerController("local"),
    origin,
    { value: "cookie" },
    new AbortController().signal,
  );
  const file = main.ctx.ticketFileFor(main.ctx.localOrigin);
  assert.ok(file, "the canonical Local Space address names a ticket file");
  assert.deepEqual(
    JSON.parse(fs.readFileSync(file, "utf8")),
    { ticket: "issued-ticket", url: origin },
    "the CLI reads the ticket from the file, so the origin must not replace it",
  );
});

test("a Local Space start failure shows calm copy while the log keeps details", async (t) => {
  const main = createControllerShell(t);
  const rawMessage = "spawn failed: /home/ada/.local/share/neha/secret";
  main.ctx.showLocalStartFailure(new Error(rawMessage));
  assert.deepEqual(main.errors.at(-1), {
    title: "Neha could not start",
    message: "The Local Space could not start. Try again.",
  });
  assert.ok(main.logLines.some((line) => line.includes(rawMessage)));
  assert.ok(
    main.logLines.some((line) => line.includes("neha-desktop.log")),
    "the log keeps the log-file path for follow-up",
  );
});

test("a driver-install restart starts a new daemon, while a deliberate stop does not", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  main.ctx.COMPUTER_RESTART_BASE_MS = 5;
  main.ctx.COMPUTER_RESTART_MAX_MS = 20;
  seedSpace(main, ACME);
  pair(main.home, ACME, "p-acme", path.join(main.home, "workspaces", "acme"));
  run(main, ACME);
  await publish(spawned.children[0], "connected");

  main.ctx.restartControllerDaemon(main.ctx.computerController(ACME));
  assert.equal(controllerState(main, ACME, "restartRequested"), true);
  spawned.children[0].emit("close", 0, null);
  await waitSpawned(spawned, 2, "the daemon restarts after the old one closes");
  assert.equal(controllerState(main, ACME, "daemon"), spawned.children[1]);

  // Quit, update, and Remove stop the daemon through this path; its exit is
  // deliberate, so nothing may come back on its own.
  const stopping = main.ctx.stopController(main.ctx.computerController(ACME));
  spawned.children[1].emit("close", 0, null);
  await stopping;
  await new Promise((resolve) => setTimeout(resolve, 30));
  assert.equal(spawned.calls.length, 2, "a deliberate stop is not restarted");
  assert.equal(controllerState(main, ACME, "daemon"), undefined);
});

test("a dialog answered after Remove cannot spawn or write a pairing", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  let release;
  const gate = new Promise((resolve) => {
    release = resolve;
  });
  const main = createControllerShell(t, {
    childProcess: { spawn: spawned.spawn },
    dialogResponse: async () => {
      await gate;
      return 1;
    },
  });
  const acme = seedSpace(main, ACME);
  main.ctx.showSpace = async () => {};
  main.ctx.showLauncher = async () => {};
  registerIpc(main);

  const connecting = main.ipc.get("desktop:local-computer-connect")(fromSender(acme.webContents));
  await until(() => main.dialogs.length === 1, "the consent dialog opened");
  const removed = await main.ctx.removeSpace(ACME);
  assert.equal(removed.ok, true);
  assert.equal(main.ctx.computerControllers.get(ACME), undefined);
  release();
  const result = await connecting;
  assert.equal(result.cancelled, true);
  assert.equal(fs.existsSync(path.join(main.home, "computer", "computer.json")), false);
  assert.equal(spawned.calls.length, 0);
});

test("a failed daemon start keeps the approved pairing and retries the same Computer", async (t) => {
  const spawned = fakeSpawn({ failFirstRun: true });
  closeAll(t, spawned);
  const pairRequests = [];
  const main = createControllerShell(t, {
    childProcess: { spawn: spawned.spawn },
    dialogResponse: 1,
    fetch: async (url, options) => {
      if (url.endsWith("/api/computers/pair")) {
        pairRequests.push(JSON.parse(options.body));
        return new Response(
          JSON.stringify({
            device: Buffer.alloc(16, 3).toString("base64url"),
            code: "ABCD2345",
            expires_in: 60,
            interval: 1,
          }),
          { status: 200 },
        );
      }
      return new Response(
        JSON.stringify({
          state: "approved",
          computer: computerId("p-acme"),
        }),
        { status: 200 },
      );
    },
  });
  const acme = seedSpace(main, ACME);
  main.ctx.COMPUTER_RESTART_BASE_MS = 50;
  main.ctx.COMPUTER_RESTART_MAX_MS = 100;
  registerIpc(main);

  const result = await main.ipc.get("desktop:local-computer-connect")(fromSender(acme.webContents));
  assert.equal(result.ok, true);
  await until(
    () =>
      acme.sent.some(
        ([event, payload]) =>
          event === "desktop:local-computer-state" && payload.phase === "failed",
      ),
    "the shell reports the failed transaction",
  );
  const paired = acme.sent.findIndex(
    ([event, payload]) => event === "desktop:local-computer-state" && payload.phase === "paired",
  );
  const failed = acme.sent.findIndex(
    ([event, payload]) => event === "desktop:local-computer-state" && payload.phase === "failed",
  );
  assert.equal(paired >= 0 && failed > paired, true, "the page hears the durable pairing first");
  const saved = raw(path.join(main.home, "computer", "computer.json")).spaces;
  assert.deepEqual(
    saved.map((entry) => [entry.space_key, entry.computer]),
    [[ACME, computerId("p-acme")]],
    "the approved Computer and credential stay saved",
  );
  assert.equal(saved[0].token, pairRequests[0].token, "the same credential stays saved");
  assert.equal(main.ctx.model.remotes[0].localComputer === true, true);

  await waitSpawned(spawned, 2, "the same daemon is retried automatically");
  assert.deepEqual(cliArgs(spawned.calls[1]), ["computer", "run", "--space", ACME]);
  assert.equal(pairRequests.length, 1, "the retry reuses the saved pairing");
  assert.equal(controllerState(main, ACME, "status"), "Offline");
  assert.equal(
    acme.sent.some(
      ([event, payload]) =>
        event === "desktop:local-computer-state" && payload.phase === "connected",
    ),
    false,
    "the retried spawn is not Connected before the daemon reports",
  );
  await publish(spawned.children[1], "connected");
  assert.equal(
    acme.sent.some(
      ([event, payload]) =>
        event === "desktop:local-computer-state" && payload.phase === "connected",
    ),
    true,
    "the daemon's own report shows Connected",
  );
});

test("a Stop during the daemon start keeps the committed pairing without an automatic restart", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const spawn = spawned.spawn;
  let stopped = false;
  let main;
  main = createControllerShell(t, {
    childProcess: {
      spawn: (binary, args, options) => {
        const child = spawn(binary, args, options);
        const cli = args[0] === FAKE_CLI ? args.slice(1) : args;
        if (!stopped && cli[0] === "computer" && cli[1] === "run") {
          stopped = true;
          // Win the race inside the spawn event, before startControllerDaemon
          // resolves and finishLocalComputerPairing checks its session again.
          child.once("spawn", () => {
            main.ctx.stopController(main.ctx.computerController(ACME), { force: true });
          });
        }
        return child;
      },
    },
    dialogResponse: 1,
    fetch: async (url) => {
      if (url.endsWith("/api/computers/pair")) {
        return new Response(
          JSON.stringify({
            device: Buffer.alloc(16, 3).toString("base64url"),
            code: "ABCD2345",
            expires_in: 60,
            interval: 1,
          }),
          { status: 200 },
        );
      }
      return new Response(
        JSON.stringify({
          state: "approved",
          computer: computerId("p-acme"),
        }),
        { status: 200 },
      );
    },
  });
  const acme = seedSpace(main, ACME);
  registerIpc(main);

  const result = await main.ipc.get("desktop:local-computer-connect")(fromSender(acme.webContents));
  assert.equal(result.ok, true);
  await until(
    () =>
      acme.sent.some(
        ([event, payload]) =>
          event === "desktop:local-computer-state" && payload.phase === "cancelled",
      ),
    "the page hears the Stop",
  );
  const saved = raw(path.join(main.home, "computer", "computer.json")).spaces;
  assert.deepEqual(
    saved.map((entry) => [entry.space_key, entry.computer]),
    [[ACME, computerId("p-acme")]],
    "the committed approved Computer stays saved",
  );
  assert.equal(main.ctx.model.remotes[0].localComputer === true, true);
  assert.equal(controllerState(main, ACME, "daemon"), undefined);
  assert.equal(controllerState(main, ACME, "restartTimer"), undefined);

  spawned.children[0].emit("close", 0, null);
  assert.equal(controllerState(main, ACME, "restartTimer"), undefined);
  assert.equal(spawned.calls.length, 1, "the stopped daemon is not restarted on its own");
});

test("a repair that cannot save the Space rolls back before the commit point", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const repaired = "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a9e";
  const main = createControllerShell(t, {
    childProcess: { spawn: spawned.spawn },
    dialogResponse: 1,
    fetch: async (url) => {
      if (url.endsWith("/api/computers/pair")) {
        return new Response(
          JSON.stringify({
            device: Buffer.alloc(16, 4).toString("base64url"),
            code: "ABCD2345",
            expires_in: 60,
            interval: 1,
          }),
          { status: 200 },
        );
      }
      return new Response(
        JSON.stringify({
          state: "approved",
          computer: repaired,
        }),
        { status: 200 },
      );
    },
  });
  const acme = seedSpace(main, ACME);
  const workspace = path.join(main.home, "workspaces", "acme");
  pair(main.home, ACME, "p-acme", workspace);
  const pushes = [];
  main.ctx.refreshSpaceLists = () => {
    const file = path.join(main.home, "computer", "computer.json");
    const savedSpaces = fs.existsSync(file) ? read(file).spaces.map((entry) => entry.computer) : [];
    const row = main.ctx.spaceEntries().spaces.find((entry) => entry.key === ACME);
    pushes.push({
      thisComputer: row?.thisComputer,
      computerOnline: row?.computerOnline,
      rejected: controllerState(main, ACME, "credentialRejected"),
      savedSpaces,
    });
  };
  registerIpc(main);

  // Reject the saved pairing first.
  main.ctx.startSavedComputerControllers();
  await waitSpawned(spawned, 1, "the saved pairing started");
  await publishConnectFailure(spawned.children[0], "credential");
  spawned.children[0].emit("close", 1, null);
  assert.equal(controllerState(main, ACME, "credentialRejected"), true);
  assert.deepEqual(pushes.at(-1), {
    thisComputer: false,
    computerOnline: false,
    rejected: true,
    savedSpaces: [computerId("p-acme")],
  });

  // Clear the rejection event so we wait specifically for the repair failure.
  // Saving the Space's flag is the last write before the pairing commits; fail
  // it to exercise the pre-commit rollback path.
  acme.sent.length = 0;
  main.ctx.writeModel = () => {
    throw new Error("simulated model write failure");
  };
  const daemonCalls = spawned.calls.length;

  const result = await main.ipc.get("desktop:local-computer-connect")(fromSender(acme.webContents));
  assert.equal(result.ok, true);
  await until(
    () =>
      acme.sent.some(
        ([event, payload]) =>
          event === "desktop:local-computer-state" && payload.phase === "failed",
      ),
    "the shell reports the failed repair",
  );
  assert.equal(
    controllerState(main, ACME, "credentialRejected"),
    true,
    "failed repair restores the rejected state so auto-restart stays blocked",
  );
  assert.equal(spawned.calls.length, daemonCalls, "a failed write starts no daemon");
  assert.equal(controllerState(main, ACME, "restartTimer"), undefined);
  assert.deepEqual(read(path.join(main.home, "computer", "computer.json")).spaces, []);
  assert.equal(main.ctx.model.remotes[0].localComputer === true, false);
  assert.ok(pushes.length >= 3, "rejection, close cleanup, and rollback each pushed a refresh");
  assert.deepEqual(
    pushes.at(-1),
    {
      thisComputer: false,
      computerOnline: false,
      rejected: true,
      savedSpaces: [],
    },
    "the final Spaces refresh runs after credentialRejected and computer.json are rolled back",
  );
});

test("Remove reports a table that cannot be read instead of claiming success", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  seedSpace(main, ACME);
  pair(main.home, ACME, "p-acme", path.join(main.home, "workspaces", "acme"));
  run(main, ACME);
  main.ctx.showSpace = async () => {};
  main.ctx.showLauncher = async () => {};
  const file = path.join(main.home, "computer", "computer.json");
  fs.writeFileSync(file, "{ not json");

  const removing = main.ctx.removeSpace(ACME);
  await flush();
  spawned.children[0].emit("close", 0, null);
  const result = await removing;
  assert.equal(result.ok, false);
  assert.equal(result.code, "spaces.remove.cleanup_failed");
  assert.match(result.message, /could not be cleaned up/);
  assert.equal(fs.readFileSync(file, "utf8"), "{ not json");
  assert.equal(
    main.ctx.model.remotes.some((entry) => entry.url.startsWith("https://acme")),
    true,
  );
});

test("a completed driver install restarts the running daemon", {
  skip: process.platform !== "linux",
}, async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, {
    childProcess: { spawn: spawned.spawn },
    allowDriverInstall: true,
  });
  seedSpace(main, ACME);
  pair(main.home, ACME, "p-acme", path.join(main.home, "workspaces", "acme"));
  installVerifiedDriver(main.home);
  run(main, ACME);
  main.ctx.computerController(ACME).driverState = "unavailable";
  main.ctx.installDriver(main.ctx.computerController(ACME));
  await until(
    () => controllerState(main, ACME, "restartRequested") === true,
    "the driver install requests a restart",
  );
  spawned.children[0].emit("close", 0, null);
  await waitSpawned(spawned, 2, "the installed driver restarts the daemon");
  assert.equal(controllerState(main, ACME, "driverState"), "installed");
});

test("two concurrent remote Actions keep one Space in use until the last finishes", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  seedSpace(main, ACME);
  pair(main.home, ACME, "p-acme", path.join(main.home, "workspaces", "acme"));
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
  try {
    run(main, ACME);
    await publish(spawned.children[0], "connected");
    main.ctx.REMOTE_ACTION_ACTIVE_MS = 10;

    await publishAction(spawned.children[0], computerId("p-acme"), "running", "started");
    await publishAction(spawned.children[0], computerId("p-acme"), "running", "started");
    assert.equal(controllerState(main, ACME, "activeActions"), 2);

    await publishAction(spawned.children[0], computerId("p-acme"), "success", "finished");
    assert.equal(controllerState(main, ACME, "activeActions"), 1);
    // Advance well past the idle window: the first finish must not have started
    // it, because the second Action is still working.
    t.mock.timers.tick(80);
    await flush();
    assert.equal(controllerState(main, ACME, "activeActions"), 1);
    assert.notEqual(
      controllerState(main, ACME, "activity"),
      undefined,
      "the first finish leaves the second Action working",
    );
    assert.equal(main.ctx.controllerInUse(main.ctx.computerController(ACME)), true);

    await publishAction(spawned.children[0], computerId("p-acme"), "success", "finished");
    assert.equal(controllerState(main, ACME, "activeActions"), 0);
    assert.notEqual(controllerState(main, ACME, "activity"), undefined);
    // `noteRemoteAction` schedules its clear timer at `REMOTE_ACTION_ACTIVE_MS + 50`.
    t.mock.timers.tick(60);
    await flush();
    assert.equal(
      controllerState(main, ACME, "activity"),
      undefined,
      "the idle window ends after the last Action",
    );
    assert.equal(main.ctx.controllerInUse(main.ctx.computerController(ACME)), false);
  } finally {
    t.mock.timers.reset();
  }
});

test("a deferred restart waits for an active Action and runs when the Space is idle", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  seedSpace(main, ACME);
  pair(main.home, ACME, "p-acme", path.join(main.home, "workspaces", "acme"));
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
  try {
    run(main, ACME);
    await publish(spawned.children[0], "connected");
    main.ctx.REMOTE_ACTION_ACTIVE_MS = 10;
    const restart = (defer) =>
      main.ctx.restartControllerDaemon(
        main.ctx.computerController(ACME),
        defer ? { deferIfBusy: true } : undefined,
      );

    await publishAction(spawned.children[0], computerId("p-acme"), "running", "started");
    restart(true);
    assert.equal(controllerState(main, ACME, "pendingRestart"), true);
    assert.equal(controllerState(main, ACME, "restartRequested"), false);
    assert.equal(spawned.calls.length, 1);

    await publishAction(spawned.children[0], computerId("p-acme"), "success", "finished");
    assert.equal(controllerState(main, ACME, "restartRequested"), false);
    t.mock.timers.tick(60);
    await flush();
    assert.equal(
      controllerState(main, ACME, "restartRequested"),
      true,
      "the restart follows the idle window",
    );
    assert.equal(controllerState(main, ACME, "pendingRestart"), false);
    spawned.children[0].emit("close", 0, null);
    await flush();
    await flush();
    assert.equal(spawned.calls.length, 2, "the replacement daemon starts");
    assert.equal(controllerState(main, ACME, "daemon"), spawned.children[1]);

    await publish(spawned.children[1], "connected");
    await publishAction(spawned.children[1], computerId("p-acme"), "running", "started");
    restart(true);
    assert.equal(controllerState(main, ACME, "pendingRestart"), true);
    await publishAction(spawned.children[1], computerId("p-acme"), "cancelled", "cancelled");
    assert.equal(controllerState(main, ACME, "activeActions"), 0);
    assert.equal(controllerState(main, ACME, "activity"), undefined);
    t.mock.timers.tick(10);
    await flush();
    assert.equal(
      controllerState(main, ACME, "restartRequested"),
      true,
      "cancelling the Action lets the restart run after the idle window",
    );
    spawned.children[1].emit("close", 0, null);
    await flush();
    await flush();
    assert.equal(spawned.calls.length, 3, "the second replacement daemon starts");

    await publish(spawned.children[2], "connected");
    restart(true);
    assert.equal(controllerState(main, ACME, "pendingRestart"), false);
    assert.equal(controllerState(main, ACME, "restartRequested"), true);
    spawned.children[2].emit("close", 0, null);
    await flush();
    await flush();
    assert.equal(spawned.calls.length, 4, "an idle controller restarts immediately");
  } finally {
    t.mock.timers.reset();
  }
});

test("a deferred restart waits while the screen is watched or controlled", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  seedSpace(main, ACME);
  pair(main.home, ACME, "p-acme", path.join(main.home, "workspaces", "acme"));
  run(main, ACME);
  await publish(spawned.children[0], "connected");
  const restart = () =>
    main.ctx.restartControllerDaemon(main.ctx.computerController(ACME), { deferIfBusy: true });

  await publish(spawned.children[0], "screen", {
    change: "control_changed",
    viewers: 1,
    controlled: false,
  });
  assert.equal(controllerState(main, ACME, "status"), "Being watched remotely");
  restart();
  assert.equal(controllerState(main, ACME, "pendingRestart"), true);
  assert.equal(controllerState(main, ACME, "restartRequested"), false);
  await publish(spawned.children[0], "screen", {
    change: "control_changed",
    viewers: 0,
    controlled: false,
  });
  assert.equal(controllerState(main, ACME, "status"), "Online");
  await until(
    () => controllerState(main, ACME, "restartRequested") === true,
    "returning online flushes the restart after viewing ends",
  );
  assert.equal(controllerState(main, ACME, "pendingRestart"), false);
  spawned.children[0].emit("close", 0, null);
  await waitSpawned(spawned, 2, "the watched Space's daemon restarts");

  await publish(spawned.children[1], "connected");
  await publish(spawned.children[1], "screen", {
    change: "control_changed",
    viewers: 0,
    controlled: true,
  });
  assert.equal(controllerState(main, ACME, "status"), "Controlled remotely");
  restart();
  assert.equal(controllerState(main, ACME, "pendingRestart"), true);
  await publish(spawned.children[1], "screen", {
    change: "control_changed",
    viewers: 0,
    controlled: false,
  });
  assert.equal(controllerState(main, ACME, "status"), "Online");
  await until(
    () => controllerState(main, ACME, "restartRequested") === true,
    "returning online flushes the restart after control ends",
  );
  spawned.children[1].emit("close", 0, null);
  await waitSpawned(spawned, 3, "the controlled Space's daemon restarts");
});

test("stopping or rejecting a controller clears a deferred restart", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  seedSpace(main, ACME);
  pair(main.home, ACME, "p-acme", path.join(main.home, "workspaces", "acme"));
  run(main, ACME);
  await publish(spawned.children[0], "connected");
  const defer = () =>
    main.ctx.restartControllerDaemon(main.ctx.computerController(ACME), { deferIfBusy: true });

  await publishAction(spawned.children[0], computerId("p-acme"), "running", "started");
  defer();
  assert.equal(controllerState(main, ACME, "pendingRestart"), true);
  const stopping = main.ctx.stopController(main.ctx.computerController(ACME));
  assert.equal(controllerState(main, ACME, "pendingRestart"), false);
  spawned.children[0].emit("close", 0, null);
  await stopping;
  assert.equal(controllerState(main, ACME, "activeActions"), 0);
  assert.equal(controllerState(main, ACME, "activity"), undefined);

  run(main, ACME);
  await waitSpawned(spawned, 2, "a new daemon starts");
  await publish(spawned.children[1], "connected");
  await publishAction(spawned.children[1], computerId("p-acme"), "running", "started");
  defer();
  assert.equal(controllerState(main, ACME, "pendingRestart"), true);
  await publishConnectFailure(spawned.children[1], "credential");
  assert.equal(controllerState(main, ACME, "credentialRejected"), true);
  assert.equal(controllerState(main, ACME, "pendingRestart"), false);
  assert.equal(controllerState(main, ACME, "restartRequested"), false);
});

test("a new daemon clears a dormant deferred restart", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  main.ctx.COMPUTER_RESTART_BASE_MS = 5;
  main.ctx.COMPUTER_RESTART_MAX_MS = 20;
  seedSpace(main, ACME);
  pair(main.home, ACME, "p-acme", path.join(main.home, "workspaces", "acme"));
  run(main, ACME);
  await publish(spawned.children[0], "connected");

  await publishAction(spawned.children[0], computerId("p-acme"), "running", "started");
  main.ctx.restartControllerDaemon(main.ctx.computerController(ACME), { deferIfBusy: true });
  assert.equal(controllerState(main, ACME, "pendingRestart"), true);

  spawned.children[0].emit("close", 0, null);
  await waitSpawned(spawned, 2, "the crashed daemon comes back on its own backoff");
  await until(
    () => controllerState(main, ACME, "pendingRestart") === false,
    "the new daemon advertises the new environment and clears the pending restart",
  );
});

test("a repeated Offline report clears remote work and refreshes the menu", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  seedSpace(main, ACME);
  pair(main.home, ACME, "p-acme", path.join(main.home, "workspaces", "acme"));
  run(main, ACME);
  await publish(spawned.children[0], "connected");
  let menuRefreshes = 0;
  const installMenu = main.ctx.installMenu;
  main.ctx.installMenu = () => {
    menuRefreshes += 1;
    installMenu();
  };

  await publish(spawned.children[0], "disconnected");
  assert.equal(controllerState(main, ACME, "status"), "Offline");
  await publishAction(spawned.children[0], computerId("p-acme"), "running", "started");
  assert.equal(controllerState(main, ACME, "activeActions"), 1);
  assert.notEqual(controllerState(main, ACME, "activity"), undefined);
  assert.equal(main.ctx.controllerInUse(main.ctx.computerController(ACME)), true);

  menuRefreshes = 0;
  await publish(spawned.children[0], "disconnected");
  assert.equal(controllerState(main, ACME, "status"), "Offline");
  assert.equal(controllerState(main, ACME, "activeActions"), 0);
  assert.equal(controllerState(main, ACME, "activity"), undefined);
  assert.equal(main.ctx.controllerInUse(main.ctx.computerController(ACME)), false);
  assert.equal(menuRefreshes, 1, "clearing a late Action refreshes the menu");
});

test("a cancelled Action's pending restart lets the next Action start first", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  seedSpace(main, ACME);
  pair(main.home, ACME, "p-acme", path.join(main.home, "workspaces", "acme"));
  run(main, ACME);
  await publish(spawned.children[0], "connected");
  main.ctx.REMOTE_ACTION_ACTIVE_MS = 10;
  const bot = computerId("p-acme");
  const actionLine = (fields) =>
    `${JSON.stringify({
      event: "action",
      bot_id: bot,
      ...fields,
    })}\n`;

  await publishAction(spawned.children[0], bot, "running", "started");
  main.ctx.restartControllerDaemon(main.ctx.computerController(ACME), { deferIfBusy: true });
  assert.equal(controllerState(main, ACME, "pendingRestart"), true);

  // One daemon line cancels the Action and the next line starts another in
  // the same turn: the pending restart must not stop the daemon underneath it.
  spawned.children[0].stdout.write(
    actionLine({ phase: "cancelled", status: "cancelled" }) +
      actionLine({ phase: "started", status: "running" }),
  );
  await flush();
  await flush();

  assert.equal(controllerState(main, ACME, "activeActions"), 1);
  assert.equal(controllerState(main, ACME, "pendingRestart"), true);
  assert.equal(controllerState(main, ACME, "restartRequested"), false);
  assert.equal(
    controllerState(main, ACME, "daemon"),
    spawned.children[0],
    "the next Action keeps its daemon",
  );

  await publishAction(spawned.children[0], bot, "success", "finished");
  assert.equal(controllerState(main, ACME, "activeActions"), 0);
  await until(
    () => controllerState(main, ACME, "restartRequested") === true,
    "the restart waits for the next Action to finish",
  );
  spawned.children[0].emit("close", 0, null);
  await waitSpawned(spawned, 2, "the daemon restarts after the new Action finishes");
});

test("an Online report does not bypass a cancelled Action's idle restart window", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  seedSpace(main, ACME);
  pair(main.home, ACME, "p-acme", path.join(main.home, "workspaces", "acme"));
  run(main, ACME);
  await publish(spawned.children[0], "connected");
  main.ctx.REMOTE_ACTION_ACTIVE_MS = 100;
  const bot = computerId("p-acme");
  const line = (fields) => `${JSON.stringify(fields)}\n`;

  await publishAction(spawned.children[0], bot, "running", "started");
  main.ctx.restartControllerDaemon(main.ctx.computerController(ACME), { deferIfBusy: true });
  assert.equal(controllerState(main, ACME, "pendingRestart"), true);

  // The daemon cancels the Action and reports the screen back to Online in the
  // same turn: the idle window must still guard the following Action.
  spawned.children[0].stdout.write(
    line({
      event: "action",
      phase: "cancelled",
      bot_id: bot,
      status: "cancelled",
    }) +
      line({
        event: "screen",
        change: "control_changed",
        viewers: 0,
        controlled: false,
      }),
  );
  await flush();
  await flush();

  assert.equal(controllerState(main, ACME, "activeActions"), 0);
  assert.equal(controllerState(main, ACME, "status"), "Online");
  assert.equal(controllerState(main, ACME, "pendingRestart"), true);
  assert.equal(controllerState(main, ACME, "restartRequested"), false);
  assert.notEqual(controllerState(main, ACME, "idleRestartTimer"), undefined);
  assert.equal(controllerState(main, ACME, "daemon"), spawned.children[0]);
  assert.equal(spawned.calls.length, 1);

  await until(
    () => controllerState(main, ACME, "restartRequested") === true,
    "the idle window still restarts the daemon after the Online report",
  );
  assert.equal(controllerState(main, ACME, "pendingRestart"), false);
  assert.equal(controllerState(main, ACME, "idleRestartTimer"), undefined);
  spawned.children[0].emit("close", 0, null);
  await waitSpawned(spawned, 2, "the replacement daemon starts");
});

test("a newly paired daemon that exits before connecting emits failed and later recovers on connected", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const computer = "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a88";
  const main = createControllerShell(t, {
    childProcess: { spawn: spawned.spawn },
    dialogResponse: 1,
    fetch: async (url) => {
      if (url.endsWith("/api/computers/pair")) {
        return new Response(
          JSON.stringify({
            device: Buffer.alloc(16, 7).toString("base64url"),
            code: "ABCD4242",
            expires_in: 60,
            interval: 1,
          }),
          { status: 200 },
        );
      }
      return new Response(JSON.stringify({ state: "approved", computer }), { status: 200 });
    },
  });
  main.ctx.COMPUTER_RESTART_BASE_MS = 20;
  main.ctx.COMPUTER_RESTART_MAX_MS = 20;
  const acme = seedSpace(main, ACME);
  registerIpc(main);

  const result = await main.ipc.get("desktop:local-computer-connect")(fromSender(acme.webContents));
  assert.equal(result.ok, true, JSON.stringify(result));
  await waitSpawned(spawned, 1, "pairing started the first daemon");

  const states = () =>
    acme.sent
      .filter(([event]) => event === "desktop:local-computer-state")
      .map(([, payload]) => payload?.phase);
  assert.ok(states().includes("paired"), "paired state emitted to the Space view");

  // The newly paired daemon exits before connecting: the Space view must hear
  // `failed` synchronously instead of staying stuck on "Connecting…".
  spawned.children[0].emit("close", 1, null);
  const failed = acme.sent.find(
    ([event, payload]) => event === "desktop:local-computer-state" && payload?.phase === "failed",
  );
  assert.ok(failed, "connect failure emitted to the Space view");
  assert.equal(failed[1].message, "This computer could not connect to the Space.");
  assert.equal(
    controllerState(main, ACME, "lastFailure"),
    "This computer could not connect to the Space.",
  );

  // The bounded background restart brings the daemon up and connects.
  await waitSpawned(spawned, 2, "the failed daemon restarted in the background");
  await publish(spawned.children[1], "connected");
  await until(() => states().includes("connected"), "subsequent connect emitted to the Space view");
});

test("rekeyController and settleEntry move a Space's controller and resident entry to its settled key", async (t) => {
  const main = createControllerShell(t);
  const oldKey = "http://acme-old.example:7337";
  const nextKey = "https://acme-settled.example";
  const nextUrl = `${nextKey}/`;
  const { entry } = seedSpace(main, oldKey);
  const controller = main.ctx.computerController(oldKey);

  assert.equal(main.ctx.rekeyController("https://absent.example", nextKey), null);

  main.ctx.settleEntry(entry, nextUrl);

  assert.equal(main.ctx.computerControllers.has(oldKey), false);
  assert.equal(main.ctx.computerControllers.get(nextKey), controller);
  assert.equal(controller.key, nextKey);
  assert.equal(main.ctx.spaces.has(oldKey), false);
  assert.equal(main.ctx.spaces.get(nextKey), entry);
  assert.equal(entry.key, nextKey);
  assert.equal(entry.url, nextUrl);
});

test("a ready Space update and a hidden auto-install failure never pop a focus-stealing dialog", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  seedSpace(main, ACME);
  pair(main.home, ACME, "p-acme", path.join(main.home, "workspaces", "acme"));
  run(main, ACME);
  await waitSpawned(spawned, 1, "the daemon started");
  const child = spawned.children[0];
  await publish(child, "connected");

  const dialogs = [];
  let shown = 0;
  main.ctx.showMessageDialog = (options) => {
    dialogs.push(options);
    return Promise.resolve({ response: 0 });
  };
  main.ctx.showMainWindow = () => {
    shown += 1;
  };
  main.ctx.mainWindow = { isDestroyed: () => false, isVisible: () => true };
  const handoff = {
    event: "desktop_update",
    space_key: ACME,
    computer_id: computerId("p-acme"),
    space_url: ACME,
    request_id: "u-ready",
    target_version: "2027.1.1",
    target_build_id: null,
    manifest_path: "/api/computer/update/manifest",
    expected_sha256: "ab".repeat(32),
    desktop_feed_ticket: "ticket-ready",
    auto_install: true,
  };
  main.ctx.desktopUpdater = {
    getState: () => ({ status: "idle", currentVersion: "0.0.0", progress: 0 }),
    subscribe: () => () => {},
    applySpaceUpdate: async () => ({
      ok: false,
      status: "ready",
      reason: "permission",
      message:
        "Installation directory requires administrator permission; click Restart to Update on this computer.",
    }),
  };
  child.stdout.write(`${JSON.stringify(handoff)}\n`);
  await until(
    () => main.logLines.some((line) => line.includes("the Space-triggered update did not finish:")),
    "the legitimate ready stop is logged",
  );
  await flush();
  assert.equal(dialogs.length, 0, "a legitimate ready stop never shows an error dialog");
  assert.equal(shown, 0, "a legitimate ready stop never raises the main window");

  // A hidden auto-install reports its failure to the Space instead of stealing
  // focus with a modal dialog on an unattended computer.
  main.ctx.mainWindow = { isDestroyed: () => false, isVisible: () => false };
  main.ctx.desktopUpdater = {
    getState: () => ({ status: "idle", currentVersion: "0.0.0", progress: 0 }),
    subscribe: () => () => {},
    applySpaceUpdate: async () => ({ ok: false, reason: "download-failed", error: "network down" }),
  };
  const before = main.logLines.filter((line) => line.includes("did not finish:")).length;
  child.stdout.write(`${JSON.stringify({ ...handoff, request_id: "u-hidden" })}\n`);
  await until(
    () => main.logLines.filter((line) => line.includes("did not finish:")).length > before,
    "the hidden auto-install failure is logged",
  );
  await flush();
  assert.equal(dialogs.length, 0);
  assert.equal(shown, 0);
});

test("a missing or throwing updater reports failed progress to an auto-install daemon", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  seedSpace(main, ACME);
  pair(main.home, ACME, "p-acme", path.join(main.home, "workspaces", "acme"));
  run(main, ACME);
  await waitSpawned(spawned, 1, "the daemon started");
  const child = spawned.children[0];
  const stdin = [];
  child.stdin.on("data", (chunk) => stdin.push(String(chunk)));
  await publish(child, "connected");

  const handoff = {
    event: "desktop_update",
    space_key: ACME,
    computer_id: computerId("p-acme"),
    space_url: ACME,
    request_id: "u-missing",
    target_version: "2027.1.1",
    target_build_id: null,
    manifest_path: "/api/computer/update/manifest",
    expected_sha256: "ab".repeat(32),
    desktop_feed_ticket: "ticket-missing",
    auto_install: true,
  };
  main.ctx.desktopUpdater = {
    getState: () => ({ status: "idle", currentVersion: "0.0.0", progress: 0 }),
    subscribe: () => () => {},
  };
  child.stdout.write(`${JSON.stringify(handoff)}\n`);
  await until(
    () => stdin.join("").includes('"request_id":"u-missing"'),
    "the missing updater reports failure progress",
  );
  assert.deepEqual(
    stdin
      .join("")
      .trim()
      .split("\n")
      .map((line) => JSON.parse(line)),
    [
      // Connecting a paired Space turns the keep-awake tier active, so the
      // shell tells the live daemon its current power facts first.
      {
        event: "desktop_power",
        keep_awake: true,
        prevent_auto_lock: false,
      },
      {
        event: "desktop_update_progress",
        request_id: "u-missing",
        stage: "failed",
        progress_pct: null,
        message: "The Desktop updater is unavailable.",
      },
    ],
  );

  main.ctx.desktopUpdater = {
    getState: () => ({ status: "idle", currentVersion: "0.0.0", progress: 0 }),
    subscribe: () => () => {},
    applySpaceUpdate: async () => {
      throw new Error("boom");
    },
  };
  child.stdout.write(`${JSON.stringify({ ...handoff, request_id: "u-throw" })}\n`);
  await until(
    () => stdin.join("").includes('"request_id":"u-throw"'),
    "a throwing updater reports failure progress",
  );
  assert.deepEqual(
    stdin
      .join("")
      .trim()
      .split("\n")
      .map((line) => JSON.parse(line))
      .at(-1),
    {
      event: "desktop_update_progress",
      request_id: "u-throw",
      stage: "failed",
      progress_pct: null,
      message: "boom",
    },
  );
});

test("a released daemon cancels pending update acknowledgements and rejects new waits", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  seedSpace(main, ACME);
  pair(main.home, ACME, "p-acme", path.join(main.home, "workspaces", "acme"));
  run(main, ACME);
  await waitSpawned(spawned, 1, "the daemon started");
  const child = spawned.children[0];
  await publish(child, "connected");
  let hooks;
  main.ctx.desktopUpdater = {
    getState: () => ({ status: "idle", currentVersion: "0.0.0", progress: 0 }),
    subscribe: () => () => {},
    applySpaceUpdate: async (_request, updateHooks) => {
      hooks = updateHooks;
      return { ok: true };
    },
  };
  child.stdout.write(
    `${JSON.stringify({
      event: "desktop_update",
      space_key: ACME,
      computer_id: computerId("p-acme"),
      space_url: ACME,
      request_id: "u-ack",
      target_version: "2027.1.1",
      target_build_id: null,
      manifest_path: "/api/computer/update/manifest",
      expected_sha256: "ab".repeat(32),
      desktop_feed_ticket: "ticket-ack",
      auto_install: true,
    })}\n`,
  );
  await until(() => hooks !== undefined, "the updater receives the request");
  const pending = hooks.waitForDesktopUpdateAck("never-acked", 5000);
  main.ctx.quitting = true;
  child.emit("close", 0, null);
  const started = Date.now();
  assert.equal(await pending, false);
  assert.ok(Date.now() - started < 1000, "a released daemon ends the wait immediately");
  const secondStarted = Date.now();
  assert.equal(await hooks.waitForDesktopUpdateAck("after-close", 5000), false);
  assert.ok(Date.now() - secondStarted < 1000, "a replaced daemon short-circuits new waits");
});

test("managed daemons receive the active desktop power tiers in their launch environment", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  seedSpace(main, ACME);
  pair(main.home, ACME, "p-acme", path.join(main.home, "workspaces", "acme"));
  main.ctx.model = selection.setDesktopPower(
    selection.withRemoteAccess(selection.emptyModel(), {
      enabled: true,
      port: 7443,
      preventSleep: true,
    }),
    { preventAutoLock: true },
  );
  main.ctx.server = {};
  main.ctx.updateDesktopPower();
  run(main, ACME);
  await waitSpawned(spawned, 1, "the daemon starts with both power tiers active");
  const env = spawned.calls[0].options.env;
  assert.equal(env.NEHA_DESKTOP_KEEP_AWAKE, "1");
  assert.equal(env.NEHA_DESKTOP_PREVENT_AUTO_LOCK, "1");
});

test("managed daemons receive the automatic-update preference from the updater", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  seedSpace(main, ACME);
  pair(main.home, ACME, "p-acme", path.join(main.home, "workspaces", "acme"));
  main.ctx.desktopUpdater = { getState: () => ({ autoInstall: true }) };
  run(main, ACME);
  await waitSpawned(spawned, 1, "the daemon starts with automatic updates on");
  assert.equal(spawned.calls[0].options.env.NEHA_DESKTOP_AUTO_INSTALL, "1");
});

test("a window hidden or destroyed during a Space update failure never pops a dialog", async (t) => {
  const spawned = fakeSpawn();
  closeAll(t, spawned);
  const main = createControllerShell(t, { childProcess: { spawn: spawned.spawn } });
  seedSpace(main, ACME);
  pair(main.home, ACME, "p-acme", path.join(main.home, "workspaces", "acme"));
  run(main, ACME);
  await waitSpawned(spawned, 1, "the daemon started");
  const child = spawned.children[0];
  await publish(child, "connected");

  const dialogs = [];
  main.ctx.showMessageDialog = (options) => {
    dialogs.push(options);
    return Promise.resolve({ response: 0 });
  };
  main.ctx.showMainWindow = () => {};
  main.ctx.mainWindow = { isDestroyed: () => false, isVisible: () => true };
  let resolveUpdate;
  main.ctx.desktopUpdater = {
    getState: () => ({ status: "idle", currentVersion: "0.0.0", progress: 0 }),
    subscribe: () => () => {},
    applySpaceUpdate: () =>
      new Promise((resolve) => {
        resolveUpdate = resolve;
      }),
  };
  child.stdout.write(
    `${JSON.stringify({
      event: "desktop_update",
      space_key: ACME,
      computer_id: computerId("p-acme"),
      space_url: ACME,
      request_id: "u-hidden-late",
      target_version: "2027.1.1",
      target_build_id: null,
      manifest_path: "/api/computer/update/manifest",
      expected_sha256: "ab".repeat(32),
      desktop_feed_ticket: "ticket-hidden-late",
      auto_install: true,
    })}\n`,
  );
  await until(() => resolveUpdate !== undefined, "the updater receives the request");
  main.ctx.mainWindow = {
    isDestroyed: () => true,
    isVisible: () => {
      throw new Error("a destroyed window has no visibility");
    },
  };
  resolveUpdate({ ok: false, reason: "install-failed", error: "installer failed" });
  await until(
    () => main.logLines.some((line) => line.includes("the Space-triggered update did not finish:")),
    "the late failure is logged",
  );
  await flush();
  assert.equal(dialogs.length, 0, "a destroyed window never steals focus for a modal error");
});
