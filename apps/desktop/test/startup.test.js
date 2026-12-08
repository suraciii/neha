const assert = require("node:assert/strict");
const { test } = require("node:test");

const { parseStartupLine, startupUrl } = require("../src/startup");

test("parses the Space's startup lines", () => {
  assert.deepEqual(parseStartupLine("Neha is listening on http://127.0.0.1:4100"), {
    listening: "http://127.0.0.1:4100",
  });
  assert.deepEqual(parseStartupLine("Invite: http://127.0.0.1:4100/invite#secret"), {
    invite: "http://127.0.0.1:4100/invite#secret",
  });
  assert.deepEqual(
    parseStartupLine("Setup: http://neha-abc.localhost:4100/setup#secret"),
    { setup: "http://neha-abc.localhost:4100/setup#secret" },
  );
  assert.deepEqual(
    parseStartupLine("Open in a browser: http://neha-abc.localhost:4100/invite#secret"),
    { browser: "http://neha-abc.localhost:4100/invite#secret" },
  );
  assert.equal(parseStartupLine("Press Ctrl-C to stop."), null);
});

test("first launch keeps the Setup fragment ahead of the plain browser origin", () => {
  const origin = "http://neha-abc.localhost:4100";
  assert.equal(
    startupUrl({
      setup: `${origin}/setup#secret`,
      invite: `${origin}/space-invite#other`,
      browser: origin,
    }, origin),
    `${origin}/setup#secret`,
  );
  assert.equal(
    startupUrl({ invite: `${origin}/space-invite#secret`, browser: origin }, origin),
    `${origin}/space-invite#secret`,
  );
  assert.equal(startupUrl({ browser: origin }, origin), origin);
  assert.equal(startupUrl({}, origin), `${origin}/`);
});
