const { test } = require("node:test");
const assert = require("node:assert/strict");
const { createHash } = require("node:crypto");
const { execFileSync } = require("node:child_process");
const fs = require("node:fs/promises");
const http = require("node:http");
const os = require("node:os");
const path = require("node:path");
const { ensureAgentDesktop, tarPath } = require("../src/agent-desktop");

const sha = (bytes) => createHash("sha256").update(bytes).digest("hex");

// Exercise the distribution and filesystem that this runner actually uses.
async function fixture(t) {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "neha-driver-"));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  const home = path.join(root, "Computer Home");
  const parent = path.join(home, "agent-desktop");
  const target = path.join(parent, "1.4.0");
  const arch = process.arch === "arm64" ? "aarch64" : "x86_64";
  const osTriple = { win32: "pc-windows-msvc", darwin: "apple-darwin", linux: "unknown-linux-gnu" }[
    process.platform
  ];
  const archive = `agent-desktop-v1.4.0-${arch}-${osTriple}.tar.gz`;
  const files = {
    win32: ["agent-desktop.exe"],
    darwin: ["agent-desktop", "agent-desktop-macos-helper"],
    linux: ["agent-desktop", "agent-desktop-linux-clipboard-owner"],
  }[process.platform];
  for (const file of [...files, "LICENSE"]) await fs.writeFile(path.join(root, file), file);
  execFileSync(tarPath(), ["-czf", path.join(root, archive), "-C", root, ...files, "LICENSE"]);
  const body = await fs.readFile(path.join(root, archive));
  const manifest = path.join(root, "manifest");
  await fs.writeFile(manifest, `${sha(body)}  ${archive}\n`);
  const urls = [];
  const server = http.createServer((req, res) => {
    urls.push(req.url);
    res.end(body);
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => new Promise((resolve) => server.close(resolve)));
  const release = `http://127.0.0.1:${server.address().port}`;
  return {
    parent,
    target,
    files,
    manifest,
    archive,
    urls,
    install: (options = {}) => ensureAgentDesktop(home, manifest, { release, ...options }),
  };
}

test("installs native members and receipt, skips a verified install, repairs a damaged executable", async (t) => {
  const f = await fixture(t);
  assert.equal(await f.install(), true);
  assert.deepEqual((await fs.readdir(f.target)).sort(), ["SHA256SUMS", ...f.files].sort());
  const sums = f.files.map((file) => `${sha(file)}  ${file}\n`).join("");
  assert.equal(await fs.readFile(path.join(f.target, "SHA256SUMS"), "utf8"), sums);
  assert.equal(await f.install(), false);
  assert.deepEqual(f.urls, [`/${f.archive}`]);
  await fs.writeFile(path.join(f.target, f.files[0]), "broken");
  assert.equal(await f.install(), true);
  assert.equal(await fs.readFile(path.join(f.target, f.files[0]), "utf8"), f.files[0]);
  assert.deepEqual(await fs.readdir(f.parent), ["1.4.0"]);
});

test("a bad archive hash or a failed publish preserves the previous target and cleans staging", async (t) => {
  const f = await fixture(t);
  const manifest = await fs.readFile(f.manifest);
  await fs.mkdir(f.target, { recursive: true });
  const old = path.join(f.target, "old");
  await fs.writeFile(old, "previous contents");
  await fs.writeFile(f.manifest, `${"0".repeat(64)}  ${f.archive}\n`);
  await assert.rejects(f.install(), /checksum mismatch/i);
  await fs.writeFile(f.manifest, manifest);
  await assert.rejects(
    f.install({
      rename: (from, to) => {
        if (path.basename(from) === "stage")
          throw Object.assign(new Error("disk error"), { code: "EIO" });
        return fs.rename(from, to);
      },
    }),
    { code: "EIO" },
  );
  assert.deepEqual(await fs.readdir(f.parent), ["1.4.0"]);
  assert.equal(await fs.readFile(old, "utf8"), "previous contents");
});

test("a transient Windows scanner lock during publication is retried", async (t) => {
  const f = await fixture(t);
  let locked = true;
  assert.equal(
    await f.install({
      rename: (from, to) => {
        if (to === f.target && locked) {
          locked = false;
          throw Object.assign(new Error("busy"), { code: "EPERM" });
        }
        return fs.rename(from, to);
      },
    }),
    true,
  );
  assert.equal(locked, false);
  assert.deepEqual(await fs.readdir(f.parent), ["1.4.0"]);
});

test("a locked backup after publication still reports the new driver for reconnection", async (t) => {
  const f = await fixture(t);
  await fs.mkdir(f.target, { recursive: true });
  await fs.writeFile(path.join(f.target, "old"), "previous contents");
  const warnings = [];
  const cleanup = t.mock.method(fs, "rm", () => {
    throw Object.assign(new Error("backup busy"), { code: "EPERM" });
  });
  try {
    assert.equal(await f.install({ log: (...args) => warnings.push(args) }), true);
  } finally {
    cleanup.mock.restore();
  }
  assert.equal(warnings.length, 1);
  assert.equal(await f.install(), false);
  assert.deepEqual(f.urls, [`/${f.archive}`]);
});

test("tarPath resolves Windows tar from SystemRoot with a C:\\Windows fallback", () => {
  assert.equal(tarPath("win32", { SystemRoot: "D:\\Windows" }), "D:\\Windows\\System32\\tar.exe");
  assert.equal(tarPath("win32", { SYSTEMROOT: "E:\\Win" }), "E:\\Win\\System32\\tar.exe");
  assert.equal(tarPath("win32", {}), "C:\\Windows\\System32\\tar.exe");
  assert.equal(tarPath("win32", { SystemRoot: "   " }), "C:\\Windows\\System32\\tar.exe");
  assert.equal(tarPath("linux", {}), "/usr/bin/tar");
  assert.equal(tarPath("darwin", {}), "/usr/bin/tar");
});
