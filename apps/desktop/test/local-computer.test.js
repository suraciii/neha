const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { test } = require("node:test");
const { EventEmitter, once } = require("node:events");
const childProcess = require("node:child_process");

const { createDesktopShell } = require("../src/main");

const {
  CREDENTIAL_REJECTED,
  UNREADABLE_PAIRINGS,
  applyPairing,
  desktopControlStatus,
  detectedMachineName,
  localComputerId,
  machineName,
  parseDesktopControlEvent,
  pathsOverlap,
  pollRemotePairing,
  prefetchPairings,
  randomSecret,
  readPairings,
  redactLocalComputerLogLine,
  refreshPairing,
  removePairing,
  startRemotePairing,
  stopComputerDaemon,
  workspaceSlug,
} = require("../src/local-computer");

const FAKE_CLI = path.join(__dirname, "support", "fake-neha.js");
// The golden JSONL the Rust `DesktopControlEvent` unit test serializes to.
const CONTROL_EVENT_FIXTURE = path.join(
  __dirname,
  "../../../crates/neha-computer-daemon/tests/fixtures/desktop-control-events.jsonl",
);
const COMPUTER = "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b";
const OTHER = "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a6c";

function fixture(t, body) {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "neha-local-computer-"));
  t.after(() => fs.rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 }));
  const file = path.join(home, "computer.json");
  if (body !== undefined) {
    fs.writeFileSync(file, typeof body === "string" ? body : JSON.stringify(body));
  }
  return file;
}

/** The table as the CLI answers it, and the file as its writer left it. */
const read = (file) => readPairings(FAKE_CLI, file);
const raw = (file) => JSON.parse(fs.readFileSync(file, "utf8"));

function record(space_key, computer, workspace, token = "never expose this") {
  return { space_key, space_url: space_key, computer, token, workspace };
}

test("returns only the paired Computer id for the matching Local Space", (t) => {
  const file = fixture(t, {
    space_url: "http://127.0.0.1:7337",
    computer: COMPUTER,
    token: "never expose this",
    workspace: "/work",
  });
  assert.equal(localComputerId(FAKE_CLI, file, "http://127.0.0.1:7337"), COMPUTER);
});

test("does not hand a Local Space another pairing's Computer id", (t) => {
  const file = fixture(t, {
    space_url: "http://127.0.0.1:7337",
    computer: COMPUTER,
    token: "never expose this",
  });
  assert.equal(localComputerId(FAKE_CLI, file, "http://127.0.0.1:7444"), null);
});

test("reads the version 2 pairing table and matches a local Space across ports", (t) => {
  const file = fixture(t, {
    version: 2,
    spaces: [
      record("https://other.example.com", "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5c", "/work/other"),
      record(
        "http://neha-0123456789abcdef.localhost",
        "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5d",
        "/work/local",
      ),
    ],
  });

  assert.equal(
    localComputerId(FAKE_CLI, file, "http://neha-0123456789abcdef.localhost:7337"),
    "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5d",
  );
  // A restarted Local Space on another random port still names the same key.
  assert.equal(
    localComputerId(FAKE_CLI, file, "http://neha-0123456789abcdef.localhost:7444"),
    "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5d",
  );
  assert.equal(
    localComputerId(FAKE_CLI, file, "http://neha-0123456789abcdef.localhost"),
    "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5d",
  );
  assert.equal(
    localComputerId(FAKE_CLI, file, "https://other.example.com"),
    "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5c",
  );
  assert.equal(localComputerId(FAKE_CLI, file, "https://missing.example.com"), null);
});

test("a hand-made local hostname keeps its port in the version 2 table", (t) => {
  const file = fixture(t, {
    version: 2,
    spaces: [
      record("http://neha-dev.localhost:7000", "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5e", "/work/dev"),
    ],
  });

  assert.equal(
    localComputerId(FAKE_CLI, file, "http://neha-dev.localhost:7000"),
    "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5e",
  );
  assert.equal(localComputerId(FAKE_CLI, file, "http://neha-dev.localhost:7001"), null);
});

test("a lookup uses the CLI's origin rules for the Space it asks about", (t) => {
  const file = fixture(t, {
    version: 2,
    spaces: [record("https://a.example.com", "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a62", "/w")],
  });
  // Only a pure origin names a Space; the same values as a record are the
  // CLI's to refuse, and pairing-cli.test.js checks that through the binary.
  for (const query of [
    "https://a.example.com?",
    "https://a.example.com#",
    "https://a.example.com/path",
    "https://user:secret@a.example.com",
    "ftp://a.example.com",
    "http://a.example.com",
  ]) {
    assert.equal(localComputerId(FAKE_CLI, file, query), null, query);
  }
  // Uppercase host and a trailing slash are the same origin as the CLI's key.
  assert.equal(
    localComputerId(FAKE_CLI, file, "HTTPS://A.EXAMPLE.COM"),
    "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a62",
  );
  assert.equal(
    localComputerId(FAKE_CLI, file, "https://a.example.com/"),
    "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a62",
  );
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

  assert.equal(
    localComputerId(FAKE_CLI, file, "http://neha-0123456789abcdef.localhost:7444"),
    "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5d",
  );
  assert.equal(
    localComputerId(FAKE_CLI, file, "http://neha-0123456789abcdef.localhost:7444/"),
    "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5d",
  );
});

test("a machine paired with no Space reads as an empty table", (t) => {
  const file = fixture(t);
  assert.deepEqual(read(file), { version: 2, spaces: [] });
  assert.equal(localComputerId(FAKE_CLI, file, "http://127.0.0.1:7337"), null);
});

test("a table the CLI refuses is a retryable error, never an empty table", (t) => {
  const file = fixture(t, "{ not json");
  assert.throws(
    () => read(file),
    (error) => {
      assert.equal(error.code, UNREADABLE_PAIRINGS);
      assert.match(error.message, /computer\.json could not be read/);
      return true;
    },
  );
  // A missing binary is the same kind of failure.
  assert.throws(
    () => readPairings(path.join(os.tmpdir(), "no-such-neha"), file),
    (error) => error.code === UNREADABLE_PAIRINGS,
  );
  // The lookup stays quiet; the error is for a caller that can show it.
  assert.equal(localComputerId(FAKE_CLI, file, "http://127.0.0.1:7337"), null);
});

