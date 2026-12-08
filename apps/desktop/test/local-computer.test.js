const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { test } = require("node:test");
const { EventEmitter, once } = require("node:events");
const childProcess = require("node:child_process");
const vm = require("node:vm");

const {
  applyPairing,
  localComputerId,
  migratePairing,
  migrationCandidate,
  pathsOverlap,
  pollRemotePairing,
  randomSecret,
  readPairings,
  refreshPairing,
  removePairing,
  startRemotePairing,
  stopComputerDaemon,
  workspaceSlug,
} = require("../src/local-computer");

const FAKE_CLI = path.join(__dirname, "support", "fake-neha.js");

function fixture(t, body) {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "neha-local-computer-"));
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const file = path.join(home, "computer.json");
  fs.writeFileSync(file, typeof body === "string" ? body : JSON.stringify(body));
  return file;
}

test("returns only the paired Computer id for the matching Local Space", (t) => {
  const file = fixture(t, {
    space_url: "http://127.0.0.1:7337",
    computer: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b",
    token: "never expose this",
    workspace: "/work",
  });
  assert.equal(localComputerId(file, "http://127.0.0.1:7337"), "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b");
});

test("does not hand a Local Space another pairing's Computer id", (t) => {
  const file = fixture(t, {
    space_url: "http://127.0.0.1:7337",
    computer: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b",
    token: "never expose this",
  });
  assert.equal(localComputerId(file, "http://127.0.0.1:7444"), null);
});

test("reads the version 2 pairing table and matches a local Space across ports", (t) => {
  const file = fixture(t, {
    version: 2,
    spaces: [
      {
        space_key: "https://other.example.com",
        space_url: "https://other.example.com",
        computer: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5c",
        token: "never expose this",
        workspace: "/work/other",
      },
      {
        space_key: "http://neha-0123456789abcdef.localhost",
        space_url: "http://neha-0123456789abcdef.localhost:7337",
        computer: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5d",
        token: "never expose this",
        workspace: "/work/local",
      },
    ],
  });

  assert.equal(localComputerId(file, "http://neha-0123456789abcdef.localhost:7337"), "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5d");
  // A restarted Local Space on another random port still names the same key.
  assert.equal(localComputerId(file, "http://neha-0123456789abcdef.localhost:7444"), "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5d");
  assert.equal(localComputerId(file, "http://neha-0123456789abcdef.localhost"), "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5d");
  assert.equal(localComputerId(file, "https://other.example.com"), "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5c");
  assert.equal(localComputerId(file, "https://missing.example.com"), null);
});

test("a hand-made local hostname keeps its port in the version 2 table", (t) => {
  const file = fixture(t, {
    version: 2,
    spaces: [
      {
        space_key: "http://neha-dev.localhost:7000",
        space_url: "http://neha-dev.localhost:7000",
        computer: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5e",
        token: "never expose this",
        workspace: "/work/dev",
      },
    ],
  });

  assert.equal(localComputerId(file, "http://neha-dev.localhost:7000"), "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5e");
  assert.equal(localComputerId(file, "http://neha-dev.localhost:7001"), null);
});

test("skips a version 2 entry whose key and URL disagree", (t) => {
  const file = fixture(t, {
    version: 2,
    spaces: [
      {
        space_key: "https://a.example.com",
        space_url: "https://b.example.com",
        computer: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a60",
        token: "never expose this",
        workspace: "/work/other",
      },
    ],
  });

  assert.equal(localComputerId(file, "https://a.example.com"), null);
  assert.equal(localComputerId(file, "https://b.example.com"), null);
});

test("skips a version 2 entry whose URL is not a pure origin", (t) => {
  for (const space_url of [
    "https://a.example.com/path",
    "https://a.example.com?query",
    "https://a.example.com#fragment",
    "https://user:secret@a.example.com",
  ]) {
    const file = fixture(t, {
      version: 2,
      spaces: [
        {
          space_key: "https://a.example.com",
          space_url,
          computer: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a60",
          token: "never expose this",
          workspace: "/work/other",
        },
      ],
    });
    assert.equal(localComputerId(file, "https://a.example.com"), null, space_url);
  }
  // A trailing slash is the origin form and still matches.
  const file = fixture(t, {
    version: 2,
    spaces: [
      {
        space_key: "https://a.example.com",
        space_url: "https://a.example.com/",
        computer: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a60",
        token: "never expose this",
        workspace: "/work/other",
      },
    ],
  });
  assert.equal(localComputerId(file, "https://a.example.com"), "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a60");
});

