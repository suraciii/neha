// The Space page's narrow Workspace and File bridge: only an active Space's
// own main frame reaches it, the page names no local path, and executables are
// revealed instead of opened.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const vm = require("node:vm");
const { test } = require("node:test");

const { CHANNELS } = require("../src/ipc-channels");
const {
  isBlockedExecutable,
  isSafeBotFolderName,
  isValidFileId,
  mountProblem,
  mountRootFor,
  safeFileName,
} = require("../src/ipc");
const { loadMain } = require("./support/main-harness");

const LOCAL_ORIGIN = "http://neha-0123456789abcdef.localhost:7337";
const LOCAL_KEY = "http://neha-0123456789abcdef.localhost";
const ACME = "https://acme.example.com";
const STUDIO = "https://studio.example.com";
const CLI_SPACE = "https://cli.example.com";
const COMPUTER = "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b";
const FILE_ID = "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b";
const OTHER_FILE_ID = "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5c";
const EXECUTABLE_FILE_ID = "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5d";
const TRAVERSAL_FILE_ID = "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5e";

/** A VM-realm object as a plain host-realm value for deepEqual. */
function plain(value) {
  return JSON.parse(JSON.stringify(value));
}

let nextProcessId = 70;

function spaceSender(main, key, origin = key, session) {
  const frame = {
    url: `${origin}/`,
    processId: nextProcessId++,
    routingId: 1,
    isDestroyed: () => false,
  };
  const webContents = {
    isDestroyed: () => false,
    send: () => {},
    getURL: () => frame.url,
    mainFrame: frame,
  };
  if (session !== undefined) webContents.session = session;
  const entry = { key, view: { webContents }, origin, online: true, waiting: 0 };
  main.context.__entry = entry;
  vm.runInContext("spaces.set(__entry.key, __entry);", main.context);
  return webContents;
}

function eventOf(webContents, frame = webContents.mainFrame) {
  return { sender: webContents, senderFrame: frame };
}

function activate(main, key) {
  main.context.activeKey = key;
  main.context.rootActive = false;
}

function localSpace(main, session) {
  const sender = spaceSender(main, "local", LOCAL_ORIGIN, session);
  main.context.localOrigin = LOCAL_ORIGIN;
  vm.runInContext(`model.local = { localComputer: true };`, main.context);
  return sender;
}

function pair(file, key, workspace, url = key) {
  const spaces = fs.existsSync(file)
    ? JSON.parse(fs.readFileSync(file, "utf8")).spaces ?? []
    : [];
  const index = spaces.findIndex((entry) => entry.space_key === key);
  const record = {
    space_key: key,
    space_url: url,
    computer: COMPUTER,
    token: "token-never-exposed",
    workspace,
  };
  if (index >= 0) spaces[index] = record;
  else spaces.push(record);
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, JSON.stringify({ version: 2, spaces }, null, 2), { mode: 0o600 });
}

function desktopPairing(main, key, workspace) {
  pair(path.join(main.home, "computer", "computer.json"), key, workspace);
}

/**
 * Points `os.tmpdir()` at a test-owned root for the rest of this test.
 *
 * The shell writes Files it opens under `<os.tmpdir()>/neha-opened-files`,
 * so the test's own TMPDIR keeps that folder inside a root the teardown
 * removes. The gate's per-run TMPDIR is restored for any later test.
 */
function isolateTemp(t) {
  const previous = {
    TMPDIR: process.env.TMPDIR,
    TEMP: process.env.TEMP,
    TMP: process.env.TMP,
  };
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "neha-opened-files-test-"));
  process.env.TMPDIR = root;
  process.env.TEMP = root;
  process.env.TMP = root;
  t.after(() => {
    for (const [name, value] of Object.entries(previous)) {
      if (value === undefined) delete process.env[name];
      else process.env[name] = value;
    }
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 50 });
  });
  return root;
}

function loadBridge(t) {
  isolateTemp(t);
  const main = loadMain(t);
  main.context.registerIpc();
  return main;
}

function registered(main, channel) {
  return main.ipc.get(CHANNELS[channel]);
}

/** A downloaded File body as a response the bridge can stream. */
function download(body = "file bytes", status = 200) {
  return new Response(body, { status, headers: { "content-type": "application/octet-stream" } });
}

function openedRoot() {
  return path.join(os.tmpdir(), "neha-opened-files");
}

