// Builds the macOS sidecar and UI, stages them as Electron extra resources,
// and produces an architecture-specific DMG and ZIP. Run from apps/desktop.
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import {
  cargoProfileDirectory,
  desktopUpdateConfig,
  identityForFlavor,
  isPrerelease,
  nightlyUpdateConfig,
  parseCalVer,
  parseCargoProfile,
  parseWorkspaceVersion,
  releaseChannel,
  resolvePackageFlavor,
  resolvePackageVersion,
  writeFlavorConfig,
} from "./package-library.mjs";

const desktop = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
const repo = path.resolve(desktop, "../..");
const resources = path.join(desktop, "resources");
const uiEntries = ["index.html", "desktop.html", "spaces.html"];
const notarizationVariables = ["APPLE_API_KEY", "APPLE_API_KEY_ID", "APPLE_API_ISSUER"];

export function defaultArch(_hostArch = "arm64") {
  return "arm64";
}

export function parseArgs(argv, hostArch = process.arch) {
  const options = { arch: defaultArch(hostArch), publish: "never", profile: "release" };
  // pnpm keeps the `--` of `pnpm package:mac -- --arch arm64`, so accept it.
  let index = argv[0] === "--" ? 1 : 0;
  for (; index < argv.length; index += 1) {
    const flag = argv[index];
    if (!["--arch", "--version", "--publish", "--flavor", "--profile"].includes(flag)) {
      throw new Error(`unknown argument: ${flag}`);
    }
    const value = argv[index + 1];
    if (!value || value.trim() === "" || value.startsWith("--")) {
      throw new Error(`${flag} requires a value`);
    }
    index += 1;
    if (flag === "--arch") {
      if (value !== "arm64") {
        throw new Error(`unsupported architecture: ${value}`);
      }
      options.arch = value;
    } else if (flag === "--publish") {
      if (!["never", "always"].includes(value)) {
        throw new Error(`unsupported publish mode: ${value}`);
      }
      options.publish = value;
    } else if (flag === "--flavor") {
      options.flavor = identityForFlavor(value, "--flavor").id;
    } else if (flag === "--profile") {
      options.profile = parseCargoProfile(value, "--profile");
    } else {
      parseCalVer(value, "version");
      options.version = value;
    }
  }
  return options;
}

export function rustTarget(arch) {
  if (arch === "arm64") return "aarch64-apple-darwin";
  throw new Error(`unsupported architecture: ${arch}`);
}

export function binaryArchitecture(arch) {
  if (arch === "arm64") return "arm64";
  throw new Error(`unsupported architecture: ${arch}`);
}

export function assertBinaryArchitecture(output, arch, label = "sidecar") {
  const actual = output.trim().split(/\s+/).filter(Boolean);
  const expected = binaryArchitecture(arch);
  if (actual.length !== 1 || actual[0] !== expected) {
    throw new Error(
      `${label} architecture mismatch: expected ${expected}, got ${actual.join(" ") || "none"}`,
    );
  }
  return actual;
}

/**
 * Resolves the package version for a macOS build.
 *
 * Explicit `--version` wins, and Nightly builds already carry
 * `0.0.<run>-ci.g<sha7>`. An ad-hoc local preview without either gets
 * `-preview` so the shell's update checker treats it as a test build rather
 * than trying to run Squirrel.Mac on an unsigned bundle.
 */
export function resolveMacVersion(workspaceVersion, options, signing, env = process.env) {
  // An unknown channel is refused even when an explicit version would be used:
  // the caller should not discover later that the channel never took effect.
  const channel = releaseChannel(env);
  if (options.version) {
    if (channel === "nightly") {
      throw new Error("a Nightly build cannot use an explicit release --version");
    }
    parseCalVer(options.version, "version");
    return options.version;
  }
  const resolved = resolvePackageVersion(workspaceVersion, env);
  if (!signing.signed && !resolved.includes("-")) return `${resolved}-preview`;
  return resolved;
}

export function signingConfiguration(env) {
  const signed = Boolean(env.CSC_LINK && env.CSC_KEY_PASSWORD);
  const notarize = signed && notarizationVariables.every((name) => Boolean(env[name]));
  return { signed, notarize };
}