test("matches a version 2 local Space across port and letter case", (t) => {
  const file = fixture(t, {
    version: 2,
    spaces: [
      {
        space_key: "http://neha-0123456789abcdef.localhost",
        space_url: "HTTP://NEHA-0123456789ABCDEF.LOCALHOST:7337",
        computer: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5d",
        token: "never expose this",
        workspace: "/work/local",
      },
    ],
  });

  assert.equal(localComputerId(file, "http://neha-0123456789abcdef.localhost:7444"), "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5d");
  assert.equal(localComputerId(file, "http://neha-0123456789abcdef.localhost:7444/"), "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5d");
  assert.equal(localComputerId(file, "http://neha-0123456789abcdef.localhost/path"), null);
});

test("matches the CLI's origin rules for version, scheme, and empty query", (t) => {
  const v2 = (space_url, space_key = "https://a.example.com") => ({
    version: 2,
    spaces: [{ space_key, space_url, computer: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a62", token: "never expose this", workspace: "/w" }],
  });

  // Ranked as the Rust reader ranks them: an unknown version is refused
  // whole, not read as a version 2 fixture.
  const versionThree = fixture(t, { version: 3, spaces: v2("https://a.example.com").spaces });
  assert.equal(localComputerId(versionThree, "https://a.example.com"), null);

  for (const space_url of [
    "https://a.example.com?",
    "https://a.example.com#",
    "ftp://a.example.com",
    "http://a.example.com",
  ]) {
    const file = fixture(t, v2(space_url));
    assert.equal(localComputerId(file, "https://a.example.com"), null, space_url);
  }
  // The same rejected values as the query target find nothing either.
  for (const query of ["https://a.example.com?", "https://a.example.com#", "ftp://a.example.com", "http://a.example.com"]) {
    const file = fixture(t, v2("https://a.example.com"));
    assert.equal(localComputerId(file, query), null, query);
  }
  // Uppercase host and a trailing slash are the same origin as the CLI's key.
  const upper = fixture(t, v2("HTTPS://A.EXAMPLE.COM", "https://a.example.com"));
  assert.equal(localComputerId(upper, "https://a.example.com"), "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a62");
  const slash = fixture(t, v2("https://a.example.com/"));
  assert.equal(localComputerId(slash, "https://a.example.com"), "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a62");
});

test("returns null for a missing or unreadable pairing", (t) => {
  assert.equal(localComputerId(path.join(os.tmpdir(), "missing-computer.json"), "http://127.0.0.1:7337"), null);
  const file = fixture(t, "not json");
  assert.equal(localComputerId(file, "http://127.0.0.1:7337"), null);
});

test("a version 1 pairing reads across a port change and keeps its Workspace", (t) => {
  const file = fixture(t, {
    space_url: "http://neha-0123456789abcdef.localhost:7337",
    computer: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b",
    token: "secret",
    workspace: "/old/workspace",
  });
  assert.equal(
    localComputerId(file, "http://neha-0123456789abcdef.localhost:7666"),
    "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b",
  );
  const saved = readPairings(file);
  assert.equal(saved.version, 2);
  assert.equal(saved.spaces[0].space_key, "http://neha-0123456789abcdef.localhost");
  assert.equal(saved.spaces[0].workspace, "/old/workspace");
});

test("the CLI writes one target record and keeps its sibling", async (t) => {
  const file = fixture(t, {
    version: 2,
    spaces: [{
      space_key: "https://acme.example.com",
      space_url: "https://acme.example.com",
      computer: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b",
      token: "one",
      workspace: "/work/one",
    }],
  });
  await applyPairing(FAKE_CLI, path.dirname(file), {
    space_key: "https://studio.example.com",
    space_url: "https://studio.example.com",
    computer: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a61",
    token: "two",
    workspace: "/work/two",
  });
  const saved = readPairings(file);
  assert.deepEqual(saved.spaces.map((space) => space.space_key), [
    "https://acme.example.com",
    "https://studio.example.com",
  ]);
  if (process.platform !== "win32") {
    assert.equal(fs.statSync(file).mode & 0o777, 0o600);
  }
  assert.equal(await removePairing(FAKE_CLI, path.dirname(file), "https://studio.example.com"), true);
  assert.deepEqual(readPairings(file).spaces.map((space) => space.space_key), [
    "https://acme.example.com",
  ]);
});

test("a corrupt or missing-token table is refused instead of rewritten", async (t) => {
  const corrupt = fixture(t, "{ not json");
  await assert.rejects(applyPairing(FAKE_CLI, path.dirname(corrupt), {
    space_key: "https://acme.example.com",
    space_url: "https://acme.example.com",
    computer: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b",
    token: "secret",
    workspace: "/work",
  }));
  assert.equal(fs.readFileSync(corrupt, "utf8"), "{ not json");

  const missing = fixture(t, {
    version: 2,
    spaces: [{
      space_key: "https://acme.example.com",
      space_url: "https://acme.example.com",
      computer: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b",
      workspace: "/work",
    }],
  });
  assert.throws(() => readPairings(missing), /unusable pairing/);
  assert.equal(localComputerId(missing, "https://acme.example.com"), null);
});

test("refreshing a Local Space pairing updates only that record", async (t) => {
  const file = fixture(t, {
    version: 2,
    spaces: [
      {
        space_key: "http://neha-0123456789abcdef.localhost",
        space_url: "http://neha-0123456789abcdef.localhost:7337",
        computer: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b",
        token: "one",
        workspace: "/work/one",
      },
      {
        space_key: "https://acme.example.com",
        space_url: "https://acme.example.com",
        computer: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a61",
        token: "two",
        workspace: "/work/two",
      },
    ],
  });
  await refreshPairing(
    FAKE_CLI,
    path.dirname(file),
    "http://neha-0123456789abcdef.localhost",
    "http://neha-0123456789abcdef.localhost:7555",
  );
  const saved = readPairings(file);
  assert.equal(saved.spaces[0].space_url, "http://neha-0123456789abcdef.localhost:7555");
  assert.equal(saved.spaces[0].token, "one");
  assert.equal(saved.spaces[1].space_url, "https://acme.example.com");
  assert.equal(saved.spaces[1].token, "two");
});

test("an old loopback pairing is a candidate once and migrates through the CLI", async (t) => {
  const file = fixture(t, {
    version: 2,
    spaces: [
      {
        space_url: "http://127.0.0.1:7337",
        computer: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5d",
        token: "secret",
        workspace: "/work/local",
      },
      {
        space_key: "https://acme.example.com",
        space_url: "https://acme.example.com",
        computer: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5f",
        token: "other",
        workspace: "/work/acme",
      },
    ],
  });
  const migration = migrationCandidate(
    file,
    "http://neha-0123456789abcdef.localhost:7444",
    "/work/local",
  );
  assert.equal(migration.fromKey, "http://127.0.0.1:7337");
  assert.equal(
    await migratePairing(FAKE_CLI, path.dirname(file), migration),
    true,
  );
  const saved = readPairings(file);
  assert.equal(saved.spaces[0].space_key, "http://neha-0123456789abcdef.localhost");
  assert.equal(saved.spaces[0].space_url, "http://neha-0123456789abcdef.localhost:7444");
  assert.equal(saved.spaces[0].token, "secret");
  assert.equal(saved.spaces[1].computer, "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5f");
  assert.equal(
    migrationCandidate(file, "http://neha-0123456789abcdef.localhost:7555", "/work/local"),
    null,
  );
});

test("bad types, parent paths, and symlinked Workspaces are refused", (t) => {
  const valid = {
    space_key: "https://acme.example.com",
    space_url: "https://acme.example.com",
    computer: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b",
    token: "secret",
    workspace: "/work",
  };
  for (const changes of [
    { token: "" },
    { token: 7 },
    { computer: "p1" },
    { computer: 7 },
    { workspace: "work" },
    { workspace: "/work/../etc" },
  ]) {
    const file = fixture(t, { version: 2, spaces: [{ ...valid, ...changes }] });
    assert.throws(() => readPairings(file), /unusable pairing/, JSON.stringify(changes));
    assert.equal(localComputerId(file, "https://acme.example.com"), null);
  }
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "neha-symlink-"));
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const file = path.join(home, "computer.json");
  fs.mkdirSync(path.join(home, "config-target"));
  fs.symlinkSync(home, path.join(home, "linked"));
  fs.writeFileSync(file, JSON.stringify({
    version: 2,
    spaces: [{ ...valid, workspace: path.join(home, "linked") }],
  }));
  assert.throws(() => readPairings(file), /overlaps/);
});