test("bot folder names, File names, ids, and executable extensions follow the shared rules", () => {
  for (const name of [
    "Neha",
    "英语备课",
    "英语备课-8f3a",
    "code-reviewer",
    "a.b",
    "CONSOLE",
    "com10",
    "com0",
    "lpt10",
    "x".repeat(128),
  ]) {
    assert.equal(isSafeBotFolderName(name), true, name);
  }
  for (const name of [
    "",
    ".",
    "..",
    ".hidden",
    "trail.",
    "trail ",
    "a/b",
    "a\\b",
    "a\u0000b",
    "a\nb",
    "a\u007fb",
    "a\u0085b",
    "shared",
    "SHARED",
    "ShArEd",
    "con",
    "CON",
    "CON.txt",
    "prn",
    "aux",
    "nul",
    "com1",
    "com9",
    "lpt1",
    "lpt9",
    "x".repeat(129),
    null,
    42,
  ]) {
    assert.equal(isSafeBotFolderName(name), false, String(name));
  }

  assert.equal(safeFileName("Report.pdf"), "Report.pdf");
  assert.equal(safeFileName(".exe"), ".exe");
  assert.equal(safeFileName(".sh"), ".sh");
  assert.equal(safeFileName(".hidden"), ".hidden");
  assert.equal(safeFileName("../../etc/passwd"), ".._.._etc_passwd");
  assert.equal(safeFileName("../../evil.sh"), ".._.._evil.sh");
  assert.equal(safeFileName("folder\\nested.txt"), "folder_nested.txt");
  // Windows-illegal characters become _, and a reserved device name gets a
  // leading _ so it can never name a device.
  assert.equal(safeFileName("a:b"), "a_b");
  assert.equal(safeFileName("a*b"), "a_b");
  assert.equal(safeFileName("a<b>c"), "a_b_c");
  assert.equal(safeFileName('a"b'), "a_b");
  assert.equal(safeFileName("a|b"), "a_b");
  assert.equal(safeFileName("a?b"), "a_b");
  assert.equal(safeFileName("CON"), "_CON");
  assert.equal(safeFileName("NUL"), "_NUL");
  assert.equal(safeFileName("con.txt"), "_con.txt");
  assert.equal(safeFileName("COM1"), "_COM1");
  assert.equal(safeFileName("LPT9.log"), "_LPT9.log");
  assert.equal(safeFileName("name. "), "name");
  assert.equal(safeFileName("a\u0000b.txt"), "ab.txt");
  assert.equal(safeFileName(""), "file");
  assert.equal(safeFileName("   "), "file");
  assert.equal(safeFileName("..."), "file");
  assert.equal(safeFileName(".."), "file");
  assert.equal(safeFileName(null), "file");
  // An extension-only name keeps its dot, so the executable check still sees
  // it; the handler checks both the original and the local name.
  assert.equal(isBlockedExecutable(".exe"), true);
  assert.equal(isBlockedExecutable(".sh"), true);
  assert.equal(isBlockedExecutable(safeFileName(".exe")), true);
  assert.equal(isBlockedExecutable(safeFileName(".sh")), true);

  assert.equal(isValidFileId(FILE_ID), true);
  for (const id of [
    "",
    "abc",
    "../" + FILE_ID,
    FILE_ID + "?x=1",
    FILE_ID + "#x",
    FILE_ID + "&x",
    FILE_ID.toUpperCase(),
    "0192a1b2-c3d4-4e5f-8a9b-0c1d2e3f4a5b",
    FILE_ID + "/x",
    null,
  ]) {
    assert.equal(isValidFileId(id), false, String(id));
  }

  for (const name of [
    ".exe",
    ".sh",
    ".EXE",
    "setup.exe",
    "SETUP.EXE",
    "installer.msi",
    "run.bat",
    "run.cmd",
    "run.com",
    "run.scr",
    "run.ps1",
    "run.vbs",
    "run.js",
    "run.jse",
    "run.wsf",
    "run.hta",
    "App.app",
    "Disk.dmg",
    "Installer.pkg",
    "run.command",
    "run.sh",
    "run.zsh",
    "run.bash",
    "run.run",
    "tool.AppImage",
    "tool.desktop",
    "lib.jar",
    "shortcut.lnk",
  ]) {
    assert.equal(isBlockedExecutable(name), true, name);
  }
  for (const name of ["Report.pdf", "photo.png", "sheet.xlsx", "exe", "a.exe.txt", "README"]) {
    assert.equal(isBlockedExecutable(name), false, name);
  }
});