/**
 * Enforces fail-closed credential gating for macOS signing & notarization.
 *
 * - Half-configured signing (`CSC_LINK` xor `CSC_KEY_PASSWORD`) always fails.
 * - Half-configured notarization (partial `APPLE_API_*` or notarization without
 *   signing) always fails.
 * - When `REQUIRE_MAC_SIGNING=true`, complete signing + notarization is mandatory.
 * - When completely unconfigured and `REQUIRE_MAC_SIGNING !== "true"`, unsigned
 *   fallback is allowed so pipelines without Apple secrets are not blocked.
 */
export function assertMacSigningPolicy(env) {
  const hasLink = Boolean(env.CSC_LINK);
  const hasPassword = Boolean(env.CSC_KEY_PASSWORD);
  if (hasLink !== hasPassword) {
    throw new Error("set CSC_LINK and CSC_KEY_PASSWORD together for macOS code signing");
  }
  const presentNotary = notarizationVariables.filter((name) => Boolean(env[name]));
  if (presentNotary.length > 0 && presentNotary.length < notarizationVariables.length) {
    throw new Error(
      "set APPLE_API_KEY, APPLE_API_KEY_ID, and APPLE_API_ISSUER together for macOS notarization",
    );
  }
  if (presentNotary.length > 0 && !hasLink) {
    throw new Error("macOS notarization requires CSC_LINK and CSC_KEY_PASSWORD");
  }
  const signing = signingConfiguration(env);
  if (env.REQUIRE_MAC_SIGNING === "true" && !(signing.signed && signing.notarize)) {
    throw new Error(
      "REQUIRE_MAC_SIGNING=true requires CSC_LINK, CSC_KEY_PASSWORD, APPLE_API_KEY, APPLE_API_KEY_ID, and APPLE_API_ISSUER",
    );
  }
  return signing;
}

/**
 * The environment electron-builder receives for this build.
 *
 * pnpm and GitHub pass an unset secret as an empty string, and electron-builder
 * tries to import any non-null CSC_LINK. An unsigned preview must remove both
 * certificate variables, and it must not pick up an unrelated keychain identity.
 * A signed build lets the imported Developer ID certificate be discovered.
 */
export function packagingEnvironment(env, signing) {
  const next = { ...env };
  if (signing.signed) {
    next.CSC_IDENTITY_AUTO_DISCOVERY = "true";
  } else {
    delete next.CSC_LINK;
    delete next.CSC_KEY_PASSWORD;
    next.CSC_IDENTITY_AUTO_DISCOVERY = "false";
  }
  // Always clear alternative Apple notarization variables so a developer's
  // ambient APPLE_ID or keychain profile never overrides APPLE_API_KEY*.
  for (const name of [
    "APPLE_ID",
    "APPLE_APP_SPECIFIC_PASSWORD",
    "APPLE_TEAM_ID",
    "APPLE_KEYCHAIN",
    "APPLE_KEYCHAIN_PROFILE",
  ]) {
    delete next[name];
  }
  if (!signing.notarize) {
    for (const name of notarizationVariables) {
      delete next[name];
    }
  }
  return next;
}

export function hasRuntimeCodeSign(output) {
  for (const match of output.matchAll(/flags=0x([0-9a-f]+)(?:\([^)]*\))?/gi)) {
    if ((Number.parseInt(match[1], 16) & 0x10000) !== 0) return true;
  }
  return false;
}

export function appDirectoryCandidates(arch) {
  if (arch === "arm64") return ["mac", "mac-arm64"];
  throw new Error(`unsupported architecture: ${arch}`);
}

export function electronBuilderArgs(options, version, signing, configPath = null) {
  const args = [
    "--mac",
    "dmg",
    "zip",
    `--${options.arch}`,
    "--publish",
    // Publishing happens only after the written package passes verification.
    "never",
    ...(configPath ? ["--config", configPath] : []),
    `--config.extraMetadata.version=${version}`,
  ];
  if (signing.signed) {
    // Fail the build instead of silently shipping an unsigned app.
    args.push("--config.mac.forceCodeSigning=true");
    if (signing.notarize) args.push("--config.mac.notarize=true");
  } else {
    // Apple Silicon runs only signed code; an ad-hoc signature keeps the
    // unsigned preview usable and lets the post-build codesign check run.
    args.push("--config.mac.identity=-");
  }
  return args;
}