test("Workspace roots stay disjoint by path segment", () => {
  assert.equal(pathsOverlap("/home/me/workspace", "/home/me/workspaces/a"), false);
  assert.equal(pathsOverlap("/home/me/workspaces", "/home/me/workspaces/a"), true);
  assert.equal(pathsOverlap("/home/me/workspaces/a", "/home/me/workspaces/a/b"), true);
  assert.equal(pathsOverlap("/home/me/workspaces/a", "/home/me/workspaces/ab"), false);
  assert.equal(workspaceSlug("https://acme.example.com"), workspaceSlug("https://acme.example.com"));
  assert.notEqual(workspaceSlug("https://acme.example.com"), workspaceSlug("https://other.example.com"));
});

test("the pairing protocol sends secrets in the body and never in a header", async () => {
  const requests = [];
  const fetchImpl = async (url, options) => {
    requests.push({ url, options });
    if (url.endsWith("/api/computers/pair")) {
      return new Response(JSON.stringify({
        device: Buffer.from([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]).toString("base64url"),
        code: "ABCD2345",
        expires_in: 900,
        interval: 2,
      }), { status: 200 });
    }
    return new Response(JSON.stringify({ state: "approved", computer: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b" }), { status: 200 });
  };
  const token = randomSecret();
  const pollSecret = randomSecret();
  assert.equal(token.length, 43);
  const started = await startRemotePairing("https://acme.example.com/", {
    machine: "pluto",
    workspace: "/work",
    token,
    pollSecret,
    fetchImpl,
  });
  assert.equal(started.code, "ABCD2345");
  assert.equal(requests[0].url, "https://acme.example.com/api/computers/pair");
  assert.equal(requests[0].options.headers.authorization, undefined);
  const body = JSON.parse(requests[0].options.body);
  assert.equal(body.token, token);
  assert.equal(body.poll_secret, pollSecret);
  assert.equal(body.machine, "pluto");
  assert.equal(body.workspace, "/work");

  const approved = await pollRemotePairing("https://acme.example.com", started.device, pollSecret, { fetchImpl });
  assert.equal(approved.state, "approved");
  assert.equal(approved.computer, "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b");
  assert.equal(requests[1].options.headers.authorization, undefined);
  assert.equal(JSON.parse(requests[1].options.body).secret, pollSecret);
});

test("a poll that the Space forgot reports gone", async () => {
  const gone = await pollRemotePairing("https://acme.example.com", "A".repeat(22), randomSecret(), {
    fetchImpl: async () => new Response("{}", { status: 404 }),
  });
  assert.deepEqual(gone, { state: "gone" });
});

test("the native menu follows the daemon and Stop closes every viewer", { timeout: 5000 }, async (t) => {
  const updates = new EventEmitter();
  let menu;
  let daemon;
  const electron = {
    app: { requestSingleInstanceLock: () => false, quit() {}, getPath: os.tmpdir },
    protocol: { registerSchemesAsPrivileged() {} },
    Menu: { buildFromTemplate: value => value, setApplicationMenu(template) {
      menu = template.find(item => item.label === "Local Computer").submenu;
      updates.emit("menu");
    } },
    // No window, view or tray API: reporting activity needs only the native menu.
  };
  const src = path.join(__dirname, "../src");
  const context = vm.createContext({
    __dirname: src, console: { error() {} }, setTimeout, clearTimeout,
    process: { env: { NEHA_LOG: "off", NEHA_LOG_FORMAT: "text" }, platform: process.platform,
      stdout: { write() {} }, stderr: { write() {} } },
    require(name) {
      if (name === "electron") return electron;
      if (name === "./logs") return { redactText: String, configure: () => ({ info() {}, scope: () => ({ error() {} }) }) };
      if (name === "node:child_process") return { ...childProcess, spawn(_binary, args, options) {
        assert.deepEqual([...args.slice(0, 2)], ["computer", "run"]);
        assert.equal(options.env.NEHA_LOG_FORMAT, "json");
        assert.match(options.env.NEHA_LOG, /neha::computer::status=debug/);
        assert.equal(options.env.NEHA_DESKTOP_STOP_ON_EOF, "1");
        assert.equal(options.stdio[0], "pipe");
        // A signal or forced exit cannot send the fixture's final release.
        // Each viewer must observe cleanup before its connection closes.
        const fixture = `process.stdin.pipe(process.stderr, { end: false });
          process.stdin.once("end", () => {
            for (const fd of [3, 4]) require("node:fs").writeSync(fd, "released");
          });`;
        daemon = childProcess.spawn(process.execPath, ["-e", fixture], {
          stdio: ["pipe", "pipe", "pipe", "pipe", "pipe"], windowsHide: true,
        });
        return daemon;
      } };
      return require(name.startsWith("./") ? path.join(src, name) : name);
    },
  });
  vm.runInContext(fs.readFileSync(path.join(src, "main.js"), "utf8"), context);
  vm.runInContext('runLocalComputer(computerController("local"), "http://127.0.0.1:7337")', context);
  t.after(() => { if (daemon.exitCode === null && daemon.signalCode === null) daemon.kill(); });
  assert.equal(menu[0].label, "Offline");
  const emit = async (event, fields, label) => {
    const next = once(updates, "menu");
    const line = JSON.stringify({ service: "neha-computer", target: "neha::computer::status", event, ...fields });
    daemon.stdin.write(line.slice(0, 12));
    daemon.stdin.write(line.slice(12) + "\n");
    await next;
    assert.equal(menu[0].label, label);
  };
  await emit("computer.connected", {}, "Online");
  await emit("computer.screen.opened", { viewers: 1, controlled: false }, "Being watched remotely");
  await emit("computer.control.changed", { viewers: 2, controlled: true }, "Controlled remotely");
  await emit("computer.control.changed", { viewers: 2, controlled: false }, "Being watched remotely");
  await emit("computer.disconnected", {}, "Offline");
  await emit("computer.connected", {}, "Online");
  await emit("computer.control.changed", { viewers: 2, controlled: true }, "Controlled remotely");
  const releases = daemon.stdio.slice(3).map(async pipe => {
    let message = "";
    for await (const chunk of pipe) message += chunk;
    return message;
  });
  const closed = once(daemon, "close");
  const stop = menu.find(item => item.label === "Stop Local Computer");
  assert.ok(stop.enabled);
  stop.click();
  assert.deepEqual(await Promise.all(releases), ["released", "released"]);
  assert.deepEqual(await closed, [0, null]);
  assert.equal(menu[0].label, "Offline");
  assert.equal(menu.find(item => item.label === "Stop Local Computer").enabled, false);
});

test("a stalled daemon is terminated on timeout or on a second Stop", { timeout: 5000 }, async t => {
  const unrelated = childProcess.spawn(process.execPath, ["-e", "setInterval(() => {}, 60000)"], {
    detached: process.platform !== "win32", stdio: "ignore", windowsHide: true,
  });
  t.after(() => unrelated.kill("SIGKILL"));
  for (const repeat of [false, true]) {
    const daemon = childProcess.spawn(process.execPath, ["-e", `
      process.on('SIGTERM', () => {});
      process.stdin.resume();
      const helper = require('node:child_process').spawn(process.execPath, ['-e', 'setInterval(() => {}, 60000)'], {
        detached: process.platform !== 'win32', stdio: ['ignore', process.stdout, 'ignore'], windowsHide: true,
      });
      process.send(helper.pid);
      process.stdin.on('end', () => process.send('still running'));
    `], { detached: process.platform !== "win32", stdio: ["pipe", "pipe", "ignore", "ipc"], windowsHide: true });
    t.after(() => { if (daemon.exitCode === null && daemon.signalCode === null) daemon.kill("SIGKILL"); });
    const [helper] = await once(daemon, "message");
    // The separate-group helper holds stdout open even if its daemon exits.
    // EOF proves that both have stopped, without relying on when init reaps zombies.
    const helperGone = once(daemon.stdout, "end");
    daemon.stdout.resume();
    t.after(() => { if (!daemon.stdout.readableEnded) process.kill(helper, "SIGKILL"); });
    const ignored = once(daemon, "message");
    const closed = once(daemon, "close");
    const stopped = stopComputerDaemon(daemon, { graceMs: repeat ? 60_000 : 100 });
    if (repeat) {
      assert.equal((await ignored)[0], "still running");
      if (process.platform !== "win32") {
        daemon.kill("SIGTERM");
        assert.equal(daemon.killed, true, "an ignored signal still sets killed");
      }
      await stopComputerDaemon(daemon, { force: true });
    }
    await stopped;
    await helperGone;
    const [code, signal] = await closed;
    assert.ok(signal === "SIGKILL" || (process.platform === "win32" && code !== 0));
    process.kill(unrelated.pid, 0);
  }
});
