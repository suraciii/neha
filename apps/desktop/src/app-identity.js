// Single authoritative definition of the desktop shell's build identities:
// `stable` (the daily-driver `Neha` app, covering Stable and Beta releases)
// and `dev` (`Neha Dev`, the side-by-side development and dogfooding build).
//
// Runtime code and packaging scripts share this module so appId, productName,
// deep-link scheme, default Workspace root, and icon directory never drift.

const fs = require("node:fs");
const path = require("node:path");

/**
 * @typedef {"stable" | "dev"} DesktopFlavor
 * @typedef {{
 *   readonly id: DesktopFlavor,
 *   readonly isDev: boolean,
 *   readonly productName: string,
 *   readonly appId: string,
 *   readonly deepLinkScheme: string,
 *   readonly workspaceDirName: string,
 *   readonly artifactPrefix: string,
 *   readonly iconDir: string,
 * }} AppIdentity
 */

/** @type {Readonly<Record<DesktopFlavor, AppIdentity>>} */
const FLAVORS = Object.freeze({
  stable: Object.freeze({
    id: "stable",
    isDev: false,
    productName: "Neha",
    appId: "ai.neha.desktop",
    deepLinkScheme: "neha",
    workspaceDirName: ".neha",
    artifactPrefix: "Neha",
    iconDir: "build",
  }),
  dev: Object.freeze({
    id: "dev",
    isDev: true,
    productName: "Neha Dev",
    appId: "ai.neha.desktop.dev",
    deepLinkScheme: "neha-dev",
    workspaceDirName: ".neha-dev",
    artifactPrefix: "Neha-Dev",
    iconDir: "build/dev",
  }),
});

/**
 * Parses a desktop flavor name, returning `null` when omitted or empty and
 * throwing on any unknown value.
 *
 * @param {unknown} raw
 * @param {string} [label]
 * @returns {DesktopFlavor | null}
 */
function parseFlavor(raw, label = "NEHA_DESKTOP_FLAVOR") {
  if (raw === undefined || raw === null) return null;
  const value = String(raw).trim().toLowerCase();
  if (value === "") return null;
  if (value === "stable" || value === "dev") return value;
  throw new Error(`unknown ${label}: ${String(raw).trim()} (expected "stable" or "dev")`);
}

/**
 * Returns the frozen identity table entry for `flavor` (defaulting to `stable`).
 *
 * @param {unknown} flavor
 * @param {string} [label]
 * @returns {AppIdentity}
 */
function identityForFlavor(flavor, label = "flavor") {
  const parsed = parseFlavor(flavor, label) ?? "stable";
  return FLAVORS[parsed];
}

/**
 * Reads the bundled desktop `package.json` metadata when callers do not supply
 * an explicit object (for example in production or source runs).
 *
 * @returns {{ nehaFlavor?: unknown } | null}
 */
function defaultPackageJson() {
  try {
    return JSON.parse(fs.readFileSync(path.join(__dirname, "..", "package.json"), "utf8"));
  } catch {
    return null;
  }
}

/**
 * Resolves the running desktop shell's identity.
 *
 * Packaged builds are authoritative: `package.json`'s `nehaFlavor` decides the
 * identity (defaulting to `stable`), and ambient shell environment variables
 * cannot silently mutate an installed app's OS identity.
 *
 * Unpackaged source runs default to `dev` (`Neha Dev`) so running from a
 * checkout never shares a single-instance lock or forward-migrates an
 * installed `Neha` profile. Setting `NEHA_DESKTOP_FLAVOR=stable` opts back
 * into the production identity when needed.
 *
 * @param {{ isPackaged?: boolean, packageJson?: { nehaFlavor?: unknown } | null, env?: NodeJS.ProcessEnv }} [options]
 * @returns {AppIdentity}
 */
