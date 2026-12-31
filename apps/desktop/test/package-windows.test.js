const assert = require("node:assert/strict");
const path = require("node:path");
const { before, test } = require("node:test");

let win;

before(async () => {
  win = await import("../scripts/package-windows.mjs");
});

test("allows unsigned Windows builds when no signing secrets are set", () => {
  assert.deepEqual(win.windowsSigningConfiguration({}), { signed: false });
  assert.deepEqual(
    win.windowsSigningConfiguration({ WIN_CSC_LINK: "  ", WIN_CSC_KEY_PASSWORD: "" }),
    { signed: false },
  );
});

test("fails closed on half-configured Windows signing secrets or REQUIRE_WIN_SIGNING=true", () => {
  assert.throws(
    () => win.windowsSigningConfiguration({ WIN_CSC_LINK: "cert.pfx" }),
    /WIN_CSC_LINK and WIN_CSC_KEY_PASSWORD/,
  );
  assert.throws(
    () => win.windowsSigningConfiguration({ WIN_CSC_KEY_PASSWORD: "secret" }),
    /WIN_CSC_LINK and WIN_CSC_KEY_PASSWORD/,
  );
  assert.throws(
    () => win.windowsSigningConfiguration({ REQUIRE_WIN_SIGNING: "true" }),
    /REQUIRE_WIN_SIGNING=true/,
  );
  assert.deepEqual(
    win.windowsSigningConfiguration({
      WIN_CSC_LINK: "base64-pfx",
      WIN_CSC_KEY_PASSWORD: "secret",
      REQUIRE_WIN_SIGNING: "true",
    }),
    { signed: true },
  );
});

test("sets CSC_IDENTITY_AUTO_DISCOVERY=false only for unsigned Windows builds", () => {
  const unsignedEnv = win.packagingEnvironment(
    {
      PATH: "C:\\Windows",
      WIN_CSC_LINK: "",
      WIN_CSC_KEY_PASSWORD: "",
      CSC_LINK: "ambient",
      CSC_KEY_PASSWORD: "ambient-pw",
    },
    { signed: false },
  );
  assert.equal(unsignedEnv.CSC_IDENTITY_AUTO_DISCOVERY, "false");
  assert.equal(Object.hasOwn(unsignedEnv, "WIN_CSC_LINK"), false);
  assert.equal(Object.hasOwn(unsignedEnv, "WIN_CSC_KEY_PASSWORD"), false);
  assert.equal(Object.hasOwn(unsignedEnv, "CSC_LINK"), false);
  assert.equal(Object.hasOwn(unsignedEnv, "CSC_KEY_PASSWORD"), false);

  const signedEnv = win.packagingEnvironment(
    {
      PATH: "C:\\Windows",
      CSC_IDENTITY_AUTO_DISCOVERY: "false",
      WIN_CSC_LINK: "  cert-data  ",
      WIN_CSC_KEY_PASSWORD: "  pass  ",
    },
    { signed: true },
  );
  assert.equal(Object.hasOwn(signedEnv, "CSC_IDENTITY_AUTO_DISCOVERY"), false);
  assert.equal(signedEnv.WIN_CSC_LINK, "cert-data");
  assert.equal(signedEnv.WIN_CSC_KEY_PASSWORD, "pass");
});

test("enables forceCodeSigning, signAndEditExecutable, and verifyUpdateCodeSignature only when signed", () => {
  const base = [
    "--win",
    "nsis",
    "--x64",
    "--publish",
    "never",
    "--config.extraMetadata.version=2026.12.1",
  ];
  assert.deepEqual(win.electronBuilderArgs("2026.12.1", { signed: false }), base);
  assert.deepEqual(win.electronBuilderArgs("2026.12.1", { signed: true }), [
    ...base,
    "--config.win.forceCodeSigning=true",
    "--config.win.signAndEditExecutable=true",
    "--config.win.verifyUpdateCodeSignature=true",
  ]);
});

