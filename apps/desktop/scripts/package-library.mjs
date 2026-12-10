import fs from "node:fs";

// Release versions are CalVer YYYY.M.N or YYYY.M.N-beta.K with no leading zero
// in any component.
const calver =
  /^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(?:-beta\.(0|[1-9][0-9]*))?$/;
const nightlyRun = /^[1-9][0-9]*$/;
const commitSha = /^[0-9A-Fa-f]{7,40}$/;
const MAX_NIGHTLY_RUN = 65535;

export function parseCalVer(value, label = "version") {
  const match = calver.exec(String(value));
  if (!match) throw new Error(`${label} is not CalVer YYYY.M.N or YYYY.M.N-beta.K: ${value}`);
  const [year, month, release] = match.slice(1, 4).map(Number);
  const beta = match[4] === undefined ? null : Number(match[4]);
  if (year < 2026 || year > 2214 || month < 1 || month > 12 || release < 0 || release > 999) {
    throw new Error(`${label} is outside CalVer YYYY.M.N or YYYY.M.N-beta.K: ${value}`);
  }
  if (beta !== null && (beta < 1 || beta > 98)) {
    throw new Error(`${label} is outside CalVer YYYY.M.N-beta.K: ${value}`);
  }
  return [year, month, release, beta];
}

/** Whether a release version is a Beta. */
export function isPrerelease(value) {
  return parseCalVer(value)[3] !== null;
}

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
    parseCalVer(version[1], "Cargo.toml workspace version");
    return version[1];
  }
  throw new Error("Cargo.toml has no [workspace.package].version");
}

/** The Nightly version and versionCode CI derives from its run and commit. */
export function resolveNightlyVersion(env = process.env) {
  const rawRun = env.GITHUB_RUN_NUMBER;
  // Android needs a positive versionCode even for the no-CI test build.
  if (rawRun === undefined || rawRun === "") return { version: "0.0.0-ci.local", versionCode: 1 };
  if (typeof rawRun !== "string" || !nightlyRun.test(rawRun)) {
    throw new Error(`GITHUB_RUN_NUMBER is not a positive integer: ${rawRun}`);
  }
  const run = Number(rawRun);
  if (run > MAX_NIGHTLY_RUN) {
    throw new Error(`GITHUB_RUN_NUMBER must be between 1 and ${MAX_NIGHTLY_RUN}: ${run}`);
  }
  const sha = env.GITHUB_SHA;
  if (typeof sha !== "string" || !commitSha.test(sha)) {
    throw new Error(`GITHUB_SHA is not a 7 to 40 character hexadecimal commit: ${sha}`);
  }
  return { version: `0.0.${run}-ci.g${sha.slice(0, 7).toLowerCase()}`, versionCode: run };
}

/**
 * Reads the one desktop packaging channel. The prefixed variable wins and the
 * old name stays a compatibility fallback; a value nobody serves is refused.
 */
export function releaseChannel(env = process.env) {
  const channel = env.NEHA_DESKTOP_UPDATE_CHANNEL ?? env.UPDATE_CHANNEL;
  if (channel === undefined || channel === "" || channel === "stable") return "stable";
  if (channel === "beta") return "beta";
  if (channel === "nightly") return "nightly";
  throw new Error(`unknown NEHA_DESKTOP_UPDATE_CHANNEL: ${channel}`);
}

/**
 * Resolves the version packaged into the desktop shell.
 *
 * Stable builds carry the workspace CalVer version. Nightly builds carry
 * `0.0.<run>-ci.g<sha7>` so they stay below every Stable version and stay
 * ordered among themselves. An unknown channel is refused rather than packaged
 * as Stable.
 */
export function resolvePackageVersion(workspaceVersion, env = process.env) {
  const channel = releaseChannel(env);
  if (channel === "nightly") return resolveNightlyVersion(env).version;
  parseCalVer(workspaceVersion, "workspace version");
  return workspaceVersion;
}

export function packageVersion(manifestPath, env = process.env) {
  const manifest = fs.readFileSync(manifestPath, "utf8");
  return resolvePackageVersion(parseWorkspaceVersion(manifest), env);
}