test("the table is read again only after the file changes", (t) => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "neha-counting-cli-"));
  t.after(() => fs.rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 }));
  const log = path.join(home, "reads.log");
  const counting = path.join(home, "counting-neha.js");
  fs.writeFileSync(
    counting,
    [
      "#!/usr/bin/env node",
      `require("node:fs").appendFileSync(${JSON.stringify(log)}, "read\\n");`,
      `require(${JSON.stringify(FAKE_CLI)});`,
      "",
    ].join("\n"),
    { mode: 0o755 },
  );
  const file = path.join(home, "computer", "computer.json");
  const reads = () =>
    (fs.existsSync(log) ? fs.readFileSync(log, "utf8").split("\n").filter(Boolean) : []).length;

  assert.deepEqual(readPairings(counting, file), { version: 2, spaces: [] });
  assert.deepEqual(readPairings(counting, file), { version: 2, spaces: [] });
  assert.equal(reads(), 1, "an unchanged file starts no second process");
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(
    file,
    JSON.stringify({ version: 2, spaces: [record("https://a.example.com", COMPUTER, "/w")] }),
  );
  assert.equal(readPairings(counting, file).spaces.length, 1);
  assert.equal(reads(), 2, "a rewritten file is read again");
});

test("a version 1 pairing reads across a port change and keeps its Workspace", (t) => {
  const file = fixture(t, {
    space_url: "http://neha-0123456789abcdef.localhost:7337",
    computer: COMPUTER,
    token: "secret",
    workspace: "/old/workspace",
  });
  assert.equal(
    localComputerId(FAKE_CLI, file, "http://neha-0123456789abcdef.localhost:7666"),
    COMPUTER,
  );
  const saved = read(file);
  assert.equal(saved.version, 2);
  assert.equal(saved.spaces[0].space_key, "http://neha-0123456789abcdef.localhost");
  assert.equal(saved.spaces[0].workspace, "/old/workspace");
  assert.equal(
    Object.hasOwn(saved.spaces[0], "token"),
    false,
    "the CLI's answer keeps the token out",
  );
});

test("the CLI writes one target record and keeps its sibling", async (t) => {
  const file = fixture(t, {
    version: 2,
    spaces: [record("https://acme.example.com", COMPUTER, "/work/one", "one")],
  });
  await applyPairing(FAKE_CLI, path.dirname(file), {
    space_key: "https://studio.example.com",
    space_url: "https://studio.example.com",
    computer: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a61",
    token: "two",
    workspace: "/work/two",
  });
  const saved = read(file);
  assert.deepEqual(
    saved.spaces.map((space) => space.space_key),
    ["https://acme.example.com", "https://studio.example.com"],
  );
  assert.equal(raw(file).spaces[1].token, "two", "the token reaches the writer");
  if (process.platform !== "win32") {
    assert.equal(fs.statSync(file).mode & 0o777, 0o600);
  }
  assert.equal(
    await removePairing(FAKE_CLI, path.dirname(file), "https://studio.example.com"),
    true,
  );
  assert.deepEqual(
    read(file).spaces.map((space) => space.space_key),
    ["https://acme.example.com"],
  );
});

test("a rollback removes only the record its transaction wrote", async (t) => {
  const file = fixture(t, {
    version: 2,
    spaces: [record("https://b.example.com", OTHER, "/work/b", "b")],
  });
  const home = path.dirname(file);
  await applyPairing(FAKE_CLI, home, record("https://a.example.com", COMPUTER, "/work/a", "a"));
  // A's transaction failed after its write: its rollback names the key and
  // the Computer it wrote, and the sibling B stays.
  assert.equal(
    await removePairing(FAKE_CLI, home, "https://a.example.com", { computer: COMPUTER }),
    true,
  );
  assert.deepEqual(
    read(file).spaces.map((space) => space.space_key),
    ["https://b.example.com"],
  );

  // A's next attempt waited, and a CLI pair wrote the same key with another
  // Computer before A failed. A's rollback leaves that record alone.
  await applyPairing(FAKE_CLI, home, record("https://a.example.com", OTHER, "/work/a", "cli"));
  assert.equal(
    await removePairing(FAKE_CLI, home, "https://a.example.com", { computer: COMPUTER }),
    false,
  );
  assert.deepEqual(
    read(file).spaces.map((space) => [space.space_key, space.computer]),
    [
      ["https://b.example.com", OTHER],
      ["https://a.example.com", OTHER],
    ],
  );
  // Without a Computer the key alone decides, and a missing key is no error.
  assert.equal(await removePairing(FAKE_CLI, home, "https://a.example.com"), true);
  assert.equal(await removePairing(FAKE_CLI, home, "https://missing.example.com"), false);
});

test("a corrupt table is refused instead of rewritten", async (t) => {
  const corrupt = fixture(t, "{ not json");
  const home = path.dirname(corrupt);
  await assert.rejects(
    applyPairing(FAKE_CLI, home, record("https://acme.example.com", COMPUTER, "/work")),
    /failed/,
  );
  assert.equal(fs.readFileSync(corrupt, "utf8"), "{ not json");
  await assert.rejects(removePairing(FAKE_CLI, home, "https://acme.example.com"), /failed/);
  assert.equal(fs.readFileSync(corrupt, "utf8"), "{ not json");
});

test("refreshing a Local Space pairing updates only that record", async (t) => {
  const file = fixture(t, {
    version: 2,
    spaces: [
      record("http://neha-0123456789abcdef.localhost", COMPUTER, "/work/one", "one"),
      record("https://acme.example.com", OTHER, "/work/two", "two"),
    ],
  });
  await refreshPairing(
    FAKE_CLI,
    path.dirname(file),
    "http://neha-0123456789abcdef.localhost",
    "http://neha-0123456789abcdef.localhost:7555",
  );
  const saved = read(file);
  assert.equal(saved.spaces[0].space_url, "http://neha-0123456789abcdef.localhost:7555");
  assert.equal(saved.spaces[1].space_url, "https://acme.example.com");
  assert.deepEqual(
    raw(file).spaces.map((space) => space.token),
    ["one", "two"],
  );
});

test("Workspace roots stay disjoint by path segment", () => {
  assert.equal(pathsOverlap("/home/me/workspace", "/home/me/workspaces/a"), false);
  assert.equal(pathsOverlap("/home/me/workspaces", "/home/me/workspaces/a"), true);
  assert.equal(pathsOverlap("/home/me/workspaces/a", "/home/me/workspaces/a/b"), true);
  assert.equal(pathsOverlap("/home/me/workspaces/a", "/home/me/workspaces/ab"), false);
  assert.equal(
    workspaceSlug("https://acme.example.com"),
    workspaceSlug("https://acme.example.com"),
  );
  assert.notEqual(
    workspaceSlug("https://acme.example.com"),
    workspaceSlug("https://other.example.com"),
  );
});

