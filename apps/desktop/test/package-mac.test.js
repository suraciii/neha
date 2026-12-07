const assert = require("node:assert/strict");
const { before, test } = require("node:test");

let mac;
let library;

before(async () => {
  [mac, library] = await Promise.all([
    import("../scripts/package-mac.mjs"),
    import("../scripts/package-library.mjs"),
  ]);
});

test("defaults to the host architecture and never publishes", () => {
  assert.deepEqual(mac.parseArgs([], "arm64"), { arch: "arm64", publish: "never" });
  assert.deepEqual(mac.parseArgs([], "x64"), { arch: "x64", publish: "never" });
  assert.deepEqual(mac.parseArgs([], "ia32"), { arch: "x64", publish: "never" });
});

test("parses architecture, version, and publish overrides", () => {
  assert.deepEqual(mac.parseArgs(["--arch", "x64", "--version", "1.2.3", "--publish", "always"], "arm64"), {
    arch: "x64",
    version: "1.2.3",
    publish: "always",
  });
  // pnpm forwards the separator from `pnpm package:mac -- --arch arm64`.
  assert.deepEqual(mac.parseArgs(["--", "--arch", "arm64"], "x64"), {
    arch: "arm64",
    publish: "never",
  });
});

test("maps each package architecture to its Rust target and Mach-O architecture", () => {
  assert.equal(mac.rustTarget("arm64"), "aarch64-apple-darwin");
  assert.equal(mac.rustTarget("x64"), "x86_64-apple-darwin");
  assert.equal(mac.binaryArchitecture("arm64"), "arm64");
  assert.equal(mac.binaryArchitecture("x64"), "x86_64");
});

test("rejects malformed or unsupported package arguments", () => {
  for (const argv of [
    ["--arch", "universal"],
    ["--version", "1.2"],
    ["--version", "01.2.3"],
    ["--publish", "onError"],
    ["--arch"],
    ["--version", "--publish", "always"],
    ["--unknown", "value"],
  ]) {
    assert.throws(() => mac.parseArgs(argv), undefined, argv.join(" "));
  }
  assert.throws(() => mac.rustTarget("universal"));
  assert.throws(() => mac.appDirectoryCandidates("universal"));
});

test("accepts only the matching single-architecture sidecar", () => {
  assert.deepEqual(mac.assertBinaryArchitecture("arm64\n", "arm64"), ["arm64"]);
  assert.deepEqual(mac.assertBinaryArchitecture("x86_64\n", "x64"), ["x86_64"]);
  assert.throws(() => mac.assertBinaryArchitecture("x86_64\n", "arm64"));
  assert.throws(() => mac.assertBinaryArchitecture("arm64 x86_64\n", "arm64"));
  assert.throws(() => mac.assertBinaryArchitecture("", "arm64"));
});

test("checks both electron-builder output directory conventions", () => {
  assert.deepEqual(mac.appDirectoryCandidates("arm64"), ["mac", "mac-arm64"]);
  assert.deepEqual(mac.appDirectoryCandidates("x64"), ["mac-x64", "mac"]);
});

test("cleans every app output directory used by either host architecture", () => {
  assert.deepEqual(mac.appOutputDirectories(), ["mac", "mac-arm64", "mac-x64"]);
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
  assert.deepEqual(
    mac.electronBuilderArgs(options, "1.2.3", { signed: false, notarize: false }),
    [...expected, "--config.mac.identity=-"],
  );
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
    mac.electronBuilderArgs(
      { arch: "arm64", publish: "always" },
      "1.2.3",
      { signed: true, notarize: true },
    ),
    [
      ...expected,
      "--config.mac.forceCodeSigning=true",
      "--config.mac.notarize=true",
    ],
  );
});

test("names every verified release asset", () => {
  assert.deepEqual(mac.releaseAssetNames("1.2.3", "arm64"), [
    "Neha-1.2.3-mac-arm64.dmg",
    "Neha-1.2.3-mac-arm64.zip",
    "Neha-1.2.3-mac-arm64.zip.blockmap",
    "latest-mac.yml",
  ]);
});