test("a removable drive or mount point must be connected before a folder is opened", () => {
  assert.equal(mountRootFor("E:\\Work\\Neha", "win32"), "E:\\");
  assert.equal(mountRootFor("c:/work/neha", "win32"), "c:\\");
  assert.equal(mountRootFor("C:\\", "win32"), "C:\\");
  assert.equal(mountRootFor("\\\\server\\share\\neha", "win32"), null);
  assert.equal(mountRootFor("/Volumes/ExtSSD/Neha", "darwin"), "/Volumes/ExtSSD");
  assert.equal(mountRootFor("/Volumes", "darwin"), null);
  assert.equal(mountRootFor("/Users/me/.neha/local", "darwin"), null);
  assert.equal(mountRootFor("/media/me/USB/Neha", "linux"), "/media/me/USB");
  assert.equal(mountRootFor("/run/media/me/USB", "linux"), "/run/media/me/USB");
  assert.equal(mountRootFor("/mnt/disk/Neha", "linux"), "/mnt/disk");
  assert.equal(mountRootFor("/home/me/.neha/local", "linux"), null);

  const stats = (dev, isDirectory = true) => ({ dev, isDirectory: () => isDirectory });
  const statMap = (entries) => (target) => {
    if (!(target in entries)) {
      throw Object.assign(new Error(`ENOENT ${target}`), { code: "ENOENT" });
    }
    return entries[target];
  };
  const noMounts = () => "";
  const listed = (mount) =>
    `36 35 98:0 /mnt1 ${mount} rw,noatime - ext4 /dev/sdb1 rw\n`;

  // Windows: a drive root exists and is a directory; that rule is unchanged.
  assert.equal(mountProblem("E:\\Work", "win32", statMap({ "E:\\": stats(1) }), noMounts), null);
  assert.equal(mountProblem("E:\\Work", "win32", statMap({}), noMounts), "The drive E:\\ is not connected.");
  assert.equal(
    mountProblem("E:\\Work", "win32", statMap({ "E:\\": stats(1, false) }), noMounts),
    "The drive E:\\ is not connected.",
  );

  // macOS: /Volumes/<vol> must live on another device than /Volumes. A plain
  // empty directory there is not a mounted disk.
  assert.equal(
    mountProblem("/Volumes/ExtSSD/Neha", "darwin", statMap({ "/Volumes/ExtSSD": stats(2), "/Volumes": stats(1) }), noMounts),
    null,
  );
  assert.equal(
    mountProblem("/Volumes/ExtSSD/Neha", "darwin", statMap({ "/Volumes/ExtSSD": stats(1), "/Volumes": stats(1) }), noMounts),
    "The disk /Volumes/ExtSSD is not connected.",
    "a plain directory on the same device is not a mounted volume",
  );
  assert.equal(
    mountProblem("/Volumes/ExtSSD/Neha", "darwin", statMap({ "/Volumes/ExtSSD": stats(2) }), noMounts),
    "The disk /Volumes/ExtSSD is not connected.",
    "a missing /Volumes cannot prove the volume is mounted",
  );
  assert.equal(
    mountProblem("/Volumes/ExtSSD/Neha", "darwin", statMap({}), noMounts),
    "The disk /Volumes/ExtSSD is not connected.",
  );

  // Linux: the anchor is listed in mountinfo or lives on another device than
  // its parent. A plain directory with its parent's dev and no mount entry is
  // refused before any ghost directory is created.
  assert.equal(
    mountProblem("/mnt/disk/Neha", "linux", statMap({ "/mnt/disk": stats(2), "/mnt": stats(1) }), noMounts),
    null,
  );
  assert.equal(
    mountProblem("/mnt/disk/Neha", "linux", statMap({ "/mnt/disk": stats(1), "/mnt": stats(1) }), noMounts),
    "The disk /mnt/disk is not connected.",
    "an ordinary directory under /mnt is not a mount",
  );
  assert.equal(
    mountProblem("/mnt/disk/Neha", "linux", statMap({ "/mnt/disk": stats(1), "/mnt": stats(1) }), () => listed("/mnt/disk")),
    null,
    "a bind mount on the same device is still a mount when mountinfo lists it",
  );
  assert.equal(
    mountProblem("/mnt/disk/Neha", "linux", statMap({ "/mnt/disk": stats(1), "/mnt": stats(1) }), () => listed("/mnt/other")),
    "The disk /mnt/disk is not connected.",
  );
  // Mountinfo escapes a space as \040; the anchor compares after decoding.
  assert.equal(
    mountProblem("/mnt/my disk/Neha", "linux", statMap({ "/mnt/my disk": stats(1), "/mnt": stats(1) }), () => listed("/mnt/my\\040disk")),
    null,
  );
  assert.equal(
    mountProblem("/media/me/USB/Neha", "linux", statMap({ "/media/me/USB": stats(1), "/media/me": stats(1) }), () => listed("/media/me/USB")),
    null,
  );
  assert.equal(
    mountProblem("/media/me/USB/Neha", "linux", statMap({ "/media/me/USB": stats(1), "/media/me": stats(1) }), noMounts),
    "The disk /media/me/USB is not connected.",
  );
  assert.equal(
    mountProblem("/run/media/me/USB", "linux", statMap({ "/run/media/me/USB": stats(2), "/run/media/me": stats(1) }), noMounts),
    null,
  );
  assert.equal(
    mountProblem("/run/media/me/USB/Neha", "linux", statMap({ "/run/media/me/USB": stats(1), "/run/media/me": stats(1) }), noMounts),
    "The disk /run/media/me/USB is not connected.",
  );
  assert.equal(
    mountProblem("/mnt/disk/Neha", "linux", statMap({}), noMounts),
    "The disk /mnt/disk is not connected.",
  );
  assert.equal(mountProblem("/home/me/.neha/local", "linux", statMap({}), noMounts), null);
});