test("the Workspace slug matches the Rust pairing::workspace_slug vectors", () => {
  // The readable part drops the URL scheme; the digest still hashes the whole
  // Space key. These are the CLI's answers for the same inputs, so the two
  // clients cannot drift into naming one Space's default Workspace two ways.
  assert.equal(workspaceSlug("https://acme.neha.app"), "acme-neha-app-6876f8c349b06443");
  assert.equal(workspaceSlug("http://127.0.0.1:8080"), "127-0-0-1-8080-d30a576c03187167");
  assert.equal(
    workspaceSlug("http://neha-0123456789abcdef.localhost"),
    "neha-0123456789abcdef-localhost-6c8b85a532fcf796",
  );
  assert.equal(workspaceSlug("Acme Space"), "acme-space-92071986137bf403");
  // The scheme match is ASCII case-insensitive; the digest still distinguishes
  // the exact key bytes.
  assert.equal(workspaceSlug("HTTPS://Acme.Example"), "acme-example-efff7da2083175ac");
  // The CLI's own `workspace_slug` fixtures, so both clients stay one rule.
  assert.equal(workspaceSlug("https://neha.example.com"), "neha-example-com-3617011258ab1008");
  assert.equal(workspaceSlug("http://nev.example.com"), "nev-example-com-1cfbd9ee85003671");
  assert.equal(workspaceSlug(`https://${"a".repeat(45)}`), `${"a".repeat(40)}-1be81a33076f22ed`);
  // A key of only punctuation and a bare scheme leave no readable part.
  assert.equal(workspaceSlug("https://!!!--"), "space-b2433f5fe54501cd");
  assert.equal(workspaceSlug("https://"), "space-66dfeeedabf1f022");
  assert.equal(workspaceSlug(""), "space-e3b0c44298fc1c14");
  // A Space named like the Local Space's folder still gets its own digest, so
  // a Hosted Space can never collide with `~/.neha/local`.
  assert.equal(workspaceSlug("https://local"), "local-305664bd74ef651e");
  assert.equal(workspaceSlug("local"), "local-25bf8e1a2393f110");
  assert.notEqual(workspaceSlug("local"), "local");
  assert.notEqual(workspaceSlug("https://local"), "local");
});

