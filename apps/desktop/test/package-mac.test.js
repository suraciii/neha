const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { before, test } = require("node:test");

let mac;
let library;

before(async () => {
  [mac, library] = await Promise.all([
    import("../scripts/package-mac.mjs"),
    import("../scripts/package-library.mjs"),
  ]);
});

test("defaults to arm64, release profile, and never publishes", () => {
  assert.deepEqual(mac.parseArgs([], "arm64"), {
    arch: "arm64",
    publish: "never",
    profile: "release",
  });
  assert.deepEqual(mac.parseArgs([], "x64"), {
    arch: "arm64",
    publish: "never",
    profile: "release",
  });
});

test("parses architecture, version, profile, and publish overrides", () => {
  assert.deepEqual(
    mac.parseArgs(
      [
        "--arch",
        "arm64",
        "--version",
        "2026.12.2",
        "--publish",
        "always",
        "--profile",
        "release-fast",
      ],
      "arm64",
    ),
    {
      arch: "arm64",
      version: "2026.12.2",
      publish: "always",
      profile: "release-fast",
    },
  );
  // pnpm forwards the separator from `pnpm package:mac -- --arch arm64`.
  assert.deepEqual(mac.parseArgs(["--", "--arch", "arm64"], "arm64"), {
    arch: "arm64",
    publish: "never",
    profile: "release",
  });
});

test("maps Apple Silicon package architecture to its Rust target and Mach-O architecture", () => {
  assert.equal(mac.rustTarget("arm64"), "aarch64-apple-darwin");
  assert.equal(mac.binaryArchitecture("arm64"), "arm64");
});

test("rejects malformed or unsupported package arguments", () => {
  for (const argv of [
    ["--arch", "x64"],
    ["--arch", "universal"],
    ["--version", "1.2"],
    ["--version", "01.2.3"],
    ["--version", "1.99.0"],
    ["--version", "2025.12.1"],
    ["--version", "2026.13.1"],
    ["--version", "2026.12.0-beta.99"],
    ["--version", "2026.12.1-rc1"],
    ["--publish", "onError"],
    ["--profile", "dev"],
    ["--profile"],
    ["--arch"],
    ["--version", "--publish", "always"],
    ["--unknown", "value"],
  ]) {
    assert.throws(() => mac.parseArgs(argv), undefined, argv.join(" "));
  }
  assert.throws(() => mac.rustTarget("x64"));
  assert.throws(() => mac.rustTarget("universal"));
  assert.throws(() => mac.binaryArchitecture("x64"));
  assert.throws(() => mac.appDirectoryCandidates("x64"));
  assert.throws(() => mac.appDirectoryCandidates("universal"));
  assert.equal(mac.parseArgs(["--version", "2026.12.0-beta.1"]).version, "2026.12.0-beta.1");
});

test("accepts only the matching single-architecture sidecar", () => {
  assert.deepEqual(mac.assertBinaryArchitecture("arm64\n", "arm64"), ["arm64"]);
  assert.throws(() => mac.assertBinaryArchitecture("x86_64\n", "arm64"));
  assert.throws(() => mac.assertBinaryArchitecture("arm64 x86_64\n", "arm64"));
  assert.throws(() => mac.assertBinaryArchitecture("", "arm64"));
});

test("checks both electron-builder output directory conventions", () => {
  assert.deepEqual(mac.appDirectoryCandidates("arm64"), ["mac", "mac-arm64"]);
});

test("cleans every app output directory and stale artifacts for the target architecture", (t) => {
  assert.deepEqual(mac.appOutputDirectories(), ["mac", "mac-arm64"]);
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "neha-mac-dist-"));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  fs.mkdirSync(path.join(dir, "mac-arm64"));
  for (const name of [
    "Neha-0.1.0-preview-mac-arm64.dmg",
    "Neha-0.1.0-preview-mac-arm64.dmg.blockmap",
    "Neha-0.1.0-preview-mac-arm64.zip",
    "Neha-0.1.0-preview-mac-arm64.zip.blockmap",
    "README.txt",
    "latest-mac.yml",
  ]) {
    fs.writeFileSync(path.join(dir, name), "stale");
  }
  mac.cleanAppDirectories(dir, "arm64");
  assert.equal(fs.existsSync(path.join(dir, "mac-arm64")), false);
  assert.deepEqual(fs.readdirSync(dir), ["README.txt"]);
  assert.throws(() => mac.cleanAppDirectories(dir, "x64"));
  assert.throws(() => mac.cleanAppDirectories(dir, "universal"));
  assert.throws(() => mac.cleanAppDirectories(dir, "arm64|x64"));
});