test("opening the working directory reads the saved Workspace and refuses every other page", async (t) => {
  const main = loadBridge(t);
  const open = registered(main, "openLocalWorkspace");
  const base = path.join(main.home, "workspaces");

  // The Local Space opens its new default before it is paired, and its saved
  // path once one exists (an old Desktop install keeps `userData/workspace`).
  const local = localSpace(main);
  activate(main, "local");
  assert.deepEqual(plain(await open(eventOf(local))), { ok: true });
  assert.equal(main.openPaths.at(-1), path.join(base, "local"));
  assert.equal(fs.statSync(path.join(base, "local")).isDirectory(), true);

  const oldWorkspace = path.join(main.home, "workspace");
  desktopPairing(main, LOCAL_KEY, oldWorkspace);
  assert.deepEqual(plain(await open(eventOf(local))), { ok: true });
  assert.equal(main.openPaths.at(-1), oldWorkspace);
  assert.equal(fs.statSync(oldWorkspace).isDirectory(), true);

  // A Hosted Space must be paired to this machine; its saved path is opened.
  const unpaired = spaceSender(main, STUDIO, STUDIO);
  activate(main, STUDIO);
  assert.equal((await open(eventOf(unpaired))).ok, false);
  const acmeWorkspace = path.join(main.home, "acme-workspace");
  desktopPairing(main, ACME, acmeWorkspace);
  const acme = spaceSender(main, ACME, ACME);
  activate(main, ACME);
  assert.deepEqual(plain(await open(eventOf(acme))), { ok: true });
  assert.equal(main.openPaths.at(-1), acmeWorkspace);

  // A Space paired through the CLI's own table opens the path saved there.
  const cliFile = path.join(main.home, "cli-config", "neha", "computer.json");
  pair(cliFile, CLI_SPACE, path.join(main.home, "cli-workspace"));
  main.context.cliComputerConfigFile = () => cliFile;
  const cli = spaceSender(main, CLI_SPACE, CLI_SPACE);
  activate(main, CLI_SPACE);
  assert.deepEqual(plain(await open(eventOf(cli))), { ok: true });
  assert.equal(main.openPaths.at(-1), path.join(main.home, "cli-workspace"));

  // A background Space, a subframe, a destroyed frame, a navigated frame, a
  // hidden window, and pages that are not Spaces open nothing.
  const openedBefore = main.openPaths.length;
  activate(main, ACME);
  assert.equal((await open(eventOf(unpaired))).ok, false);
  const subframe = { ...acme.mainFrame, routingId: acme.mainFrame.routingId + 1 };
  assert.equal((await open(eventOf(acme, subframe))).ok, false);
  const destroyed = { ...acme.mainFrame, isDestroyed: () => true };
  assert.equal((await open(eventOf(acme, destroyed))).ok, false);
  acme.mainFrame.url = "https://login.example.com/";
  assert.equal((await open(eventOf(acme))).ok, false);
  acme.mainFrame.url = `${ACME}/`;
  const launcher = { isDestroyed: () => false };
  const root = { isDestroyed: () => false };
  assert.equal((await open({ sender: launcher, senderFrame: { url: "neha://ui/desktop.html" } })).ok, false);
  assert.equal((await open({ sender: root, senderFrame: { url: "https://example.com/" } })).ok, false);
  assert.equal((await open({ sender: acme })).ok, false);

  let visible = false;
  main.context.mainWindow = { isDestroyed: () => false, isVisible: () => visible };
  assert.equal((await open(eventOf(acme))).ok, false);
  assert.equal(main.openPaths.length, openedBefore, "denied requests open nothing");
  visible = true;
  assert.deepEqual(plain(await open(eventOf(acme))), { ok: true });
  assert.equal(main.openPaths.at(-1), acmeWorkspace);
});