test("the pairing protocol sends secrets in the body and never in a header", async () => {
  const requests = [];
  const fetchImpl = async (url, options) => {
    requests.push({ url, options });
    if (url.endsWith("/api/computers/pair")) {
      return new Response(
        JSON.stringify({
          device: Buffer.from([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]).toString(
            "base64url",
          ),
          code: "ABCD2345",
          expires_in: 900,
          interval: 2,
        }),
        { status: 200 },
      );
    }
    return new Response(JSON.stringify({ state: "approved", computer: COMPUTER }), { status: 200 });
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

  const approved = await pollRemotePairing("https://acme.example.com", started.device, pollSecret, {
    fetchImpl,
  });
  assert.equal(approved.state, "approved");
  assert.equal(approved.computer, COMPUTER);
  assert.equal(requests[1].options.headers.authorization, undefined);
  assert.equal(JSON.parse(requests[1].options.body).secret, pollSecret);
});

test("a poll that the Space forgot reports gone", async () => {
  const gone = await pollRemotePairing("https://acme.example.com", "A".repeat(22), randomSecret(), {
    fetchImpl: async () => new Response("{}", { status: 404 }),
  });
  assert.deepEqual(gone, { state: "gone" });
});

test("parses the daemon's control events from its stdout pipe", () => {
  const line = (event, fields = {}) => JSON.stringify({ event, ...fields });
  const parse = (event, fields) => parseDesktopControlEvent(line(event, fields));

  assert.deepEqual(parse("connected"), { type: "connected" });
  assert.equal(desktopControlStatus(parse("connected")), "Online");
  assert.deepEqual(parse("disconnected"), { type: "disconnected" });
  assert.equal(desktopControlStatus(parse("disconnected")), "Offline");

  for (const [fields, status] of [
    [{ change: "opened", viewers: 1, controlled: false }, "Being watched remotely"],
    [{ change: "closed", viewers: 0, controlled: false }, "Online"],
    [{ change: "control_changed", viewers: 2, controlled: true }, "Controlled remotely"],
    [{ change: "control_changed", viewers: 0, controlled: false }, "Online"],
  ]) {
    const event = parse("screen", fields);
    assert.deepEqual(event, { type: "screen", ...fields });
    assert.equal(desktopControlStatus(event), status);
  }

  for (const [phase, status, reported] of [
    ["started", undefined, null],
    ["finished", "success", "success"],
    ["cancelled", "cancelled", "cancelled"],
  ]) {
    const event = parse("action", { phase, bot_id: COMPUTER, status });
    assert.deepEqual(event, {
      type: "action",
      phase,
      bot_id: COMPUTER,
      status: reported,
    });
    assert.equal(desktopControlStatus(event), null);
  }

  assert.deepEqual(parse("connect_failed", { reason: CREDENTIAL_REJECTED }), {
    type: "connect_failed",
    reason: "credential",
  });
  for (const [reason, status] of [
    ["version_mismatch", "Needs update"],
    ["space_outdated", "Space needs update"],
    ["unconfirmed_trees", null],
    ["proxy", null],
  ]) {
    const event = parse("connect_failed", { reason });
    assert.equal(desktopControlStatus(event), status, reason);
  }
  for (const [reason, status] of [
    ["version_mismatch", "Needs update"],
    ["space_outdated", "Space needs update"],
  ]) {
    assert.equal(desktopControlStatus(parse("update_required", { reason })), status);
  }
  assert.equal(desktopControlStatus(parse("update_available")), "Update available");
  assert.deepEqual(parse("desktop_update_ack", { request_id: "update-1" }), {
    type: "desktop_update_ack",
    request_id: "update-1",
  });
  assert.equal(desktopControlStatus(parse("desktop_update_ack", { request_id: "update-1" })), null);

  // The stderr tracing records the shell used to scrape are not control
  // events; the parser accepts only the stdout protocol.
  for (const old of [
    JSON.stringify({
      service: "neha-computer",
      target: "neha::computer::status",
      event: "computer.connected",
    }),
    JSON.stringify({
      service: "neha-computer",
      target: "neha::computer",
      event: "computer.action",
      bot_id: COMPUTER,
    }),
    JSON.stringify({
      service: "neha-computer",
      target: "neha::computer::status",
      event: "computer.control.changed",
      viewers: 1,
      controlled: true,
    }),
  ]) {
    assert.equal(parseDesktopControlEvent(old), null, old);
  }

  for (const bad of [
    "not json",
    "[]",
    line("unknown"),
    line("connected", { event: 7 }),
    line("screen", { change: "moved", viewers: 1, controlled: false }),
    line("screen", { change: "opened", viewers: -1, controlled: false }),
    line("screen", { change: "opened", viewers: 1.5, controlled: false }),
    line("screen", { change: "opened", viewers: 1, controlled: "yes" }),
    line("action", { phase: "paused", bot_id: COMPUTER }),
    line("action", { phase: "started", bot_id: "" }),
    line("action", { phase: "started", bot_id: COMPUTER, status: 7 }),
    line("connect_failed"),
    line("connect_failed", { reason: "" }),
    line("update_required"),
    line("update_required", { reason: "" }),
    line("desktop_update_ack"),
    line("desktop_update_ack", { request_id: "" }),
    line("desktop_update_ack", { request_id: 7 }),
    line("desktop_update_ack", { request_id: null }),
  ]) {
    assert.equal(parseDesktopControlEvent(bad), null, bad);
  }
});

test("parses every shared golden control event the daemon writes", () => {
  const lines = fs.readFileSync(CONTROL_EVENT_FIXTURE, "utf8").trimEnd().split("\n");
  assert.deepEqual(
    lines.map((line) => parseDesktopControlEvent(line)),
    [
      { type: "connected" },
      { type: "disconnected" },
      { type: "screen", change: "opened", viewers: 1, controlled: false },
      { type: "screen", change: "closed", viewers: 0, controlled: false },
      { type: "screen", change: "control_changed", viewers: 2, controlled: true },
      { type: "action", phase: "started", bot_id: COMPUTER, status: null },
      { type: "action", phase: "finished", bot_id: COMPUTER, status: "success" },
      { type: "action", phase: "cancelled", bot_id: COMPUTER, status: null },
      { type: "connect_failed", reason: "credential" },
      { type: "connect_failed", reason: "version_mismatch" },
      { type: "connect_failed", reason: "space_outdated" },
      { type: "update_required", reason: "version_mismatch" },
      { type: "update_available" },
      {
        type: "desktop_update",
        request: {
          request_id: "update-1",
          target_version: "2027.1.1",
          manifest_path: "/api/computer/update/manifest",
          expected_sha256: "ab".repeat(32),
          space_url: "https://space.example.com",
          desktop_feed_ticket: "ticket-1",
          auto_install: false,
        },
      },
      {
        type: "desktop_update",
        request: {
          request_id: "update-p2p",
          target_version: "2027.1.1",
          manifest_path: "/api/computer/update/manifest",
          expected_sha256: null,
          space_url: null,
          desktop_feed_ticket: null,
          auto_install: false,
        },
      },
      {
        type: "desktop_update",
        request: {
          request_id: "update-auto",
          target_version: "2027.1.1",
          manifest_path: "/api/computer/update/manifest",
          expected_sha256: "ab".repeat(32),
          space_url: "https://space.example.com",
          desktop_feed_ticket: "ticket-1",
          auto_install: true,
        },
      },
      { type: "desktop_update_ack", request_id: "update-auto" },
    ],
  );
  // Pin the wire field set too: a field either side renames, adds, or drops
  // must update this shared contract.
  const desktopUpdateKeys = [
    "computer_id",
    "desktop_feed_ticket",
    "event",
    "expected_sha256",
    "manifest_path",
    "request_id",
    "space_key",
    "space_url",
    "target_build_id",
    "target_version",
  ];
  const desktopUpdateAutoKeys = [...desktopUpdateKeys, "auto_install"].sort();
  assert.deepEqual(
    lines.map((line) => Object.keys(JSON.parse(line)).sort()),
    [
      ["event"],
      ["event"],
      ["change", "controlled", "event", "viewers"],
      ["change", "controlled", "event", "viewers"],
      ["change", "controlled", "event", "viewers"],
      ["bot_id", "event", "phase"],
      ["bot_id", "event", "phase", "status"],
      ["bot_id", "event", "phase"],
      ["event", "reason"],
      ["event", "reason"],
      ["event", "reason"],
      ["event", "reason"],
      ["event"],
      desktopUpdateKeys,
      desktopUpdateKeys,
      desktopUpdateAutoKeys,
      ["event", "request_id"],
    ],
  );
  const statuses = lines.map((line) => {
    const event = parseDesktopControlEvent(line);
    return event === null ? "unparsed" : desktopControlStatus(event);
  });
  assert.deepEqual(statuses, [
    "Online",
    "Offline",
    "Being watched remotely",
    "Online",
    "Controlled remotely",
    null,
    null,
    null,
    null,
    "Needs update",
    "Space needs update",
    "Needs update",
    "Update available",
    null,
    null,
    null,
    null,
  ]);
});

test("the native menu follows the daemon without a Stop for this computer", {
  timeout: 5000,
}, async (t) => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "neha-local-menu-"));
  const updates = new EventEmitter();
  let menu;
  let daemon;
  t.after(() => {
    if (daemon && daemon.exitCode === null && daemon.signalCode === null) daemon.kill();
    fs.rmSync(home, { recursive: true, force: true, maxRetries: 10, retryDelay: 50 });
  });
  const electron = {
    app: {
      requestSingleInstanceLock: () => false,
      quit() {},
      getPath: () => home,
      getLocale: () => "en-US",
      getPreferredSystemLanguages: () => ["en-US"],
    },
    protocol: { registerSchemesAsPrivileged() {} },
    Menu: {
      buildFromTemplate: (value) => value,
      setApplicationMenu(template) {
        menu = template.find((item) => item.label === "Local Computer").submenu;
        updates.emit("menu");
      },
    },
    // No window, view or tray API: reporting activity needs only the native menu.
  };
  const shell = createDesktopShell({
    electron,
    electronModule: electron,
    lib: {
      console: { error() {} },
      logs: {
        redactText: String,
        redactUrl: String,
        configure: () => ({ info() {}, scope: () => ({ error() {} }) }),
        logFile: () => path.join(home, "neha-desktop.log"),
        tail: () => "",
      },
      spawn(binary, args, options) {
        assert.equal(binary, process.execPath, "the configured script runs under this Node");
        assert.equal(args[0], FAKE_CLI);
        assert.deepEqual([...args.slice(1, 3)], ["computer", "run"]);
        assert.equal(options.env.NEHA_LOG_FORMAT, "json");
        assert.equal(
          options.env.NEHA_LOG,
          "off",
          "the shell adds no tracing targets for the control pipe",
        );
        assert.equal(options.env.NEHA_DESKTOP_STOP_ON_EOF, "1");
        assert.equal(options.stdio[0], "pipe");
        // A signal or forced exit cannot send the fixture's final release.
        // Each viewer must observe cleanup before its connection closes.
        const fixture = `process.stdin.pipe(process.stdout, { end: false });
          process.stdin.once("end", () => {
            for (const fd of [3, 4]) require("node:fs").writeSync(fd, "released");
          });`;
        daemon = childProcess.spawn(process.execPath, ["-e", fixture], {
          stdio: ["pipe", "pipe", "pipe", "pipe", "pipe"],
          windowsHide: true,
        });
        return daemon;
      },
    },
    process: {
      env: { NEHA_LOG: "off", NEHA_LOG_FORMAT: "text", NEHA_BIN: FAKE_CLI },
      platform: process.platform,
      pid: process.pid,
      argv: [],
      stdout: { write() {} },
      stderr: { write() {} },
    },
  });
  shell.start();
  const { ctx } = shell;
  // The in-use state must lapse on its own once the Action stream stops.
  ctx.REMOTE_ACTION_ACTIVE_MS = 40;
  ctx.runLocalComputer(ctx.computerController("local"), "http://127.0.0.1:7337");
  assert.equal(menu[0].label, "Offline");
  const emit = async (event, fields, label) => {
    const next = once(updates, "menu");
    const line = JSON.stringify({ event, ...fields });
    daemon.stdin.write(line.slice(0, 12));
    daemon.stdin.write(`${line.slice(12)}\n`);
    await next;
    assert.equal(menu[0].label, label);
  };
  await emit("connected", {}, "Online");
  const actionUpdate = once(updates, "menu");
  daemon.stdin.write(
    `${JSON.stringify({
      event: "action",
      phase: "finished",
      bot_id: COMPUTER,
      status: "success",
    })}\n`,
  );
  await actionUpdate;
  assert.equal(menu[0].label, "In use by your Local Space");
  assert.equal(
    menu.find((item) => item.label === "Stop for This computer"),
    undefined,
    "this computer has no Stop",
  );
  const deadline = Date.now() + 2000;
  while (menu[0].label !== "Online" && Date.now() < deadline) {
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
  assert.equal(menu[0].label, "Online", "the in-use state lapses with the Action window");
  assert.equal(
    menu.find((item) => item.label === "Stop Local Computer"),
    undefined,
    "this computer has no Stop",
  );
  await emit(
    "screen",
    { change: "opened", viewers: 1, controlled: false },
    "Being watched remotely",
  );
  await emit(
    "screen",
    { change: "control_changed", viewers: 2, controlled: true },
    "Controlled remotely",
  );
  await emit(
    "screen",
    { change: "control_changed", viewers: 2, controlled: false },
    "Being watched remotely",
  );
  await emit("disconnected", {}, "Offline");
  await emit("connected", {}, "Online");
  await emit(
    "screen",
    { change: "control_changed", viewers: 2, controlled: true },
    "Controlled remotely",
  );
  const releases = daemon.stdio.slice(3).map(async (pipe) => {
    let message = "";
    for await (const chunk of pipe) message += chunk;
    return message;
  });
  const closed = once(daemon, "close");
  // Quit and update still stop this computer through the controller; the user
  // menu no longer offers it.
  await ctx.stopController(ctx.computerController("local"));
  assert.deepEqual(await Promise.all(releases), ["released", "released"]);
  assert.deepEqual(await closed, [0, null]);
  assert.equal(menu[0].label, "Offline");
  assert.equal(
    menu.find((item) => item.label === "Stop Local Computer"),
    undefined,
  );
});

