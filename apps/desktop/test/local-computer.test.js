const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { test } = require("node:test");

const { localComputerId } = require("../src/local-computer");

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

test("returns null for a missing or unreadable pairing", (t) => {
  assert.equal(localComputerId(path.join(os.tmpdir(), "missing-computer.json"), "http://127.0.0.1:7337"), null);
  const file = fixture(t, "not json");
  assert.equal(localComputerId(file, "http://127.0.0.1:7337"), null);
});
