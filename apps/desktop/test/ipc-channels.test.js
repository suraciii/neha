// The main process names every IPC channel from src/ipc-channels.js. The
// sandboxed preload cannot require a local module, so it spells the names out;
// this test is the guard that keeps the two lists the same.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");

const { CHANNELS } = require("../src/ipc-channels");

const source = path.join(__dirname, "../src");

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
    "preferencesChanged",
    "spaceOpenPhoneConnect",
    "spaceOpenRemoteAccess",
    "pickLocalFolder",
    "openLocalWorkspace",
    "verifyDroppedFolder",
    "openSpaceFile",
    "saveSpaceFileAs",
    "saveSpaceExportAs",
    "errorRetry",
    "errorOpenLauncher",
  ]) {
    assert.equal(typeof CHANNELS[name], "string", name);
  }

  const preload = fs.readFileSync(path.join(source, "preload.js"), "utf8");
  const used = new Set(
    [...preload.matchAll(/"(?:desktop|updater):[a-z-]+"/g)].map((match) => match[0].slice(1, -1)),
  );
  assert.deepEqual([...used].sort(), [...declared].sort());
});

test("the main process registers and sends only declared channels", () => {
  const declared = new Set(Object.values(CHANNELS));
  const used = new Set();
  for (const name of ["ipc.js", "windows.js", "computer.js", "main.js"]) {
    const text = fs.readFileSync(path.join(source, name), "utf8");
    for (const match of text.matchAll(/"(?:desktop|updater):[a-z-]+"/g)) {
      used.add(match[0].slice(1, -1));
    }
  }
  assert.deepEqual([...used], [], "main-process code names channels through CHANNELS");
  assert.ok(
    [...declared].every(
      (channel) =>
        CHANNELS[Object.keys(CHANNELS).find((key) => CHANNELS[key] === channel)] === channel,
    ),
  );
});