test("stopComputerDaemon respects injected kill and spawnSync hooks for synthetic PIDs", async () => {
  // Unix forced stop uses injected kill + ps spawnSync instead of OS process.kill.
  const unixKills = [];
  const unixPsCalls = [];
  const unixChild = new EventEmitter();
  unixChild.pid = 999991;
  unixChild.exitCode = null;
  unixChild.signalCode = null;
  unixChild.stdin = { writableEnded: false, end() {} };
  const unixStop = stopComputerDaemon(unixChild, {
    force: true,
    platform: "darwin",
    log: () => {},
    kill(pid, signal) {
      unixKills.push([pid, signal]);
    },
    spawnSync(command, args) {
      unixPsCalls.push([command, args]);
      return {
        status: 0,
        stdout:
          "999991 1 999991 Mon Jan 1 00:00:00 2026\n999992 999991 999992 Mon Jan 1 00:00:01 2026\n",
      };
    },
  });
  unixChild.emit("close", null, "SIGKILL");
  await unixStop;
  assert.equal(unixPsCalls.length, 2);
  assert.equal(unixPsCalls[0][0], "/bin/ps");
  assert.deepEqual(unixKills, [
    [-999992, "SIGKILL"],
    [999992, "SIGKILL"],
    [-999991, "SIGKILL"],
    [999991, "SIGKILL"],
  ]);

  // Windows forced stop uses injected spawnSync instead of real taskkill.
  const winSpawns = [];
  const winChild = new EventEmitter();
  winChild.pid = 999993;
  winChild.exitCode = null;
  winChild.signalCode = null;
  winChild.stdin = { writableEnded: false, end() {} };
  const winStop = stopComputerDaemon(winChild, {
    force: true,
    platform: "win32",
    log: () => {},
    kill() {
      assert.fail("Windows stop must use taskkill, not process.kill");
    },
    spawnSync(command, args) {
      winSpawns.push([command, args]);
      return { status: 0, stdout: "", stderr: "" };
    },
  });
  winChild.emit("close", 1, null);
  await winStop;
  assert.deepEqual(winSpawns, [["taskkill", ["/PID", "999993", "/T", "/F"]]]);
});