test("refuses to publish an unsigned or unnotarized macOS package", () => {
  assert.doesNotThrow(() => mac.assertPublishable("never", { signed: false, notarize: false }));
  assert.doesNotThrow(() => mac.assertPublishable("always", { signed: true, notarize: true }));
  assert.throws(() => mac.assertPublishable("always", { signed: false, notarize: false }));
  assert.throws(() => mac.assertPublishable("always", { signed: true, notarize: false }));
});

test("reads the workspace version rather than a package version", () => {
  const manifest = [
    "[package]",
    'version = "9.9.9"',
    "[workspace.package]",
    'version = "0.1.0" # release',
    "[workspace.dependencies]",
    'version = "8.8.8"',
  ].join("\n");
  assert.equal(library.parseWorkspaceVersion(manifest), "0.1.0");
});

test("rejects missing or invalid workspace versions", () => {
  assert.throws(() => library.parseWorkspaceVersion('[package]\nversion = "1.2.3"'));
  assert.throws(() => library.parseWorkspaceVersion('[workspace.package]\nedition = "2024"'));
  assert.throws(() => library.parseWorkspaceVersion('[workspace.package]\nversion = "1.2"'));
  assert.throws(() => library.resolvePackageVersion("1.2.3.4"));
});

test("adds the nightly run suffix only for the nightly channel", () => {
  assert.equal(library.resolvePackageVersion("0.1.0", {}), "0.1.0");
  assert.equal(
    library.resolvePackageVersion("0.1.0", {
      NEHA_DESKTOP_UPDATE_CHANNEL: "nightly",
      GITHUB_RUN_NUMBER: "42",
    }),
    "0.1.0-nightly.42",
  );
  assert.equal(
    library.resolvePackageVersion("0.1.0", { NEHA_DESKTOP_UPDATE_CHANNEL: "nightly" }),
    "0.1.0-nightly.local",
  );
  assert.throws(() => library.resolvePackageVersion("0.1.0", {
    NEHA_DESKTOP_UPDATE_CHANNEL: "nightly",
    GITHUB_RUN_NUMBER: "42/bad",
  }));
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
  assert.equal(mac.signingConfiguration({
    ...signing,
    APPLE_API_KEY: "key.p8",
    APPLE_API_KEY_ID: "KEY123",
  }).notarize, false);
});

test("removes empty certificate variables so an unsigned preview stays preview", () => {
  const environment = mac.packagingEnvironment({
    PATH: "/usr/bin",
    CSC_LINK: "",
    CSC_KEY_PASSWORD: "",
    APPLE_API_KEY: "key.p8",
    APPLE_API_KEY_ID: "KEY123",
    APPLE_API_ISSUER: "issuer",
    APPLE_ID: "owner@example.com",
  }, { signed: false, notarize: false });
  assert.equal(Object.hasOwn(environment, "CSC_LINK"), false);
  assert.equal(Object.hasOwn(environment, "CSC_KEY_PASSWORD"), false);
  assert.equal(Object.hasOwn(environment, "APPLE_API_KEY"), false);
  assert.equal(Object.hasOwn(environment, "APPLE_ID"), false);
  assert.equal(environment.CSC_IDENTITY_AUTO_DISCOVERY, "false");
  assert.equal(environment.PATH, "/usr/bin");

  const signed = mac.packagingEnvironment({
    CSC_LINK: "certificate.p12",
    CSC_KEY_PASSWORD: "secret",
    APPLE_API_KEY: "key.p8",
    APPLE_API_KEY_ID: "KEY123",
    APPLE_API_ISSUER: "issuer",
  }, { signed: true, notarize: true });
  assert.equal(signed.CSC_LINK, "certificate.p12");
  assert.equal(signed.CSC_IDENTITY_AUTO_DISCOVERY, "true");
  assert.equal(signed.APPLE_API_KEY, "key.p8");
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