test("builds without publishing and only adds the signing overrides the mode needs", () => {
  const options = { arch: "arm64", publish: "never" };
  const expected = [
    "--mac",
    "dmg",
    "zip",
    "--arm64",
    "--publish",
    "never",
    "--config.extraMetadata.version=1.2.3",
  ];
  assert.deepEqual(mac.electronBuilderArgs(options, "1.2.3", { signed: false, notarize: false }), [
    ...expected,
    "--config.mac.identity=-",
  ]);
  assert.deepEqual(mac.electronBuilderArgs(options, "1.2.3", { signed: true, notarize: false }), [
    ...expected,
    "--config.mac.forceCodeSigning=true",
  ]);
  assert.deepEqual(mac.electronBuilderArgs(options, "1.2.3", { signed: true, notarize: true }), [
    ...expected,
    "--config.mac.forceCodeSigning=true",
    "--config.mac.notarize=true",
  ]);
  // Even a release build is written locally first; verification precedes upload.
  assert.deepEqual(
    mac.electronBuilderArgs({ arch: "arm64", publish: "always" }, "1.2.3", {
      signed: true,
      notarize: true,
    }),
    [...expected, "--config.mac.forceCodeSigning=true", "--config.mac.notarize=true"],
  );
});

test("names verified build assets separately from per-architecture upload assets", () => {
  assert.deepEqual(mac.releaseAssetNames("1.2.3", "arm64"), [
    "Neha-1.2.3-mac-arm64.dmg",
    "Neha-1.2.3-mac-arm64.zip",
    "Neha-1.2.3-mac-arm64.zip.blockmap",
  ]);
  assert.deepEqual(mac.packageAssetNames("1.2.3", "arm64"), [
    "Neha-1.2.3-mac-arm64.dmg",
    "Neha-1.2.3-mac-arm64.zip",
    "Neha-1.2.3-mac-arm64.zip.blockmap",
    "latest-mac.yml",
  ]);
});

test("validates that latest-mac.yml names the injected version and target ZIP", () => {
  const valid = [
    "version: 0.2.0",
    "files:",
    "  - url: Neha-0.2.0-mac-arm64.zip",
    "    sha512: abc",
    "path: Neha-0.2.0-mac-arm64.zip",
  ].join("\n");
  const nestedVersionOnly = [
    "files:",
    "  - url: Neha-0.2.0-mac-arm64.zip",
    "    version: 0.2.0",
    "path: Neha-0.2.0-mac-arm64.zip",
  ].join("\n");
  assert.doesNotThrow(() => mac.assertMacUpdateManifest(valid, "0.2.0", "arm64"));
  assert.throws(() => mac.assertMacUpdateManifest(nestedVersionOnly, "0.2.0", "arm64"));
  assert.throws(() => mac.assertMacUpdateManifest(valid, "0.3.0", "arm64"));
  assert.throws(() => mac.assertMacUpdateManifest(valid, "0.2.0", "x64"));
});

