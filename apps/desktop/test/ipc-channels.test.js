// The main process names every IPC channel from src/ipc-channels.js. The
// sandboxed preload cannot require a local module, so it spells the names out;
// this test is the guard that keeps the two lists the same.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");

const { CHANNELS } = require("../src/ipc-channels");

const source = path.join(__dirname, "../src");

function listSourceFiles(dir) {
  const files = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      files.push(...listSourceFiles(full));
    } else if (entry.isFile() && entry.name.endsWith(".js")) {
      files.push(full);
    }
  }
  return files;
}

test("every IPC channel is named once and the preload names exactly those", () => {
  const declared = Object.values(CHANNELS);
  assert.ok(declared.length > 0, "at least one IPC channel is declared");
  assert.equal(new Set(declared).size, declared.length, "channel names are unique");
  for (const name of [
    "getPreferences",
    "remoteAccess",
    "remoteAccessSet",
    "remoteAccessTest",
    "remoteAccessShowPairing",
    "remoteAccessChanged",
    "setLocale",
    "setTimeZone",
    "setTheme",
    "preferencesChanged",
    "spaceOpenPhoneConnect",
    "spaceOpenAddComputer",
    "spaceOpenRemoteAccess",
    "pickLocalFolder",
    "openLocalWorkspace",
    "verifyDroppedFolder",
    "verifyDroppedFile",
    "openSpaceFile",
    "saveSpaceFileAs",
    "saveSpaceExportAs",
    "saveChatExportAs",
    "errorRetry",
    "errorOpenLauncher",
    "localRecoveryState",
    "localRecoveryRestore",
    "localRecoveryOpenLogs",
  ]) {
    assert.equal(typeof CHANNELS[name], "string", name);
  }

  const preload = fs.readFileSync(path.join(source, "preload.js"), "utf8");
  const used = new Set(
    [...preload.matchAll(/"(?:desktop|updater):[a-z-]+"/g)].map((match) => match[0].slice(1, -1)),
  );
  assert.deepEqual([...used].sort(), [...declared].sort());
});

test("the main process uses every declared channel and nothing else", () => {
  const declared = Object.keys(CHANNELS).sort();
  const used = new Set();
  for (const file of listSourceFiles(source)) {
    const name = path.basename(file);
    if (name.startsWith("preload") || name === "ipc-channels.js") continue;
    const text = fs.readFileSync(file, "utf8");
    assert.deepEqual(
      [...text.matchAll(/"(?:desktop|updater):[a-z-]+"/g)].map((match) => match[0]),
      [],
      `${path.relative(source, file)} names channels through CHANNELS`,
    );
    for (const match of text.matchAll(/CHANNELS\.([A-Za-z0-9_]+)/g)) {
      used.add(match[1]);
    }
  }
  assert.deepEqual([...used].sort(), declared);
});