/** The architecture-specific release files one build is safe to upload. */
export function releaseAssetNames(version, arch, flavor = "stable") {
  const identity = identityForFlavor(flavor);
  return [
    `${identity.artifactPrefix}-${version}-mac-${arch}.dmg`,
    `${identity.artifactPrefix}-${version}-mac-${arch}.zip`,
    `${identity.artifactPrefix}-${version}-mac-${arch}.zip.blockmap`,
  ];
}

/** Every file electron-builder must emit for one macOS build. */
export function packageAssetNames(
  version,
  arch,
  flavor = "stable",
  { updateManifest = !identityForFlavor(flavor).isDev } = {},
) {
  const assets = releaseAssetNames(version, arch, flavor);
  return updateManifest ? [...assets, "latest-mac.yml"] : assets;
}

export function assertMacUpdateManifest(manifest, version, arch, flavor = "stable") {
  const identity = identityForFlavor(flavor);
  const unquote = (value) => value.trim().replace(/^(['"])(.*)\1$/, "$2");
  const lines = manifest.split(/\r?\n/);
  const hasVersion = lines.some((line) => {
    const match = /^version:\s*(.+)$/.exec(line);
    return match !== null && unquote(match[1]) === version;
  });
  if (!hasVersion) {
    throw new Error(`latest-mac.yml does not name the injected version ${version}`);
  }
  const expectedZip = `${identity.artifactPrefix}-${version}-mac-${arch}.zip`;
  const referencesZip = lines.some((line) => {
    const match = /^(?:-\s+)?(?:url|path):\s*(.+)$/.exec(line.trim());
    return match !== null && unquote(match[1]) === expectedZip;
  });
  if (!referencesZip) {
    throw new Error(`latest-mac.yml does not reference ${expectedZip}`);
  }
}

/**
 * A published Stable or Beta package must be signed, notarized, and named for
 * the workspace CalVer version that the shell, sidecar, and release tag share.
 */
export function assertPublishable(
  publish,
  signing,
  version,
  workspaceVersion,
  env = process.env,
  flavor = null,
  profile = "release",
) {
  const identity = resolvePackageFlavor(flavor, env);
  const channel = releaseChannel(env);
  if (publish !== "always") return;
  if (profile !== "release") {
    throw new Error(
      `publishing a macOS release requires the release Cargo profile, got ${profile}`,
    );
  }
  if (identity.isDev) {
    throw new Error(
      "publishing a macOS release requires the stable flavor; dev builds cannot be published",
    );
  }
  if (channel !== "stable" && channel !== "beta") {
    throw new Error("publishing a macOS release requires the Stable or Beta desktop channel");
  }
  if (!(signing.signed && signing.notarize)) {
    throw new Error("publishing a macOS release requires signing and notarization credentials");
  }
  try {
    parseCalVer(workspaceVersion, "workspace version");
    parseCalVer(version, "published version");
  } catch {
    throw new Error(
      `publishing a macOS release requires CalVer YYYY.M.N or YYYY.M.N-beta.K versions, got ${version} for workspace ${workspaceVersion}`,
    );
  }
  if (channel === "stable" && (isPrerelease(version) || isPrerelease(workspaceVersion))) {
    throw new Error(
      `publishing a Stable macOS release requires YYYY.M.N versions, got ${version} for workspace ${workspaceVersion}`,
    );
  }
  if (channel === "beta" && (!isPrerelease(version) || !isPrerelease(workspaceVersion))) {
    throw new Error(
      `publishing a Beta macOS release requires YYYY.M.N-beta.K versions, got ${version} for workspace ${workspaceVersion}`,
    );
  }
  if (version !== workspaceVersion) {
    throw new Error(
      `publishing a macOS release requires the packaged version ${version} to match the workspace version ${workspaceVersion}`,
    );
  }
}

/** The extraResources and update manifest every packaged macOS app must carry. */
export function expectedMacResources(
  flavor = "stable",
  { updateManifest = !identityForFlavor(flavor).isDev } = {},
) {
  return [
    "neha",
    ...(updateManifest ? ["app-update.yml"] : []),
    "checksums-v1.4.1.txt",
    "manifest-v0.4.0-alpha.1.json",
    "manifest-v1.json",
    "sitecustomize.py",
    "office-engine/manifest-v1.json",
    "icon.png",
    "trayTemplate.png",
    "trayTemplate@2x.png",
    ...uiEntries.map((entry) => path.join("ui", entry)),
  ];
}

export function appOutputDirectories() {
  return ["mac", "mac-arm64"];
}

export function cleanAppDirectories(outputDir, arch = null, flavor = "stable") {
  const identity = identityForFlavor(flavor);
  if (arch !== null) binaryArchitecture(arch);
  for (const directory of appOutputDirectories()) {
    fs.rmSync(path.join(outputDir, directory), { recursive: true, force: true });
  }
  if (!arch || !fs.existsSync(outputDir)) return;
  const escaped = identity.artifactPrefix.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  // Anchor on the leading version digit so `Neha-` never matches `Neha-Dev-`.
  const stale = new RegExp(
    `^${escaped}-\\d.*-mac-${arch}\\.(dmg|dmg\\.blockmap|zip|zip\\.blockmap)$`,
  );
  for (const entry of fs.readdirSync(outputDir)) {
    if ((!identity.isDev && entry === "latest-mac.yml") || stale.test(entry)) {
      fs.rmSync(path.join(outputDir, entry), { force: true });
    }
  }
}

export function assertMacOS(platform) {
  if (platform !== "darwin") {
    throw new Error("macOS packaging requires a macOS host");
  }
}

function requireFile(file) {
  if (!fs.existsSync(file) || !fs.statSync(file).isFile()) {
    throw new Error(`missing packaging input: ${file}`);
  }
}

function validateInputs(flavor = "stable") {
  const identity = identityForFlavor(flavor);
  for (const asset of [
    `${identity.iconDir}/icon.png`,
    `${identity.iconDir}/icon.icns`,
    `${identity.iconDir}/trayTemplate.png`,
    `${identity.iconDir}/trayTemplate@2x.png`,
    "build/entitlements.mac.plist",
    "build/entitlements.mac.inherit.plist",
  ]) {
    requireFile(path.join(desktop, asset));
  }
}

function run(command, args, environment = process.env) {
  console.log(`> ${command} ${args.join(" ")}`);
  const result = spawnSync(command, args, {
    cwd: desktop,
    stdio: "inherit",
    env: environment,
  });
  if (result.error) throw result.error;
  if (result.status !== 0) {
    throw new Error(`${command} exited with status ${result.status ?? "unknown"}`);
  }
}

function capture(command, args) {
  const result = spawnSync(command, args, { cwd: desktop, encoding: "utf8" });
  if (result.error) throw result.error;
  if (result.status !== 0) {
    throw new Error(
      `${command} exited with status ${result.status ?? "unknown"}: ${result.stderr.trim()}`,
    );
  }
  return `${result.stdout}\n${result.stderr}`;
}

function stageResources(target, profile = "release") {
  const sidecar = path.join(repo, "target", target, cargoProfileDirectory(profile), "neha");
  const ui = path.join(repo, "ui", "dist");
  requireFile(sidecar);
  for (const entry of uiEntries) requireFile(path.join(ui, entry));

  fs.rmSync(resources, { recursive: true, force: true });
  fs.mkdirSync(resources, { recursive: true });
  fs.copyFileSync(sidecar, path.join(resources, "neha"));
  fs.chmodSync(path.join(resources, "neha"), 0o755);
  fs.cpSync(ui, path.join(resources, "ui"), { recursive: true });
}

function findApp(arch, flavor = "stable") {
  const identity = identityForFlavor(flavor);
  const bundleName = `${identity.productName}.app`;
  for (const directory of appDirectoryCandidates(arch)) {
    const app = path.join(desktop, "dist", directory, bundleName);
    if (fs.existsSync(app)) return app;
  }
  throw new Error(
    `electron-builder did not produce a ${arch} ${bundleName} under ${path.join(desktop, "dist")}`,
  );
}

function verifyPackage(
  arch,
  version,
  signing,
  flavor = "stable",
  updateManifest = !identityForFlavor(flavor).isDev,
) {
  const identity = identityForFlavor(flavor);
  const output = path.join(desktop, "dist");
  const app = findApp(arch, flavor);
  const desktopBinary = path.join(app, "Contents", "MacOS", identity.productName);
  const appResources = path.join(app, "Contents", "Resources");
  const sidecar = path.join(appResources, "neha");
  requireFile(desktopBinary);
  for (const entry of expectedMacResources(flavor, { updateManifest })) {
    requireFile(path.join(appResources, entry));
  }
  for (const [binary, label] of [
    [desktopBinary, "desktop app"],
    [sidecar, "sidecar"],
  ]) {
    fs.accessSync(binary, fs.constants.X_OK);
    assertBinaryArchitecture(capture("lipo", ["-archs", binary]), arch, label);
  }
  for (const asset of packageAssetNames(version, arch, flavor, { updateManifest })) {
    requireFile(path.join(output, asset));
  }
  if (updateManifest) {
    assertMacUpdateManifest(
      fs.readFileSync(path.join(output, "latest-mac.yml"), "utf8"),
      version,
      arch,
      flavor,
    );
  } else {
    if (fs.existsSync(path.join(appResources, "app-update.yml"))) {
      throw new Error("app-update.yml must not be present for a build without update metadata");
    }
    if (fs.existsSync(path.join(output, "latest-mac.yml"))) {
      throw new Error("latest-mac.yml must not be present for a build without update metadata");
    }
  }

  // Both previews (ad-hoc) and releases (Developer ID) carry the hardened
  // runtime, so every package this script writes is verified the same way.
  run("codesign", ["--verify", "--deep", "--strict", app]);
  for (const binary of [app, sidecar]) {
    const details = capture("codesign", ["-d", "--verbose=4", binary]);
    if (!hasRuntimeCodeSign(details)) {
      throw new Error(`bundle is missing the runtime flag: ${binary}`);
    }
  }
  if (signing.notarize) {
    run("spctl", ["--assess", "--type", "execute", "--verbose=4", app]);
    run("xcrun", ["stapler", "validate", app]);
  }
  console.log(`Verified ${app}`);
}

/**
 * Uploads the verified Apple Silicon release files and `latest-mac.yml` to the
 * existing draft release.
 */
function publishRelease(version, arch) {
  const output = path.join(desktop, "dist");
  const assets = packageAssetNames(version, arch).map((name) => path.join(output, name));
  for (const asset of assets) requireFile(asset);
  run("gh", ["release", "upload", `v${version}`, ...assets, "--clobber"]);
}

function main() {
  assertMacOS(process.platform);
  const options = parseArgs(process.argv.slice(2));
  const identity = resolvePackageFlavor(options.flavor, process.env);
  const signing = assertMacSigningPolicy(process.env);
  const workspaceVersion = parseWorkspaceVersion(
    fs.readFileSync(path.join(repo, "Cargo.toml"), "utf8"),
  );
  const version = resolveMacVersion(workspaceVersion, options, signing, process.env);
  assertPublishable(
    options.publish,
    signing,
    version,
    workspaceVersion,
    process.env,
    identity.id,
    options.profile,
  );
  const target = rustTarget(options.arch);
  console.log(
    `Packaging ${identity.productName} ${version} for macOS ${options.arch} (profile=${options.profile})`,
  );

  validateInputs(identity.id);
  run("cargo", [
    "build",
    "--locked",
    "--profile",
    options.profile,
    "--target",
    target,
    "-p",
    "neha-app",
    "--bin",
    "neha",
  ]);
  run("pnpm", ["--dir", path.join(repo, "ui"), "build"]);
  stageResources(target, options.profile);

  cleanAppDirectories(path.join(desktop, "dist"), options.arch, identity.id);
  const updateConfig = identity.isDev
    ? null
    : desktopUpdateConfig(process.env, { platform: "darwin", signing });
  const updateManifest =
    !identity.isDev && !(updateConfig !== null && updateConfig.publish === null);
  const flavorConfig =
    identity.isDev || updateConfig !== null
      ? writeFlavorConfig(desktop, identity, updateConfig)
      : null;
  try {
    run(
      path.join(desktop, "node_modules", ".bin", "electron-builder"),
      electronBuilderArgs(options, version, signing, flavorConfig?.path ?? null),
      packagingEnvironment(process.env, signing),
    );
  } finally {
    flavorConfig?.cleanup();
  }
  verifyPackage(options.arch, version, signing, identity.id, updateManifest);
  if (options.publish === "always") publishRelease(version, options.arch);
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  try {
    main();
  } catch (error) {
    console.error(`error: ${error.message}`);
    process.exitCode = 1;
  }
}
