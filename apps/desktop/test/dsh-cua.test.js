const assert = require("node:assert/strict");
const { createHash } = require("node:crypto");
const { execFileSync, spawnSync } = require("node:child_process");
const fs = require("node:fs/promises");
const fsSync = require("node:fs");
const http = require("node:http");
const os = require("node:os");
const path = require("node:path");
const { test } = require("node:test");
const zlib = require("node:zlib");

const { ensureDshCua, supportsDshCua, MANIFEST, VERSION, tarPath } = require("../src/dsh-cua");

const REPO = path.resolve(__dirname, "../../..");
const DIST = path.join(REPO, "eng", "dsh-cua");

const sha256 = (bytes) => createHash("sha256").update(bytes).digest("hex");
const sri = (bytes) => `sha512-${createHash("sha512").update(bytes).digest("base64")}`;
const comparePaths = (a, b) => Buffer.compare(Buffer.from(a), Buffer.from(b));

function expectedReceipt(files) {
  const names = Object.keys(files).sort(comparePaths);
  return `${names.map((name) => `${sha256(files[name])}  ${name}`).join("\n")}\n`;
}

async function walk(root, prefix = "") {
  const files = [];
  for (const name of await fs.readdir(root)) {
    const full = path.join(root, name);
    const stat = await fs.lstat(full);
    const relative = prefix ? `${prefix}/${name}` : name;
    if (stat.isDirectory()) files.push(...(await walk(full, relative)));
    else files.push(relative);
  }
  return files.sort(comparePaths);
}

async function buildArchive(t, files) {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "neha-cua-tree-"));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  for (const [name, data] of Object.entries(files)) {
    const full = path.join(root, ...name.split("/"));
    await fs.mkdir(path.dirname(full), { recursive: true });
    await fs.writeFile(full, data);
  }
  const archive = path.join(root, "archive.tgz");
  execFileSync(tarPath(), ["-czf", archive, "-C", root, "package"]);
  return fs.readFile(archive);
}

