import fs from "node:fs";

const semver = /^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$/;

export function parseWorkspaceVersion(manifest) {
  let inWorkspacePackage = false;
  for (const line of manifest.split(/\r?\n/)) {
    const heading = line.match(/^\s*\[([^\]]+)\]\s*(?:#.*)?$/);
    if (heading) {
      inWorkspacePackage = heading[1] === "workspace.package";
      continue;
    }
    if (!inWorkspacePackage) continue;
    const version = line.match(/^\s*version\s*=\s*"([^"]+)"\s*(?:#.*)?$/);
    if (!version) continue;
    if (!semver.test(version[1])) {
      throw new Error(`Cargo.toml has an invalid workspace version: ${version[1]}`);
    }
    return version[1];
  }
  throw new Error("Cargo.toml has no [workspace.package].version");
}

export function resolvePackageVersion(workspaceVersion, env = process.env) {
  if (!semver.test(workspaceVersion)) {
    throw new Error(`invalid workspace version: ${workspaceVersion}`);
  }
  if (env.NEHA_DESKTOP_UPDATE_CHANNEL !== "nightly") return workspaceVersion;
  const runNumber = env.GITHUB_RUN_NUMBER || "local";
  if (!/^[0-9A-Za-z-]+$/.test(runNumber)) {
    throw new Error(`GITHUB_RUN_NUMBER is not a valid nightly suffix: ${runNumber}`);
  }
  return `${workspaceVersion}-nightly.${runNumber}`;
}

export function packageVersion(manifestPath, env = process.env) {
  const manifest = fs.readFileSync(manifestPath, "utf8");
  return resolvePackageVersion(parseWorkspaceVersion(manifest), env);
}