test("marks ad-hoc local macOS previews as prereleases so the updater never treats them as Stable", () => {
  assert.equal(
    mac.resolveMacVersion(
      "2026.12.1",
      { arch: "arm64", publish: "never" },
      { signed: false, notarize: false },
      {},
    ),
    "2026.12.1-preview",
  );
  assert.equal(
    mac.resolveMacVersion(
      "2026.12.1",
      { arch: "arm64", publish: "never" },
      { signed: false, notarize: false },
      {
        NEHA_DESKTOP_UPDATE_CHANNEL: "nightly",
        GITHUB_RUN_NUMBER: "42",
        GITHUB_SHA: "fe3c569a1b2c3d4e5f6a7b8c9d0e1f2",
      },
    ),
    "0.0.42-ci.gfe3c569",
  );
  assert.equal(
    mac.resolveMacVersion(
      "2026.12.1",
      { arch: "arm64", publish: "never" },
      { signed: true, notarize: false },
      {},
    ),
    "2026.12.1",
  );
  assert.equal(
    mac.resolveMacVersion(
      "2026.12.1",
      { arch: "arm64", version: "2026.12.2", publish: "never" },
      { signed: false, notarize: false },
      {},
    ),
    "2026.12.2",
  );
  // A nightly version already carries its prerelease; a preview suffix would
  // make it a different, later-sorting test build.
  assert.equal(
    mac.resolveMacVersion(
      "2026.12.1",
      { arch: "arm64", publish: "never" },
      { signed: false, notarize: false },
      { NEHA_DESKTOP_UPDATE_CHANNEL: "nightly", GITHUB_RUN_NUMBER: "42", GITHUB_SHA: "abcdef0" },
    ),
    "0.0.42-ci.gabcdef0",
  );
  // An explicit version still validates the channel and the version itself.
  assert.equal(
    mac.resolveMacVersion(
      "2026.12.1",
      { arch: "arm64", version: "2026.12.0-beta.1", publish: "never" },
      { signed: false, notarize: false },
      { NEHA_DESKTOP_UPDATE_CHANNEL: "beta" },
    ),
    "2026.12.0-beta.1",
  );
  // A Beta package is already prerelease; an unsigned one gets no extra suffix.
  assert.equal(
    mac.resolveMacVersion(
      "2026.12.0-beta.1",
      { arch: "arm64", publish: "never" },
      { signed: false, notarize: false },
      {},
    ),
    "2026.12.0-beta.1",
  );
  assert.throws(() =>
    mac.resolveMacVersion(
      "2026.12.1",
      { arch: "arm64", version: "1.99.0", publish: "never" },
      { signed: false, notarize: false },
      {},
    ),
  );
  // A Nightly channel cannot carry an explicit Stable version as its package.
  assert.throws(() =>
    mac.resolveMacVersion(
      "2026.12.1",
      { arch: "arm64", version: "2026.12.1", publish: "always" },
      { signed: true, notarize: true },
      { NEHA_DESKTOP_UPDATE_CHANNEL: "nightly", GITHUB_RUN_NUMBER: "42", GITHUB_SHA: "fe3c569" },
    ),
  );
});

test("refuses to publish an unsigned, unnotarized, or mismatched macOS package", () => {
  assert.doesNotThrow(() =>
    mac.assertPublishable("never", { signed: false, notarize: false }, "2026.12.1-preview"),
  );
  assert.doesNotThrow(() =>
    mac.assertPublishable("always", { signed: true, notarize: true }, "2026.12.1", "2026.12.1", {}),
  );
  assert.throws(() =>
    mac.assertPublishable(
      "always",
      { signed: false, notarize: false },
      "2026.12.1",
      "2026.12.1",
      {},
    ),
  );
  assert.throws(() =>
    mac.assertPublishable(
      "always",
      { signed: true, notarize: false },
      "2026.12.1",
      "2026.12.1",
      {},
    ),
  );
  assert.throws(() =>
    mac.assertPublishable("always", { signed: true, notarize: true }, "2026.12.2", "2026.12.1", {}),
  );
  assert.throws(() =>
    mac.assertPublishable("always", { signed: true, notarize: true }, "1.99.0", "1.99.0", {}),
  );
  assert.throws(() =>
    mac.assertPublishable(
      "always",
      { signed: true, notarize: true },
      "2026.12.1-ci.gfe3c569",
      "2026.12.1",
      {},
    ),
  );
  assert.throws(() =>
    mac.assertPublishable(
      "always",
      { signed: true, notarize: true },
      "2026.12.1-preview",
      "2026.12.1",
      {},
    ),
  );
  // A Beta release may publish on the Beta channel, never on the Stable channel,
  // and a Stable version never publishes on the Beta channel.
  assert.throws(() =>
    mac.assertPublishable(
      "always",
      { signed: true, notarize: true },
      "2026.12.0-beta.1",
      "2026.12.0-beta.1",
      {},
    ),
  );
  assert.doesNotThrow(() =>
    mac.assertPublishable(
      "always",
      { signed: true, notarize: true },
      "2026.12.0-beta.1",
      "2026.12.0-beta.1",
      { NEHA_DESKTOP_UPDATE_CHANNEL: "beta" },
    ),
  );
  assert.throws(() =>
    mac.assertPublishable("always", { signed: true, notarize: true }, "2026.12.1", "2026.12.1", {
      NEHA_DESKTOP_UPDATE_CHANNEL: "beta",
    }),
  );
  // Only the Stable channel may publish, even with matching CalVer versions.
  for (const env of [
    { NEHA_DESKTOP_UPDATE_CHANNEL: "nightly", GITHUB_RUN_NUMBER: "42", GITHUB_SHA: "fe3c569" },
  ]) {
    assert.throws(() =>
      mac.assertPublishable(
        "always",
        { signed: true, notarize: true },
        "2026.12.1",
        "2026.12.1",
        env,
      ),
    );
  }
  assert.throws(
    () =>
      mac.assertPublishable(
        "always",
        { signed: true, notarize: true },
        "2026.12.1",
        "2026.12.1",
        { NEHA_DESKTOP_UPDATE_CHANNEL: "stable" },
        null,
        "release-fast",
      ),
    /requires the release Cargo profile/,
  );
  assert.doesNotThrow(() =>
    mac.assertPublishable("always", { signed: true, notarize: true }, "2026.12.1", "2026.12.1", {
      NEHA_DESKTOP_UPDATE_CHANNEL: "stable",
    }),
  );
});