function resolveAppIdentity({ isPackaged = false, packageJson, env = {} } = {}) {
  const pkg = packageJson === undefined ? defaultPackageJson() : packageJson;
  if (isPackaged === true) {
    const packaged = parseFlavor(pkg?.nehaFlavor, "package.json nehaFlavor") ?? "stable";
    return FLAVORS[packaged];
  }
  const override = parseFlavor(env?.NEHA_DESKTOP_FLAVOR, "NEHA_DESKTOP_FLAVOR");
  return FLAVORS[override ?? "dev"];
}

/**
 * Resolves the packaging flavor for release or side-by-side dev builds.
 * Explicit CLI `--flavor` wins over `NEHA_DESKTOP_FLAVOR`; defaults to `stable`.
 *
 * @param {unknown} cliFlavor
 * @param {NodeJS.ProcessEnv} [env]
 * @returns {AppIdentity}
 */
function resolvePackageFlavor(cliFlavor, env = process.env) {
  const explicit = parseFlavor(cliFlavor, "--flavor");
  if (explicit !== null) return FLAVORS[explicit];
  const fromEnv = parseFlavor(env?.NEHA_DESKTOP_FLAVOR, "NEHA_DESKTOP_FLAVOR");
  return FLAVORS[fromEnv ?? "stable"];
}

/**
 * Resolves the explicit `userData` override path that must be applied before
 * `logs.configure(app)` and `app.requestSingleInstanceLock()`.
 *
 * - `NEHA_DESKTOP_HOME` always wins when non-empty (both packaged and source).
 * - Otherwise, an unpackaged run pins `userData` to `<appData>/<productName>`
 *   so running from source never collides with an installed `Neha` profile.
 * - Packaged runs without `NEHA_DESKTOP_HOME` return `null` and keep
 *   Electron's native `<appData>/<productName>` directory.
 *
 * @param {{ isPackaged?: boolean, getPath?: (name: "appData") => string }} app
 * @param {AppIdentity} identity
 * @param {NodeJS.ProcessEnv} [env]
 * @returns {string | null}
 */
function resolveUserDataOverride(app, identity, env = {}) {
  const explicit = typeof env?.NEHA_DESKTOP_HOME === "string" ? env.NEHA_DESKTOP_HOME.trim() : "";
  if (explicit !== "") return path.resolve(explicit);
  if (app?.isPackaged === true) return null;
  if (typeof app?.getPath !== "function") return null;
  let appData = "";
  try {
    appData = app.getPath("appData");
  } catch {
    return null;
  }
  if (typeof appData !== "string" || appData.trim() === "") return null;
  return path.join(path.resolve(appData), identity.productName);
}

/**
 * Applies the shell's OS identity (`name`, Windows `AppUserModelID`) and
 * `userData` path. Must run before `logs.configure(app)` and before
 * `app.requestSingleInstanceLock()` so the single-instance lock and log files
 * bind to the isolated profile.
 *
 * @param {{ isPackaged?: boolean, getPath?: (name: "appData") => string, setPath?: (name: string, value: string) => void, setName?: (name: string) => void, setAppUserModelId?: (id: string) => void }} app
 * @param {AppIdentity} identity
 * @param {{ env?: NodeJS.ProcessEnv, platform?: string, fs?: Pick<typeof import("node:fs"), "mkdirSync"> }} [options]
 * @returns {string | null}
 */
function applyAppIdentity(app, identity, { env = {}, platform = process.platform, fs } = {}) {
  if (typeof app?.setName === "function") {
    app.setName(identity.productName);
  }
  if (platform === "win32" && typeof app?.setAppUserModelId === "function") {
    app.setAppUserModelId(identity.appId);
  }
  const userData = resolveUserDataOverride(app, identity, env);
  if (userData !== null && typeof app?.setPath === "function") {
    fs?.mkdirSync(userData, { recursive: true });
    app.setPath("userData", userData);
  }
  return userData;
}

module.exports = {
  FLAVORS,
  applyAppIdentity,
  identityForFlavor,
  parseFlavor,
  resolveAppIdentity,
  resolvePackageFlavor,
  resolveUserDataOverride,
};
