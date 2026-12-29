const assert = require("node:assert/strict");
const { test } = require("node:test");

const {
  SPACE_DATA_REFUSED,
  parseStartupErrorLine,
  parseStartupLine,
  parseStartupRefusal,
  startupUrl,
} = require("../src/startup");

test("parses the Space's startup lines", () => {
  assert.deepEqual(parseStartupLine("Neha is listening on http://127.0.0.1:4100"), {
    listening: "http://127.0.0.1:4100",
  });
  assert.equal(parseStartupLine("Invite: http://127.0.0.1:4100/invite#secret"), null);
  assert.deepEqual(parseStartupLine("Setup: http://neha-abc.localhost:4100/setup#secret"), {
    setup: "http://neha-abc.localhost:4100/setup#secret",
  });
  assert.deepEqual(parseStartupLine("Open in a browser: http://neha-abc.localhost:4100/"), {
    browser: "http://neha-abc.localhost:4100/",
  });
  // A Dual-Origin start (Remote Access on) prints the local browser host
  // instead of the single-origin line.
  assert.deepEqual(parseStartupLine("Local browser: http://neha-abc.localhost:4100"), {
    browser: "http://neha-abc.localhost:4100",
  });
  assert.deepEqual(parseStartupLine("Remote browser: https://my-pc.tailnet.ts.net"), null);
  // Relay status lines from `neha serve --relay`; the connected line names
  // the external origin the relay serves for this computer.
  assert.deepEqual(
    parseStartupLine("Relay status: connected https://abcdefghijklmnop.relay.example.com"),
    { relay: "connected", relayOrigin: "https://abcdefghijklmnop.relay.example.com" },
  );
  assert.deepEqual(parseStartupLine("Relay status: disconnected"), {
    relay: "disconnected",
  });
  assert.deepEqual(parseStartupLine("Relay status: auth_failed"), {
    relay: "auth_failed",
  });
  assert.equal(parseStartupLine("Relay status: connected"), null);
  assert.equal(parseStartupLine("Relay status: something_else"), null);
  // Only a whole status line counts: a log line that merely mentions the
  // phrase, or carries trailing prose, must not move the shell's relay state.
  assert.equal(
    parseStartupLine("warning: Relay status: connected https://abcdefghijklmnop.relay.example.com"),
    null,
  );
  assert.equal(parseStartupLine(" Relay status: disconnected"), null);
  assert.equal(parseStartupLine("Relay status: disconnected trailing"), null);
  assert.equal(
    parseStartupLine("Relay status: connected https://abc.relay.example.com extra"),
    null,
  );
  assert.equal(parseStartupLine("Press Ctrl-C to stop."), null);
});

test("parses Direct access status lines as whole lines", () => {
  assert.deepEqual(parseStartupLine("Direct access: ready abcdefgh12345678"), {
    direct: "ready",
    directSlug: "abcdefgh12345678",
  });
  assert.deepEqual(parseStartupLine("Direct relay status: connected"), {
    directRelay: "connected",
  });
  assert.deepEqual(parseStartupLine("Direct relay status: disconnected"), {
    directRelay: "disconnected",
  });
  assert.deepEqual(parseStartupLine("Direct relay status: auth_failed"), {
    directRelay: "auth_failed",
  });
  assert.equal(parseStartupLine("Direct access: ready"), null);
  assert.equal(parseStartupLine("warning: Direct access: ready abcdefgh12345678"), null);
  assert.equal(parseStartupLine("Direct relay status: connected extra"), null);
  assert.equal(parseStartupLine("Direct access: ready abcdefgh12345678 extra"), null);
});

test("first launch keeps the Setup fragment ahead of the plain browser origin", () => {
  const origin = "http://neha-abc.localhost:4100";
  assert.equal(
    startupUrl(
      {
        setup: `${origin}/setup#secret`,
        browser: origin,
      },
      origin,
    ),
    `${origin}/setup#secret`,
  );
  assert.equal(startupUrl({ browser: origin }, origin), origin);
  assert.equal(startupUrl({}, origin), `${origin}/`);
});

test("recognizes the structured store refusal only with exit status 3", () => {
  const line =
    'NEHA_STARTUP_ERROR {"code":"space_store_refused","space_id":"0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b","reason":"previous projection rebuild did not finish"}';
  assert.equal(SPACE_DATA_REFUSED, 3);
  assert.deepEqual(parseStartupErrorLine(line), {
    code: "space_store_refused",
    spaceId: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b",
    reason: "previous projection rebuild did not finish",
  });
  // Tracing lines may surround the diagnostic, and a Windows newline is fine.
  const stderr = `{"level":"error","message":"starting"}\r\n${line}\r\n`;
  assert.deepEqual(parseStartupRefusal(stderr, 3), {
    spaceRefused: true,
    spaceId: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b",
    reason: "previous projection rebuild did not finish",
  });
  // Only exit 3 with the line is a refusal: stray lines and other exits are
  // ordinary start failures.
  assert.equal(parseStartupRefusal(stderr, 1), null);
  assert.equal(parseStartupRefusal(stderr, null), null);
  assert.equal(parseStartupRefusal("Error: database error", 3), null);
  assert.equal(parseStartupErrorLine(`warning: ${line}`), null);
  assert.equal(parseStartupErrorLine('NEHA_STARTUP_ERROR {"code":"something_else"}'), null);
  assert.equal(
    parseStartupErrorLine('NEHA_STARTUP_ERROR {"code":"space_store_refused","space_id":""}'),
    null,
  );
  assert.equal(parseStartupErrorLine("NEHA_STARTUP_ERROR not json"), null);
});