test("reads the workspace version rather than a package version", () => {
  const manifest = [
    "[package]",
    'version = "9.9.9"',
    "[workspace.package]",
    'version = "2026.12.1" # release',
    "[workspace.dependencies]",
    'version = "8.8.8"',
  ].join("\n");
  assert.equal(library.parseWorkspaceVersion(manifest), "2026.12.1");
});

test("rejects missing or out-of-range workspace versions", () => {
  assert.throws(() => library.parseWorkspaceVersion('[package]\nversion = "2026.12.1"'));
  assert.throws(() => library.parseWorkspaceVersion('[workspace.package]\nedition = "2024"'));
  assert.throws(() => library.parseWorkspaceVersion('[workspace.package]\nversion = "1.2"'));
  assert.throws(() => library.parseWorkspaceVersion('[workspace.package]\nversion = "2025.12.1"'));
  assert.throws(() => library.parseWorkspaceVersion('[workspace.package]\nversion = "2026.13.1"'));
  assert.throws(() =>
    library.parseWorkspaceVersion('[workspace.package]\nversion = "2026.12.0-beta.99"'),
  );
  assert.throws(() => library.parseWorkspaceVersion('[workspace.package]\nversion = "2215.12.1"'));
  assert.throws(() => library.parseWorkspaceVersion('[workspace.package]\nversion = "02026.12.1"'));
  assert.equal(
    library.parseWorkspaceVersion('[workspace.package]\nversion = "2026.12.0-beta.1"'),
    "2026.12.0-beta.1",
  );
  assert.equal(
    library.parseWorkspaceVersion('[workspace.package]\nversion = "2026.12.0"'),
    "2026.12.0",
  );
  assert.throws(() => library.resolvePackageVersion("1.2.3.4", {}));
  assert.throws(() => library.resolvePackageVersion("2025.12.1", {}));
});

