const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { test } = require("node:test");
const { EventEmitter, once } = require("node:events");
const childProcess = require("node:child_process");
const vm = require("node:vm");

const {
  localComputerId,
  migrateLocalPairing,
  pathsOverlap,
  pollRemotePairing,
  randomSecret,
  readPairings,
  refreshPairingSpaceUrl,
  removePairing,
  startRemotePairing,
  stopComputerDaemon,
  upsertPairing,
  workspaceSlug,
} = require("../src/local-computer");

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
    computer: "p1",
    token: "never expose this",
    workspace: "/work",
  });
  assert.equal(localComputerId(file, "http://127.0.0.1:7337"), "p1");
});

test("does not hand a Local Space another pairing's Computer id", (t) => {
  const file = fixture(t, {
    space_url: "http://127.0.0.1:7337",
    computer: "p1",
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
        computer: "p-remote",
        token: "never expose this",
        workspace: "/work/other",
      },
      {
        space_key: "http://neha-0123456789abcdef.localhost",
        space_url: "http://neha-0123456789abcdef.localhost:7337",
        computer: "p-local",
        token: "never expose this",
        workspace: "/work/local",
      },
    ],
  });

  assert.equal(localComputerId(file, "http://neha-0123456789abcdef.localhost:7337"), "p-local");
  // A restarted Local Space on another random port still names the same key.
  assert.equal(localComputerId(file, "http://neha-0123456789abcdef.localhost:7444"), "p-local");
  assert.equal(localComputerId(file, "http://neha-0123456789abcdef.localhost"), "p-local");
  assert.equal(localComputerId(file, "https://other.example.com"), "p-remote");
  assert.equal(localComputerId(file, "https://missing.example.com"), null);
});

test("a hand-made local hostname keeps its port in the version 2 table", (t) => {
  const file = fixture(t, {
    version: 2,
    spaces: [
      {
        space_key: "http://neha-dev.localhost:7000",
        space_url: "http://neha-dev.localhost:7000",
        computer: "p-dev",
        token: "never expose this",
        workspace: "/work/dev",
      },
    ],
  });

  assert.equal(localComputerId(file, "http://neha-dev.localhost:7000"), "p-dev");
  assert.equal(localComputerId(file, "http://neha-dev.localhost:7001"), null);
});

test("skips a version 2 entry whose key and URL disagree", (t) => {
  const file = fixture(t, {
    version: 2,
    spaces: [
      {
        space_key: "https://a.example.com",
        space_url: "https://b.example.com",
        computer: "p-other",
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
          computer: "p-other",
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
        computer: "p-other",
        token: "never expose this",
        workspace: "/work/other",
      },
    ],
  });
  assert.equal(localComputerId(file, "https://a.example.com"), "p-other");
});

test("matches a version 2 local Space across port and letter case", (t) => {
  const file = fixture(t, {
    version: 2,
    spaces: [
      {
        space_key: "http://neha-0123456789abcdef.localhost",
        space_url: "HTTP://NEHA-0123456789ABCDEF.LOCALHOST:7337",
        computer: "p-local",
        token: "never expose this",
        workspace: "/work/local",
      },
    ],
  });

  assert.equal(localComputerId(file, "http://neha-0123456789abcdef.localhost:7444"), "p-local");
  assert.equal(localComputerId(file, "http://neha-0123456789abcdef.localhost:7444/"), "p-local");
  assert.equal(localComputerId(file, "http://neha-0123456789abcdef.localhost/path"), null);
});