test("a bot folder stays one safe segment inside the working directory", async (t) => {
  const main = loadBridge(t);
  const open = registered(main, "openLocalWorkspace");
  const local = localSpace(main);
  activate(main, "local");
  const workspace = path.join(main.home, "workspaces", "local");

  assert.deepEqual(plain(await open(eventOf(local), "Neha")), { ok: true });
  assert.equal(main.openPaths.at(-1), path.join(workspace, "Neha"));
  assert.equal(fs.statSync(path.join(workspace, "Neha")).isDirectory(), true);

  const openedBefore = main.openPaths.length;
  for (const bad of ["", ".", "..", "a/b", "a\\b", ".hidden", "shared", "CON", "CON.txt", "name.", "name ", "x".repeat(129)]) {
    const result = await open(eventOf(local), bad);
    assert.equal(result.ok, false, bad);
  }
  assert.equal(main.openPaths.length, openedBefore, "an invalid bot folder opens nothing");

  // A regular file in the workspace is not a folder.
  fs.writeFileSync(path.join(workspace, "notes.txt"), "not a folder");
  assert.equal((await open(eventOf(local), "notes.txt")).ok, false);

  // A link that escapes the working directory is refused; one that stays
  // inside is an ordinary folder.
  if (process.platform !== "win32") {
    const outside = path.join(main.home, "outside");
    fs.mkdirSync(outside, { recursive: true });
    fs.symlinkSync(outside, path.join(workspace, "escape"));
    const escaped = await open(eventOf(local), "escape");
    assert.equal(escaped.ok, false);
    assert.match(escaped.error, /outside the working directory/);
    assert.equal(main.openPaths.length, openedBefore);
    fs.mkdirSync(path.join(workspace, "inside"));
    fs.symlinkSync(path.join(workspace, "inside"), path.join(workspace, "link"));
    assert.deepEqual(plain(await open(eventOf(local), "link")), { ok: true });
  }

  // A shell that cannot open the folder reports a human message.
  main.electron.shell.openPath = async () => "no application is associated";
  const failed = await open(eventOf(local));
  assert.equal(failed.ok, false);
  assert.equal(typeof failed.error, "string");
  assert.match(failed.error, /could not be opened/);
});

test("a dropped path is returned only for a directory the active Space may see", async (t) => {
  const main = loadBridge(t);
  const verify = registered(main, "verifyDroppedFolder");
  const folder = path.join(main.home, "dropped-folder");
  const file = path.join(main.home, "dropped-file.txt");
  fs.mkdirSync(folder, { recursive: true });
  fs.writeFileSync(file, "not a folder");

  const local = localSpace(main);
  activate(main, "local");
  assert.equal(await verify(eventOf(local), folder), folder);
  assert.equal(await verify(eventOf(local), file), null);
  assert.equal(await verify(eventOf(local), path.join(main.home, "missing")), null);
  assert.equal(await verify(eventOf(local), "relative/folder"), null);
  assert.equal(await verify(eventOf(local), `${folder}\u0000x`), null);
  assert.equal(await verify(eventOf(local), ""), null);
  assert.equal(await verify(eventOf(local), null), null);

  // A Space that is not paired to this machine learns no local path.
  const studio = spaceSender(main, STUDIO, STUDIO);
  activate(main, STUDIO);
  assert.equal(await verify(eventOf(studio), folder), null);
  const acme = spaceSender(main, ACME, ACME);
  desktopPairing(main, ACME, path.join(main.home, "acme-workspace"));
  activate(main, ACME);
  assert.equal(await verify(eventOf(acme), folder), folder);
  assert.equal(await verify(eventOf(acme), file), null);

  // A hidden window, a subframe, a background Space, and a non-Space page
  // resolve null as well.
  let visible = false;
  main.context.mainWindow = { isDestroyed: () => false, isVisible: () => visible };
  assert.equal(await verify(eventOf(acme), folder), null);
  visible = true;
  assert.equal(await verify(eventOf(acme), folder), folder);
  assert.equal(await verify(eventOf(local), folder), null);
  const subframe = { ...acme.mainFrame, routingId: acme.mainFrame.routingId + 1 };
  assert.equal(await verify(eventOf(acme, subframe), folder), null);
  assert.equal(await verify({ sender: { isDestroyed: () => false }, senderFrame: { url: "neha://ui/desktop.html" } }, folder), null);
  acme.mainFrame.url = "https://login.example.com/";
  assert.equal(await verify(eventOf(acme), folder), null);
});