test("packages CalVer for Stable and a run-scoped prerelease for Nightly", () => {
  assert.equal(library.resolvePackageVersion("2026.12.1", {}), "2026.12.1");
  assert.equal(
    library.resolvePackageVersion("2026.12.1", { NEHA_DESKTOP_UPDATE_CHANNEL: "stable" }),
    "2026.12.1",
  );
  assert.equal(
    library.resolvePackageVersion("2026.12.1", {
      NEHA_DESKTOP_UPDATE_CHANNEL: "nightly",
      GITHUB_RUN_NUMBER: "42",
      GITHUB_SHA: "fe3c569a1b2c3d4e5f6a7b8c9d0e1f2",
    }),
    "0.0.42-ci.gfe3c569",
  );
  // Without CI inputs, the local nightly fallback stays a test build and keeps
  // a positive Android versionCode.
  assert.deepEqual(library.resolveNightlyVersion({}), {
    version: "0.0.0-ci.local",
    versionCode: 1,
  });
  assert.equal(
    library.resolvePackageVersion("2026.12.1", { NEHA_DESKTOP_UPDATE_CHANNEL: "nightly" }),
    "0.0.0-ci.local",
  );
  assert.equal(library.resolvePackageVersion("2026.12.0-beta.1", {}), "2026.12.0-beta.1");
  assert.equal(
    library.resolvePackageVersion("2026.12.0-beta.1", { NEHA_DESKTOP_UPDATE_CHANNEL: "beta" }),
    "2026.12.0-beta.1",
  );
  for (const env of [
    { NEHA_DESKTOP_UPDATE_CHANNEL: "nightly", GITHUB_RUN_NUMBER: "65536", GITHUB_SHA: "fe3c569" },
    { NEHA_DESKTOP_UPDATE_CHANNEL: "nightly", GITHUB_RUN_NUMBER: "0", GITHUB_SHA: "fe3c569" },
    { NEHA_DESKTOP_UPDATE_CHANNEL: "nightly", GITHUB_RUN_NUMBER: "42/bad", GITHUB_SHA: "fe3c569" },
    { NEHA_DESKTOP_UPDATE_CHANNEL: "nightly", GITHUB_RUN_NUMBER: "42", GITHUB_SHA: "not-a-sha" },
    { NEHA_DESKTOP_UPDATE_CHANNEL: "nightly", GITHUB_RUN_NUMBER: "42" },
  ]) {
    assert.throws(
      () => library.resolvePackageVersion("2026.12.1", env),
      undefined,
      JSON.stringify(env),
    );
  }
});

test("disables certificate discovery unless signing credentials are complete", () => {
  assert.deepEqual(mac.signingConfiguration({}), { signed: false, notarize: false });
  assert.deepEqual(mac.signingConfiguration({ CSC_LINK: "certificate.p12" }), {
    signed: false,
    notarize: false,
  });
});

test("enables notarization only with signing and all Apple API credentials", () => {
  const signing = { CSC_LINK: "certificate.p12", CSC_KEY_PASSWORD: "secret" };
  assert.deepEqual(mac.signingConfiguration(signing), { signed: true, notarize: false });
  assert.deepEqual(
    mac.signingConfiguration({
      ...signing,
      APPLE_API_KEY: "key.p8",
      APPLE_API_KEY_ID: "KEY123",
      APPLE_API_ISSUER: "issuer",
    }),
    { signed: true, notarize: true },
  );
  assert.equal(
    mac.signingConfiguration({
      ...signing,
      APPLE_API_KEY: "key.p8",
      APPLE_API_KEY_ID: "KEY123",
    }).notarize,
    false,
  );
});

test("removes empty certificate variables so an unsigned preview stays preview", () => {
  const environment = mac.packagingEnvironment(
    {
      PATH: "/usr/bin",
      CSC_LINK: "",
      CSC_KEY_PASSWORD: "",
      APPLE_API_KEY: "key.p8",
      APPLE_API_KEY_ID: "KEY123",
      APPLE_API_ISSUER: "issuer",
      APPLE_ID: "owner@example.com",
    },
    { signed: false, notarize: false },
  );
  assert.equal(Object.hasOwn(environment, "CSC_LINK"), false);
  assert.equal(Object.hasOwn(environment, "CSC_KEY_PASSWORD"), false);
  assert.equal(Object.hasOwn(environment, "APPLE_API_KEY"), false);
  assert.equal(Object.hasOwn(environment, "APPLE_ID"), false);
  assert.equal(environment.CSC_IDENTITY_AUTO_DISCOVERY, "false");
  assert.equal(environment.PATH, "/usr/bin");

  const signed = mac.packagingEnvironment(
    {
      CSC_LINK: "certificate.p12",
      CSC_KEY_PASSWORD: "secret",
      APPLE_API_KEY: "key.p8",
      APPLE_API_KEY_ID: "KEY123",
      APPLE_API_ISSUER: "issuer",
      APPLE_ID: "ambient@example.com",
      APPLE_KEYCHAIN_PROFILE: "ambient-profile",
    },
    { signed: true, notarize: true },
  );
  assert.equal(signed.CSC_LINK, "certificate.p12");
  assert.equal(signed.CSC_IDENTITY_AUTO_DISCOVERY, "true");
  assert.equal(signed.APPLE_API_KEY, "key.p8");
  assert.equal(Object.hasOwn(signed, "APPLE_ID"), false);
  assert.equal(Object.hasOwn(signed, "APPLE_KEYCHAIN_PROFILE"), false);
});

