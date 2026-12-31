// Builds the Windows sidecar and UI, stages them as Electron extra resources,
// and produces the NSIS installer (with optional Authenticode code signing).
// Run from apps/desktop.
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import {
  cargoProfileDirectory,
  desktopUpdateConfig,
  identityForFlavor,
  packageVersion,
  parseCargoProfile,
  resolvePackageFlavor,
  writeFlavorConfig,
} from "./package-library.mjs";

const desktop = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
const repo = path.resolve(desktop, "../..");
const resources = path.join(desktop, "resources");

export function parseArgs(argv, env = process.env) {
  const options = { profile: "release" };
  let index = argv[0] === "--" ? 1 : 0;
  for (; index < argv.length; index += 1) {
    const flag = argv[index];
    if (flag !== "--flavor" && flag !== "--profile") {
      throw new Error(`unknown argument: ${flag}`);
    }
    const value = argv[index + 1];
    if (!value || value.trim() === "" || value.startsWith("--")) {
      throw new Error(`${flag} requires a value`);
    }
    index += 1;
    if (flag === "--flavor") {
      options.flavor = identityForFlavor(value, "--flavor").id;
    } else {
      options.profile = parseCargoProfile(value, "--profile");
    }
  }
  return {
    flavor: resolvePackageFlavor(options.flavor, env).id,
    profile: options.profile,
  };
}

export function rustTarget(platform = process.platform) {
  return platform === "win32" ? "x86_64-pc-windows-msvc" : "x86_64-pc-windows-gnu";
}