test("opening a Space File uses only the active Space's own origin and session", async (t) => {
  const main = loadBridge(t);
  const open = registered(main, "openSpaceFile");
  const downloads = [];
  const sessionFetch = async (url, options) => {
    downloads.push({ url, options });
    return download("file bytes");
  };
  const session = { fetch: sessionFetch };
  const acme = spaceSender(main, ACME, ACME, session);
  activate(main, ACME);

  // The renderer cannot name a URL, a query, or another id shape.
  const fetchedBefore = downloads.length;
  for (const badId of ["", "abc", "../" + FILE_ID, FILE_ID + "?x=1", FILE_ID + "/x", FILE_ID.toUpperCase()]) {
    const result = await open(eventOf(acme), badId, "Report.pdf");
    assert.equal(result.ok, false, badId);
  }
  assert.equal(downloads.length, fetchedBefore, "an invalid id never reaches the Space");

  // A normal document downloads to the private temp folder and opens.
  const normal = await open(eventOf(acme), FILE_ID, "Report.pdf");
  assert.deepEqual(plain(normal), { ok: true });
  assert.equal(downloads.length, 1);
  assert.equal(downloads[0].url, `${ACME}/api/files/${FILE_ID}`);
  assert.equal(downloads[0].options.redirect, "error");
  assert.equal(downloads[0].options.headers.authorization, undefined);
  const localPath = path.join(openedRoot(), FILE_ID, "Report.pdf");
  assert.equal(main.openPaths.at(-1), localPath);
  assert.equal(fs.readFileSync(localPath, "utf8"), "file bytes");
  if (process.platform !== "win32") {
    assert.equal(fs.statSync(localPath).mode & 0o777, 0o600);
    assert.equal(fs.statSync(path.dirname(localPath)).mode & 0o777, 0o700);
  }

  // The dropped name cannot climb out of the File's own temp folder.
  const traversal = await open(eventOf(acme), TRAVERSAL_FILE_ID, "../../evil.txt");
  assert.deepEqual(plain(traversal), { ok: true });
  assert.equal(main.openPaths.at(-1), path.join(openedRoot(), TRAVERSAL_FILE_ID, ".._.._evil.txt"));
  assert.equal(fs.existsSync(path.join(openedRoot(), "evil.txt")), false);

  // An executable is never handed to the system: it is revealed instead.
  const executable = await open(eventOf(acme), EXECUTABLE_FILE_ID, "installer.sh");
  assert.deepEqual(plain(executable), { ok: true, revealed: true });
  const executablePath = path.join(openedRoot(), EXECUTABLE_FILE_ID, "installer.sh");
  assert.equal(main.revealed.at(-1), executablePath);
  assert.equal(main.openPaths.includes(executablePath), false);

  // An extension-only name and a name with a trailing space keep their `.exe`
  // suffix once cleaned, so both are revealed instead of opened.
  const dotExecutable = await open(eventOf(acme), EXECUTABLE_FILE_ID, ".exe");
  assert.deepEqual(plain(dotExecutable), { ok: true, revealed: true });
  const dotExecutablePath = path.join(openedRoot(), EXECUTABLE_FILE_ID, ".exe");
  assert.equal(main.revealed.at(-1), dotExecutablePath);
  assert.equal(main.openPaths.includes(dotExecutablePath), false);

  const paddedExecutable = await open(eventOf(acme), EXECUTABLE_FILE_ID, "report.exe ");
  assert.deepEqual(plain(paddedExecutable), { ok: true, revealed: true });
  const paddedPath = path.join(openedRoot(), EXECUTABLE_FILE_ID, "report.exe");
  assert.equal(main.revealed.at(-1), paddedPath);
  assert.equal(main.openPaths.includes(paddedPath), false);

  // A failed download reports a human message and opens nothing.
  session.fetch = async () => download("missing", 404);
  const openedBefore = main.openPaths.length;
  const failed = await open(eventOf(acme), OTHER_FILE_ID, "Report.pdf");
  assert.equal(failed.ok, false);
  assert.equal(main.openPaths.length, openedBefore);

  // A frame that navigated away, a background Space, a subframe, and pages
  // that are not Spaces never trigger a download.
  session.fetch = sessionFetch;
  const fetchCount = downloads.length;
  const studio = spaceSender(main, STUDIO, STUDIO, session);
  assert.equal((await open(eventOf(studio), FILE_ID, "Report.pdf")).ok, false);
  activate(main, ACME);
  const subframe = { ...acme.mainFrame, routingId: acme.mainFrame.routingId + 1 };
  assert.equal((await open(eventOf(acme, subframe), FILE_ID, "Report.pdf")).ok, false);
  acme.mainFrame.url = "https://login.example.com/";
  assert.equal((await open(eventOf(acme), FILE_ID, "Report.pdf")).ok, false);
  acme.mainFrame.url = `${ACME}/`;
  assert.equal((await open({ sender: { isDestroyed: () => false }, senderFrame: { url: "neha://ui/desktop.html" } }, FILE_ID, "Report.pdf")).ok, false);
  assert.equal((await open({ sender: acme }, FILE_ID, "Report.pdf")).ok, false);
  assert.equal(downloads.length, fetchCount, "denied requests never download");
});

