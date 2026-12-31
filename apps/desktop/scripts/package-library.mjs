import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import appIdentity from "../src/app-identity.js";

const { identityForFlavor, resolvePackageFlavor } = appIdentity;

export { identityForFlavor, resolvePackageFlavor };

const FLAVOR_ICON_FILES = new Set([
  "build/icon.png",
  "build/icon.ico",
  "build/icon.icns",
  "build/trayTemplate.png",
  "build/trayTemplate@2x.png",
]);

function rewriteExtraResources(entries, iconDir) {
  if (!Array.isArray(entries)) return entries;
  return entries.map((entry) => {
    if (entry && typeof entry === "object" && FLAVOR_ICON_FILES.has(entry.from)) {
      return { ...entry, from: `${iconDir}/${path.posix.basename(entry.from)}` };
    }
    return entry;
  });
}

/**
 * Produces an electron-builder configuration derived from `package.json`'s
 * `build` object for the requested desktop identity (`stable` or `dev`).
 *
 * A `dev` build gets its own `appId`, `productName`, URL scheme, icons,
 * artifact names, and `extraMetadata.nehaFlavor = "dev"` so it installs and
 * runs side-by-side with the daily-driver `Neha` app without sharing locks,
 * `userData`, OS permissions, or update feeds.
 */
export function flavorBuilderConfig(baseBuild, identity) {
  const cloned = structuredClone(baseBuild);
  if (!identity?.isDev) return cloned;
  cloned.appId = identity.appId;
  cloned.productName = identity.productName;
  // `publish: null` is electron-builder's explicit opt-out sentinel so dev
  // packages never auto-detect GitHub from git metadata or emit update manifests.
  cloned.publish = null;
  cloned.extraMetadata = {
    ...(cloned.extraMetadata ?? {}),
    nehaFlavor: identity.id,
  };
  cloned.protocols = [
    {
      name: identity.productName,
      schemes: [identity.deepLinkScheme],
    },
  ];
  cloned.extraResources = rewriteExtraResources(cloned.extraResources, identity.iconDir);
  if (cloned.win) {
    cloned.win.icon = `${identity.iconDir}/icon.ico`;
    cloned.win.extraResources = rewriteExtraResources(cloned.win.extraResources, identity.iconDir);
  }
  if (cloned.nsis) {
    cloned.nsis.artifactName = `${identity.artifactPrefix}-Setup-\${version}.\${ext}`;
  }
  if (cloned.mac) {
    cloned.mac.icon = `${identity.iconDir}/icon.icns`;
    cloned.mac.artifactName = `${identity.artifactPrefix}-\${version}-mac-\${arch}.\${ext}`;
    cloned.mac.extraResources = rewriteExtraResources(cloned.mac.extraResources, identity.iconDir);
    if (cloned.mac.extendInfo && typeof cloned.mac.extendInfo === "object") {
      for (const key of [
        "NSMicrophoneUsageDescription",
        "NSScreenCaptureUsageDescription",
        "NSAccessibilityUsageDescription",
      ]) {
        if (typeof cloned.mac.extendInfo[key] === "string") {
          cloned.mac.extendInfo[key] = cloned.mac.extendInfo[key].replace(
            /^Neha\b/,
            identity.productName,
          );
        }
      }
    }
  }
  if (cloned.dmg) {
    cloned.dmg.title = `${identity.productName} \${version}`;
    cloned.dmg.artifactName = `${identity.artifactPrefix}-\${version}-mac-\${arch}.\${ext}`;
  }
  return cloned;
}

/**
 * Validates a release or Nightly HTTPS URL (no credentials, query, or fragment)
 * and strips trailing slashes. Returns null when blank.
 */
