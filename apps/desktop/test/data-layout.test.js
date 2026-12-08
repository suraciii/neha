const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { test } = require("node:test");

const {
  LEGACY_ENTRIES,
  archiveLegacyHome,
  hasLegacyLayout,
} = require("../src/data-layout");

test("archives the old flat Space home without moving a unified home", (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "neha-layout-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const home = path.join(root, "space");
  fs.mkdirSync(path.join(home, "db"), { recursive: true });
  fs.writeFileSync(path.join(home, "db", "neha.sqlite3"), "old record");
  fs.mkdirSync(path.join(home, "secrets"), { recursive: true });
  fs.writeFileSync(path.join(home, "secrets", "master.key"), "old key");
  fs.mkdirSync(path.join(home, "blobs"), { recursive: true });
  fs.writeFileSync(path.join(home, "blobs", "file"), "old file");
  assert.equal(hasLegacyLayout(home), true);

  const archived = archiveLegacyHome(home, "2026-12-08T00-00-00-000Z");
  assert.equal(archived, path.join(root, "neha.home.alpha-2026-12-08T00-00-00-000Z"));
  assert.equal(fs.existsSync(home), false);
  assert.equal(
    fs.readFileSync(path.join(archived, "db", "neha.sqlite3"), "utf8"),
    "old record",
  );
  assert.equal(
    fs.readFileSync(path.join(archived, "secrets", "master.key"), "utf8"),
    "old key",
  );
  assert.equal(fs.readFileSync(path.join(archived, "blobs", "file"), "utf8"), "old file");

  fs.mkdirSync(path.join(home, "host"), { recursive: true });
  fs.mkdirSync(path.join(home, "spaces"), { recursive: true });
  assert.equal(hasLegacyLayout(home), false);
  assert.equal(archiveLegacyHome(home, "unused"), null);
});

test("archives a partially restored old home without a database directory", (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "neha-legacy-partial-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const home = path.join(root, "space");
  fs.mkdirSync(path.join(home, "secrets"), { recursive: true });
  fs.writeFileSync(path.join(home, "secrets", "master.key"), "old key");
  fs.mkdirSync(path.join(home, "blobs"), { recursive: true });
  fs.writeFileSync(path.join(home, "blobs", "file"), "old file");
  assert.equal(hasLegacyLayout(home), true);
  const archived = archiveLegacyHome(home, "test");
  assert.ok(archived);
  assert.equal(
    fs.readFileSync(path.join(archived, "secrets", "master.key"), "utf8"),
    "old key",
  );
  assert.equal(fs.readFileSync(path.join(archived, "blobs", "file"), "utf8"), "old file");
});

test("a multi-Space root with only Host secrets is not a flat Space home", (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "neha-legacy-multi-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  fs.mkdirSync(path.join(root, "secrets"));
  fs.writeFileSync(path.join(root, "secrets", "host.key"), "host key");
  fs.writeFileSync(path.join(root, "config.toml"), "[storage]\nbackend = \"s3\"\n");
  assert.equal(hasLegacyLayout(root), false);
  assert.equal(archiveLegacyHome(root, "test"), null);
});

test("recognizes every legacy root entry and avoids archive name collisions", (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "neha-layout-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  for (const [index, name] of LEGACY_ENTRIES.entries()) {
    const home = path.join(root, `space-${index}`);
    const target = path.join(home, name);
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.writeFileSync(target, name);
    assert.equal(hasLegacyLayout(home), true, name);
  }
  const home = path.join(root, "collision");
  fs.mkdirSync(home);
  fs.writeFileSync(path.join(home, "identity.db"), "old identity");
  fs.mkdirSync(path.join(root, "neha.home.alpha-stamp"));
  assert.equal(
    archiveLegacyHome(home, "stamp"),
    path.join(root, "neha.home.alpha-stamp-1"),
  );
});