test("a stalled daemon is terminated on timeout or on a second Stop", {
  timeout: 20_000,
}, async (t) => {
  const unrelated = childProcess.spawn(process.execPath, ["-e", "setInterval(() => {}, 60000)"], {
    detached: process.platform !== "win32",
    stdio: "ignore",
    windowsHide: true,
  });
  t.after(() => {
    try {
      unrelated.kill("SIGKILL");
    } catch {}
  });
  for (const repeat of [false, true]) {
    const daemon = childProcess.spawn(
      process.execPath,
      [
        "-e",
        `
      process.on('SIGTERM', () => {});
      // Keep the daemon itself stalled even after stdin closes and taskkill /T
      // terminates its child helper first on Windows.
      setInterval(() => {}, 60000);
      process.stdin.resume();
      const helper = require('node:child_process').spawn(process.execPath, ['-e', 'setInterval(() => {}, 60000)'], {
        detached: process.platform !== 'win32', stdio: ['ignore', process.stdout, 'ignore'], windowsHide: true,
      });
      process.send(helper.pid);
      process.stdin.on('end', () => process.send('still running'));
    `,
      ],
      {
        detached: process.platform !== "win32",
        stdio: ["pipe", "pipe", "ignore", "ipc"],
        windowsHide: true,
      },
    );
    t.after(() => {
      if (daemon.exitCode === null && daemon.signalCode === null) daemon.kill("SIGKILL");
    });
    const [helper] = await once(daemon, "message");
    // The separate-group helper holds stdout open even if its daemon exits.
    // EOF proves that both have stopped, without relying on when init reaps zombies.
    const helperGone = once(daemon.stdout, "end");
    daemon.stdout.resume();
    t.after(() => {
      if (!daemon.stdout.readableEnded) {
        try {
          process.kill(helper, "SIGKILL");
        } catch {}
      }
    });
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

test("remove-if keeps a record that names another Computer", async (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "neha-remove-if-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 }));
  const config = path.join(root, "config");
  fs.mkdirSync(config, { recursive: true });
  const file = path.join(config, "computer.json");
  const other = "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5f";
  fs.writeFileSync(
    file,
    JSON.stringify({
      version: 2,
      spaces: [
        {
          space_key: "https://a.example.com",
          space_url: "https://a.example.com",
          computer: other,
          token: "secret",
          workspace: path.join(root, "workspace-a"),
        },
      ],
    }),
    { mode: 0o600 },
  );

  // The record names another Computer, so this conditional removal changes
  // nothing and the table keeps the sibling record.
  assert.equal(
    await removePairing(FAKE_CLI, config, "https://a.example.com", {
      computer: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5e",
    }),
    false,
  );
  assert.equal(JSON.parse(fs.readFileSync(file, "utf8")).spaces.length, 1);
  // The owning Computer removes it.
  assert.equal(
    await removePairing(FAKE_CLI, config, "https://a.example.com", {
      computer: other,
    }),
    true,
  );
  assert.equal(JSON.parse(fs.readFileSync(file, "utf8")).spaces.length, 0);
});

test("pairing CLI children never inherit relay or desktop sign-in settings", async (t) => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "neha-pairing-env-"));
  t.after(() => fs.rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 }));
  const log = path.join(home, "env.log");
  const wrapper = path.join(home, "env-neha.js");
  fs.writeFileSync(
    wrapper,
    [
      "#!/usr/bin/env node",
      `require("node:fs").appendFileSync(${JSON.stringify(log)}, JSON.stringify({`,
      "  url: process.env.NEHA_RELAY_URL ?? null,",
      "  token: process.env.NEHA_RELAY_TOKEN ?? null,",
      "  auth: process.env.NEHA_DESKTOP_LOCAL_AUTH ?? null,",
      "  home: process.env.NEHA_COMPUTER_HOME ?? null,",
      '}) + "\\n");',
      `require(${JSON.stringify(FAKE_CLI)});`,
      "",
    ].join("\n"),
    { mode: 0o755 },
  );
  const configFile = path.join(home, "computer", "computer.json");
  const saved = {
    url: process.env.NEHA_RELAY_URL,
    token: process.env.NEHA_RELAY_TOKEN,
    auth: process.env.NEHA_DESKTOP_LOCAL_AUTH,
  };
  process.env.NEHA_RELAY_URL = "https://relay.example.com";
  process.env.NEHA_RELAY_TOKEN = "inherited-secret";
  process.env.NEHA_DESKTOP_LOCAL_AUTH = "1";
  try {
    // The synchronous read path (`computer pairings --json`) and the async
    // writer path both start from the Desktop's environment.
    assert.deepEqual(readPairings(wrapper, configFile), { version: 2, spaces: [] });
    await prefetchPairings(wrapper, configFile);
  } finally {
    if (saved.url === undefined) delete process.env.NEHA_RELAY_URL;
    else process.env.NEHA_RELAY_URL = saved.url;
    if (saved.token === undefined) delete process.env.NEHA_RELAY_TOKEN;
    else process.env.NEHA_RELAY_TOKEN = saved.token;
    if (saved.auth === undefined) delete process.env.NEHA_DESKTOP_LOCAL_AUTH;
    else process.env.NEHA_DESKTOP_LOCAL_AUTH = saved.auth;
  }
  const runs = fs
    .readFileSync(log, "utf8")
    .trim()
    .split("\n")
    .map((line) => JSON.parse(line));
  assert.equal(runs.length, 2);
  for (const run of runs) {
    assert.equal(run.url, null, "the pairing CLI child does not inherit NEHA_RELAY_URL");
    assert.equal(run.token, null, "the pairing CLI child does not inherit NEHA_RELAY_TOKEN");
    assert.equal(run.auth, null, "the pairing CLI child does not inherit NEHA_DESKTOP_LOCAL_AUTH");
    assert.equal(run.home, path.join(home, "computer"));
  }
});

