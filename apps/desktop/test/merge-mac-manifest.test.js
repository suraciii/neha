const assert = require("node:assert/strict");
const { before, test } = require("node:test");

let merge;

before(async () => {
  merge = await import("../scripts/merge-mac-manifest.mjs");
});

const ARM64_MANIFEST = [
  "version: 2026.12.1",
  "files:",
  "  - url: Neha-2026.12.1-mac-arm64.zip",
  "    sha512: arm64zipsha==",
  "    size: 111111",
  "    blockMapSize: 2222",
  "  - url: Neha-2026.12.1-mac-arm64.dmg",
  "    sha512: arm64dmgsha==",
  "    size: 112233",
  "path: Neha-2026.12.1-mac-arm64.zip",
  "sha512: arm64zipsha==",
  "releaseDate: '2026-12-21T01:00:00.000Z'",
  "",
].join("\n");

const X64_MANIFEST = [
  "version: 2026.12.1",
  "files:",
  "  - url: Neha-2026.12.1-mac-x64.zip",
  "    sha512: x64zipsha==",
  "    size: 222222",
  "    blockMapSize: 3333",
  "  - url: Neha-2026.12.1-mac-x64.dmg",
  "    sha512: x64dmgsha==",
  "    size: 223344",
  "path: Neha-2026.12.1-mac-x64.zip",
  "sha512: x64zipsha==",
  "releaseDate: '2026-12-21T02:00:00.000Z'",
  "",
].join("\n");

test("merges arm64 and x64 manifests into one dual-architecture latest-mac.yml", () => {
  const output = merge.mergeMacManifests(ARM64_MANIFEST, X64_MANIFEST, {
    expectedVersion: "2026.12.1",
  });
  const parsed = merge.parseMacManifest(output);

  assert.equal(parsed.version, "2026.12.1");
  assert.equal(parsed.path, "Neha-2026.12.1-mac-x64.zip");
  assert.equal(parsed.sha512, "x64zipsha==");
  assert.equal(parsed.releaseDate, "2026-12-21T02:00:00.000Z");
  assert.deepEqual(parsed.files, [
    {
      url: "Neha-2026.12.1-mac-arm64.zip",
      sha512: "arm64zipsha==",
      size: 111111,
      blockMapSize: 2222,
    },
    {
      url: "Neha-2026.12.1-mac-arm64.dmg",
      sha512: "arm64dmgsha==",
      size: 112233,
    },
    {
      url: "Neha-2026.12.1-mac-x64.zip",
      sha512: "x64zipsha==",
      size: 222222,
      blockMapSize: 3333,
    },
    {
      url: "Neha-2026.12.1-mac-x64.dmg",
      sha512: "x64dmgsha==",
      size: 223344,
    },
  ]);
});

test("supports CalVer beta versions in merged manifests", () => {
  const arm = ARM64_MANIFEST.replaceAll("2026.12.1", "2026.12.0-beta.2");
  const x64 = X64_MANIFEST.replaceAll("2026.12.1", "2026.12.0-beta.2");
  const output = merge.mergeMacManifests(arm, x64, { expectedVersion: "2026.12.0-beta.2" });
  const parsed = merge.parseMacManifest(output);
  assert.equal(parsed.version, "2026.12.0-beta.2");
  assert.equal(parsed.files[0].url, "Neha-2026.12.0-beta.2-mac-arm64.zip");
  assert.equal(parsed.files[2].url, "Neha-2026.12.0-beta.2-mac-x64.zip");
});

test("rejects mismatched versions, missing architecture ZIPs, duplicate entries, and bad CLI args", () => {
  assert.throws(
    () =>
      merge.mergeMacManifests(ARM64_MANIFEST, X64_MANIFEST.replaceAll("2026.12.1", "2026.12.2")),
    /versions do not match/,
  );
  assert.throws(
    () => merge.mergeMacManifests(ARM64_MANIFEST, X64_MANIFEST, { expectedVersion: "2026.12.9" }),
    /does not match expected/,
  );
  assert.throws(
    () => merge.mergeMacManifests(X64_MANIFEST, X64_MANIFEST),
    /arm64 manifest does not contain/,
  );
  assert.throws(
    () => merge.mergeMacManifests(ARM64_MANIFEST, ARM64_MANIFEST),
    /x64 manifest does not contain/,
  );
  assert.throws(
    () => merge.parseMacManifest("files:\n  - url: a.zip\n"),
    /missing top-level version/,
  );
  assert.throws(() => merge.parseArgs(["--arm64", "a.yml"]), /usage:/);
  assert.throws(() => merge.parseArgs(["--unknown", "x"]), /unknown argument/);
  assert.deepEqual(
    merge.parseArgs([
      "--arm64",
      "a.yml",
      "--x64",
      "b.yml",
      "--output",
      "out.yml",
      "--version",
      "2026.12.1",
    ]),
    { arm64: "a.yml", x64: "b.yml", output: "out.yml", version: "2026.12.1" },
  );
});