async function serve(t, body) {
  const urls = [];
  const server = http.createServer((req, res) => {
    urls.push(req.url);
    res.end(typeof body === "function" ? body() : body);
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(
    () =>
      new Promise((resolve) => {
        server.close(resolve);
        server.closeAllConnections?.();
      }),
  );
  return {
    urls,
    url: (name) => `http://127.0.0.1:${server.address().port}/${name}`,
  };
}

/** Minimal ustar writer used to construct archives with hostile member names. */
function tarGz(entries) {
  const chunks = [];
  for (const entry of entries) {
    const data = Buffer.from(entry.data ?? "");
    const header = Buffer.alloc(512);
    const name = Buffer.from(entry.name);
    if (name.length <= 100) {
      name.copy(header, 0);
    } else {
      let split = -1;
      for (let i = name.length - 1; i > 0; i--) {
        if (name[i] === 0x2f && name.length - i - 1 <= 100 && i <= 155) {
          split = i;
          break;
        }
      }
      assert.ok(split > 0, `test tar member name is too long: ${entry.name}`);
      name.subarray(0, split).copy(header, 345);
      name.subarray(split + 1).copy(header, 0);
    }
    header.write("0000644\0", 100, "latin1");
    header.write("0000000\0", 108, "latin1");
    header.write("0000000\0", 116, "latin1");
    header.write(`${data.length.toString(8).padStart(11, "0")}\0`, 124, "latin1");
    header.write("00000000000\0", 136, "latin1");
    header.fill(0x20, 148, 156);
    header.write(entry.type ?? "0", 156, "latin1");
    if (entry.linkname) header.write(entry.linkname, 157, 100, "latin1");
    header.write("ustar\0", 257, "latin1");
    header.write("00", 263, "latin1");
    let sum = 0;
    for (const byte of header) sum += byte;
    header.write(`${sum.toString(8).padStart(6, "0")}\0 `, 148, "latin1");
    chunks.push(header);
    if (data.length > 0 && (entry.type ?? "0") === "0") {
      const padded = Buffer.alloc(Math.ceil(data.length / 512) * 512);
      data.copy(padded);
      chunks.push(padded);
    }
  }
  chunks.push(Buffer.alloc(1024));
  return zlib.gzipSync(Buffer.concat(chunks));
}

const MAC_BUNDLE = "a".repeat(64);

function macTree({ bundle = MAC_BUNDLE, omit = [] } = {}) {
  const root = `package/native/bin/darwin-arm64/${bundle}/DSH Computer Use.app`;
  const files = {
    [`${root}/Contents/Info.plist`]: "<plist/>",
    [`${root}/Contents/MacOS/dsh-cua-native`]: "native-binary",
    [`${root}/Contents/Helpers/dsh-app-cast-helper`]: "cast-helper",
    [`${root}/Contents/_CodeSignature/CodeResources`]: "<signature/>",
    [`${root}/Contents/Resources/LICENSE.cua-driver`]: "MIT cua-driver",
    [`${root}/Contents/Resources/LICENSE.computer-use-icon`]: "ISC icon",
    [`${root}/Contents/Resources/LICENSE.frame-forwarding`]: "MIT frame-forwarding",
    [`${root}/Contents/Resources/DSHComputerUse.icns`]: "icon",
  };
  const archiveFiles = {
    "package/cua-helper.json": JSON.stringify({ schemaVersion: 2, version: VERSION }),
    "package/lib/index.js": "export {};",
    ...files,
  };
  for (const name of omit) delete archiveFiles[name];
  const installed = {};
  for (const [name, data] of Object.entries(archiveFiles)) {
    if (name.startsWith(`${root}/`))
      installed[`DSH Computer Use.app/${name.slice(root.length + 1)}`] = data;
  }
  if (archiveFiles["package/cua-helper.json"] !== undefined) {
    installed["cua-helper.json"] = archiveFiles["package/cua-helper.json"];
  }
  for (const license of [
    "LICENSE.cua-driver",
    "LICENSE.computer-use-icon",
    "LICENSE.frame-forwarding",
  ]) {
    if (archiveFiles[`${root}/Contents/Resources/${license}`] !== undefined) {
      installed[license] = archiveFiles[`${root}/Contents/Resources/${license}`];
    }
  }
  return { root, archiveFiles, installed };
}

function macArtifact(bytes, { bundle = MAC_BUNDLE } = {}) {
  const root = `package/native/bin/darwin-arm64/${bundle}/DSH Computer Use.app`;
  return {
    package: "@deepseek-ai/dsh-cua-macos",
    archive: "dsh-cua-macos-0.4.0-alpha.1.tgz",
    url: "https://registry.npmjs.org/@deepseek-ai/dsh-cua-macos/-/dsh-cua-macos-0.4.0-alpha.1.tgz",
    integrity: sri(bytes),
    sha256: sha256(bytes),
    size: bytes.length,
    kind: "macos-app",
    bundle,
    source: root,
    target: "DSH Computer Use.app",
    entry: "DSH Computer Use.app/Contents/MacOS/dsh-cua-native",
    files: [
      { source: "package/cua-helper.json", target: "cua-helper.json" },
      { source: `${root}/Contents/Resources/LICENSE.cua-driver`, target: "LICENSE.cua-driver" },
      {
        source: `${root}/Contents/Resources/LICENSE.computer-use-icon`,
        target: "LICENSE.computer-use-icon",
      },
      {
        source: `${root}/Contents/Resources/LICENSE.frame-forwarding`,
        target: "LICENSE.frame-forwarding",
      },
    ],
  };
}

function windowsTree({ omit = [] } = {}) {
  const root = "package/native/bin/win-x64";
  const archiveFiles = {
    [`${root}/dsh-cua-windows.exe`]: "windows-exe",
    [`${root}/dsh-cua-windows.exe.config`]: "<configuration/>",
    [`${root}/cua-helper.json`]: JSON.stringify({ schemaVersion: 1, version: VERSION }),
    [`${root}/CuaProtocol.dll`]: "protocol-dll",
    [`${root}/cs/System.CommandLine.resources.dll`]: "cs-dll",
    "package/LICENSE": "MIT DeepSeek",
    "package/lib/index.js": "export {};",
  };
  for (const name of omit) delete archiveFiles[name];
  const installed = {};
  for (const [name, data] of Object.entries(archiveFiles)) {
    if (name.startsWith(`${root}/`)) installed[name.slice(root.length + 1)] = data;
  }
  if (archiveFiles["package/LICENSE"] !== undefined)
    installed.LICENSE = archiveFiles["package/LICENSE"];
  return { root, archiveFiles, installed };
}

function windowsArtifact(bytes) {
  return {
    package: "@deepseek-ai/dsh-cua-windows",
    archive: "dsh-cua-windows-0.4.0-alpha.1.tgz",
    url: "https://registry.npmjs.org/@deepseek-ai/dsh-cua-windows/-/dsh-cua-windows-0.4.0-alpha.1.tgz",
    integrity: sri(bytes),
    sha256: sha256(bytes),
    size: bytes.length,
    kind: "windows-directory",
    source: "package/native/bin/win-x64",
    entry: "dsh-cua-windows.exe",
    files: [{ source: "package/LICENSE", target: "LICENSE" }],
  };
}

async function manifestFile(base, artifact) {
  const key = artifact.kind === "macos-app" ? "darwin-arm64" : "win32-x64";
  const file = path.join(base, "manifest.json");
  await fs.writeFile(
    file,
    JSON.stringify({
      schemaVersion: 1,
      version: VERSION,
      artifacts: { [key]: artifact },
    }),
  );
  return file;
}

async function macFixture(t, tree = macTree()) {
  const base = await fs.mkdtemp(path.join(os.tmpdir(), "neha-cua-test-"));
  t.after(() => fs.rm(base, { recursive: true, force: true }));
  const bytes = await buildArchive(t, tree.archiveFiles);
  const artifact = macArtifact(bytes);
  const manifest = await manifestFile(base, artifact);
  const server = await serve(t, bytes);
  const home = path.join(base, "Computer Home");
  return {
    base,
    bytes,
    artifact,
    manifest,
    server,
    home,
    installed: tree.installed,
    target: path.join(home, "dsh-cua", VERSION),
    install: (options = {}) => {
      const defaults = { platform: "darwin", arch: "arm64", tar: tarPath() };
      if (options.url === undefined && options.mirror === undefined) {
        defaults.url = server.url(artifact.archive);
      }
      return ensureDshCua(home, manifest, { ...defaults, ...options });
    },
  };
}

async function windowsFixture(t, tree = windowsTree()) {
  const base = await fs.mkdtemp(path.join(os.tmpdir(), "neha-cua-test-"));
  t.after(() => fs.rm(base, { recursive: true, force: true }));
  const bytes = await buildArchive(t, tree.archiveFiles);
  const artifact = windowsArtifact(bytes);
  const manifest = await manifestFile(base, artifact);
  const server = await serve(t, bytes);
  const home = path.join(base, "Computer Home");
  return {
    base,
    bytes,
    artifact,
    manifest,
    server,
    home,
    installed: tree.installed,
    target: path.join(home, "dsh-cua", VERSION),
    install: (options = {}) => {
      const defaults = { platform: "win32", arch: "x64", tar: tarPath() };
      if (options.url === undefined && options.mirror === undefined) {
        defaults.url = server.url(artifact.archive);
      }
      return ensureDshCua(home, manifest, { ...defaults, ...options });
    },
  };
}

test("supports only macOS arm64/x64 and Windows x64; other hosts skip without reading the manifest", async (t) => {
  assert.equal(supportsDshCua("darwin", "arm64"), true);
  assert.equal(supportsDshCua("darwin", "x64"), true);
  assert.equal(supportsDshCua("win32", "x64"), true);
  for (const [platform, arch] of [
    ["linux", "x64"],
    ["linux", "arm64"],
    ["win32", "arm64"],
    ["darwin", "ia32"],
    ["freebsd", "x64"],
  ]) {
    assert.equal(supportsDshCua(platform, arch), false, `${platform} ${arch}`);
  }
  const home = await fs.mkdtemp(path.join(os.tmpdir(), "neha-cua-skip-"));
  t.after(() => fs.rm(home, { recursive: true, force: true }));
  const missing = path.join(home, "missing-manifest.json");
  for (const [platform, arch] of [
    ["linux", "x64"],
    ["linux", "arm64"],
    ["win32", "arm64"],
  ]) {
    assert.equal(await ensureDshCua(home, missing, { platform, arch }), false);
  }
  assert.equal(fsSync.existsSync(path.join(home, "dsh-cua")), false);
});

test("installs the macOS bundle and licenses, writes a sorted receipt, and skips a verified install", async (t) => {
  const f = await macFixture(t);
  assert.equal(await f.install(), true);
  const expected = {
    ...f.installed,
    SHA256SUMS: expectedReceipt(f.installed),
  };
  assert.deepEqual(await walk(f.target), Object.keys(expected).sort(comparePaths));
  for (const [name, data] of Object.entries(f.installed)) {
    assert.equal(await fs.readFile(path.join(f.target, ...name.split("/")), "utf8"), data, name);
  }
  const receipt = await fs.readFile(path.join(f.target, "SHA256SUMS"), "utf8");
  assert.equal(receipt, expectedReceipt(f.installed));
  assert.ok(receipt.includes("DSH Computer Use.app/Contents/MacOS/dsh-cua-native"));
  assert.equal(receipt.endsWith("\n"), true);
  assert.equal(receipt.includes("\r"), false);
  assert.equal(receipt.includes("SHA256SUMS"), false);
  const lines = receipt.trimEnd().split("\n");
  assert.deepEqual(
    lines.map((line) => line.slice(66)),
    [...lines.map((line) => line.slice(66))].sort(comparePaths),
  );
  if (process.platform !== "win32") {
    for (const relative of [...Object.keys(f.installed), ""]) {
      const full = relative ? path.join(f.target, ...relative.split("/")) : f.target;
      const stat = await fs.lstat(full);
      const executable =
        relative.endsWith("dsh-cua-native") || relative.endsWith("dsh-app-cast-helper");
      assert.equal(
        stat.mode & 0o777,
        executable || relative === "" ? 0o700 : 0o600,
        relative || "target",
      );
    }
    assert.equal((await fs.lstat(path.join(f.target, "SHA256SUMS"))).mode & 0o777, 0o600);
  }
  assert.deepEqual(await fs.readdir(path.dirname(f.target)), [VERSION]);

  assert.equal(await f.install(), false);
  assert.equal(f.server.urls.length, 1);

  const binary = path.join(f.target, "DSH Computer Use.app", "Contents", "MacOS", "dsh-cua-native");
  await fs.writeFile(binary, "damaged");
  assert.equal(await f.install(), true);
  assert.equal(f.server.urls.length, 2);
  assert.equal(await fs.readFile(binary, "utf8"), "native-binary");
  assert.equal(
    await fs.readFile(path.join(f.target, "SHA256SUMS"), "utf8"),
    expectedReceipt(f.installed),
  );

  // A receipt that is not in canonical sorted order must not be trusted.
  const receiptFile = path.join(f.target, "SHA256SUMS");
  const original = await fs.readFile(receiptFile, "utf8");
  const [first, second, ...rest] = original.split("\n");
  await fs.writeFile(receiptFile, [second, first, ...rest].join("\n"));
  assert.equal(await f.install(), true);
  assert.equal(f.server.urls.length, 3);
  assert.equal(await fs.readFile(receiptFile, "utf8"), original);
  assert.deepEqual(await fs.readdir(path.dirname(f.target)), [VERSION]);
});

test("installs the Windows helper flattened and tolerates its runtime log on verification", async (t) => {
  const f = await windowsFixture(t);
  assert.equal(await f.install(), true);
  assert.deepEqual(
    await walk(f.target),
    [...Object.keys(f.installed), "SHA256SUMS"].sort(comparePaths),
  );
  for (const [name, data] of Object.entries(f.installed)) {
    assert.equal(await fs.readFile(path.join(f.target, ...name.split("/")), "utf8"), data, name);
  }
  const receipt = await fs.readFile(path.join(f.target, "SHA256SUMS"), "utf8");
  assert.equal(receipt, expectedReceipt(f.installed));
  assert.ok(receipt.split("\n").includes(`${sha256("MIT DeepSeek")}  LICENSE`));
  assert.ok(receipt.includes("cs/System.CommandLine.resources.dll"));
  assert.deepEqual(await fs.readdir(path.dirname(f.target)), [VERSION]);

  await fs.writeFile(path.join(f.target, "dsh-cua-windows.log"), "runtime log\n");
  assert.equal(await f.install(), false);
  assert.equal(f.server.urls.length, 1);
  assert.equal(await fs.readFile(path.join(f.target, "SHA256SUMS"), "utf8"), receipt);

  await fs.rm(path.join(f.target, "CuaProtocol.dll"));
  assert.equal(await f.install(), true);
  assert.equal(f.server.urls.length, 2);
  assert.equal(await fs.readFile(path.join(f.target, "CuaProtocol.dll"), "utf8"), "protocol-dll");
  assert.deepEqual(await fs.readdir(path.dirname(f.target)), [VERSION]);
});

test("rejects checksum and SRI mismatches without publishing or touching a previous install", async (t) => {
  const f = await macFixture(t);
  await fs.mkdir(f.target, { recursive: true });
  await fs.writeFile(path.join(f.target, "previous"), "keep me");
  const wrongIntegrity = {
    ...f.artifact,
    integrity: sri("not the archive"),
  };
  await manifestFile(f.base, wrongIntegrity);
  await assert.rejects(f.install(), /Integrity mismatch/i);
  assert.equal(await fs.readFile(path.join(f.target, "previous"), "utf8"), "keep me");
  assert.deepEqual(await fs.readdir(path.dirname(f.target)), [VERSION]);

  const wrongSha = { ...f.artifact, sha256: "0".repeat(64) };
  await manifestFile(f.base, wrongSha);
  await assert.rejects(f.install(), /Checksum mismatch/i);
  assert.equal(await fs.readFile(path.join(f.target, "previous"), "utf8"), "keep me");
  assert.deepEqual(await fs.readdir(path.dirname(f.target)), [VERSION]);

  // Tampered download bytes of the expected size fail before extraction.
  const tampered = Buffer.from(f.bytes);
  tampered[tampered.length - 1] ^= 0xff;
  const server = await serve(t, tampered);
  await manifestFile(f.base, f.artifact);
  await assert.rejects(f.install({ url: server.url(f.artifact.archive) }), /Checksum mismatch/i);
  assert.equal(await fs.readFile(path.join(f.target, "previous"), "utf8"), "keep me");
});

test("rejects missing archive members and unsafe archive paths before publishing", async (t) => {
  const missing = macTree({ omit: ["package/cua-helper.json"] });
  const f = await macFixture(t, missing);
  await assert.rejects(f.install(), /Missing DSH CUA archive member: .*cua-helper\.json/);
  assert.deepEqual(await fs.readdir(path.dirname(f.target)), []);

  const base = await fs.mkdtemp(path.join(os.tmpdir(), "neha-cua-evil-"));
  t.after(() => fs.rm(base, { recursive: true, force: true }));
  const home = path.join(base, "home");
  const target = path.join(home, "dsh-cua", VERSION);

  for (const member of ["../escape.txt", "/tmp/escape.txt", "package/../../escape.txt"]) {
    const bytes = tarGz([
      { name: "package/ok.txt", data: "ok" },
      { name: member, data: "evil" },
    ]);
    const artifact = macArtifact(bytes);
    const manifest = await manifestFile(base, artifact);
    const server = await serve(t, bytes);
    await assert.rejects(
      ensureDshCua(home, manifest, {
        platform: "darwin",
        arch: "arm64",
        tar: tarPath(),
        url: server.url(artifact.archive),
      }),
      /Unsafe DSH CUA archive member/i,
      member,
    );
    assert.equal(fsSync.existsSync(target), false);
    assert.deepEqual(await fs.readdir(path.join(home, "dsh-cua")), []);
    assert.equal(fsSync.existsSync(path.join(home, "escape.txt")), false);
    assert.equal(fsSync.existsSync(path.join(base, "escape.txt")), false);
  }

  // A symlink inside the bundle is rejected while staging, not published.
  // Windows extraction may not be allowed to create symlinks without privilege.
  if (process.platform !== "win32") {
    const bundle = MAC_BUNDLE;
    const root = `package/native/bin/darwin-arm64/${bundle}/DSH Computer Use.app`;
    const bytes = tarGz([
      {
        name: "package/cua-helper.json",
        data: JSON.stringify({ schemaVersion: 2, version: VERSION }),
      },
      { name: `${root}/Contents/MacOS/dsh-cua-native`, data: "native" },
      { name: `${root}/Contents/Resources/LICENSE.cua-driver`, data: "MIT" },
      { name: `${root}/Contents/Resources/LICENSE.computer-use-icon`, data: "ISC" },
      { name: `${root}/Contents/Resources/LICENSE.frame-forwarding`, data: "MIT" },
      { name: `${root}/Contents/Resources/evil-link`, type: "2", linkname: "/etc/passwd" },
    ]);
    const artifact = macArtifact(bytes);
    const manifest = await manifestFile(base, artifact);
    const server = await serve(t, bytes);
    await assert.rejects(
      ensureDshCua(home, manifest, {
        platform: "darwin",
        arch: "arm64",
        tar: tarPath(),
        url: server.url(artifact.archive),
      }),
      /Unsupported DSH CUA archive member/i,
    );
    assert.deepEqual(await fs.readdir(path.join(home, "dsh-cua")), []);
  }
});

test("rejects malformed manifests and non-https mirror overrides", async (t) => {
  const f = await macFixture(t);
  await assert.rejects(
    f.install({ mirror: "http://mirror.example.test/dsh-cua-macos-0.4.0-alpha.1.tgz" }),
    /https:\/\//i,
  );
  await assert.rejects(
    ensureDshCua(f.home, f.manifest, {
      platform: "darwin",
      arch: "arm64",
      tar: tarPath(),
      env: { NEHA_DSH_CUA_MIRROR: "http://mirror.example.test/dsh-cua-macos-0.4.0-alpha.1.tgz" },
    }),
    /https:\/\//i,
  );
  await assert.rejects(f.install({ url: "ftp://mirror.example.test/archive.tgz" }), /https:\/\//i);
  await fs.writeFile(
    f.manifest,
    JSON.stringify({ schemaVersion: 1, version: "0.0.0", artifacts: {} }),
  );
  await assert.rejects(f.install(), /Invalid DSH CUA manifest/);
  assert.equal(fsSync.existsSync(f.target), false);
  assert.deepEqual(f.server.urls, []);
});

test("publishes atomically, retries transient Windows locks, and restores the previous install on failure", async (t) => {
  const f = await windowsFixture(t);
  await fs.mkdir(f.target, { recursive: true });
  await fs.writeFile(path.join(f.target, "previous"), "keep me");
  await assert.rejects(
    f.install({
      rename: (from, to) => {
        if (path.basename(from) === "stage" && to === f.target) {
          throw Object.assign(new Error("disk error"), { code: "EIO" });
        }
        return fs.rename(from, to);
      },
    }),
    { code: "EIO" },
  );
  assert.deepEqual(await fs.readdir(path.dirname(f.target)), [VERSION]);
  assert.equal(await fs.readFile(path.join(f.target, "previous"), "utf8"), "keep me");

  let locked = true;
  assert.equal(
    await f.install({
      rename: (from, to) => {
        if (to === f.target && path.basename(from) === "stage" && locked) {
          locked = false;
          throw Object.assign(new Error("busy"), { code: "EPERM" });
        }
        return fs.rename(from, to);
      },
    }),
    true,
  );
  assert.equal(locked, false);
  assert.deepEqual(await fs.readdir(path.dirname(f.target)), [VERSION]);
  assert.equal(fsSync.existsSync(path.join(f.target, "previous")), false);
  assert.equal(
    await fs.readFile(path.join(f.target, "dsh-cua-windows.exe"), "utf8"),
    "windows-exe",
  );
  assert.equal(
    await fs.readFile(path.join(f.target, "SHA256SUMS"), "utf8"),
    expectedReceipt(f.installed),
  );
});

test("the pinned distribution manifest and checksum list agree with the upstream artifacts", async () => {
  const manifest = JSON.parse(await fs.readFile(path.join(DIST, MANIFEST), "utf8"));
  assert.equal(MANIFEST, "manifest-v0.4.0-alpha.1.json");
  assert.equal(manifest.schemaVersion, 1);
  assert.equal(manifest.version, VERSION);
  assert.equal(manifest.upstream.repository, "https://github.com/deepseek-ai/deepseek-harness");
  assert.equal(manifest.upstream.tag, "dsh-v0.4.0-alpha.1");
  assert.equal(manifest.upstream.license, "MIT");

  const macos = {
    url: "https://registry.npmjs.org/@deepseek-ai/dsh-cua-macos/-/dsh-cua-macos-0.4.0-alpha.1.tgz",
    archive: "dsh-cua-macos-0.4.0-alpha.1.tgz",
    integrity:
      "sha512-JRpzgLA1EEkEvrR42m8Vs4o/CH42BbMVgFZKFYpABSJAz7hFA09VP4CIkb7I4/MqxZ+moWssYqoDjaA5FwoBPQ==",
    sha256: "a46da71f45410fd4a6815b150f8f9d5cfb2106e91fb20d2b1367389113b78874",
    size: 2815739,
  };
  const windows = {
    url: "https://registry.npmjs.org/@deepseek-ai/dsh-cua-windows/-/dsh-cua-windows-0.4.0-alpha.1.tgz",
    archive: "dsh-cua-windows-0.4.0-alpha.1.tgz",
    integrity:
      "sha512-EHeyIzHuSg2x1929ksHJaAiexwjTTsO27RH5C3n4AmOE3bHl7K2BHFHtuB+fz1lATa0jmc80t2ZmpDRVl0LnPg==",
    sha256: "97f2b662d16b88fb6223f80a17f6b8026641b78f6bddfd4c6e698def1c865df9",
    size: 2157110,
  };
  for (const [key, arch] of [
    ["darwin-arm64", "arm64"],
    ["darwin-x64", "x64"],
  ]) {
    const artifact = manifest.artifacts[key];
    assert.equal(artifact.kind, "macos-app");
    assert.equal(artifact.package, "@deepseek-ai/dsh-cua-macos");
    for (const field of ["url", "archive", "integrity", "sha256", "size"]) {
      assert.equal(artifact[field], macos[field], `${key} ${field}`);
    }
    assert.match(artifact.bundle, /^[a-f0-9]{64}$/);
    assert.equal(artifact.target, "DSH Computer Use.app");
    assert.equal(artifact.entry, "DSH Computer Use.app/Contents/MacOS/dsh-cua-native");
    assert.equal(
      artifact.source,
      `package/native/bin/darwin-${arch}/${artifact.bundle}/DSH Computer Use.app`,
    );
    assert.deepEqual(artifact.files.map((file) => file.target).sort(), [
      "LICENSE.computer-use-icon",
      "LICENSE.cua-driver",
      "LICENSE.frame-forwarding",
      "cua-helper.json",
    ]);
  }
  assert.notEqual(
    manifest.artifacts["darwin-arm64"].bundle,
    manifest.artifacts["darwin-x64"].bundle,
  );
  assert.equal(
    manifest.artifacts["darwin-arm64"].bundle,
    "22f8c81f3d9514944047471b4bd195c6f0495cff2f343f6a885db33627619613",
  );
  assert.equal(
    manifest.artifacts["darwin-x64"].bundle,
    "bc7045b8b5e000c0bdab33f44d84b51ce75f18d69ddae3fc5a10dd48a36fcf6d",
  );

  const win = manifest.artifacts["win32-x64"];
  assert.equal(win.kind, "windows-directory");
  assert.equal(win.package, "@deepseek-ai/dsh-cua-windows");
  for (const field of ["url", "archive", "integrity", "sha256", "size"]) {
    assert.equal(win[field], windows[field], `win32-x64 ${field}`);
  }
  assert.equal(win.source, "package/native/bin/win-x64");
  assert.equal(win.entry, "dsh-cua-windows.exe");
  assert.deepEqual(win.files, [{ source: "package/LICENSE", target: "LICENSE" }]);

  const checksums = await fs.readFile(path.join(DIST, `checksums-v${VERSION}.txt`), "utf8");
  assert.equal(checksums.endsWith("\n"), true);
  assert.equal(checksums.includes("\r"), false);
  const lines = checksums.trimEnd().split("\n");
  assert.deepEqual(lines, [
    `${macos.sha256}  ${macos.archive}`,
    `${windows.sha256}  ${windows.archive}`,
  ]);
  for (const artifact of Object.values(manifest.artifacts)) {
    assert.match(artifact.sha256, /^[a-f0-9]{64}$/);
    assert.match(artifact.integrity, /^sha512-[A-Za-z0-9+/]{86}==$/);
  }
});

test("install.sh syntax-checks, rejects non-Darwin hosts and non-https mirrors", {
  skip: process.platform === "win32",
}, async (t) => {
  const script = path.join(DIST, "install.sh");
  execFileSync("sh", ["-n", script]);
  const base = await fs.mkdtemp(path.join(os.tmpdir(), "neha-cua-sh-"));
  t.after(() => fs.rm(base, { recursive: true, force: true }));
  const fakeBin = path.join(base, "bin");
  await fs.mkdir(fakeBin);
  const writeTool = async (name, source) => {
    const file = path.join(fakeBin, name);
    await fs.writeFile(file, source, { mode: 0o755 });
  };
  await writeTool(
    "uname",
    '#!/bin/sh\ncase "$1" in\n  -s) echo Darwin ;;\n  -m) echo arm64 ;;\n  *) echo Darwin ;;\nesac\n',
  );
  await writeTool(
    "curl",
    '#!/bin/sh\nout=\nwhile [ "$#" -gt 0 ]; do\n  case "$1" in\n    --output) out=$2; shift 2 ;;\n    *) shift ;;\nesac\ndone\ncp "$FAKE_ARCHIVE" "$out"\n',
  );

  const env = {
    ...process.env,
    PATH: `${fakeBin}:${process.env.PATH}`,
    NEHA_COMPUTER_HOME: path.join(base, "home"),
  };
  delete env.NEHA_DSH_CUA_MIRROR;

  const mirror = spawnSync("sh", [script], {
    encoding: "utf8",
    env: {
      ...env,
      NEHA_DSH_CUA_MIRROR: "http://mirror.example.test/dsh-cua-macos-0.4.0-alpha.1.tgz",
    },
  });
  assert.notEqual(mirror.status, 0);
  assert.match(mirror.stderr, /https:\/\//i);

  const linuxBin = path.join(base, "linux-bin");
  await fs.mkdir(linuxBin);
  await fs.writeFile(
    path.join(linuxBin, "uname"),
    '#!/bin/sh\ncase "$1" in\n  -s) echo Linux ;;\n  *) echo x86_64 ;;\nesac\n',
    { mode: 0o755 },
  );
  const unsupported = spawnSync("sh", [script], {
    encoding: "utf8",
    env: { ...env, PATH: `${linuxBin}:${env.PATH}` },
  });
  assert.notEqual(unsupported.status, 0);
  assert.match(unsupported.stderr, /unsupported operating system/i);
});

test("install.sh installs a pinned macOS archive with a verified receipt", {
  skip: process.platform === "win32",
}, async (t) => {
  const base = await fs.mkdtemp(path.join(os.tmpdir(), "neha-cua-sh-install-"));
  t.after(() => fs.rm(base, { recursive: true, force: true }));
  const bundle = "b".repeat(64);
  const root = `package/native/bin/darwin-arm64/${bundle}/DSH Computer Use.app`;
  const archiveFiles = {
    "package/cua-helper.json": JSON.stringify({ schemaVersion: 2, version: VERSION }),
    [`package/native/bin/darwin-arm64/current.json`]: JSON.stringify({ bundle }),
    [`${root}/Contents/Info.plist`]: "<plist/>",
    [`${root}/Contents/MacOS/dsh-cua-native`]: "native-binary",
    [`${root}/Contents/Helpers/dsh-app-cast-helper`]: "cast-helper",
    [`${root}/Contents/Resources/LICENSE.cua-driver`]: "MIT cua-driver",
    [`${root}/Contents/Resources/LICENSE.computer-use-icon`]: "ISC icon",
    [`${root}/Contents/Resources/LICENSE.frame-forwarding`]: "MIT frame-forwarding",
    "package/lib/index.js": "export {};",
  };
  const archiveBytes = await buildArchive(t, archiveFiles);
  const archiveName = `dsh-cua-macos-${VERSION}.tgz`;
  const fakeArchive = path.join(base, archiveName);
  await fs.writeFile(fakeArchive, archiveBytes);

  const scriptDir = path.join(base, "tool");
  await fs.mkdir(scriptDir);
  await fs.copyFile(path.join(DIST, "install.sh"), path.join(scriptDir, "install.sh"));
  await fs.writeFile(
    path.join(scriptDir, `checksums-v${VERSION}.txt`),
    `${sha256(archiveBytes)}  ${archiveName}\n`,
  );

  const fakeBin = path.join(base, "bin");
  await fs.mkdir(fakeBin);
  await fs.writeFile(
    path.join(fakeBin, "uname"),
    '#!/bin/sh\ncase "$1" in\n  -s) echo Darwin ;;\n  -m) echo arm64 ;;\n  *) echo Darwin ;;\nesac\n',
    { mode: 0o755 },
  );
  await fs.writeFile(
    path.join(fakeBin, "curl"),
    '#!/bin/sh\nout=\nwhile [ "$#" -gt 0 ]; do\n  case "$1" in\n    --output) out=$2; shift 2 ;;\n    *) shift ;;\nesac\ndone\ncp "$FAKE_ARCHIVE" "$out"\n',
    { mode: 0o755 },
  );

  const env = {
    ...process.env,
    PATH: `${fakeBin}:${process.env.PATH}`,
    FAKE_ARCHIVE: fakeArchive,
  };
  delete env.NEHA_DSH_CUA_MIRROR;
  delete env.NEHA_COMPUTER_HOME;

  const home = path.join(base, "home");
  const run = spawnSync("sh", [path.join(scriptDir, "install.sh")], {
    encoding: "utf8",
    env: { ...env, NEHA_COMPUTER_HOME: home },
  });
  assert.equal(run.status, 0, run.stderr);
  assert.match(run.stdout, /installed dsh-cua 0\.4\.0-alpha\.1 \(darwin-arm64\)/);
  const target = path.join(home, "dsh-cua", VERSION);
  const installed = {};
  for (const [name, data] of Object.entries(archiveFiles)) {
    if (name.startsWith(`${root}/`))
      installed[`DSH Computer Use.app/${name.slice(root.length + 1)}`] = data;
  }
  installed["cua-helper.json"] = archiveFiles["package/cua-helper.json"];
  installed["LICENSE.cua-driver"] = archiveFiles[`${root}/Contents/Resources/LICENSE.cua-driver`];
  installed["LICENSE.computer-use-icon"] =
    archiveFiles[`${root}/Contents/Resources/LICENSE.computer-use-icon`];
  installed["LICENSE.frame-forwarding"] =
    archiveFiles[`${root}/Contents/Resources/LICENSE.frame-forwarding`];
  assert.deepEqual(
    await walk(target),
    [...Object.keys(installed), "SHA256SUMS"].sort(comparePaths),
  );
  assert.equal(
    await fs.readFile(path.join(target, "SHA256SUMS"), "utf8"),
    expectedReceipt(installed),
  );
  if (process.platform !== "win32") {
    assert.equal(
      (
        await fs.lstat(
          path.join(target, "DSH Computer Use.app", "Contents", "MacOS", "dsh-cua-native"),
        )
      ).mode & 0o777,
      0o700,
    );
    assert.equal(
      (await fs.lstat(path.join(target, "DSH Computer Use.app", "Contents", "Info.plist"))).mode &
        0o777,
      0o600,
    );
    assert.equal((await fs.lstat(path.join(target, "LICENSE.cua-driver"))).mode & 0o777, 0o600);
    assert.equal((await fs.lstat(path.join(target, "SHA256SUMS"))).mode & 0o777, 0o600);
    assert.equal((await fs.lstat(target)).mode & 0o777, 0o700);
  }
  assert.deepEqual(await fs.readdir(path.dirname(target)), [VERSION]);

  // An explicit target argument overrides NEHA_COMPUTER_HOME.
  const explicit = path.join(base, "explicit", "target");
  const explicitRun = spawnSync("sh", [path.join(scriptDir, "install.sh"), explicit], {
    encoding: "utf8",
    env,
  });
  assert.equal(explicitRun.status, 0, explicitRun.stderr);
  assert.equal(
    await fs.readFile(path.join(explicit, "SHA256SUMS"), "utf8"),
    expectedReceipt(installed),
  );

  // A bad checksum keeps the previous target and cleans staging.
  await fs.writeFile(path.join(target, "marker"), "keep me");
  const bad = path.join(base, "bad.tgz");
  const altered = Buffer.from(archiveBytes);
  altered[altered.length - 1] ^= 0xff;
  await fs.writeFile(bad, altered);
  const failed = spawnSync("sh", [path.join(scriptDir, "install.sh"), target], {
    encoding: "utf8",
    env: { ...env, FAKE_ARCHIVE: bad },
  });
  assert.notEqual(failed.status, 0);
  assert.match(failed.stderr, /checksum mismatch/i);
  assert.equal(await fs.readFile(path.join(target, "marker"), "utf8"), "keep me");
  assert.deepEqual(await fs.readdir(path.dirname(target)), [VERSION]);
});