test("matches the CLI's origin rules for version, scheme, and empty query", (t) => {
  const v2 = (space_url, space_key = "https://a.example.com") => ({
    version: 2,
    spaces: [{ space_key, space_url, computer: "fixture-id", token: "never expose this", workspace: "/w" }],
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
  assert.equal(localComputerId(upper, "https://a.example.com"), "fixture-id");
  const slash = fixture(t, v2("https://a.example.com/"));
  assert.equal(localComputerId(slash, "https://a.example.com"), "fixture-id");
});

test("returns null for a missing or unreadable pairing", (t) => {
  assert.equal(localComputerId(path.join(os.tmpdir(), "missing-computer.json"), "http://127.0.0.1:7337"), null);
  const file = fixture(t, "not json");
  assert.equal(localComputerId(file, "http://127.0.0.1:7337"), null);
});

test("a version 2 pairing matches a Local Space across its changing port", (t) => {
  const file = fixture(t, {
    version: 2,
    spaces: [
      {
        space_key: "http://neha-0123456789abcdef.localhost",
        space_url: "http://neha-0123456789abcdef.localhost:7337",
        computer: "p1",
        token: "never expose this",
        workspace: "/work/one",
      },
      {
        space_key: "https://acme.example.com",
        space_url: "https://acme.example.com",
        computer: "p2",
        token: "never expose this either",
        workspace: "/work/two",
      },
    ],
  });
  assert.equal(localComputerId(file, "http://neha-0123456789abcdef.localhost:7444"), "p1");
  assert.equal(localComputerId(file, "https://acme.example.com"), "p2");
  assert.equal(localComputerId(file, "http://neha-fedcba9876543210.localhost:7444"), null);
  assert.equal(localComputerId(file, "https://other.example.com"), null);
});

test("a version 1 pairing keeps working and upgrades without moving its Workspace", (t) => {
  const file = fixture(t, {
    space_url: "http://neha-0123456789abcdef.localhost:7337",
    computer: "p1",
    token: "secret",
    workspace: "/old/workspace",
  });
  assert.equal(localComputerId(file, "http://neha-0123456789abcdef.localhost:7666"), "p1");
  upsertPairing(file, {
    space_key: "https://acme.example.com",
    space_url: "https://acme.example.com",
    computer: "p2",
    token: "secret2",
    workspace: "/new/workspace",
  });
  const saved = readPairings(file);
  assert.equal(saved.version, 2);
  assert.equal(saved.spaces.length, 2);
  assert.equal(saved.spaces.find((entry) => entry.computer === "p1").workspace, "/old/workspace");
});

test("refreshing a Local Space pairing changes only its URL and keeps other Spaces", (t) => {
  const file = fixture(t, {
    version: 2,
    spaces: [
      {
        space_key: "http://neha-0123456789abcdef.localhost",
        space_url: "http://neha-0123456789abcdef.localhost:7337",
        computer: "p1",
        token: "one",
        workspace: "/work/one",
      },
      {
        space_key: "https://acme.example.com",
        space_url: "https://acme.example.com",
        computer: "p2",
        token: "two",
        workspace: "/work/two",
      },
    ],
  });
  const refreshed = refreshPairingSpaceUrl(file, "http://neha-0123456789abcdef.localhost:7555");
  assert.equal(refreshed.space_url, "http://neha-0123456789abcdef.localhost:7555");
  assert.equal(refreshed.computer, "p1");
  assert.equal(refreshed.token, "one");
  const saved = readPairings(file);
  assert.equal(saved.spaces[0].space_url, "http://neha-0123456789abcdef.localhost:7555");
  assert.equal(saved.spaces[1].space_url, "https://acme.example.com");
  assert.equal(saved.spaces[1].computer, "p2");
});

test("an old loopback Local Space pairing moves to the stable address once", (t) => {
  const file = fixture(t, {
    version: 2,
    spaces: [
      {
        space_url: "http://127.0.0.1:7337",
        computer: "p-local",
        token: "secret",
        workspace: "/work/local",
      },
      {
        space_key: "https://acme.example.com",
        space_url: "https://acme.example.com",
        computer: "p-acme",
        token: "other",
        workspace: "/work/acme",
      },
    ],
  });
  const migrated = migrateLocalPairing(
    file,
    "http://neha-0123456789abcdef.localhost:7444",
    "/work/local",
  );
  assert.equal(migrated.space_key, "http://neha-0123456789abcdef.localhost");
  assert.equal(migrated.space_url, "http://neha-0123456789abcdef.localhost:7444");
  assert.equal(migrated.computer, "p-local");
  assert.equal(migrated.token, "secret");
  const saved = readPairings(file);
  assert.equal(saved.spaces[0].space_url, "http://neha-0123456789abcdef.localhost:7444");
  assert.equal(saved.spaces[1].computer, "p-acme");
  assert.equal(
    migrateLocalPairing(file, "http://neha-0123456789abcdef.localhost:7555", "/work/local"),
    null,
    "a second start keeps the already migrated record",
  );
});

test("an old pairing for another Workspace is not moved", (t) => {
  const file = fixture(t, {
    space_url: "http://127.0.0.1:7337",
    computer: "p-local",
    token: "secret",
    workspace: "/work/other",
  });
  assert.equal(
    migrateLocalPairing(file, "http://neha-0123456789abcdef.localhost:7444", "/work/local"),
    null,
  );
  assert.equal(readPairings(file).spaces[0].space_url, "http://127.0.0.1:7337");
});

test("a pairing write is private and leaves a corrupt table untouched", (t) => {
  const file = fixture(t, "{ not json");
  assert.throws(() => upsertPairing(file, {
    space_key: "https://acme.example.com",
    space_url: "https://acme.example.com",
    computer: "p2",
    token: "secret",
    workspace: "/work",
  }));
  assert.equal(fs.readFileSync(file, "utf8"), "{ not json");
  assert.equal(fs.readdirSync(path.dirname(file)).some((name) => name.endsWith(".tmp")), false);

  fs.rmSync(file);
  upsertPairing(file, {
    space_key: "https://acme.example.com",
    space_url: "https://acme.example.com",
    computer: "p2",
    token: "secret",
    workspace: "/work",
  });
  if (process.platform !== "win32") {
    assert.equal(fs.statSync(file).mode & 0o777, 0o600);
  }
  assert.equal(removePairing(file, "https://acme.example.com"), true);
  assert.deepEqual(readPairings(file).spaces, []);
  assert.equal(removePairing(file, "https://acme.example.com"), false);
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
    return new Response(JSON.stringify({ state: "approved", computer: "p1" }), { status: 200 });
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
  assert.equal(approved.computer, "p1");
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