function parseHttpsFeedUrl(raw, envName) {
  const value = typeof raw === "string" ? raw.trim() : "";
  if (value === "") return null;
  let parsed;
  try {
    parsed = new URL(value);
  } catch {
    throw new Error(`${envName} is not a valid URL: ${value}`);
  }
  if (parsed.protocol !== "https:") {
    throw new Error(`${envName} must use https: ${value}`);
  }
  if (
    parsed.username ||
    parsed.password ||
    parsed.search ||
    parsed.hash ||
    /[?#]/.test(value)
  ) {
    throw new Error(`${envName} must not include credentials, query, or fragment: ${value}`);
  }
  return parsed.toString().replace(/\/+$/, "");
}

/**
 * Resolves the electron-builder config override for a Nightly build.
 *
 * Returns null when no overlay is needed (stable/beta builds, or Nightly
 * without a configured feed). For a configured Nightly feed on macOS, an
 * unsigned or unnotarized build forces `publish: null` so no app-update.yml is
 * emitted and the client fails closed to manual downloads. Windows writes the
 * generic feed even when unsigned (HTTPS + SHA-512 protects the download).
 *
 * `detectUpdateChannel` is disabled because electron-builder otherwise infers
 * channel `ci` from `0.0.<N>-ci.g<sha7>` and writes `ci.yml` / `ci-mac.yml`
 * instead of the `latest*.yml` pointers used by the R2 feed.
 */
export function nightlyUpdateConfig(env = process.env, { platform = "win", signing = null } = {}) {
  if (releaseChannel(env) !== "nightly") return null;
  const normalizedFeedUrl = parseHttpsFeedUrl(env.NEHA_NIGHTLY_FEED_URL, "NEHA_NIGHTLY_FEED_URL");
  if (normalizedFeedUrl === null) return null;
  if (platform === "darwin" && !(signing?.signed && signing?.notarize)) {
    return { publish: null };
  }
  return {
    publish: [{ provider: "generic", url: normalizedFeedUrl }],
    detectUpdateChannel: false,
  };
}

/**
 * Resolves the electron-builder config override for a Stable or Beta release
 * build when `NEHA_RELEASE_BASE_URL` points at a CDN mirror (for example
 * `https://dl.example.com/releases`).
 *
 * Returns null when `NEHA_RELEASE_BASE_URL` is unset (preserving the default
 * GitHub Releases provider from `package.json`) or on non-release channels.
 * `detectUpdateChannel` is disabled so electron-builder always emits
 * `latest.yml` / `latest-mac.yml` matching the 23-asset release contract; the
 * CDN distributor publishes `latest*.yml` and `beta*.yml` pointers under
 * `<NEHA_RELEASE_BASE_URL>/desktop`.
 */
export function releaseUpdateConfig(env = process.env) {
  const channel = releaseChannel(env);
  if (channel !== "stable" && channel !== "beta") return null;
  const normalizedBase = parseHttpsFeedUrl(env.NEHA_RELEASE_BASE_URL, "NEHA_RELEASE_BASE_URL");
  if (normalizedBase === null) return null;
  const parsed = new URL(normalizedBase);
  if (parsed.pathname === "/" || parsed.pathname === "") {
    throw new Error(
      `NEHA_RELEASE_BASE_URL must name a path below the host (for example https://dl.example.com/releases): ${normalizedBase}`,
    );
  }
  return {
    publish: [{ provider: "generic", url: `${normalizedBase}/desktop` }],
    detectUpdateChannel: false,
  };
}

/**
 * Resolves the electron-builder publish overlay for the active desktop channel
 * (Nightly R2 feed or Stable/Beta CDN generic feed), or null for default config.
 */
export function desktopUpdateConfig(env = process.env, options = {}) {
  return nightlyUpdateConfig(env, options) ?? releaseUpdateConfig(env);
}

/**
 * Writes a temporary electron-builder JSON config for a non-stable flavor or
 * a Nightly update overlay outside the repository and returns its path plus an
 * idempotent cleanup hook.
 */
export function writeFlavorConfig(desktopDir, identity, overrides = null) {
  const pkg = JSON.parse(fs.readFileSync(path.join(desktopDir, "package.json"), "utf8"));
  const config = flavorBuilderConfig(pkg.build, identity);
  if (overrides !== null && overrides !== undefined) {
    Object.assign(config, overrides);
  }
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "neha-desktop-builder-"));
  const file = path.join(dir, `electron-builder-${identity.id}.json`);
  fs.writeFileSync(file, `${JSON.stringify(config, null, 2)}\n`, "utf8");
  return {
    path: file,
    cleanup() {
      fs.rmSync(dir, { recursive: true, force: true });
    },
  };
}

const CARGO_PROFILES = new Set(["release", "release-fast"]);

/** Validates a Cargo profile supported by desktop packaging (`release` or `release-fast`). */
export function parseCargoProfile(value, label = "--profile") {
  if (typeof value !== "string" || !CARGO_PROFILES.has(value)) {
    throw new Error(`unknown ${label}: ${value} (expected ${[...CARGO_PROFILES].join(" or ")})`);
  }
  return value;
}

/** Maps a Cargo profile to its output directory under `target/<triple>/`. */
export function cargoProfileDirectory(profile) {
  return parseCargoProfile(profile);
}

// Release versions are CalVer YYYY.M.N or YYYY.M.N-beta.K with no leading zero
// in any component.
const calver = /^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(?:-beta\.(0|[1-9][0-9]*))?$/;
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

/** Reads the one desktop packaging channel; a value nobody serves is refused. */
export function releaseChannel(env = process.env) {
  const channel = env.NEHA_DESKTOP_UPDATE_CHANNEL;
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