test("recognizes the hardened runtime code-signing flag", () => {
  assert.equal(mac.hasRuntimeCodeSign("CodeDirectory flags=0x10000(runtime) hashes=12"), true);
  assert.equal(mac.hasRuntimeCodeSign("CodeDirectory flags=0x10001(adhoc,runtime)"), true);
  assert.equal(mac.hasRuntimeCodeSign("CodeDirectory flags=0x0(adhoc)"), false);
  assert.equal(mac.hasRuntimeCodeSign("no code directory"), false);
});

test("refuses to package macOS artifacts on another host", () => {
  assert.doesNotThrow(() => mac.assertMacOS("darwin"));
  assert.throws(() => mac.assertMacOS("linux"));
  assert.throws(() => mac.assertMacOS("win32"));
});

test("the macOS package declares microphone use, ULFO DMG format, and the audio-input entitlement", () => {
  const manifest = JSON.parse(fs.readFileSync(path.join(__dirname, "..", "package.json"), "utf8"));
  assert.equal(manifest.build.dmg.format, "ULFO");
  assert.equal(
    manifest.build.mac.extendInfo.NSMicrophoneUsageDescription,
    "Neha uses the microphone for voice input.",
  );
  for (const file of ["entitlements.mac.plist", "entitlements.mac.inherit.plist"]) {
    const plist = fs.readFileSync(path.join(__dirname, "..", "build", file), "utf8");
    assert.match(plist, /<key>com\.apple\.security\.device\.audio-input<\/key>\s*<true\/>/, file);
  }
});

test("enforces fail-closed macOS signing credential gating and verifies full extraResources", () => {
  assert.deepEqual(mac.assertMacSigningPolicy({}), { signed: false, notarize: false });
  assert.throws(() => mac.assertMacSigningPolicy({ CSC_LINK: "cert.p12" }));
  assert.throws(() => mac.assertMacSigningPolicy({ CSC_KEY_PASSWORD: "secret" }));
  assert.throws(() =>
    mac.assertMacSigningPolicy({
      CSC_LINK: "cert.p12",
      CSC_KEY_PASSWORD: "secret",
      APPLE_API_KEY: "key.p8",
    }),
  );
  assert.throws(() =>
    mac.assertMacSigningPolicy({
      APPLE_API_KEY: "key.p8",
      APPLE_API_KEY_ID: "KEY1",
      APPLE_API_ISSUER: "ISSUER",
    }),
  );
  assert.throws(() => mac.assertMacSigningPolicy({ REQUIRE_MAC_SIGNING: "true" }));
  assert.deepEqual(
    mac.assertMacSigningPolicy({
      CSC_LINK: "cert.p12",
      CSC_KEY_PASSWORD: "secret",
      APPLE_API_KEY: "key.p8",
      APPLE_API_KEY_ID: "KEY1",
      APPLE_API_ISSUER: "ISSUER",
      REQUIRE_MAC_SIGNING: "true",
    }),
    { signed: true, notarize: true },
  );

  const expected = mac.expectedMacResources();
  for (const name of [
    "neha",
    "app-update.yml",
    "checksums-v1.4.1.txt",
    "manifest-v0.4.0-alpha.1.json",
    "manifest-v1.json",
    "sitecustomize.py",
    "office-engine/manifest-v1.json",
    "icon.png",
    "trayTemplate.png",
    "trayTemplate@2x.png",
  ]) {
    assert.ok(expected.includes(name), `missing expected macOS resource: ${name}`);
  }
});