test("checks all three signed Windows binaries and validates latest.yml version", () => {
  const dir = path.join("apps", "desktop", "dist");
  assert.deepEqual(win.signedBinaryPaths(dir, "2026.12.1"), [
    path.join(dir, "win-unpacked", "resources", "neha.exe"),
    path.join(dir, "win-unpacked", "Neha.exe"),
    path.join(dir, "Neha-Setup-2026.12.1.exe"),
  ]);

  assert.doesNotThrow(() =>
    win.assertWindowsUpdateManifest(
      "version: 2026.12.1\npath: Neha-Setup-2026.12.1.exe\n",
      "2026.12.1",
    ),
  );
  assert.doesNotThrow(() =>
    win.assertWindowsUpdateManifest("version: '2026.12.0-beta.1'\n", "2026.12.0-beta.1"),
  );
  assert.throws(() => win.assertWindowsUpdateManifest("version: 2026.12.2\n", "2026.12.1"));

  const cmd = win.authenticodeVerificationCommand("C:\\Users\\O'Brien\\$tmp\\Neha.exe");
  assert.ok(
    cmd.includes("Get-AuthenticodeSignature -LiteralPath 'C:\\Users\\O''Brien\\$tmp\\Neha.exe'"),
  );
  assert.ok(cmd.includes("$sig.Status -ne 'Valid'"));
  assert.ok(cmd.includes("$($sig.Path)"));
  assert.equal(cmd.includes("for C:\\Users"), false);
});

test("supports side-by-side dev flavor packaging for Windows", async () => {
  const library = await import("../scripts/package-library.mjs");
  const pkg = require("../package.json");

  assert.deepEqual(win.parseArgs([], {}), { flavor: "stable", profile: "release" });
  assert.deepEqual(win.parseArgs([], { NEHA_DESKTOP_FLAVOR: "dev" }), {
    flavor: "dev",
    profile: "release",
  });
  assert.deepEqual(win.parseArgs(["--", "--flavor", "dev"], {}), {
    flavor: "dev",
    profile: "release",
  });
  assert.deepEqual(win.parseArgs(["--", "--profile", "release-fast"], {}), {
    flavor: "stable",
    profile: "release-fast",
  });
  assert.throws(() => win.parseArgs(["--flavor", "canary"], {}), /unknown --flavor/);
  assert.throws(() => win.parseArgs(["--flavor", "   "], {}), /--flavor requires a value/);
  assert.throws(() => win.parseArgs(["--profile", "dev"], {}), /unknown --profile/);
  assert.throws(() => win.parseArgs(["--profile"], {}), /--profile requires a value/);
  assert.throws(() => win.parseArgs(["--unknown"], {}), /unknown argument/);

  const devConfig = library.flavorBuilderConfig(pkg.build, library.identityForFlavor("dev"));
  assert.equal(devConfig.appId, "ai.neha.desktop.dev");
  assert.equal(devConfig.productName, "Neha Dev");
  assert.equal(devConfig.extraMetadata.nehaFlavor, "dev");
  assert.deepEqual(devConfig.protocols, [{ name: "Neha Dev", schemes: ["neha-dev"] }]);
  assert.equal(devConfig.publish, null);
  assert.equal(devConfig.win.icon, "build/dev/icon.ico");
  // biome-ignore lint/suspicious/noTemplateCurlyInString: electron-builder expands ${version} and ${ext} at package time.
  assert.equal(devConfig.nsis.artifactName, "Neha-Dev-Setup-${version}.${ext}");
  assert.ok(
    devConfig.extraResources.some(
      (entry) => entry.from === "build/dev/icon.png" && entry.to === "icon.png",
    ),
  );
  assert.ok(
    devConfig.win.extraResources.some(
      (entry) => entry.from === "build/dev/icon.ico" && entry.to === "icon.ico",
    ),
  );

  const dir = path.join("apps", "desktop", "dist");
  assert.deepEqual(win.signedBinaryPaths(dir, "2026.12.1", "dev"), [
    path.join(dir, "win-unpacked", "resources", "neha.exe"),
    path.join(dir, "win-unpacked", "Neha Dev.exe"),
    path.join(dir, "Neha-Dev-Setup-2026.12.1.exe"),
  ]);
  assert.deepEqual(win.electronBuilderArgs("2026.12.1", { signed: false }, "/tmp/dev.json"), [
    "--win",
    "nsis",
    "--x64",
    "--publish",
    "never",
    "--config",
    "/tmp/dev.json",
    "--config.extraMetadata.version=2026.12.1",
  ]);
});

