const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");

const ipc = require("../src/ipc");
const selection = require("../src/selection");

const fixturePath = path.resolve(
  __dirname,
  "../../../crates/neha/fixtures/cross-runtime-parity.json",
);
const fixture = JSON.parse(fs.readFileSync(fixturePath, "utf8"));

test("console_paths parity with shared golden fixture", () => {
  assert.ok(fixture.console_paths.length > 0);
  for (const entry of fixture.console_paths) {
    assert.equal(selection.isConsolePath(entry.path), entry.is_console, entry.path);
  }
});

test("subdomain_labels parity with shared golden fixture", () => {
  assert.ok(fixture.subdomain_labels.length > 0);
  for (const entry of fixture.subdomain_labels) {
    assert.equal(
      selection.isDirectSubdomainOf(`https://${entry.label}.example.com`, "https://example.com"),
      entry.valid,
      entry.label,
    );
  }
});

test("direct_subdomains parity with shared golden fixture", () => {
  assert.ok(fixture.direct_subdomains.length > 0);
  for (const entry of fixture.direct_subdomains) {
    assert.equal(
      selection.isDirectSubdomainOf(entry.candidate, entry.root),
      entry.allowed,
      `${entry.root} <- ${entry.candidate}`,
    );
  }
});

test("root_handoffs parity with shared golden fixture", () => {
  assert.ok(fixture.root_handoffs.length > 0);
  for (const entry of fixture.root_handoffs) {
    const actual = selection.rootHandoff(entry.root, entry.url);
    if (entry.expected_origin === null) {
      assert.equal(actual, null, `${entry.root} -> ${entry.url}`);
    } else {
      assert.deepEqual(
        actual,
        { key: entry.expected_origin, url: entry.expected_url },
        `${entry.root} -> ${entry.url}`,
      );
    }
  }
});

test("canonical_root_logins parity with shared golden fixture", () => {
  assert.ok(fixture.canonical_root_logins.length > 0);
  for (const entry of fixture.canonical_root_logins) {
    assert.equal(
      selection.canonicalRootLogin(entry.root, entry.url),
      entry.allowed,
      `${entry.root} -> ${entry.url}`,
    );
  }
});

test("space_to_root_targets parity with shared golden fixture", () => {
  assert.ok(fixture.space_to_root_targets.length > 0);
  for (const entry of fixture.space_to_root_targets) {
    assert.equal(
      selection.isSpaceToRootTarget(entry.root, entry.url),
      entry.allowed,
      `${entry.root} -> ${entry.url}`,
    );
  }
});

test("cookies parity with shared golden fixture", () => {
  assert.ok(fixture.cookies.length > 0);
  for (const entry of fixture.cookies) {
    assert.equal(selection.isHostCookie(entry.name), entry.is_host, `host:${entry.name}`);
    assert.equal(selection.isSpaceCookie(entry.name), entry.is_space, `space:${entry.name}`);
  }
});

test("canonical_local_redirects parity with shared golden fixture", () => {
  assert.ok(fixture.canonical_local_redirects.length > 0);
  for (const entry of fixture.canonical_local_redirects) {
    assert.equal(
      selection.canonicalLocalRedirect(entry.from, entry.next),
      entry.allowed,
      `${entry.from} -> ${entry.next}`,
    );
  }
});

test("bot_folder_names parity with shared golden fixture", () => {
  assert.ok(fixture.bot_folder_names.length > 0);
  for (const entry of fixture.bot_folder_names) {
    assert.equal(ipc.isSafeBotFolderName(entry.name), entry.safe, entry.name);
  }
});