export function quoteWindowsArg(value) {
  if (!/[\s"]/u.test(value)) return value;
  const escaped = value
    .replace(/(\\*)"/g, (_match, slashes) => `${slashes}${slashes}"`)
    .replace(/(\\+)$/g, (_match, slashes) => `${slashes}${slashes}`);
  return `"${escaped}"`;
}

/**
 * Resolves Windows Authenticode signing configuration and enforces fail-closed
 * credential gating:
 * - Half-configured (`WIN_CSC_LINK` xor `WIN_CSC_KEY_PASSWORD`) always throws.
 * - `REQUIRE_WIN_SIGNING=true` without credentials throws.
 * - Unconfigured without `REQUIRE_WIN_SIGNING=true` builds unsigned.
 */
export function windowsSigningConfiguration(env = process.env) {
  const link = typeof env.WIN_CSC_LINK === "string" ? env.WIN_CSC_LINK.trim() : "";
  const password =
    typeof env.WIN_CSC_KEY_PASSWORD === "string" ? env.WIN_CSC_KEY_PASSWORD.trim() : "";
  const hasLink = link.length > 0;
  const hasPassword = password.length > 0;
  if (hasLink !== hasPassword) {
    throw new Error(
      "set WIN_CSC_LINK and WIN_CSC_KEY_PASSWORD together for Windows Authenticode signing",
    );
  }
  if (env.REQUIRE_WIN_SIGNING === "true" && !hasLink) {
    throw new Error("REQUIRE_WIN_SIGNING=true requires WIN_CSC_LINK and WIN_CSC_KEY_PASSWORD");
  }
  return { signed: hasLink && hasPassword };
}

/**
 * Builds the environment passed to electron-builder for Windows packaging.
 *
 * Unsigned builds explicitly set `CSC_IDENTITY_AUTO_DISCOVERY=false` and strip
 * empty/ambient certificate variables so electron-builder never picks up a
 * stray certificate. Signed builds pass `WIN_CSC_LINK` + `WIN_CSC_KEY_PASSWORD`
 * without disabling discovery.
 */
export function packagingEnvironment(env, signing) {
  const next = { ...env };
  if (signing.signed) {
    next.WIN_CSC_LINK = String(env.WIN_CSC_LINK).trim();
    next.WIN_CSC_KEY_PASSWORD = String(env.WIN_CSC_KEY_PASSWORD).trim();
    delete next.CSC_IDENTITY_AUTO_DISCOVERY;
  } else {
    delete next.WIN_CSC_LINK;
    delete next.WIN_CSC_KEY_PASSWORD;
    delete next.CSC_LINK;
    delete next.CSC_KEY_PASSWORD;
    next.CSC_IDENTITY_AUTO_DISCOVERY = "false";
  }
  return next;
}

/**
 * Builds electron-builder CLI arguments for Windows NSIS packaging.
 */
export function electronBuilderArgs(version, signing, configPath = null) {
  const args = [
    "--win",
    "nsis",
    "--x64",
    "--publish",
    "never",
    ...(configPath ? ["--config", configPath] : []),
    `--config.extraMetadata.version=${version}`,
  ];
  if (signing.signed) {
    args.push(
      "--config.win.forceCodeSigning=true",
      "--config.win.signAndEditExecutable=true",
      "--config.win.verifyUpdateCodeSignature=true",
    );
  }
  return args;
}

/** The NSIS installer filename for one Windows build. */
export function installerAssetName(version, flavor = "stable") {
  const identity = identityForFlavor(flavor);
  return `${identity.artifactPrefix}-Setup-${version}.exe`;
}

/**
 * Returns the binaries whose Authenticode signatures are verified on a signed
 * Windows build.
 */
export function signedBinaryPaths(outputDir, version, flavor = "stable") {
  const identity = identityForFlavor(flavor);
  const unpacked = path.join(outputDir, "win-unpacked");
  return [
    path.join(unpacked, "resources", "neha.exe"),
    path.join(unpacked, `${identity.productName}.exe`),
    path.join(outputDir, installerAssetName(version, flavor)),
  ];
}

/**
 * Validates that `latest.yml` names the exact packaged version.
 */
export function assertWindowsUpdateManifest(manifest, version) {
  const unquote = (value) => value.trim().replace(/^(['"])(.*)\1$/, "$2");
  const hasVersion = manifest.split(/\r?\n/).some((line) => {
    const match = /^version:\s*(.+)$/.exec(line);
    return match !== null && unquote(match[1]) === version;
  });
  if (!hasVersion) {
    throw new Error(`latest.yml does not name the injected version ${version}`);
  }
}

/**
 * Builds the PowerShell verification script for `Get-AuthenticodeSignature`.
 */
export function authenticodeVerificationCommand(binaryPath) {
  const escaped = binaryPath.replaceAll("'", "''");
  return `$sig = Get-AuthenticodeSignature -LiteralPath '${escaped}'; if ($sig.Status -ne 'Valid') { throw "invalid Authenticode signature for $($sig.Path): $($sig.Status) ($($sig.StatusMessage))" }`;
}

function run(command, args, env = process.env) {
  console.log(`> ${command} ${args.join(" ")}`);
  // A Windows batch file needs cmd.exe, and cmd.exe needs every path quoted:
  // ordinary checkouts can live under "C:\\Users\\Ada Lovelace\\neha".
  const batch = process.platform === "win32" && /\.(cmd|bat)$/i.test(command);
  const file = batch ? process.env.ComSpec || "cmd.exe" : command;
  const payload = [command, ...args].map(quoteWindowsArg).join(" ");
  const argv = batch ? ["/D", "/S", "/C", `"${payload}"`] : args;
  const result = spawnSync(file, argv, {
    cwd: desktop,
    stdio: "inherit",
    // cmd.exe must receive the already-quoted /C payload verbatim; otherwise
    // libuv quotes it a second time and a space-containing path splits.
    windowsVerbatimArguments: batch,
    env,
  });
  if (result.error) throw result.error;
  if (result.status !== 0) {
    throw new Error(`${command} exited with status ${result.status ?? "unknown"}`);
  }
}

function verifyWindowsSignatures(outputDir, version, flavor = "stable") {
  if (process.platform !== "win32") return;
  for (const binary of signedBinaryPaths(outputDir, version, flavor)) {
    if (!fs.existsSync(binary)) {
      throw new Error(`missing signed Windows binary: ${binary}`);
    }
    run("powershell.exe", [
      "-NoLogo",
      "-NoProfile",
      "-NonInteractive",
      "-Command",
      authenticodeVerificationCommand(binary),
    ]);
  }
}

function main() {
  const { flavor, profile } = parseArgs(process.argv.slice(2), process.env);
  const identity = identityForFlavor(flavor);
  const signing = windowsSigningConfiguration(process.env);
  const version = packageVersion(path.join(repo, "Cargo.toml"));
  const target = rustTarget(process.platform);
  console.log(
    `Packaging ${identity.productName} ${version} for Windows (${signing.signed ? "signed" : "unsigned"}, profile=${profile})`,
  );

  for (const icon of ["icon.png", "icon.ico"]) {
    const iconPath = path.join(desktop, identity.iconDir, icon);
    if (!fs.existsSync(iconPath)) throw new Error(`missing packaging icon: ${iconPath}`);
  }

  run("cargo", [
    "build",
    "--locked",
    "--profile",
    profile,
    "--target",
    target,
    "-p",
    "neha-app",
    "--bin",
    "neha",
  ]);
  run(process.platform === "win32" ? "pnpm.cmd" : "pnpm", [
    "--dir",
    path.join(repo, "ui"),
    "build",
  ]);

  const sidecar = path.join(repo, "target", target, cargoProfileDirectory(profile), "neha.exe");
  if (!fs.existsSync(sidecar)) throw new Error(`missing sidecar: ${sidecar}`);
  const ui = path.join(repo, "ui", "dist");
  if (!fs.existsSync(path.join(ui, "index.html"))) throw new Error(`missing UI build: ${ui}`);

  fs.rmSync(resources, { recursive: true, force: true });
  fs.mkdirSync(resources, { recursive: true });
  fs.copyFileSync(sidecar, path.join(resources, "neha.exe"));
  fs.cpSync(ui, path.join(resources, "ui"), { recursive: true });

  const updateConfig = identity.isDev
    ? null
    : desktopUpdateConfig(process.env, { platform: "win" });
  const flavorConfig =
    identity.isDev || updateConfig !== null
      ? writeFlavorConfig(desktop, identity, updateConfig)
      : null;
  try {
    run(
      process.platform === "win32"
        ? path.join(desktop, "node_modules", ".bin", "electron-builder.cmd")
        : path.join(desktop, "node_modules", ".bin", "electron-builder"),
      electronBuilderArgs(version, signing, flavorConfig?.path ?? null),
      packagingEnvironment(process.env, signing),
    );
  } finally {
    flavorConfig?.cleanup();
  }

  const output = path.join(desktop, "dist");
  const installer = installerAssetName(version, flavor);
  const expectedArtifacts = identity.isDev
    ? [installer, `${installer}.blockmap`]
    : [installer, `${installer}.blockmap`, "latest.yml"];
  for (const artifact of expectedArtifacts) {
    if (!fs.existsSync(path.join(output, artifact))) {
      throw new Error(`electron-builder did not produce ${path.join(output, artifact)}`);
    }
  }
  if (!identity.isDev) {
    const updateManifest = fs.readFileSync(path.join(output, "latest.yml"), "utf8");
    assertWindowsUpdateManifest(updateManifest, version);
  }

  if (signing.signed) {
    verifyWindowsSignatures(output, version, flavor);
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  try {
    main();
  } catch (error) {
    console.error(`error: ${error instanceof Error ? error.message : String(error)}`);
    process.exitCode = 1;
  }
}