test("supports side-by-side dev flavor packaging for macOS and refuses publishing dev builds", (t) => {
  assert.deepEqual(mac.parseArgs(["--arch", "arm64", "--flavor", "dev"], "x64"), {
    arch: "arm64",
    publish: "never",
    profile: "release",
    flavor: "dev",
  });
  assert.throws(() => mac.parseArgs(["--flavor", "canary"], "arm64"), /unknown --flavor/);
  assert.throws(() => mac.parseArgs(["--flavor", "   "], "arm64"), /--flavor requires a value/);

  assert.deepEqual(mac.releaseAssetNames("2026.12.1-preview", "arm64", "dev"), [
    "Neha-Dev-2026.12.1-preview-mac-arm64.dmg",
    "Neha-Dev-2026.12.1-preview-mac-arm64.zip",
    "Neha-Dev-2026.12.1-preview-mac-arm64.zip.blockmap",
  ]);
  // Dev builds opt out of auto-update manifests (`publish: null`), so neither
  // latest-mac.yml nor app-update.yml is expected.
  assert.deepEqual(mac.packageAssetNames("2026.12.1-preview", "arm64", "dev"), [
    "Neha-Dev-2026.12.1-preview-mac-arm64.dmg",
    "Neha-Dev-2026.12.1-preview-mac-arm64.zip",
    "Neha-Dev-2026.12.1-preview-mac-arm64.zip.blockmap",
  ]);
  assert.equal(mac.expectedMacResources("dev").includes("app-update.yml"), false);
  assert.equal(mac.expectedMacResources("stable").includes("app-update.yml"), true);

  const devManifest = [
    "version: 2026.12.1-preview",
    "files:",
    "  - url: Neha-Dev-2026.12.1-preview-mac-arm64.zip",
    "path: Neha-Dev-2026.12.1-preview-mac-arm64.zip",
  ].join("\n");
  assert.doesNotThrow(() =>
    mac.assertMacUpdateManifest(devManifest, "2026.12.1-preview", "arm64", "dev"),
  );
  assert.throws(() =>
    mac.assertMacUpdateManifest(devManifest, "2026.12.1-preview", "arm64", "stable"),
  );

  // Dev builds must never be published to the official release feed.
  assert.throws(
    () =>
      mac.assertPublishable(
        "always",
        { signed: true, notarize: true },
        "2026.12.1",
        "2026.12.1",
        {},
        "dev",
      ),
    /dev builds cannot be published/,
  );

  // cleanAppDirectories isolates stable and dev artifacts in both directions.
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "neha-mac-dev-dist-"));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  fs.writeFileSync(path.join(dir, "Neha-Dev-0.1.0-mac-arm64.dmg"), "dev");
  fs.writeFileSync(path.join(dir, "Neha-0.1.0-mac-arm64.dmg"), "stable");
  fs.writeFileSync(path.join(dir, "latest-mac.yml"), "stable-manifest");
  mac.cleanAppDirectories(dir, "arm64", "dev");
  assert.deepEqual(fs.readdirSync(dir).sort(), ["Neha-0.1.0-mac-arm64.dmg", "latest-mac.yml"]);

  fs.writeFileSync(path.join(dir, "Neha-Dev-0.1.0-mac-arm64.dmg"), "dev");
  mac.cleanAppDirectories(dir, "arm64", "stable");
  assert.deepEqual(fs.readdirSync(dir), ["Neha-Dev-0.1.0-mac-arm64.dmg"]);

  // writeFlavorConfig writes a valid dev config and cleans up its temp directory completely.
  const written = library.writeFlavorConfig(
    path.join(__dirname, ".."),
    library.identityForFlavor("dev"),
  );
  try {
    const parsed = JSON.parse(fs.readFileSync(written.path, "utf8"));
    assert.equal(parsed.appId, "ai.neha.desktop.dev");
    assert.equal(parsed.productName, "Neha Dev");
    assert.equal(parsed.publish, null);
    assert.equal(parsed.mac.icon, "build/dev/icon.icns");
    // biome-ignore lint/suspicious/noTemplateCurlyInString: electron-builder expands ${version} at package time.
    assert.equal(parsed.dmg.title, "Neha Dev ${version}");
    assert.equal(parsed.dmg.format, "ULFO");
    assert.match(parsed.mac.extendInfo.NSScreenCaptureUsageDescription, /^Neha Dev uses /);
    assert.ok(
      parsed.mac.extraResources.some(
        (entry) => entry.from === "build/dev/trayTemplate.png" && entry.to === "trayTemplate.png",
      ),
    );
  } finally {
    written.cleanup();
  }
  assert.equal(fs.existsSync(path.dirname(written.path)), false);
});

