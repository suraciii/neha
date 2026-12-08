// Builds the Windows sidecar and UI, stages them as Electron extra resources,
// and produces the unsigned NSIS installer. Run from apps/desktop.
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { packageVersion } from "./package-library.mjs";

const desktop = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
const repo = path.resolve(desktop, "../..");
const resources = path.join(desktop, "resources");
const target = process.platform === "win32"
  ? "x86_64-pc-windows-msvc"
  : "x86_64-pc-windows-gnu";

function quoteWindowsArg(value) {
  if (!/[\s"]/u.test(value)) return value;
  const escaped = value
    .replace(/(\\*)"/g, (_match, slashes) => `${slashes}${slashes}\"`)
    .replace(/(\\+)$/g, (_match, slashes) => `${slashes}${slashes}`);
  return `"${escaped}"`;
}

function run(command, args, extraEnv = {}) {
  console.log(`> ${command} ${args.join(" ")}`);
  // A Windows batch file needs cmd.exe, and cmd.exe needs every path quoted:
  // ordinary checkouts can live under "C:\\Users\\Ada Lovelace\\neha".
  const batch = process.platform === "win32" && /\.(cmd|bat)$/i.test(command);
  const file = batch ? (process.env.ComSpec || "cmd.exe") : command;
  const payload = [command, ...args].map(quoteWindowsArg).join(" ");
  const argv = batch ? ["/D", "/S", "/C", `"${payload}"`] : args;
  const result = spawnSync(file, argv, {
    cwd: desktop,
    stdio: "inherit",
    // cmd.exe must receive the already-quoted /C payload verbatim; otherwise
    // libuv quotes it a second time and a space-containing path splits.
    windowsVerbatimArguments: batch,
    env: { ...process.env, ...extraEnv },
  });
  if (result.status !== 0) process.exit(result.status ?? 1);
}

const version = packageVersion(path.join(repo, "Cargo.toml"));
console.log(`Packaging Neha ${version}`);

run("cargo", ["build", "--locked", "--release", "--target", target, "-p", "neha-app"]);
run(process.platform === "win32" ? "pnpm.cmd" : "pnpm", ["--dir", path.join(repo, "ui"), "build"]);

const sidecar = path.join(repo, "target", target, "release", process.platform === "win32" ? "neha.exe" : "neha.exe");
if (!fs.existsSync(sidecar)) throw new Error(`missing sidecar: ${sidecar}`);
const ui = path.join(repo, "ui", "dist");
if (!fs.existsSync(path.join(ui, "index.html"))) throw new Error(`missing UI build: ${ui}`);

fs.rmSync(resources, { recursive: true, force: true });
fs.mkdirSync(resources, { recursive: true });
fs.copyFileSync(sidecar, path.join(resources, "neha.exe"));
fs.cpSync(ui, path.join(resources, "ui"), { recursive: true });

run(
  process.platform === "win32"
    ? path.join(desktop, "node_modules", ".bin", "electron-builder.cmd")
    : path.join(desktop, "node_modules", ".bin", "electron-builder"),
  [
    "--win",
    "nsis",
    "--x64",
    "--publish",
    "never",
    `--config.extraMetadata.version=${version}`,
  ],
  { CSC_IDENTITY_AUTO_DISCOVERY: "false" },
);

const output = path.join(desktop, "dist");
const installer = `Neha-Setup-${version}.exe`;
for (const artifact of [installer, `${installer}.blockmap`, "latest.yml"]) {
  if (!fs.existsSync(path.join(output, artifact))) {
    throw new Error(`electron-builder did not produce ${path.join(output, artifact)}`);
  }
}
const updateManifest = fs.readFileSync(path.join(output, "latest.yml"), "utf8");
if (!updateManifest.split(/\r?\n/).includes(`version: ${version}`)) {
  throw new Error(`latest.yml does not name the injected version ${version}`);
}