test("machineName prefers scutil's ComputerName on macOS and falls back quietly", () => {
  const calls = [];
  assert.equal(
    machineName({
      platform: "darwin",
      runner(command, args, options) {
        calls.push({ command, args, options });
        return { status: 0, stdout: "Alice's MacBook Pro\n" };
      },
      hostname: () => "alice-mac.local",
    }),
    "Alice's MacBook Pro",
  );
  assert.equal(calls.length, 1);
  assert.equal(calls[0].command, "/usr/sbin/scutil");
  assert.deepEqual(calls[0].args, ["--get", "ComputerName"]);
  assert.equal(calls[0].options.encoding, "utf8");
  assert.equal(calls[0].options.timeout, 2_000);
  assert.equal(calls[0].options.windowsHide, true);

  for (const result of [
    { status: 1, stdout: "" },
    { status: 0, stdout: "  \n" },
    { error: new Error("ETIMEDOUT"), status: null, stdout: "" },
  ]) {
    assert.equal(
      machineName({
        platform: "darwin",
        runner: () => result,
        hostname: () => "alice-mac.local",
      }),
      "alice-mac",
      JSON.stringify(result),
    );
  }
  assert.equal(
    machineName({
      platform: "darwin",
      runner: () => {
        throw new Error("spawn failed");
      },
      hostname: () => "alice-mac.local",
    }),
    "alice-mac",
    "a throwing scutil never blocks pairing",
  );
  assert.equal(
    machineName({
      platform: "darwin",
      runner: () => ({ status: 0, stdout: "\u0000\t \n" }),
      hostname: () => "fallback.local",
    }),
    "fallback",
    "a control-only ComputerName falls back to the host name",
  );
});

test("machineName cleans control characters, strips .local, and bounds 64 characters", () => {
  const linux = { platform: "linux", runner: () => assert.fail("scutil is macOS only") };
  assert.equal(machineName({ ...linux, hostname: () => "pluto.local" }), "pluto");
  assert.equal(machineName({ ...linux, hostname: () => "pluto" }), "pluto");
  assert.equal(machineName({ ...linux, hostname: () => "work.pluto.local" }), "work.pluto");
  assert.equal(machineName({ ...linux, hostname: () => "\u0000 pluto\u001f \n" }), "pluto");
  assert.equal(machineName({ ...linux, hostname: () => "  " }), "Computer");
  assert.equal(machineName({ ...linux, hostname: () => "" }), "Computer");
  assert.equal(machineName({ ...linux, hostname: () => "a".repeat(65) }), "a".repeat(64));
  assert.equal(
    machineName({ ...linux, hostname: () => "😀".repeat(65) }),
    "😀".repeat(64),
    "bounded by character, never by a split surrogate pair",
  );
  assert.equal(machineName({ ...linux, hostname: () => ` ${"b".repeat(64)} ` }), "b".repeat(64));
  assert.equal(
    machineName({
      platform: "darwin",
      runner: () => ({ status: 0, stdout: "  Studio\u0007 Mac \n" }),
      hostname: () => "studio.local",
    }),
    "Studio Mac",
  );
  assert.equal(
    machineName({
      platform: "darwin",
      runner: () => ({ status: 0, stdout: "N".repeat(70) }),
      hostname: () => "studio.local",
    }),
    "N".repeat(64),
  );
});

test("detectedMachineName prefers scutil's ComputerName on macOS and falls back to the host", () => {
  const calls = [];
  assert.equal(
    detectedMachineName({
      platform: "darwin",
      runner(command, args, options) {
        calls.push({ command, args, options });
        return { status: 0, stdout: "Alice's MacBook Pro\n" };
      },
      hostname: () => "alice-mac.local",
    }),
    "Alice's MacBook Pro",
  );
  assert.equal(calls.length, 1);
  assert.equal(calls[0].command, "/usr/sbin/scutil");
  assert.deepEqual(calls[0].args, ["--get", "ComputerName"]);

  for (const result of [
    { status: 1, stdout: "" },
    { status: 0, stdout: "  \n" },
    { error: new Error("ETIMEDOUT"), status: null, stdout: "" },
  ]) {
    assert.equal(
      detectedMachineName({
        platform: "darwin",
        runner: () => result,
        hostname: () => "alice-mac.local",
      }),
      "alice-mac",
      JSON.stringify(result),
    );
  }
  assert.equal(
    detectedMachineName({
      platform: "darwin",
      runner: () => {
        throw new Error("spawn failed");
      },
      hostname: () => "alice-mac.local",
    }),
    "alice-mac",
    "a throwing scutil falls back to the host name",
  );
  assert.equal(
    detectedMachineName({
      platform: "darwin",
      runner: () => ({ status: 0, stdout: "\u0000\t \n" }),
      hostname: () => "fallback.local",
    }),
    "fallback",
    "a control-only ComputerName falls back to the host name",
  );
});

test("detectedMachineName cleans names and returns null when there is none", () => {
  const linux = { platform: "linux", runner: () => assert.fail("scutil is macOS only") };
  assert.equal(detectedMachineName({ ...linux, hostname: () => "pluto.local" }), "pluto");
  assert.equal(detectedMachineName({ ...linux, hostname: () => "pluto" }), "pluto");
  assert.equal(detectedMachineName({ ...linux, hostname: () => "work.pluto.local" }), "work.pluto");
  assert.equal(detectedMachineName({ ...linux, hostname: () => "\u0000 pluto\u001f \n" }), "pluto");
  assert.equal(
    detectedMachineName({ ...linux, hostname: () => " pluto.local \n" }),
    "pluto",
    "the suffix and surrounding whitespace are cleaned before the bound",
  );
  assert.equal(detectedMachineName({ ...linux, hostname: () => "a".repeat(65) }), "a".repeat(64));
  assert.equal(
    detectedMachineName({ ...linux, hostname: () => "😀".repeat(65) }),
    "😀".repeat(64),
    "bounded by character, never by a split surrogate pair",
  );
  assert.equal(
    detectedMachineName({ ...linux, hostname: () => `${"b".repeat(64)}.local` }),
    "b".repeat(64),
    "a .local suffix beyond the limit is stripped before truncation",
  );
  for (const hostname of ["", "  ", "\u0000\u001f", "\u0000 \t.local \n"]) {
    assert.equal(
      detectedMachineName({ ...linux, hostname: () => hostname }),
      null,
      JSON.stringify(hostname),
    );
  }
  assert.equal(
    detectedMachineName({
      ...linux,
      hostname: () => {
        throw new Error("no hostname");
      },
    }),
    null,
    "a throwing hostname lookup is silent",
  );
  assert.equal(
    detectedMachineName({
      platform: "darwin",
      runner: () => ({ status: 1, stdout: "" }),
      hostname: () => "  ",
    }),
    null,
    "no usable scutil name or hostname is null, never the Computer fallback",
  );
});

test("machineName falls back to Computer only when no real name is detected", () => {
  assert.equal(machineName({ platform: "linux", hostname: () => "  " }), "Computer");
  assert.equal(
    machineName({
      platform: "linux",
      hostname: () => {
        throw new Error("no hostname");
      },
    }),
    "Computer",
  );
  assert.equal(
    machineName({
      platform: "darwin",
      runner: () => ({ status: 1, stdout: "" }),
      hostname: () => "",
    }),
    "Computer",
  );
  assert.equal(
    machineName({ platform: "linux", hostname: () => "pluto.local" }),
    "pluto",
    "a real detected name is returned as-is",
  );
});

