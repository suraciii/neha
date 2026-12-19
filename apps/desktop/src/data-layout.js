// The pre-unification Local Space layout is archived, never migrated.

const fs = require("node:fs");
const path = require("node:path");

const LEGACY_ENTRIES = [
  "db/neha.sqlite3",
  "db/neha-1.sqlite3",
  "db.sqlite",
  "home.json",
  "attachments",
  "pages",
  "space.json",
  "identity.db",
  "db",
];

const LEGACY_DIRECTORIES = [
  "secrets",
  "state",
  "blobs",
  "workspaces",
  "computers",
  "plugin-data",
  "plugins",
];

/** Returns whether a directory still contains the old flat Space layout. */
/**
 * @param {string} directory
 * @param {Pick<typeof fs, "existsSync">} [filesystem]
 */
function hasLegacyLayout(directory, filesystem = fs) {
  if (LEGACY_ENTRIES.some((name) => filesystem.existsSync(path.join(directory, name)))) {
    return true;
  }
  if (
    filesystem.existsSync(path.join(directory, "host")) ||
    filesystem.existsSync(path.join(directory, "spaces"))
  ) {
    return false;
  }
  if (filesystem.existsSync(path.join(directory, "secrets", "master.key"))) return true;
  return (
    LEGACY_DIRECTORIES.filter((name) => filesystem.existsSync(path.join(directory, name))).length >=
    2
  );
}

/**
 * Renames an old flat Space home beside itself as neha.home.alpha-<timestamp>.
 * Returns the archive path, or null when there is no old layout.
 */
/**
 * @param {string} directory
 * @param {string} timestamp
 * @param {Pick<typeof fs, "existsSync" | "renameSync">} [filesystem]
 */
function archiveLegacyHome(directory, timestamp, filesystem = fs) {
  if (!hasLegacyLayout(directory, filesystem)) return null;
  const parent = path.dirname(path.resolve(directory));
  const base = `neha.home.alpha-${timestamp}`;
  let target = path.join(parent, base);
  for (let suffix = 1; filesystem.existsSync(target); suffix += 1) {
    target = path.join(parent, `${base}-${suffix}`);
  }
  filesystem.renameSync(directory, target);
  return target;
}

module.exports = { LEGACY_ENTRIES, archiveLegacyHome, hasLegacyLayout };