test("a finished download is not opened after the page loses its Space", async (t) => {
  const main = loadBridge(t);
  const open = registered(main, "openSpaceFile");
  let release;
  let fetched;
  const started = new Promise((resolve) => {
    fetched = resolve;
  });
  const session = {
    fetch: async () => {
      fetched();
      return new Promise((resolve) => {
        release = () => resolve(download("file bytes"));
      });
    },
  };
  const acme = spaceSender(main, ACME, ACME, session);
  activate(main, ACME);
  const openedBefore = main.openPaths.length;
  const revealedBefore = main.revealed.length;

  // The User switches Space while the download is in flight.
  const pending = open(eventOf(acme), FILE_ID, "Report.pdf");
  await started;
  activate(main, STUDIO);
  release();
  const switched = await pending;
  assert.equal(switched.ok, false);
  assert.equal(switched.error, "This page cannot open files from this Space.");
  assert.equal(main.openPaths.length, openedBefore, "no file is opened after the Space switched");
  assert.equal(main.revealed.length, revealedBefore);
  assert.equal(
    fs.existsSync(path.join(openedRoot(), FILE_ID)),
    false,
    "the downloaded temporary directory is removed",
  );

  // The page navigating away during the download is refused the same way.
  activate(main, ACME);
  let releaseNavigated;
  let fetchedAgain;
  const startedAgain = new Promise((resolve) => {
    fetchedAgain = resolve;
  });
  session.fetch = async () => {
    fetchedAgain();
    return new Promise((resolve) => {
      releaseNavigated = () => resolve(download("file bytes"));
    });
  };
  const second = open(eventOf(acme), OTHER_FILE_ID, "Report.pdf");
  await startedAgain;
  acme.mainFrame.url = "https://login.example.com/";
  releaseNavigated();
  const navigated = await second;
  assert.equal(navigated.ok, false);
  assert.equal(navigated.error, "This page cannot open files from this Space.");
  assert.equal(main.openPaths.length, openedBefore);
  assert.equal(main.revealed.length, revealedBefore);
  assert.equal(fs.existsSync(path.join(openedRoot(), OTHER_FILE_ID)), false);
});