test("writes the Nightly generic feed overlay for Windows even when unsigned", async () => {
  const library = await import("../scripts/package-library.mjs");
  const env = {
    NEHA_DESKTOP_UPDATE_CHANNEL: "nightly",
    NEHA_NIGHTLY_FEED_URL: "https://updates.example/nightly",
  };
  assert.deepEqual(library.nightlyUpdateConfig(env, { platform: "win" }), {
    publish: [{ provider: "generic", url: "https://updates.example/nightly" }],
    detectUpdateChannel: false,
  });
  assert.equal(
    library.nightlyUpdateConfig(
      { NEHA_DESKTOP_UPDATE_CHANNEL: "stable", NEHA_NIGHTLY_FEED_URL: env.NEHA_NIGHTLY_FEED_URL },
      { platform: "win" },
    ),
    null,
  );
  assert.equal(
    library.nightlyUpdateConfig({ NEHA_DESKTOP_UPDATE_CHANNEL: "nightly" }, { platform: "win" }),
    null,
  );
});

test("rejects non-HTTPS or malformed Nightly feed URLs and normalizes trailing slashes", async () => {
  const library = await import("../scripts/package-library.mjs");
  const nightly = (feedUrl) =>
    library.nightlyUpdateConfig(
      { NEHA_DESKTOP_UPDATE_CHANNEL: "nightly", NEHA_NIGHTLY_FEED_URL: feedUrl },
      { platform: "win" },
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

test("releaseUpdateConfig points Stable and Beta builds at <NEHA_RELEASE_BASE_URL>/desktop", async () => {
  const library = await import("../scripts/package-library.mjs");
  assert.equal(library.releaseUpdateConfig({ NEHA_DESKTOP_UPDATE_CHANNEL: "stable" }), null);
  assert.deepEqual(
    library.releaseUpdateConfig({
      NEHA_DESKTOP_UPDATE_CHANNEL: "stable",
      NEHA_RELEASE_BASE_URL: "https://dl.example.com/releases/",
    }),
    {
      publish: [{ provider: "generic", url: "https://dl.example.com/releases/desktop" }],
      detectUpdateChannel: false,
    },
  );
  assert.deepEqual(
    library.desktopUpdateConfig(
      {
        NEHA_DESKTOP_UPDATE_CHANNEL: "beta",
        NEHA_RELEASE_BASE_URL: "https://dl.example.com/releases",
      },
      { platform: "darwin" },
    ),
    {
      publish: [{ provider: "generic", url: "https://dl.example.com/releases/desktop" }],
      detectUpdateChannel: false,
    },
  );
  assert.equal(
    library.releaseUpdateConfig({
      NEHA_DESKTOP_UPDATE_CHANNEL: "nightly",
      NEHA_RELEASE_BASE_URL: "https://dl.example.com/releases",
    }),
    null,
  );
  for (const bad of [
    "http://dl.example.com/releases",
    "https://dl.example.com",
    "https://dl.example.com/",
  ]) {
    assert.throws(() =>
      library.releaseUpdateConfig({
        NEHA_DESKTOP_UPDATE_CHANNEL: "stable",
        NEHA_RELEASE_BASE_URL: bad,
      }),
    );
  }
});