test("resolves the Nightly generic feed overlay only for signed and notarized macOS builds", () => {
  const env = {
    NEHA_DESKTOP_UPDATE_CHANNEL: "nightly",
    NEHA_NIGHTLY_FEED_URL: "https://updates.example/nightly",
  };
  assert.deepEqual(
    library.nightlyUpdateConfig(env, {
      platform: "darwin",
      signing: { signed: true, notarize: true },
    }),
    {
      publish: [{ provider: "generic", url: "https://updates.example/nightly" }],
      detectUpdateChannel: false,
    },
  );
  assert.deepEqual(
    library.nightlyUpdateConfig(env, {
      platform: "darwin",
      signing: { signed: false, notarize: false },
    }),
    { publish: null },
  );
  assert.deepEqual(
    library.nightlyUpdateConfig(env, {
      platform: "darwin",
      signing: { signed: true, notarize: false },
    }),
    { publish: null },
  );
  assert.equal(
    library.nightlyUpdateConfig(
      { NEHA_DESKTOP_UPDATE_CHANNEL: "stable", NEHA_NIGHTLY_FEED_URL: env.NEHA_NIGHTLY_FEED_URL },
      { platform: "darwin", signing: { signed: true, notarize: true } },
    ),
    null,
  );
  assert.equal(
    library.nightlyUpdateConfig(
      { NEHA_DESKTOP_UPDATE_CHANNEL: "nightly" },
      { platform: "darwin", signing: { signed: true, notarize: true } },
    ),
    null,
  );
  assert.equal(
    library.nightlyUpdateConfig(
      { NEHA_DESKTOP_UPDATE_CHANNEL: "nightly" },
      { platform: "darwin", signing: { signed: false, notarize: false } },
    ),
    null,
  );

  // An unsigned Nightly with a configured feed drops update metadata.
  assert.deepEqual(
    mac.packageAssetNames("0.0.42-ci.gabcdef0", "arm64", "stable", { updateManifest: false }),
    [
      "Neha-0.0.42-ci.gabcdef0-mac-arm64.dmg",
      "Neha-0.0.42-ci.gabcdef0-mac-arm64.zip",
      "Neha-0.0.42-ci.gabcdef0-mac-arm64.zip.blockmap",
    ],
  );
  assert.equal(
    mac.expectedMacResources("stable", { updateManifest: false }).includes("app-update.yml"),
    false,
  );

  const written = library.writeFlavorConfig(
    path.join(__dirname, ".."),
    library.identityForFlavor("stable"),
    library.nightlyUpdateConfig(env, {
      platform: "darwin",
      signing: { signed: true, notarize: true },
    }),
  );
  try {
    const parsed = JSON.parse(fs.readFileSync(written.path, "utf8"));
    assert.deepEqual(parsed.publish, [
      { provider: "generic", url: "https://updates.example/nightly" },
    ]);
    assert.equal(parsed.detectUpdateChannel, false);
    assert.equal(parsed.appId, "ai.neha.desktop");
  } finally {
    written.cleanup();
  }

  const unsigned = library.writeFlavorConfig(
    path.join(__dirname, ".."),
    library.identityForFlavor("stable"),
    library.nightlyUpdateConfig(env, {
      platform: "darwin",
      signing: { signed: false, notarize: false },
    }),
  );
  try {
    const parsed = JSON.parse(fs.readFileSync(unsigned.path, "utf8"));
    assert.equal(parsed.publish, null);
    assert.equal(parsed.detectUpdateChannel, undefined);
  } finally {
    unsigned.cleanup();
  }
});

test("rejects non-HTTPS or malformed Nightly feed URLs and normalizes trailing slashes", () => {
  const nightly = (feedUrl) =>
    library.nightlyUpdateConfig(
      { NEHA_DESKTOP_UPDATE_CHANNEL: "nightly", NEHA_NIGHTLY_FEED_URL: feedUrl },
      { platform: "darwin", signing: { signed: true, notarize: true } },
    );
  assert.deepEqual(nightly("https://updates.example/nightly/"), {
    publish: [{ provider: "generic", url: "https://updates.example/nightly" }],
    detectUpdateChannel: false,
  });
  for (const feedUrl of [
    "http://updates.example/nightly",
    "updates.example/nightly",
    "https://updates.example/nightly?channel=nightly",
    "https://updates.example/nightly#feed",
    "https://user:secret@updates.example/nightly",
  ]) {
    assert.throws(() => nightly(feedUrl), undefined, feedUrl);
  }
});