test("a daemon's Desktop update event is recognized field by field and nothing else is", () => {
  const event = (fields) => JSON.stringify({ event: "desktop_update", ...fields });
  const parsed = parseDesktopControlEvent(
    event({
      space_key: "https://space.example",
      computer_id: COMPUTER,
      space_url: "https://space.example",
      request_id: "update-1",
      target_version: "2027.1.1",
      target_build_id: "build-1",
      manifest_path: "/api/computer/update/manifest",
      expected_sha256: "ab".repeat(32),
      desktop_feed_ticket: "ticket-1",
    }),
  );
  assert.deepEqual(parsed, {
    type: "desktop_update",
    request: {
      request_id: "update-1",
      target_version: "2027.1.1",
      manifest_path: "/api/computer/update/manifest",
      expected_sha256: "ab".repeat(32),
      space_url: "https://space.example",
      desktop_feed_ticket: "ticket-1",
      auto_install: false,
    },
  });

  assert.deepEqual(
    parseDesktopControlEvent(
      event({
        request_id: "update-auto",
        target_version: "2027.1.1",
        manifest_path: "/api/computer/update/manifest",
        expected_sha256: "ab".repeat(32),
        space_url: "https://space.example",
        desktop_feed_ticket: "ticket-1",
        auto_install: true,
      }),
    ),
    {
      type: "desktop_update",
      request: {
        request_id: "update-auto",
        target_version: "2027.1.1",
        manifest_path: "/api/computer/update/manifest",
        expected_sha256: "ab".repeat(32),
        space_url: "https://space.example",
        desktop_feed_ticket: "ticket-1",
        auto_install: true,
      },
    },
  );
  assert.equal(
    parseDesktopControlEvent(
      event({
        request_id: "u",
        target_version: "1",
        manifest_path: "/m",
        auto_install: "true",
      }),
    )?.request.auto_install,
    false,
    "auto_install is true only for the boolean true",
  );

  // Without a ticket, digest, or Space origin the request still reaches the
  // shell, which applies its own fallback and refusal rules.
  assert.deepEqual(
    parseDesktopControlEvent(event({ request_id: "u", target_version: "1", manifest_path: "/m" })),
    {
      type: "desktop_update",
      request: {
        request_id: "u",
        target_version: "1",
        manifest_path: "/m",
        expected_sha256: null,
        space_url: null,
        desktop_feed_ticket: null,
        auto_install: false,
      },
    },
  );

  assert.deepEqual(
    parseDesktopControlEvent(JSON.stringify({ event: "desktop_update_ack", request_id: "u-1" })),
    { type: "desktop_update_ack", request_id: "u-1" },
  );
  for (const line of [
    JSON.stringify({ event: "desktop_update_ack" }),
    JSON.stringify({ event: "desktop_update_ack", request_id: "" }),
    JSON.stringify({ event: "desktop_update_ack", request_id: 7 }),
    JSON.stringify({ event: "desktop_update_ack", request_id: null }),
  ]) {
    assert.equal(parseDesktopControlEvent(line), null, line);
  }

  // An event without the request's identity, or the old stderr record shape,
  // is not an update request.
  for (const line of [
    event({ request_id: "", target_version: "1", manifest_path: "/m" }),
    event({ request_id: "u", target_version: "", manifest_path: "/m" }),
    event({
      request_id: "u",
      target_version: "1",
      manifest_path: "https://evil.example/manifest",
    }),
    event({ request_id: "u", target_version: "1", manifest_path: "//evil.example/manifest" }),
    event({ request_id: "u", target_version: "1", manifest_path: "manifest" }),
    event({ request_id: 7, target_version: "1", manifest_path: "/m" }),
    JSON.stringify({
      service: "neha-computer",
      target: "neha::computer",
      event: "computer.update.desktop",
      request_id: "u",
      target_version: "1",
      manifest_path: "/m",
    }),
    "not json",
  ]) {
    assert.equal(parseDesktopControlEvent(line), null, line);
  }
  // The Computer's own token never appears in the request the shell reads.
  const withToken = parseDesktopControlEvent(
    event({
      request_id: "u",
      target_version: "1",
      manifest_path: "/m",
      token: "never expose this",
    }),
  );
  assert.equal(withToken.type, "desktop_update");
  assert.equal("token" in withToken.request, false);
  assert.equal(JSON.stringify(withToken).includes("never expose this"), false);
});

test("a Desktop feed ticket is redacted before daemon output reaches a log", () => {
  const ticket = "short-lived-ticket";
  const valid = JSON.stringify({
    event: "desktop_update",
    request_id: "update-1",
    desktop_feed_ticket: ticket,
  });
  const safe = redactLocalComputerLogLine(valid);
  assert.equal(safe.includes(ticket), false);
  assert.equal(JSON.parse(safe).desktop_feed_ticket, "[redacted]");
  assert.equal(valid.includes(ticket), true, "the input is not mutated");

  // A truncated, prefixed, escaped, or text-form record is not valid JSON; the
  // text fallback still removes the ticket.
  for (const line of [
    `{"event":"desktop_update","desktop_feed_ticket":"${ticket}`,
    `prefix {"event":"desktop_update","desktop_feed_ticket":"${ticket}"} suffix`,
    `{\\"desktop_feed_ticket\\":\\"${ticket}\\"}`,
    `desktop_feed_ticket=${ticket}`,
    `desktop_feed_ticket: ${ticket}`,
    `[computer] desktop_feed_ticket=${ticket}, other=1`,
    `desktop_feed_ticket=["${ticket}`,
    JSON.stringify({ event: "unknown", message: `desktop_feed_ticket=${ticket}` }),
    JSON.stringify({ event: "desktop_update", desktop_feed_ticket: [ticket] }),
  ]) {
    const redacted = redactLocalComputerLogLine(line);
    assert.equal(redacted.includes(ticket), false, line);
    assert.equal(redacted.includes("[redacted]"), true, line);
  }
  assert.equal(redactLocalComputerLogLine(valid), safe, "redaction is stable");
  assert.equal(redactLocalComputerLogLine("not json"), "not json");
  assert.equal(
    redactLocalComputerLogLine("desktop_feed_ticket without a value"),
    "desktop_feed_ticket without a value",
  );
});