test("Save As cancels, writes atomically, and refuses a stale or second request", async (t) => {
  const main = loadBridge(t);
  const save = registered(main, "saveSpaceFileAs");
  const session = { fetch: async () => download("saved bytes") };
  const acme = spaceSender(main, ACME, ACME, session);
  activate(main, ACME);
  const savedDir = path.join(main.home, "saved");
  fs.mkdirSync(savedDir, { recursive: true });
  const target = path.join(savedDir, "Report.pdf");

  // Cancel answers canceled and downloads nothing.
  main.setSaveDialogResult({ canceled: true });
  assert.deepEqual(plain(await save(eventOf(acme), FILE_ID, "Report.pdf")), { ok: true, canceled: true });
  assert.equal(main.saveDialogs.length, 1);
  assert.equal(main.saveDialogs[0].options.defaultPath, "Report.pdf");
  assert.equal(fs.existsSync(target), false);

  // A path-like display name is reduced to one safe default name.
  assert.deepEqual(plain(await save(eventOf(acme), FILE_ID, "../../bad.exe")), { ok: true, canceled: true });
  assert.equal(main.saveDialogs[1].options.defaultPath, ".._.._bad.exe");

  // Success writes the whole file where the User chose and leaves no temp file.
  main.setSaveDialogResult({ canceled: false, filePath: target });
  assert.deepEqual(plain(await save(eventOf(acme), FILE_ID, "Report.pdf")), { ok: true });
  assert.equal(fs.readFileSync(target, "utf8"), "saved bytes");
  assert.deepEqual(fs.readdirSync(savedDir), ["Report.pdf"]);

  // A failed download leaves neither the target nor a temp file.
  session.fetch = async () => download("missing", 500);
  const failed = await save(eventOf(acme), FILE_ID, "Report.pdf");
  assert.equal(failed.ok, false);
  assert.deepEqual(fs.readdirSync(savedDir), ["Report.pdf"]);

  // An unwritable target reports a human message.
  const missingDir = path.join(main.home, "not-there");
  main.setSaveDialogResult({ canceled: false, filePath: path.join(missingDir, "out.txt") });
  session.fetch = async () => download("bytes");
  const unwritable = await save(eventOf(acme), FILE_ID, "out.txt");
  assert.equal(unwritable.ok, false);
  assert.equal(fs.existsSync(missingDir), false);

  // Authorization is checked again after the dialog; switching Space while it
  // was open downloads nothing.
  const studio = spaceSender(main, STUDIO, STUDIO, session);
  const staleTarget = path.join(savedDir, "stale.pdf");
  main.setSaveDialogResult(async () => {
    activate(main, STUDIO);
    return { canceled: false, filePath: staleTarget };
  });
  const stale = await save(eventOf(acme), FILE_ID, "Report.pdf");
  assert.equal(stale.ok, false);
  assert.equal(fs.existsSync(staleTarget), false);
  assert.equal(studio.isDestroyed(), false);

  // One save dialog at a time: a second request is refused without opening
  // another dialog, and the lock is released when the first finishes.
  activate(main, ACME);
  let opened;
  let release;
  const opening = new Promise((resolve) => {
    opened = resolve;
  });
  main.setSaveDialogResult(
    () =>
      new Promise((resolve) => {
        opened();
        release = () => resolve({ canceled: false, filePath: path.join(savedDir, "one.pdf") });
      }),
  );
  const first = save(eventOf(acme), FILE_ID, "one.pdf");
  await opening;
  const dialogsBefore = main.saveDialogs.length;
  assert.equal((await save(eventOf(acme), FILE_ID, "two.pdf")).ok, false);
  assert.equal(main.saveDialogs.length, dialogsBefore, "the concurrent request opens no dialog");
  release();
  assert.deepEqual(plain(await first), { ok: true });
  assert.equal(fs.readFileSync(path.join(savedDir, "one.pdf"), "utf8"), "bytes");

  // A dialog that throws releases the lock for the next save.
  main.setSaveDialogResult(() => {
    throw new Error("dialog failed to open");
  });
  assert.equal((await save(eventOf(acme), FILE_ID, "three.pdf")).ok, false);
  main.setSaveDialogResult({ canceled: true });
  assert.deepEqual(plain(await save(eventOf(acme), FILE_ID, "three.pdf")), { ok: true, canceled: true });
});

test("Save As refuses pages and ids the open bridge refuses", async (t) => {
  const main = loadBridge(t);
  const save = registered(main, "saveSpaceFileAs");
  main.setSaveDialogResult({ canceled: false, filePath: path.join(main.home, "never.txt") });
  const studio = spaceSender(main, STUDIO, STUDIO);
  const acme = spaceSender(main, ACME, ACME);
  activate(main, ACME);

  // An invalid id and a non-active Space never open the dialog.
  assert.equal((await save(eventOf(acme), "abc", "Report.pdf")).ok, false);
  assert.equal((await save(eventOf(studio), FILE_ID, "Report.pdf")).ok, false);
  const subframe = { ...acme.mainFrame, routingId: acme.mainFrame.routingId + 1 };
  assert.equal((await save(eventOf(acme, subframe), FILE_ID, "Report.pdf")).ok, false);
  assert.equal((await save({ sender: { isDestroyed: () => false }, senderFrame: { url: "neha://ui/desktop.html" } }, FILE_ID, "Report.pdf")).ok, false);
  assert.equal(main.saveDialogs.length, 0, "refused requests never open the dialog");
});
