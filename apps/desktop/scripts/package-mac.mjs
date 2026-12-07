// Builds the macOS sidecar and UI, stages them as Electron extra resources,
// and produces an architecture-specific DMG and ZIP. Run from apps/desktop.
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { packageVersion } from "./package-library.mjs";

const desktop = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
const repo = path.resolve(desktop, "../..");
const resources = path.join(desktop, "resources");
const uiEntries = ["index.html", "desktop.html", "spaces.html"];
const notarizationVariables = ["APPLE_API_KEY", "APPLE_API_KEY_ID", "APPLE_API_ISSUER"];
const semver = /^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$/;

export function defaultArch(hostArch) {
  return hostArch === "arm64" ? "arm64" : "x64";
}

export function parseArgs(argv, hostArch = process.arch) {
  const options = { arch: defaultArch(hostArch), publish: "never" };
  // pnpm keeps the `--` of `pnpm package:mac -- --arch arm64`, so accept it.
  let index = argv[0] === "--" ? 1 : 0;
  for (; index < argv.length; index += 1) {
    const flag = argv[index];
    if (!["--arch", "--version", "--publish"].includes(flag)) {
      throw new Error(`unknown argument: ${flag}`);
    }
    const value = argv[index + 1];
    if (!value || value.startsWith("--")) {
      throw new Error(`${flag} requires a value`);
    }
    index += 1;
    if (flag === "--arch") {
      if (!["arm64", "x64"].includes(value)) {
        throw new Error(`unsupported architecture: ${value}`);
      }
      options.arch = value;
    } else if (flag === "--publish") {
      if (!["never", "always"].includes(value)) {
        throw new Error(`unsupported publish mode: ${value}`);
      }
      options.publish = value;
    } else {
      if (!semver.test(value)) {
        throw new Error(`invalid version: ${value}`);
      }
      options.version = value;
    }
  }
  return options;
}

export function rustTarget(arch) {
  if (arch === "arm64") return "aarch64-apple-darwin";
  if (arch === "x64") return "x86_64-apple-darwin";
  throw new Error(`unsupported architecture: ${arch}`);
}

export function binaryArchitecture(arch) {
  if (arch === "arm64") return "arm64";
  if (arch === "x64") return "x86_64";
  throw new Error(`unsupported architecture: ${arch}`);
}

export function assertBinaryArchitecture(output, arch) {
  const actual = output.trim().split(/\s+/).filter(Boolean);
  const expected = binaryArchitecture(arch);
  if (actual.length !== 1 || actual[0] !== expected) {
    throw new Error(`sidecar architecture mismatch: expected ${expected}, got ${actual.join(" ") || "none"}`);
  }
  return actual;
}

export function signingConfiguration(env) {
  const signed = Boolean(env.CSC_LINK && env.CSC_KEY_PASSWORD);
  const notarize = signed && notarizationVariables.every((name) => Boolean(env[name]));
  return { signed, notarize };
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
  if (!signing.notarize) {
    for (const name of [
      ...notarizationVariables,
      "APPLE_ID",
      "APPLE_APP_SPECIFIC_PASSWORD",
      "APPLE_TEAM_ID",
      "APPLE_KEYCHAIN",
      "APPLE_KEYCHAIN_PROFILE",
    ]) {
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
  if (arch === "x64") return ["mac-x64", "mac"];
  throw new Error(`unsupported architecture: ${arch}`);
}

export function electronBuilderArgs(options, version, signing) {
  const args = [
    "--mac",
    "dmg",
    "zip",
    `--${options.arch}`,
    "--publish",
    // Publishing happens only after the written package passes verification.
    "never",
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

/** The release files one architecture publishes. */
export function releaseAssetNames(version, arch) {
  return [
    `Neha-${version}-mac-${arch}.dmg`,
    `Neha-${version}-mac-${arch}.zip`,
    `Neha-${version}-mac-${arch}.zip.blockmap`,
    "latest-mac.yml",
  ];
}

/** A published Stable package must be signed and notarized. */
export function assertPublishable(publish, signing) {
  if (publish === "always" && !(signing.signed && signing.notarize)) {
    throw new Error("publishing a macOS release requires signing and notarization credentials");
  }
}

export function appOutputDirectories() {
  return ["mac", "mac-arm64", "mac-x64"];
}

export function cleanAppDirectories(outputDir) {
  for (const directory of appOutputDirectories()) {
    fs.rmSync(path.join(outputDir, directory), { recursive: true, force: true });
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

function validateInputs() {
  for (const asset of [
    "build/icon.icns",
    "build/trayTemplate.png",
    "build/trayTemplate@2x.png",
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
    throw new Error(`${command} exited with status ${result.status ?? "unknown"}: ${result.stderr.trim()}`);
  }
  return `${result.stdout}\n${result.stderr}`;
}

function stageResources(target) {
  const sidecar = path.join(repo, "target", target, "release", "neha");
  const ui = path.join(repo, "ui", "dist");
  requireFile(sidecar);
  for (const entry of uiEntries) requireFile(path.join(ui, entry));

  fs.rmSync(resources, { recursive: true, force: true });
  fs.mkdirSync(resources, { recursive: true });
  fs.copyFileSync(sidecar, path.join(resources, "neha"));
  fs.chmodSync(path.join(resources, "neha"), 0o755);
  fs.cpSync(ui, path.join(resources, "ui"), { recursive: true });
}

function findApp(arch) {
  for (const directory of appDirectoryCandidates(arch)) {
    const app = path.join(desktop, "dist", directory, "Neha.app");
    if (fs.existsSync(app)) return app;
  }
  throw new Error(`electron-builder did not produce a ${arch} Neha.app under ${path.join(desktop, "dist")}`);
}

function verifyPackage(arch) {
  const app = findApp(arch);
  const appResources = path.join(app, "Contents", "Resources");
  const sidecar = path.join(appResources, "neha");
  for (const entry of [
    "neha",
    "checksums-v1.4.0.txt",
    "icon.png",
    "trayTemplate.png",
    "trayTemplate@2x.png",
    ...uiEntries.map((entry) => path.join("ui", entry)),
  ]) {
    requireFile(path.join(appResources, entry));
  }
  fs.accessSync(sidecar, fs.constants.X_OK);
  assertBinaryArchitecture(capture("lipo", ["-archs", sidecar]), arch);

  // Both previews (ad-hoc) and releases (Developer ID) carry the hardened
  // runtime, so every package this script writes is verified the same way.
  run("codesign", ["--verify", "--deep", "--strict", app]);
  for (const binary of [app, sidecar]) {
    const details = capture("codesign", ["-d", "--verbose=4", binary]);
    if (!hasRuntimeCodeSign(details)) {
      throw new Error(`bundle is missing the runtime flag: ${binary}`);
    }
  }
  console.log(`Verified ${app}`);
}

/** Uploads the verified files to the existing draft release for the version. */
function publishRelease(version, arch) {
  const output = path.join(desktop, "dist");
  const assets = releaseAssetNames(version, arch).map((name) => path.join(output, name));
  for (const asset of assets) requireFile(asset);
  run("gh", ["release", "upload", `v${version}`, ...assets, "--clobber"]);
}

function main() {
  assertMacOS(process.platform);
  const options = parseArgs(process.argv.slice(2));
  const version = options.version ?? packageVersion(path.join(repo, "Cargo.toml"));
  const target = rustTarget(options.arch);
  console.log(`Packaging Neha ${version} for macOS ${options.arch}`);

  validateInputs();
  run("cargo", ["build", "--locked", "--release", "--target", target, "-p", "neha-app"]);
  run("pnpm", ["--dir", path.join(repo, "ui"), "build"]);
  stageResources(target);

  const signing = signingConfiguration(process.env);
  assertPublishable(options.publish, signing);
  cleanAppDirectories(path.join(desktop, "dist"));
  run(
    path.join(desktop, "node_modules", ".bin", "electron-builder"),
    electronBuilderArgs(options, version, signing),
    packagingEnvironment(process.env, signing),
  );
  verifyPackage(options.arch);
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
