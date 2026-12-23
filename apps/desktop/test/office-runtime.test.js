const assert = require("node:assert/strict");
const { createHash } = require("node:crypto");
const fs = require("node:fs/promises");
const fsSync = require("node:fs");
const http = require("node:http");
const os = require("node:os");
const path = require("node:path");
const { test } = require("node:test");
const vm = require("node:vm");
const zlib = require("node:zlib");

const createComputer = require("../src/computer");
const { originKey } = require("../src/selection");
const { loadMain } = require("./support/main-harness");
const {
  MANIFEST,
  MAX_REDIRECTS,
  RUNTIME_ROOT_ENV,
  SITECUSTOMIZE,
  SMOKE_IMPORT,
  ensureOfficeRuntime,
  supportsOfficeRuntime,
  validateManifest,
  parseManifest,
  manifestDigest,
  resolveRuntimeRoot,
  machineHome,
  resolveUvDownloadUrls,
  validateDownloadUrl,
  expandMirrorTemplate,
  expandMirrorValue,
  extractUvBinary,
  validateArchiveMember,
  buildUvEnvironment,
  prefersMirror,
  venvArgs,
  pipInstallArgs,
  smokeImportArgs,
  sitecustomizePathFor,
  uvBinaryName,
  pythonRelPathFor,
  sitePackagesRelative,
} = require("../src/office-runtime");

const { createOfficeRuntimeScheduler } = createComputer;

const REPO = path.resolve(__dirname, "../../..");
const MANIFEST_PATH = path.join(REPO, "eng", "office-runtime", MANIFEST);
const SITECUSTOMIZE_PATH = path.join(REPO, "eng", "office-runtime", SITECUSTOMIZE);
const DSH_CUA_MANIFEST = path.join(REPO, "eng", "dsh-cua", "manifest-v0.3.0-rc.3.json");
const sha256 = (bytes) => createHash("sha256").update(bytes).digest("hex");
const flush = () => new Promise((resolve) => setImmediate(resolve));

const EXPECTED_PACKAGES = [
  { name: "python-docx", version: "1.2.0" },
  { name: "python-pptx", version: "1.0.2" },
  { name: "openpyxl", version: "3.1.5" },
  { name: "pypdf", version: "7.4.1" },
  { name: "reportlab", version: "5.1.3" },
  { name: "pillow", version: "13.0.0" },
  { name: "matplotlib", version: "3.11.2" },
  { name: "pandas", version: "2.3.3" },
];

const OFFICIAL_UV = {
  "win32-x64": {
    archive: "uv-x86_64-pc-windows-msvc.zip",
    format: "zip",
    url: "https://github.com/astral-sh/uv/releases/download/0.13.13/uv-x86_64-pc-windows-msvc.zip",
    sha256: "b656d0fee47bfac6d2656743c74131b248aaadcfa7359fa0b0c05b07d8ed576a",
    size: 15732878,
    binary: "uv.exe",
    member: "uv.exe",
  },
  "win32-arm64": {
    archive: "uv-aarch64-pc-windows-msvc.zip",
    format: "zip",
    url: "https://github.com/astral-sh/uv/releases/download/0.13.13/uv-aarch64-pc-windows-msvc.zip",
    sha256: "c01879cbb34ff21add63abe9a3ff44ce164eebf630b559b9a0fc3776604a86b9",
    size: 15906291,
    binary: "uv.exe",
    member: "uv.exe",
  },
  "darwin-arm64": {
    archive: "uv-aarch64-apple-darwin.tar.gz",
    format: "tar.gz",
    url: "https://github.com/astral-sh/uv/releases/download/0.13.13/uv-aarch64-apple-darwin.tar.gz",
    sha256: "9e859ab62a9ad9a37ad8f33bb6982fd1529f1d6cd166355b77eb30fec703a5e5",
    size: 14775736,
    binary: "uv",
    member: "uv-aarch64-apple-darwin/uv",
  },
  "darwin-x64": {
    archive: "uv-x86_64-apple-darwin.tar.gz",
    format: "tar.gz",
    url: "https://github.com/astral-sh/uv/releases/download/0.13.13/uv-x86_64-apple-darwin.tar.gz",
    sha256: "3d03adbdd9f943190a6cc21042396d084f5389a2f2fdeea947616ed8f39d90f5",
    size: 17690728,
    binary: "uv",
    member: "uv-x86_64-apple-darwin/uv",
  },
  "linux-x64": {
    archive: "uv-x86_64-unknown-linux-gnu.tar.gz",
    format: "tar.gz",
    url: "https://github.com/astral-sh/uv/releases/download/0.13.13/uv-x86_64-unknown-linux-gnu.tar.gz",
    sha256: "f5721ccf97321af0b405ca7d615a830a332848e3dfb293bcd93e95c829ab37a9",
    size: 17316400,
    binary: "uv",
    member: "uv-x86_64-unknown-linux-gnu/uv",
  },
  "linux-arm64": {
    archive: "uv-aarch64-unknown-linux-gnu.tar.gz",
    format: "tar.gz",
    url: "https://github.com/astral-sh/uv/releases/download/0.13.13/uv-aarch64-unknown-linux-gnu.tar.gz",
    sha256: "0fde2c32458c8679c6abfd391a99a3c313527d777859ac2331aa9882bff0aa9e",
    size: 16264870,
    binary: "uv",
    member: "uv-aarch64-unknown-linux-gnu/uv",
  },
};

async function tempDir(t, prefix) {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), prefix));
  t.after(() => fs.rm(directory, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 }));
  return directory;
}

async function installVerifiedDshCua(computerHome) {
  const manifest = JSON.parse(await fs.readFile(DSH_CUA_MANIFEST, "utf8"));
  const artifact = manifest.artifacts[`${process.platform}-${process.arch}`];
  if (!artifact) return false;
  const target = path.join(computerHome, "dsh-cua", manifest.version);
  const required = [
    ...new Set([artifact.entry, "cua-helper.json", ...artifact.files.map((file) => file.target)]),
  ];
  const sorted = required.sort((a, b) => Buffer.compare(Buffer.from(a), Buffer.from(b)));
  const lines = [];
  for (const relative of sorted) {
    const file = path.join(target, ...relative.split("/"));
    await fs.mkdir(path.dirname(file), { recursive: true });
    const data = `stub-${relative}`;
    await fs.writeFile(file, data);
    lines.push(`${sha256(Buffer.from(data))}  ${relative}`);
  }
  await fs.writeFile(path.join(target, "SHA256SUMS"), `${lines.join("\n")}\n`);
  return true;
}

function tarGz(entries) {
  const chunks = [];
  for (const entry of entries) {
    const data = Buffer.from(entry.data ?? "");
    const header = Buffer.alloc(512);
    const name = Buffer.from(entry.name);
    assert.ok(name.length <= 100, `test tar name is too long: ${entry.name}`);
    name.copy(header, 0);
    header.write(entry.mode ?? "0000755\0", 100, "latin1");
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
    const type = entry.type ?? "0";
    if (data.length > 0 && (type === "0" || type === "\0")) {
      const padded = Buffer.alloc(Math.ceil(data.length / 512) * 512);
      data.copy(padded);
      chunks.push(padded);
    }
  }
  chunks.push(Buffer.alloc(1024));
  return zlib.gzipSync(Buffer.concat(chunks));
}

function crc32(buffer) {
  let crc = 0xffffffff;
  for (const byte of buffer) {
    crc ^= byte;
    for (let bit = 0; bit < 8; bit += 1) {
      crc = (crc >>> 1) ^ (0xedb88320 & -(crc & 1));
    }
  }
  return ~crc >>> 0;
}

function zip(entries) {
  const localParts = [];
  const centralParts = [];
  let offset = 0;
  for (const entry of entries) {
    const data = Buffer.from(entry.data ?? "");
    const name = Buffer.from(entry.name);
    const method = entry.method ?? 8;
    const compressed = method === 8 ? zlib.deflateRawSync(data) : data;
    const crc = crc32(data);
    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(20, 4);
    local.writeUInt16LE(0, 6);
    local.writeUInt16LE(method, 8);
    local.writeUInt16LE(0, 10);
    local.writeUInt16LE(0, 12);
    local.writeUInt32LE(crc, 14);
    local.writeUInt32LE(compressed.length, 18);
    local.writeUInt32LE(data.length, 22);
    local.writeUInt16LE(name.length, 26);
    local.writeUInt16LE(0, 28);
    localParts.push(local, name, compressed);
    const central = Buffer.alloc(46);
    central.writeUInt32LE(0x02014b50, 0);
    central.writeUInt16LE((3 << 8) | 20, 4);
    central.writeUInt16LE(20, 6);
    central.writeUInt16LE(0, 8);
    central.writeUInt16LE(method, 10);
    central.writeUInt16LE(0, 12);
    central.writeUInt16LE(0, 14);
    central.writeUInt32LE(crc, 16);
    central.writeUInt32LE(compressed.length, 20);
    central.writeUInt32LE(data.length, 24);
    central.writeUInt16LE(name.length, 28);
    central.writeUInt16LE(0, 30);
    central.writeUInt16LE(0, 32);
    central.writeUInt16LE(0, 34);
    central.writeUInt16LE(0, 36);
    const mode = entry.mode ?? 0o100644;
    central.writeUInt32LE((mode * 0x10000) >>> 0, 38);
    central.writeUInt32LE(offset, 42);
    centralParts.push(central, name);
    offset += local.length + name.length + compressed.length;
  }
  const directory = Buffer.concat(centralParts);
  const eocd = Buffer.alloc(22);
  eocd.writeUInt32LE(0x06054b50, 0);
  eocd.writeUInt16LE(0, 4);
  eocd.writeUInt16LE(0, 6);
  eocd.writeUInt16LE(entries.length, 8);
  eocd.writeUInt16LE(entries.length, 10);
  eocd.writeUInt32LE(directory.length, 12);
  eocd.writeUInt32LE(offset, 16);
  eocd.writeUInt16LE(0, 20);
  return Buffer.concat([...localParts, directory, eocd]);
}

function buildArchive(artifact, binary) {
  if (artifact.format === "zip") {
    return zip([
      { name: artifact.member, data: binary, mode: 0 },
      { name: "uvx.exe", data: "fake-uvx", mode: 0 },
    ]);
  }
  const top = artifact.member.split("/")[0];
  return tarGz([
    { name: `${top}/`, type: "5" },
    { name: `${top}/uvx`, data: "fake-uvx" },
    { name: artifact.member, data: binary },
  ]);
}

async function writeFixture(
  base,
  {
    name = MANIFEST,
    platform = "linux",
    arch = "x64",
    binary = Buffer.from("fake-uv-binary"),
    archive,
    mutateManifest,
  } = {},
) {
  const manifest = JSON.parse(await fs.readFile(MANIFEST_PATH, "utf8"));
  const key = `${platform}-${arch}`;
  const artifact = { ...manifest.uv.artifacts[key] };
  const bytes = archive ?? buildArchive(artifact, binary);
  artifact.sha256 = sha256(bytes);
  artifact.size = bytes.length;
  manifest.uv.artifacts[key] = artifact;
  mutateManifest?.(manifest);
  const manifestDir = path.join(base, "manifests");
  await fs.mkdir(manifestDir, { recursive: true });
  const manifestPath = path.join(manifestDir, name);
  const manifestBytes = Buffer.from(`${JSON.stringify(manifest, null, 2)}\n`);
  await fs.writeFile(manifestPath, manifestBytes);
  // The shared chart defaults ship beside the manifest, in a checkout and
  // in the packaged resources alike.
  await fs.copyFile(SITECUSTOMIZE_PATH, sitecustomizePathFor(manifestPath));
  return {
    manifest,
    manifestPath,
    manifestBytes,
    digest: manifestDigest(manifestBytes),
    artifact,
    archive: bytes,
    platform,
    arch,
  };
}

function makeOptions(fixture, runtimeRoot, home, { env = {}, ...overrides } = {}) {
  return {
    manifestPath: fixture.manifestPath,
    runtimeRoot,
    platform: fixture.platform,
    arch: fixture.arch,
    env: { HOME: home, LANG: "C", LC_ALL: "C", ...env },
    locale: "en-US",
    timeZone: "UTC",
    allowInsecureHttp: true,
    log: () => {},
    now: () => "2026-12-19T00:00:00.000Z",
    ...overrides,
  };
}

async function serve(t, handler) {
  const requests = [];
  const server = http.createServer((request, response) => {
    requests.push(request.url);
    handler(request, response, requests.length);
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(
    () =>
      new Promise((resolve) => {
        server.closeAllConnections?.();
        server.close(resolve);
      }),
  );
  const origin = `http://127.0.0.1:${server.address().port}`;
  return { requests, origin, url: (pathname) => `${origin}${pathname}` };
}

function bytesServer(t, bytes, status = 200) {
  return serve(t, (request, response) => {
    response.writeHead(status, { "content-type": "application/octet-stream" });
    response.end(bytes);
  });
}

function fakeUvRunner(platform = "linux", { failVenv = 0, failPip = 0, failSmoke = 0 } = {}) {
  const calls = [];
  let venvCount = 0;
  let pipCount = 0;
  let smokeCount = 0;
  const runner = async (command, args, options) => {
    let kind = "smoke";
    if (args[0] === "venv") kind = "venv";
    else if (args[0] === "pip") kind = "pip";
    calls.push({
      kind,
      command,
      args: [...args],
      env: options.env,
      cwd: options.cwd,
      timeoutMs: options.timeoutMs,
    });
    if (kind === "venv") {
      venvCount += 1;
      if (failVenv >= venvCount) throw new Error("python download timed out");
      const officeDir = args[args.length - 1];
      const pythonPath =
        platform === "win32"
          ? path.join(officeDir, "Scripts", "python.exe")
          : path.join(officeDir, "bin", "python");
      await fs.mkdir(path.dirname(pythonPath), { recursive: true });
      await fs.writeFile(pythonPath, "#!/bin/sh\nexit 0\n", { mode: 0o755 });
      const siteDir =
        platform === "win32"
          ? path.join(officeDir, "Lib", "site-packages")
          : path.join(officeDir, "lib", "python3.12", "site-packages");
      await fs.mkdir(siteDir, { recursive: true });
      return { stdout: "", stderr: "" };
    }
    if (kind === "pip") {
      pipCount += 1;
      if (failPip >= pipCount) throw new Error("package index connection reset");
      if (!fsSync.existsSync(args[3])) throw new Error("missing venv python");
      return { stdout: "", stderr: "" };
    }
    smokeCount += 1;
    if (failSmoke >= smokeCount) throw new Error("import matplotlib failed");
    return { stdout: "", stderr: "" };
  };
  return { calls, runner };
}

async function readTree(directory) {
  const entries = [];
  async function walk(current, prefix) {
    for (const name of await fs.readdir(current)) {
      const full = path.join(current, name);
      const stat = await fs.lstat(full);
      const relative = prefix ? `${prefix}/${name}` : name;
      if (stat.isDirectory()) await walk(full, relative);
      else entries.push(relative);
    }
  }
  await walk(directory, "");
  return entries.sort();
}

test("the pinned manifest matches the official uv 0.13.13 release and the locked PyPI packages", async () => {
  const bytes = await fs.readFile(MANIFEST_PATH);
  const manifest = parseManifest(bytes);
  assert.equal(manifest.schemaVersion, 1);
  assert.equal(manifest.uv.version, "0.13.13");
  assert.equal(
    manifest.uv.checksums.url,
    "https://github.com/astral-sh/uv/releases/download/0.13.13/sha256.sum",
  );
  assert.equal(
    manifest.uv.checksums.sha256,
    "5daf1066c048dda2f5b8ba8f2de536fa88b562ff3a9cb96c74d19648f0d8b585",
  );
  assert.equal(
    manifest.uv.mirrorTemplate,
    "https://gh-proxy.com/https://github.com/astral-sh/uv/releases/download/{version}/{archive}",
  );
  assert.deepEqual(Object.keys(manifest.uv.artifacts).sort(), Object.keys(OFFICIAL_UV).sort());
  for (const [platform, expected] of Object.entries(OFFICIAL_UV)) {
    const actual = manifest.uv.artifacts[platform];
    for (const field of ["archive", "format", "url", "sha256", "size", "binary", "member"]) {
      assert.equal(actual[field], expected[field], `${platform} ${field}`);
    }
  }
  assert.equal(manifest.python.version, "3.12");
  assert.equal(
    manifest.python.installMirror,
    "https://registry.npmmirror.com/-/binary/python-build-standalone",
  );
  assert.equal(manifest.pypi.index, "https://pypi.org/simple");
  assert.equal(manifest.pypi.mirror, "https://mirrors.aliyun.com/pypi/simple/");
  assert.deepEqual(manifest.packages, EXPECTED_PACKAGES);
  assert.equal(manifestDigest(bytes), sha256(bytes));
  assert.equal(
    expandMirrorTemplate(manifest.uv.mirrorTemplate, {
      version: manifest.uv.version,
      archive: "uv-x86_64-unknown-linux-gnu.tar.gz",
    }),
    "https://gh-proxy.com/https://github.com/astral-sh/uv/releases/download/0.13.13/uv-x86_64-unknown-linux-gnu.tar.gz",
  );
  assert.deepEqual(parseManifest(JSON.stringify(manifest)), manifest);
  assert.deepEqual(parseManifest(Buffer.from(JSON.stringify(manifest))), manifest);
});

test("supports the six desktop platforms and skips disabled or unsupported hosts without touching disk", async (t) => {
  for (const [platform, arch] of [
    ["win32", "x64"],
    ["win32", "arm64"],
    ["darwin", "arm64"],
    ["darwin", "x64"],
    ["linux", "x64"],
    ["linux", "arm64"],
  ]) {
    assert.equal(supportsOfficeRuntime(platform, arch), true, `${platform}-${arch}`);
  }
  for (const [platform, arch] of [
    ["freebsd", "x64"],
    ["linux", "ia32"],
    ["win32", "ia32"],
    ["darwin", "ia32"],
  ]) {
    assert.equal(supportsOfficeRuntime(platform, arch), false, `${platform}-${arch}`);
  }
  const base = await tempDir(t, "neha-office-skip-");
  const runtimeRoot = path.join(base, "runtime");
  const missingManifest = path.join(base, "missing.json");
  assert.deepEqual(
    await ensureOfficeRuntime({
      manifestPath: missingManifest,
      runtimeRoot,
      platform: "freebsd",
      arch: "x64",
      env: { HOME: base },
    }),
    { changed: false, skipped: true },
  );
  assert.deepEqual(
    await ensureOfficeRuntime({
      manifestPath: missingManifest,
      runtimeRoot,
      platform: "linux",
      arch: "x64",
      env: { HOME: base, NEHA_OFFICE_RUNTIME: "0" },
    }),
    { changed: false, skipped: true },
  );
  assert.equal(fsSync.existsSync(runtimeRoot), false);
});

test("installs and verifies the Linux runtime, then takes the idempotent fast path", async (t) => {
  const base = await tempDir(t, "neha-office-install-");
  const home = path.join(base, "home");
  const runtimeRoot = path.join(base, "runtime");
  const fixture = await writeFixture(base, { binary: Buffer.from("fake-uv-linux") });
  const archive = fixture.artifact.archive;
  const official = await bytesServer(t, fixture.archive);
  const mirror = await bytesServer(t, fixture.archive);
  const fake = fakeUvRunner("linux");
  const logs = [];
  const options = makeOptions(fixture, runtimeRoot, home, {
    url: official.url(`/${archive}`),
    mirror: mirror.url(`/${archive}`),
    env: { CUSTOM_BASE: "keep-me" },
    log: (...args) => logs.push(args.join(" ")),
    runCommand: fake.runner,
  });
  assert.deepEqual(await ensureOfficeRuntime(options), { changed: true });
  assert.deepEqual(official.requests, [`/${archive}`]);
  assert.deepEqual(mirror.requests, []);
  assert.deepEqual(logs, []);
  assert.deepEqual((await fs.readdir(runtimeRoot)).sort(), ["bin", "cache", "office", "python"]);
  const uv = await fs.readFile(path.join(runtimeRoot, "bin", "uv"));
  assert.equal(uv.toString(), "fake-uv-linux");
  if (process.platform !== "win32") {
    assert.equal((await fs.lstat(path.join(runtimeRoot, "bin", "uv"))).mode & 0o777, 0o755);
  }
  assert.equal(
    await fs.readFile(path.join(runtimeRoot, "bin", "SHA256SUMS"), "utf8"),
    `${sha256(Buffer.from("fake-uv-linux"))}  uv\n`,
  );
  const receipt = JSON.parse(
    await fs.readFile(path.join(runtimeRoot, "office", "runtime-receipt.json"), "utf8"),
  );
  assert.deepEqual(receipt, {
    schemaVersion: 1,
    manifestDigest: fixture.digest,
    pythonRelPath: "bin/python",
    packages: EXPECTED_PACKAGES,
    verifiedAt: "2026-12-19T00:00:00.000Z",
  });
  assert.equal(fsSync.statSync(path.join(runtimeRoot, "office", "bin", "python")).isFile(), true);
  // The installed chart defaults are the one shared asset, private to the user.
  const installedSitecustomize = path.join(
    runtimeRoot,
    "office",
    "lib",
    "python3.12",
    "site-packages",
    SITECUSTOMIZE,
  );
  assert.equal(
    await fs.readFile(installedSitecustomize, "utf8"),
    await fs.readFile(SITECUSTOMIZE_PATH, "utf8"),
  );
  if (process.platform !== "win32") {
    assert.equal((await fs.lstat(installedSitecustomize)).mode & 0o777, 0o600);
  }
  assert.equal(fake.calls.length, 3);
  assert.deepEqual(
    fake.calls.map((call) => call.kind),
    ["venv", "pip", "smoke"],
  );
  const venv = fake.calls[0];
  assert.deepEqual(venv.args.slice(0, 4), ["venv", "--python", "3.12", "--relocatable"]);
  assert.equal(path.basename(venv.args[4]), "office");
  assert.ok(venv.args[4].startsWith(runtimeRoot + path.sep));
  const pip = fake.calls[1];
  assert.deepEqual(pip.args, [
    "pip",
    "install",
    "--python",
    path.join(venv.args[4], "bin", "python"),
    "--only-binary",
    ":all:",
    ...EXPECTED_PACKAGES.map(({ name, version }) => `${name}==${version}`),
  ]);
  const smoke = fake.calls[2];
  assert.equal(smoke.command, path.join(venv.args[4], "bin", "python"));
  assert.deepEqual(smoke.args, ["-c", SMOKE_IMPORT]);
  for (const call of fake.calls) {
    assert.equal(call.env.UV_PYTHON_PREFERENCE, "only-managed");
    assert.equal(call.env.UV_PYTHON_INSTALL_DIR, path.join(runtimeRoot, "python"));
    assert.equal(call.env.UV_CACHE_DIR, path.join(runtimeRoot, "cache", "uv"));
    assert.equal(call.env.MPLBACKEND, "Agg");
    assert.equal(call.env.CUSTOM_BASE, "keep-me");
    assert.equal(call.env.UV_PYTHON_INSTALL_MIRROR, undefined);
    assert.equal(call.env.UV_DEFAULT_INDEX, undefined);
  }

  // The fast path checks the marker files and digest only: no network, no
  // commands, no writes.
  const before = await readTree(runtimeRoot);
  const callsBefore = fake.calls.length;
  const requestsBefore = official.requests.length;
  assert.deepEqual(await ensureOfficeRuntime(options), { changed: false });
  assert.equal(fake.calls.length, callsBefore);
  assert.equal(official.requests.length, requestsBefore);
  assert.deepEqual(await readTree(runtimeRoot), before);

  // A missing interpreter, missing uv binary, or receipt digest mismatch
  // forces a fresh verifiable install.
  await fs.rm(path.join(runtimeRoot, "office", "bin", "python"));
  assert.deepEqual(await ensureOfficeRuntime(options), { changed: true });
  assert.equal(fake.calls.length, callsBefore + 3);
  const nextFixture = await writeFixture(base, {
    name: "next.json",
    binary: Buffer.from("fake-uv-linux-2"),
  });
  const nextServer = await bytesServer(t, nextFixture.archive);
  const nextOptions = makeOptions(nextFixture, runtimeRoot, home, {
    url: nextServer.url(`/${nextFixture.artifact.archive}`),
    mirror: nextServer.url(`/${nextFixture.artifact.archive}`),
    runCommand: fake.runner,
  });
  assert.deepEqual(await ensureOfficeRuntime(nextOptions), { changed: true });
  assert.equal(
    JSON.parse(await fs.readFile(path.join(runtimeRoot, "office", "runtime-receipt.json"), "utf8"))
      .manifestDigest,
    nextFixture.digest,
  );
  assert.equal(await fs.readFile(path.join(runtimeRoot, "bin", "uv"), "utf8"), "fake-uv-linux-2");
  await fs.rm(path.join(runtimeRoot, "bin", "uv"));
  assert.deepEqual(await ensureOfficeRuntime(nextOptions), { changed: true });
  assert.deepEqual((await fs.readdir(runtimeRoot)).sort(), ["bin", "cache", "office", "python"]);
});

test("rebuilds an older verified runtime that lacks the shared chart defaults", async (t) => {
  const base = await tempDir(t, "neha-office-repair-");
  const home = path.join(base, "home");
  const runtimeRoot = path.join(base, "runtime");
  const fixture = await writeFixture(base, { binary: Buffer.from("fake-uv-linux") });
  const archive = fixture.artifact.archive;
  const official = await bytesServer(t, fixture.archive);
  const mirror = await bytesServer(t, fixture.archive);
  const fake = fakeUvRunner("linux");
  const options = makeOptions(fixture, runtimeRoot, home, {
    url: official.url(`/${archive}`),
    mirror: mirror.url(`/${archive}`),
    runCommand: fake.runner,
  });
  assert.deepEqual(await ensureOfficeRuntime(options), { changed: true });
  const installed = path.join(
    runtimeRoot,
    "office",
    "lib",
    "python3.12",
    "site-packages",
    SITECUSTOMIZE,
  );
  await fs.rm(installed);
  assert.deepEqual(await ensureOfficeRuntime(options), { changed: true });
  assert.equal(await fs.readFile(installed, "utf8"), await fs.readFile(SITECUSTOMIZE_PATH, "utf8"));
  assert.equal(fake.calls.filter((call) => call.kind === "venv").length, 2);
  await fs.writeFile(installed, "old chart defaults\n");
  assert.deepEqual(await ensureOfficeRuntime(options), { changed: true });
  assert.equal(await fs.readFile(installed, "utf8"), await fs.readFile(SITECUSTOMIZE_PATH, "utf8"));
  assert.deepEqual(await ensureOfficeRuntime(options), { changed: false });
});

test("installs the Windows zip layout with a Scripts python and Lib/site-packages", async (t) => {
  const base = await tempDir(t, "neha-office-win-");
  const home = path.join(base, "home");
  const runtimeRoot = path.join(base, "runtime");
  const fixture = await writeFixture(base, {
    platform: "win32",
    arch: "x64",
    binary: Buffer.from("fake-uv-windows"),
  });
  const server = await bytesServer(t, fixture.archive);
  const fake = fakeUvRunner("win32");
  const options = makeOptions(fixture, runtimeRoot, home, {
    platform: "win32",
    arch: "x64",
    url: server.url(`/${fixture.artifact.archive}`),
    mirror: server.url(`/${fixture.artifact.archive}`),
    runCommand: fake.runner,
  });
  assert.deepEqual(await ensureOfficeRuntime(options), { changed: true });
  assert.equal(
    await fs.readFile(path.join(runtimeRoot, "bin", "uv.exe"), "utf8"),
    "fake-uv-windows",
  );
  assert.equal(
    await fs.readFile(path.join(runtimeRoot, "bin", "SHA256SUMS"), "utf8"),
    `${sha256(Buffer.from("fake-uv-windows"))}  uv.exe\n`,
  );
  const receipt = JSON.parse(
    await fs.readFile(path.join(runtimeRoot, "office", "runtime-receipt.json"), "utf8"),
  );
  assert.equal(receipt.pythonRelPath, "Scripts/python.exe");
  assert.equal(receipt.manifestDigest, fixture.digest);
  assert.equal(
    fsSync.statSync(path.join(runtimeRoot, "office", "Scripts", "python.exe")).isFile(),
    true,
  );
  assert.equal(
    fsSync.existsSync(path.join(runtimeRoot, "office", "Lib", "site-packages", "sitecustomize.py")),
    true,
  );
  assert.deepEqual(
    fake.calls.map((call) => call.kind),
    ["venv", "pip", "smoke"],
  );
  assert.equal(fake.calls[2].command, path.join(fake.calls[0].args[4], "Scripts", "python.exe"));
  assert.deepEqual(await ensureOfficeRuntime(options), { changed: false });
});

test("validates runtime roots, keeps NEHA_HOME separate, and honours the test root override", async (t) => {
  const base = await tempDir(t, "neha-office-root-");
  const home = path.join(base, "home");
  const space = path.join(base, "space-home");
  const computer = path.join(base, "computer-home");
  const override = path.join(base, "override-runtime");
  assert.equal(
    resolveRuntimeRoot({
      env: { HOME: home, NEHA_HOME: space, NEHA_COMPUTER_HOME: computer },
      platform: "linux",
    }),
    path.join(home, ".neha", "runtime"),
  );
  assert.equal(
    resolveRuntimeRoot({
      env: { HOME: home, [RUNTIME_ROOT_ENV]: override },
      platform: "linux",
    }),
    override,
  );
  assert.equal(resolveRuntimeRoot({ runtimeRoot: override, env: { HOME: home } }), override);
  assert.equal(machineHome({ env: { HOME: home }, platform: "linux" }), home);
  assert.equal(machineHome({ env: { USERPROFILE: home }, platform: "win32" }), path.resolve(home));

  const fixture = await writeFixture(base, { binary: Buffer.from("fake-uv-home") });
  const server = await bytesServer(t, fixture.archive);
  const fake = fakeUvRunner("linux");
  const options = makeOptions(fixture, undefined, home, {
    env: { HOME: home, NEHA_HOME: space, NEHA_COMPUTER_HOME: computer },
    url: server.url(`/${fixture.artifact.archive}`),
    mirror: server.url(`/${fixture.artifact.archive}`),
    runCommand: fake.runner,
  });
  delete options.runtimeRoot;
  assert.deepEqual(await ensureOfficeRuntime(options), { changed: true });
  const root = path.join(home, ".neha", "runtime");
  const receipt = JSON.parse(
    await fs.readFile(path.join(root, "office", "runtime-receipt.json"), "utf8"),
  );
  assert.equal(receipt.manifestDigest, fixture.digest);
  assert.equal(fsSync.existsSync(space), false);
  assert.equal(fsSync.existsSync(computer), false);
  assert.equal(fsSync.existsSync(path.join(space, "runtime")), false);
  assert.equal(fsSync.existsSync(path.join(computer, "runtime")), false);

  // The explicit test environment variable redirects the root too.
  const overriddenFixture = await writeFixture(base, {
    name: "override.json",
    binary: Buffer.from("fake-uv-override"),
  });
  const overriddenServer = await bytesServer(t, overriddenFixture.archive);
  const overriddenFake = fakeUvRunner("linux");
  const overriddenOptions = makeOptions(overriddenFixture, undefined, home, {
    env: { HOME: home, [RUNTIME_ROOT_ENV]: override },
    url: overriddenServer.url(`/${overriddenFixture.artifact.archive}`),
    mirror: overriddenServer.url(`/${overriddenFixture.artifact.archive}`),
    runCommand: overriddenFake.runner,
  });
  delete overriddenOptions.runtimeRoot;
  assert.deepEqual(await ensureOfficeRuntime(overriddenOptions), { changed: true });
  assert.equal(await fs.readFile(path.join(override, "bin", "uv"), "utf8"), "fake-uv-override");
});

test("rejects tampered, oversized, and truncated downloads while preserving a good install", async (t) => {
  const base = await tempDir(t, "neha-office-integrity-");
  const home = path.join(base, "home");
  const runtimeRoot = path.join(base, "runtime");
  const good = await writeFixture(base, { name: "good.json", binary: Buffer.from("good-uv") });
  const goodServer = await bytesServer(t, good.archive);
  const goodMirror = await bytesServer(t, good.archive);
  const goodOptions = makeOptions(good, runtimeRoot, home, {
    url: goodServer.url(`/${good.artifact.archive}`),
    mirror: goodMirror.url(`/${good.artifact.archive}`),
    runCommand: fakeUvRunner("linux").runner,
  });
  assert.deepEqual(await ensureOfficeRuntime(goodOptions), { changed: true });
  const receiptFile = path.join(runtimeRoot, "office", "runtime-receipt.json");
  const goodReceipt = await fs.readFile(receiptFile, "utf8");
  const goodUv = await fs.readFile(path.join(runtimeRoot, "bin", "uv"), "utf8");
  const goodPython = await fs.readFile(path.join(runtimeRoot, "office", "bin", "python"), "utf8");

  const assertPreserved = async () => {
    assert.equal(await fs.readFile(receiptFile, "utf8"), goodReceipt);
    assert.equal(await fs.readFile(path.join(runtimeRoot, "bin", "uv"), "utf8"), goodUv);
    assert.equal(
      await fs.readFile(path.join(runtimeRoot, "office", "bin", "python"), "utf8"),
      goodPython,
    );
    const entries = await fs.readdir(runtimeRoot);
    assert.deepEqual(entries.sort(), ["bin", "cache", "office", "python"]);
  };

  // Tampered archive bytes of the expected length: reject before unpacking.
  const tamperedFixture = await writeFixture(base, {
    name: "tampered.json",
    binary: Buffer.from("next-uv-tampered"),
  });
  const tampered = Buffer.from(tamperedFixture.archive);
  tampered[tampered.length - 1] ^= 0xff;
  const tamperedServer = await bytesServer(t, tampered);
  const tamperedMirror = await bytesServer(t, tamperedFixture.archive);
  await assert.rejects(
    ensureOfficeRuntime(
      makeOptions(tamperedFixture, runtimeRoot, home, {
        url: tamperedServer.url(`/${tamperedFixture.artifact.archive}`),
        mirror: tamperedMirror.url(`/${tamperedFixture.artifact.archive}`),
        runCommand: fakeUvRunner("linux").runner,
      }),
    ),
    /Checksum mismatch/i,
  );
  assert.deepEqual(tamperedMirror.requests, [], "an integrity failure never retries the mirror");
  await assertPreserved();

  // A response longer than the manifest size is stopped while streaming.
  const oversizedFixture = await writeFixture(base, {
    name: "oversized.json",
    binary: Buffer.from("next-uv-oversized"),
  });
  const oversizedServer = await bytesServer(
    t,
    Buffer.concat([oversizedFixture.archive, Buffer.alloc(64)]),
  );
  const oversizedMirror = await bytesServer(t, oversizedFixture.archive);
  await assert.rejects(
    ensureOfficeRuntime(
      makeOptions(oversizedFixture, runtimeRoot, home, {
        url: oversizedServer.url(`/${oversizedFixture.artifact.archive}`),
        mirror: oversizedMirror.url(`/${oversizedFixture.artifact.archive}`),
        runCommand: fakeUvRunner("linux").runner,
      }),
    ),
    /too large/i,
  );
  assert.deepEqual(oversizedMirror.requests, []);
  await assertPreserved();

  // A short response (size mismatch) is rejected too.
  const shortFixture = await writeFixture(base, {
    name: "short.json",
    binary: Buffer.from("next-uv-short"),
  });
  const shortServer = await bytesServer(
    t,
    shortFixture.archive.subarray(0, shortFixture.archive.length - 8),
  );
  const shortMirror = await bytesServer(t, shortFixture.archive);
  await assert.rejects(
    ensureOfficeRuntime(
      makeOptions(shortFixture, runtimeRoot, home, {
        url: shortServer.url(`/${shortFixture.artifact.archive}`),
        mirror: shortMirror.url(`/${shortFixture.artifact.archive}`),
        runCommand: fakeUvRunner("linux").runner,
      }),
    ),
    /size mismatch/i,
  );
  assert.deepEqual(shortMirror.requests, []);
  await assertPreserved();
});

test("rejects traversal, absolute paths, links, duplicate members, and missing targets in archives", async (t) => {
  const base = await tempDir(t, "neha-office-archive-");
  const tarArtifact = { format: "tar.gz", member: "pkg/uv" };
  const validTar = tarGz([
    { name: "pkg/", type: "5" },
    { name: "pkg/uv", data: "uv-bytes" },
    { name: "pkg/uvx", data: "uvx-bytes" },
  ]);
  assert.equal(extractUvBinary(validTar, tarArtifact).toString(), "uv-bytes");
  assert.equal(
    extractUvBinary(
      zip([
        { name: "pkg/", mode: 0o040755 },
        { name: "pkg/uv.exe", data: "win-uv" },
        { name: "uvx.exe", data: "win-uvx" },
      ]),
      { format: "zip", member: "pkg/uv.exe" },
    ).toString(),
    "win-uv",
  );
  const hostileTarNames = [
    "../escape.txt",
    "/tmp/escape.txt",
    "pkg/../../escape.txt",
    "pkg\\..\\evil.txt",
    "C:\\evil.txt",
    "pkg//evil.txt",
    "./pkg/evil.txt",
  ];
  for (const name of hostileTarNames) {
    const bytes = tarGz([
      { name: "pkg/uv", data: "uv-bytes" },
      { name, data: "evil" },
    ]);
    assert.throws(() => extractUvBinary(bytes, tarArtifact), /Unsafe uv archive member/, name);
  }
  assert.throws(
    () =>
      extractUvBinary(
        tarGz([
          { name: "pkg/uv", data: "uv-bytes" },
          { name: "pkg/link", type: "2", linkname: "../../outside" },
        ]),
        tarArtifact,
      ),
    /Unsupported uv archive link member/,
  );
  assert.throws(
    () =>
      extractUvBinary(
        tarGz([
          { name: "pkg/uv", data: "uv-bytes" },
          { name: "pkg/hard", type: "1", linkname: "pkg/uv" },
        ]),
        tarArtifact,
      ),
    /Unsupported uv archive link member/,
  );
  assert.throws(
    () =>
      extractUvBinary(
        tarGz([
          { name: "pkg/uv", data: "one" },
          { name: "pkg/uv", data: "two" },
        ]),
        tarArtifact,
      ),
    /Duplicate uv archive member/,
  );
  assert.throws(
    () => extractUvBinary(tarGz([{ name: "pkg/uvx", data: "uvx" }]), tarArtifact),
    /Missing uv archive member/,
  );
  const zipArtifact = { format: "zip", member: "uv.exe" };
  for (const name of [
    "../escape.txt",
    "/etc/passwd",
    "pkg/../../escape.txt",
    "pkg\\evil.txt",
    "C:\\evil.exe",
  ]) {
    assert.throws(
      () =>
        extractUvBinary(
          zip([
            { name: "uv.exe", data: "win-uv" },
            { name, data: "evil" },
          ]),
          zipArtifact,
        ),
      /Unsafe uv archive member/,
      name,
    );
  }
  assert.throws(
    () =>
      extractUvBinary(
        zip([
          { name: "uv.exe", data: "win-uv" },
          { name: "link", data: "/etc/passwd", mode: 0o120777 },
        ]),
        zipArtifact,
      ),
    /Unsupported uv archive link member/,
  );
  assert.throws(
    () =>
      extractUvBinary(
        zip([
          { name: "uv.exe", data: "one" },
          { name: "uv.exe", data: "two" },
        ]),
        zipArtifact,
      ),
    /Duplicate uv archive member/,
  );
  assert.throws(
    () => extractUvBinary(zip([{ name: "uvx.exe", data: "uvx" }]), zipArtifact),
    /Missing uv archive member/,
  );
  assert.throws(() => validateArchiveMember("../uv"), /Unsafe uv archive member/);
  assert.equal(validateArchiveMember("dir/uv"), "dir/uv");
  assert.equal(validateArchiveMember("dir/", { directory: true }), "dir");
  assert.throws(
    () => extractUvBinary(validTar, { format: "rar", member: "pkg/uv" }),
    /Unsupported uv archive format/,
  );

  // A manifest-valid archive with a hostile member must fail before publish
  // and leave nothing behind.
  const malicious = tarGz([
    { name: "uv-x86_64-unknown-linux-gnu/uv", data: "uv" },
    { name: "../escape.txt", data: "evil" },
  ]);
  const runtimeRoot = path.join(base, "runtime");
  const maliciousFixture = await writeFixture(base, {
    name: "malicious.json",
    archive: malicious,
  });
  const server = await bytesServer(t, malicious);
  const mirror = await bytesServer(t, malicious);
  await assert.rejects(
    ensureOfficeRuntime(
      makeOptions(maliciousFixture, runtimeRoot, path.join(base, "home"), {
        url: server.url(`/${maliciousFixture.artifact.archive}`),
        mirror: mirror.url(`/${maliciousFixture.artifact.archive}`),
        runCommand: fakeUvRunner("linux").runner,
      }),
    ),
    /Unsafe uv archive member/,
  );
  assert.equal(fsSync.existsSync(path.join(base, "escape.txt")), false);
  assert.deepEqual((await fs.readdir(runtimeRoot)).sort(), ["cache", "python"]);

  const maliciousZip = zip([
    { name: "uv.exe", data: "uv" },
    { name: "../escape.txt", data: "evil" },
  ]);
  const winRuntimeRoot = path.join(base, "win-runtime");
  const winFixture = await writeFixture(base, {
    name: "malicious-win.json",
    platform: "win32",
    arch: "x64",
    archive: maliciousZip,
  });
  const winServer = await bytesServer(t, maliciousZip);
  await assert.rejects(
    ensureOfficeRuntime(
      makeOptions(winFixture, winRuntimeRoot, path.join(base, "home"), {
        platform: "win32",
        arch: "x64",
        url: winServer.url(`/${winFixture.artifact.archive}`),
        mirror: winServer.url(`/${winFixture.artifact.archive}`),
        runCommand: fakeUvRunner("win32").runner,
      }),
    ),
    /Unsafe uv archive member/,
  );
  assert.deepEqual((await fs.readdir(winRuntimeRoot)).sort(), ["cache", "python"]);
});

test("enforces HTTPS on manifest, override, and mirror URLs and rejects malformed manifests", async (t) => {
  assert.equal(
    validateDownloadUrl("https://example.com/uv.tar.gz"),
    "https://example.com/uv.tar.gz",
  );
  assert.equal(
    validateDownloadUrl("http://127.0.0.1:1234/uv.zip", { allowInsecureHttp: true }),
    "http://127.0.0.1:1234/uv.zip",
  );
  for (const value of [
    "http://example.com/uv.tar.gz",
    "ftp://example.com/uv.tar.gz",
    "file:///tmp/uv.tar.gz",
    "https://user:secret@example.com/uv.tar.gz",
  ]) {
    assert.throws(() => validateDownloadUrl(value, {}), /Invalid|https:\/\//i, value);
  }
  assert.throws(
    () => validateDownloadUrl("http://example.com/uv.tar.gz", { allowInsecureHttp: true }),
    /https:\/\//i,
  );
  assert.equal(
    validateDownloadUrl("http://[::1]:1234/uv.zip", { allowInsecureHttp: true }),
    "http://[::1]:1234/uv.zip",
  );

  const realManifest = JSON.parse(await fs.readFile(MANIFEST_PATH, "utf8"));
  const clone = () => JSON.parse(JSON.stringify(realManifest));
  const invalid = [
    (manifest) => {
      manifest.schemaVersion = 2;
    },
    (manifest) => {
      manifest.uv.artifacts["linux-x64"].url =
        "http://github.com/astral-sh/uv/releases/download/0.13.13/uv-x86_64-unknown-linux-gnu.tar.gz";
    },
    (manifest) => {
      manifest.uv.artifacts["linux-x64"].sha256 = "not-a-hash";
    },
    (manifest) => {
      manifest.uv.artifacts["linux-x64"].size = 0;
    },
    (manifest) => {
      manifest.uv.artifacts["linux-x64"].member = "../uv";
    },
    (manifest) => {
      manifest.uv.artifacts["win32-x64"].format = "tar.gz";
    },
    (manifest) => {
      manifest.uv.mirrorTemplate = "http://gh-proxy.com/{archive}";
    },
    (manifest) => {
      delete manifest.uv.artifacts["win32-arm64"];
    },
    (manifest) => {
      manifest.python.version = "3.12.1";
    },
    (manifest) => {
      manifest.pypi.mirror = "http://mirrors.aliyun.com/pypi/simple/";
    },
    (manifest) => {
      manifest.packages.push({ name: "python-docx", version: "1.0.0" });
    },
    (manifest) => {
      manifest.packages[0].version = "1.2.0;rm -rf /";
    },
  ];
  for (const mutate of invalid) {
    const manifest = clone();
    mutate(manifest);
    assert.throws(
      () => validateManifest(manifest),
      /Invalid office runtime manifest|Invalid office runtime manifest/,
      mutate.toString(),
    );
  }
  assert.throws(() => parseManifest("{not json"), /Invalid office runtime manifest JSON/);

  const base = await tempDir(t, "neha-office-https-");
  const fixture = await writeFixture(base, { binary: Buffer.from("fake-uv-https") });
  const runtimeRoot = path.join(base, "runtime");
  const server = await bytesServer(t, fixture.archive);
  const httpsBase = (options) => {
    const result = makeOptions(fixture, runtimeRoot, path.join(base, "home"), {
      ...options,
      runCommand: fakeUvRunner("linux").runner,
    });
    return result;
  };
  await assert.rejects(
    ensureOfficeRuntime(
      httpsBase({
        url: server.url(`/${fixture.artifact.archive}`),
        mirror: server.url(`/${fixture.artifact.archive}`),
        allowInsecureHttp: false,
      }),
    ),
    /https:\/\//i,
  );
  await assert.rejects(
    ensureOfficeRuntime(
      httpsBase({
        url: `https://official.invalid/${fixture.artifact.archive}`,
        mirror: server.url(`/${fixture.artifact.archive}`),
        allowInsecureHttp: false,
      }),
    ),
    /https:\/\//i,
  );
  await assert.rejects(
    ensureOfficeRuntime(
      httpsBase({
        url: `https://official.invalid/${fixture.artifact.archive}`,
        mirror: `http://mirror.example.test/${fixture.artifact.archive}`,
        allowInsecureHttp: true,
      }),
    ),
    /https:\/\//i,
  );
  await assert.rejects(
    ensureOfficeRuntime(
      httpsBase({
        env: { NEHA_UV_MIRROR: server.url(`/${fixture.artifact.archive}`) },
        allowInsecureHttp: false,
      }),
    ),
    /https:\/\//i,
  );
  assert.equal(fsSync.existsSync(runtimeRoot), false);
});

test("falls back from a failed or timed-out official uv download to the domestic mirror once", async (t) => {
  const base = await tempDir(t, "neha-office-fallback-");
  const home = path.join(base, "home");
  const runtimeRoot = path.join(base, "runtime");
  const fixture = await writeFixture(base, { binary: Buffer.from("fake-uv-fallback") });
  const archive = fixture.artifact.archive;
  const events = [];
  const official = await serve(t, (request, response) => {
    events.push("official");
    response.writeHead(503, { "content-type": "text/plain" });
    response.end("unavailable");
  });
  const mirror = await serve(t, (request, response) => {
    events.push("mirror");
    response.writeHead(200, { "content-type": "application/octet-stream" });
    response.end(fixture.archive);
  });
  const fake = fakeUvRunner("linux");
  const logs = [];
  const options = makeOptions(fixture, runtimeRoot, home, {
    url: official.url(`/${archive}`),
    mirror: mirror.url(`/${archive}`),
    log: (...args) => logs.push(args.join(" ")),
    runCommand: fake.runner,
  });
  assert.deepEqual(await ensureOfficeRuntime(options), { changed: true });
  assert.deepEqual(events, ["official", "mirror"]);
  assert.equal(official.requests.length, 1);
  assert.equal(mirror.requests.length, 1);
  for (const call of fake.calls) {
    assert.equal(
      call.env.UV_PYTHON_INSTALL_MIRROR,
      "https://registry.npmmirror.com/-/binary/python-build-standalone",
    );
    assert.equal(call.env.UV_DEFAULT_INDEX, "https://mirrors.aliyun.com/pypi/simple/");
  }
  assert.match(logs.join("\n"), /official uv download failed/);
  assert.match(logs.join("\n"), /mirror/);

  // A timeout is a transport failure too, but uses the injected fetch so no
  // wall-clock timer decides the test.
  const timeoutBase = path.join(base, "timeout");
  const timeoutFixture = await writeFixture(timeoutBase, {
    binary: Buffer.from("fake-uv-timeout"),
  });
  const fetched = [];
  const timeoutOptions = makeOptions(timeoutFixture, runtimeRoot, home, {
    allowInsecureHttp: false,
    url: `https://official.invalid/${timeoutFixture.artifact.archive}`,
    mirror: `https://mirror.invalid/${timeoutFixture.artifact.archive}`,
    fetch: async (url) => {
      fetched.push(url);
      if (url.includes("official.invalid")) {
        throw Object.assign(new Error("The operation was aborted due to timeout"), {
          name: "TimeoutError",
        });
      }
      return new Response(timeoutFixture.archive, { status: 200 });
    },
    runCommand: fakeUvRunner("linux").runner,
  });
  assert.deepEqual(await ensureOfficeRuntime(timeoutOptions), { changed: true });
  assert.deepEqual(fetched, [
    `https://official.invalid/${timeoutFixture.artifact.archive}`,
    `https://mirror.invalid/${timeoutFixture.artifact.archive}`,
  ]);

  // When both sources are unavailable, installation fails after the single
  // retry and cleans up staging.
  const failedBase = path.join(base, "both-fail");
  const failedFixture = await writeFixture(failedBase, { binary: Buffer.from("fake-uv-fail") });
  const failedOfficial = await bytesServer(t, Buffer.from("nope"), 503);
  const failedMirror = await bytesServer(t, Buffer.from("nope"), 503);
  const failedRoot = path.join(failedBase, "runtime");
  await assert.rejects(
    ensureOfficeRuntime(
      makeOptions(failedFixture, failedRoot, home, {
        url: failedOfficial.url(`/${failedFixture.artifact.archive}`),
        mirror: failedMirror.url(`/${failedFixture.artifact.archive}`),
        runCommand: fakeUvRunner("linux").runner,
      }),
    ),
    /uv download failed/i,
  );
  assert.equal(failedOfficial.requests.length, 1);
  assert.equal(failedMirror.requests.length, 1);
  assert.deepEqual((await fs.readdir(failedRoot)).sort(), ["cache", "python"]);
});

test("walks redirects by hand, refusing an HTTP downgrade, a loop, or a 3xx without a Location", async (t) => {
  const base = await tempDir(t, "neha-office-redirects-");
  const home = path.join(base, "home");
  const fixture = await writeFixture(base, { binary: Buffer.from("fake-uv-redirects") });
  const archive = fixture.artifact.archive;

  // A redirect inside the loopback test hook is followed to its body.
  const bytes = await bytesServer(t, fixture.archive);
  const redirecting = await serve(t, (request, response) => {
    response.writeHead(302, { location: bytes.url(`/${archive}`) });
    response.end();
  });
  assert.deepEqual(
    await ensureOfficeRuntime(
      makeOptions(fixture, path.join(base, "redirected"), home, {
        url: redirecting.url("/start"),
        mirror: bytes.url(`/${archive}`),
        runCommand: fakeUvRunner("linux").runner,
      }),
    ),
    { changed: true },
  );
  assert.deepEqual(redirecting.requests, ["/start"]);
  assert.deepEqual(bytes.requests, [`/${archive}`]);

  // An HTTPS source that bounces to plain HTTP is refused before that
  // address is requested; the mirror still installs.
  const hops = [];
  const logs = [];
  assert.deepEqual(
    await ensureOfficeRuntime(
      makeOptions(fixture, path.join(base, "downgraded"), home, {
        allowInsecureHttp: false,
        url: `https://official.invalid/${archive}`,
        mirror: `https://mirror.invalid/${archive}`,
        log: (...args) => logs.push(args.join(" ")),
        fetch: async (url, init) => {
          hops.push([url, init.redirect]);
          if (url.startsWith("https://official.invalid")) {
            return new Response(null, {
              status: 302,
              headers: { location: `http://official.invalid/${archive}` },
            });
          }
          return new Response(fixture.archive, { status: 200 });
        },
        runCommand: fakeUvRunner("linux").runner,
      }),
    ),
    { changed: true },
  );
  assert.deepEqual(
    hops,
    [
      [`https://official.invalid/${archive}`, "manual"],
      [`https://mirror.invalid/${archive}`, "manual"],
    ],
    "the plain-HTTP hop is never requested",
  );
  assert.match(logs.join("\n"), /uv download redirect requires an https:\/\/ URL/);

  // A redirect loop and a 3xx without a Location are transport failures.
  for (const [label, reply, requests] of [
    [
      "loop",
      () =>
        new Response(null, {
          status: 302,
          headers: { location: `https://official.invalid/${archive}` },
        }),
      MAX_REDIRECTS + 1,
    ],
    ["no location", () => new Response(null, { status: 307 }), 1],
  ]) {
    let fetched = 0;
    await assert.rejects(
      ensureOfficeRuntime(
        makeOptions(fixture, path.join(base, label), home, {
          allowInsecureHttp: false,
          url: `https://official.invalid/${archive}`,
          mirror: `https://official.invalid/${archive}`,
          fetch: async () => {
            fetched += 1;
            return reply();
          },
          runCommand: fakeUvRunner("linux").runner,
        }),
      ),
      /uv download failed/i,
      label,
    );
    assert.equal(fetched, requests, label);
  }
});

test("retries failed uv commands once with mirror settings and keeps explicit UV_* variables except the forced Python", async (t) => {
  const base = await tempDir(t, "neha-office-command-fallback-");
  const home = path.join(base, "home");
  const runtimeRoot = path.join(base, "runtime");
  const fixture = await writeFixture(base, { binary: Buffer.from("fake-uv-commands") });
  const official = await bytesServer(t, fixture.archive);
  const mirror = await bytesServer(t, fixture.archive);
  const fake = fakeUvRunner("linux", { failVenv: 1, failPip: 1 });
  const logs = [];
  const options = makeOptions(fixture, runtimeRoot, home, {
    url: official.url(`/${fixture.artifact.archive}`),
    mirror: mirror.url(`/${fixture.artifact.archive}`),
    log: (...args) => logs.push(args.join(" ")),
    runCommand: fake.runner,
  });
  assert.deepEqual(await ensureOfficeRuntime(options), { changed: true });
  assert.deepEqual(
    fake.calls.map((call) => call.kind),
    ["venv", "venv", "pip", "pip", "smoke"],
  );
  const mirrorVars = (call) => ({
    python: call.env.UV_PYTHON_INSTALL_MIRROR,
    index: call.env.UV_DEFAULT_INDEX,
  });
  assert.deepEqual(mirrorVars(fake.calls[0]), { python: undefined, index: undefined });
  assert.deepEqual(mirrorVars(fake.calls[1]), {
    python: "https://registry.npmmirror.com/-/binary/python-build-standalone",
    index: "https://mirrors.aliyun.com/pypi/simple/",
  });
  assert.deepEqual(mirrorVars(fake.calls[2]), {
    python: "https://registry.npmmirror.com/-/binary/python-build-standalone",
    index: "https://mirrors.aliyun.com/pypi/simple/",
  });
  assert.deepEqual(mirrorVars(fake.calls[3]), { python: undefined, index: undefined });
  assert.deepEqual(mirrorVars(fake.calls[4]), { python: undefined, index: undefined });
  assert.match(logs.join("\n"), /uv venv/);
  assert.match(logs.join("\n"), /uv pip install/);
  assert.equal(
    JSON.parse(await fs.readFile(path.join(runtimeRoot, "office", "runtime-receipt.json"), "utf8"))
      .manifestDigest,
    fixture.digest,
  );
  assert.deepEqual(await ensureOfficeRuntime(options), { changed: false });

  // A Chinese locale or China time zone chooses the mirror source first and
  // skips the official server.
  const zhBase = path.join(base, "zh");
  const zhFixture = await writeFixture(zhBase, { binary: Buffer.from("fake-uv-zh") });
  const zhOfficial = await bytesServer(t, zhFixture.archive);
  const zhMirror = await bytesServer(t, zhFixture.archive);
  const zhFake = fakeUvRunner("linux");
  const zhRoot = path.join(zhBase, "runtime");
  const zhOptions = makeOptions(zhFixture, zhRoot, home, {
    locale: "zh-CN",
    timeZone: "Asia/Shanghai",
    url: zhOfficial.url(`/${zhFixture.artifact.archive}`),
    mirror: zhMirror.url(`/${zhFixture.artifact.archive}`),
    runCommand: zhFake.runner,
  });
  assert.deepEqual(await ensureOfficeRuntime(zhOptions), { changed: true });
  assert.equal(zhOfficial.requests.length, 0);
  assert.equal(zhMirror.requests.length, 1);
  for (const call of zhFake.calls) {
    assert.equal(
      call.env.UV_PYTHON_INSTALL_MIRROR,
      "https://registry.npmmirror.com/-/binary/python-build-standalone",
    );
    assert.equal(call.env.UV_DEFAULT_INDEX, "https://mirrors.aliyun.com/pypi/simple/");
  }

  // Explicit user UV_* settings win over the mirror defaults, except the two
  // that decide which Python uv uses: those are forced to the managed
  // interpreter under the runtime root, and the conflicting managed-Python
  // switch never reaches the child.
  const userBase = path.join(base, "user-env");
  const userFixture = await writeFixture(userBase, { binary: Buffer.from("fake-uv-user") });
  const userOfficial = await bytesServer(t, userFixture.archive);
  const userMirror = await bytesServer(t, userFixture.archive);
  const userFake = fakeUvRunner("linux");
  const userRoot = path.join(userBase, "runtime");
  const userEnv = {
    UV_PYTHON_PREFERENCE: "system",
    UV_PYTHON_INSTALL_DIR: path.join(base, "user-python"),
    UV_CACHE_DIR: path.join(base, "user-cache"),
    UV_PYTHON_INSTALL_MIRROR: "https://user-python.invalid/mirror",
    UV_DEFAULT_INDEX: "https://user-pypi.invalid/simple",
    UV_NO_MANAGED_PYTHON: "1",
  };
  const userOptions = makeOptions(userFixture, userRoot, home, {
    locale: "zh-CN",
    env: userEnv,
    url: userOfficial.url(`/${userFixture.artifact.archive}`),
    mirror: userMirror.url(`/${userFixture.artifact.archive}`),
    runCommand: userFake.runner,
  });
  assert.deepEqual(await ensureOfficeRuntime(userOptions), { changed: true });
  for (const call of userFake.calls) {
    assert.equal(call.env.UV_PYTHON_PREFERENCE, "only-managed");
    assert.equal(call.env.UV_PYTHON_INSTALL_DIR, path.join(userRoot, "python"));
    assert.equal(call.env.UV_NO_MANAGED_PYTHON, undefined);
    for (const key of ["UV_CACHE_DIR", "UV_PYTHON_INSTALL_MIRROR", "UV_DEFAULT_INDEX"]) {
      assert.equal(call.env[key], userEnv[key], key);
    }
    assert.equal(call.env.MPLBACKEND, "Agg");
  }
  const original = {
    UV_CACHE_DIR: "/keep/cache",
    UV_PYTHON_PREFERENCE: "system",
    UV_PYTHON_INSTALL_DIR: "/elsewhere/python",
    UV_MANAGED_PYTHON: "1",
  };
  const built = buildUvEnvironment(original, {
    runtimeRoot,
    manifest: fixture.manifest,
    mirror: true,
  });
  assert.deepEqual(original, {
    UV_CACHE_DIR: "/keep/cache",
    UV_PYTHON_PREFERENCE: "system",
    UV_PYTHON_INSTALL_DIR: "/elsewhere/python",
    UV_MANAGED_PYTHON: "1",
  });
  assert.equal(built.UV_CACHE_DIR, "/keep/cache");
  assert.equal(built.UV_PYTHON_PREFERENCE, "only-managed");
  assert.equal(built.UV_PYTHON_INSTALL_DIR, path.join(runtimeRoot, "python"));
  assert.equal(built.UV_MANAGED_PYTHON, undefined);
  assert.equal(built.MPLBACKEND, "Agg");
});

test("NEHA_UV_MIRROR overrides the uv archive mirror and prefers it directly", async (t) => {
  const base = await tempDir(t, "neha-office-mirror-env-");
  const home = path.join(base, "home");
  const runtimeRoot = path.join(base, "runtime");
  const fixture = await writeFixture(base, { binary: Buffer.from("fake-uv-envmirror") });
  const official = await bytesServer(t, fixture.archive);
  const custom = await serve(t, (request, response) => {
    response.writeHead(200, { "content-type": "application/octet-stream" });
    response.end(fixture.archive);
  });
  const options = makeOptions(fixture, runtimeRoot, home, {
    env: { NEHA_UV_MIRROR: custom.url("/custom") },
    url: official.url(`/${fixture.artifact.archive}`),
    runCommand: fakeUvRunner("linux").runner,
  });
  assert.deepEqual(await ensureOfficeRuntime(options), { changed: true });
  assert.equal(official.requests.length, 0);
  assert.deepEqual(custom.requests, [`/custom/${fixture.artifact.archive}`]);
  assert.equal(
    expandMirrorValue("https://mirror.invalid/{version}/{archive}", "0.13.13", "uv.tar.gz"),
    "https://mirror.invalid/0.13.13/uv.tar.gz",
  );
  assert.equal(
    expandMirrorValue("https://mirror.invalid/uv/", "0.13.13", "uv.tar.gz"),
    "https://mirror.invalid/uv/uv.tar.gz",
  );
  assert.equal(
    expandMirrorValue("https://mirror.invalid/uv/uv.tar.gz", "0.13.13", "uv.tar.gz"),
    "https://mirror.invalid/uv/uv.tar.gz",
  );
  assert.throws(
    () => expandMirrorValue("not a url", "0.13.13", "uv.tar.gz"),
    /Invalid uv mirror URL/,
  );
  const urls = resolveUvDownloadUrls(fixture.manifest, fixture.artifact, {
    env: { NEHA_UV_MIRROR: "https://mirror.invalid/base" },
  });
  assert.deepEqual(urls, {
    official: fixture.artifact.url,
    mirror: `https://mirror.invalid/base/${fixture.artifact.archive}`,
  });
  assert.equal(
    prefersMirror({ env: { LANG: "zh_CN.UTF-8" }, locale: undefined, timeZone: undefined }),
    true,
  );
  assert.equal(prefersMirror({ env: {}, locale: "zh-TW", timeZone: "UTC" }), true);
  assert.equal(prefersMirror({ env: {}, locale: "en-US", timeZone: "Asia/Shanghai" }), true);
  assert.equal(prefersMirror({ env: { TZ: "Asia/Chongqing" }, locale: "en-US" }), true);
  assert.equal(prefersMirror({ env: {}, locale: "en-US", timeZone: "PRC" }), true);
  assert.equal(prefersMirror({ env: {}, locale: "en-US", timeZone: "UTC" }), false);
  assert.equal(
    prefersMirror({ env: { LANG: "en_US.UTF-8" }, locale: "en-US", timeZone: "Asia/Tokyo" }),
    false,
  );
});

test("keeps the previous good environment when venv, pip, smoke, or publication fails and cleans staging", async (t) => {
  const base = await tempDir(t, "neha-office-failures-");
  const home = path.join(base, "home");
  const runtimeRoot = path.join(base, "runtime");
  const good = await writeFixture(base, { name: "good.json", binary: Buffer.from("good-uv") });
  const goodServer = await bytesServer(t, good.archive);
  const goodMirror = await bytesServer(t, good.archive);
  assert.deepEqual(
    await ensureOfficeRuntime(
      makeOptions(good, runtimeRoot, home, {
        url: goodServer.url(`/${good.artifact.archive}`),
        mirror: goodMirror.url(`/${good.artifact.archive}`),
        runCommand: fakeUvRunner("linux").runner,
      }),
    ),
    { changed: true },
  );
  const receiptFile = path.join(runtimeRoot, "office", "runtime-receipt.json");
  const oldReceipt = await fs.readFile(receiptFile, "utf8");
  const oldUv = await fs.readFile(path.join(runtimeRoot, "bin", "uv"), "utf8");
  const oldPython = await fs.readFile(path.join(runtimeRoot, "office", "bin", "python"), "utf8");
  const oldSitecustomize = await fs.readFile(
    path.join(runtimeRoot, "office", "lib", "python3.12", "site-packages", "sitecustomize.py"),
    "utf8",
  );
  const assertGoodPreserved = async () => {
    assert.equal(await fs.readFile(receiptFile, "utf8"), oldReceipt);
    assert.equal(await fs.readFile(path.join(runtimeRoot, "bin", "uv"), "utf8"), oldUv);
    assert.equal(
      await fs.readFile(path.join(runtimeRoot, "office", "bin", "python"), "utf8"),
      oldPython,
    );
    assert.equal(
      await fs.readFile(
        path.join(runtimeRoot, "office", "lib", "python3.12", "site-packages", "sitecustomize.py"),
        "utf8",
      ),
      oldSitecustomize,
    );
    assert.deepEqual((await fs.readdir(runtimeRoot)).sort(), ["bin", "cache", "office", "python"]);
  };

  const scenario = async (name, { runCommand, rename, fail, binary }) => {
    const fixture = await writeFixture(base, { name: `${name}.json`, binary: Buffer.from(binary) });
    const server = await bytesServer(t, fixture.archive);
    const mirror = await bytesServer(t, fixture.archive);
    const logs = [];
    const options = makeOptions(fixture, runtimeRoot, home, {
      url: server.url(`/${fixture.artifact.archive}`),
      mirror: mirror.url(`/${fixture.artifact.archive}`),
      log: (...args) => logs.push(args.join(" ")),
      runCommand,
      ...(rename ? { rename } : {}),
    });
    await assert.rejects(ensureOfficeRuntime(options), fail, name);
    await assertGoodPreserved();
    return { fixture, logs };
  };

  await scenario("smoke-fail", {
    binary: "fail-smoke-uv",
    runCommand: fakeUvRunner("linux", { failSmoke: 1 }).runner,
    fail: /smoke test failed/i,
  });
  await scenario("venv-fail", {
    binary: "fail-venv-uv",
    runCommand: fakeUvRunner("linux", { failVenv: 2 }).runner,
    fail: /uv venv failed/i,
  });
  await scenario("pip-fail", {
    binary: "fail-pip-uv",
    runCommand: fakeUvRunner("linux", { failPip: 2 }).runner,
    fail: /uv pip install failed/i,
  });
  await scenario("publish-fail", {
    binary: "fail-publish-uv",
    runCommand: fakeUvRunner("linux").runner,
    rename: async (from, to) => {
      if (
        to === path.join(runtimeRoot, "office") &&
        path.basename(from) === "office" &&
        path.basename(path.dirname(from)).startsWith(".staging-")
      ) {
        throw Object.assign(new Error("disk error"), { code: "EIO" });
      }
      return fs.rename(from, to);
    },
    fail: { code: "EIO" },
  });

  // A pre-existing good version is replaced only by a fully verified one.
  const replacement = await writeFixture(base, {
    name: "replacement.json",
    binary: Buffer.from("replacement-uv"),
    mutateManifest: (manifest) => {
      manifest.packages[0].version = "9.9.9";
    },
  });
  const replacementServer = await bytesServer(t, replacement.archive);
  const replacementMirror = await bytesServer(t, replacement.archive);
  const replacementFake = fakeUvRunner("linux");
  assert.deepEqual(
    await ensureOfficeRuntime(
      makeOptions(replacement, runtimeRoot, home, {
        url: replacementServer.url(`/${replacement.artifact.archive}`),
        mirror: replacementMirror.url(`/${replacement.artifact.archive}`),
        runCommand: replacementFake.runner,
      }),
    ),
    { changed: true },
  );
  const newReceipt = JSON.parse(await fs.readFile(receiptFile, "utf8"));
  assert.equal(newReceipt.manifestDigest, replacement.digest);
  assert.equal(newReceipt.packages[0].version, "9.9.9");
  assert.equal(await fs.readFile(path.join(runtimeRoot, "bin", "uv"), "utf8"), "replacement-uv");
  assert.deepEqual((await fs.readdir(runtimeRoot)).sort(), ["bin", "cache", "office", "python"]);

  // A transient Windows lock during publication is retried.
  const lockedFixture = await writeFixture(base, {
    name: "locked.json",
    binary: Buffer.from("locked-uv"),
  });
  const lockedServer = await bytesServer(t, lockedFixture.archive);
  let locked = true;
  assert.deepEqual(
    await ensureOfficeRuntime(
      makeOptions(lockedFixture, runtimeRoot, home, {
        url: lockedServer.url(`/${lockedFixture.artifact.archive}`),
        mirror: lockedServer.url(`/${lockedFixture.artifact.archive}`),
        rename: async (from, to) => {
          if (to === path.join(runtimeRoot, "office") && from.endsWith("office") && locked) {
            locked = false;
            throw Object.assign(new Error("busy"), { code: "EPERM" });
          }
          return fs.rename(from, to);
        },
        runCommand: fakeUvRunner("linux").runner,
      }),
    ),
    { changed: true },
  );
  assert.equal(locked, false);
  assert.equal(await fs.readFile(path.join(runtimeRoot, "bin", "uv"), "utf8"), "locked-uv");
});

test("cancels an in-flight install cleanly and refuses to start when aborted", async (t) => {
  const base = await tempDir(t, "neha-office-abort-");
  const home = path.join(base, "home");
  const runtimeRoot = path.join(base, "runtime");
  const fixture = await writeFixture(base, { binary: Buffer.from("fake-uv-abort") });
  const aborted = new AbortController();
  aborted.abort();
  await assert.rejects(
    ensureOfficeRuntime(
      makeOptions(fixture, runtimeRoot, home, {
        url: "https://official.invalid/uv",
        mirror: "https://mirror.invalid/uv",
        signal: aborted.signal,
        runCommand: fakeUvRunner("linux").runner,
      }),
    ),
    /cancelled/i,
  );
  assert.equal(fsSync.existsSync(runtimeRoot), false);

  const controller = new AbortController();
  const server = await bytesServer(t, fixture.archive);
  const mirror = await bytesServer(t, fixture.archive);
  let markStarted;
  const started = new Promise((resolve) => {
    markStarted = resolve;
  });
  const options = makeOptions(fixture, runtimeRoot, home, {
    url: server.url(`/${fixture.artifact.archive}`),
    mirror: mirror.url(`/${fixture.artifact.archive}`),
    signal: controller.signal,
    runCommand: async (_command, _args, runOptions) => {
      markStarted();
      await new Promise((resolve, reject) => {
        if (runOptions.signal?.aborted) {
          reject(new Error("aborted"));
          return;
        }
        runOptions.signal?.addEventListener(
          "abort",
          () => reject(Object.assign(new Error("aborted"), { name: "AbortError" })),
          { once: true },
        );
      });
    },
  });
  const installing = ensureOfficeRuntime(options);
  await started;
  controller.abort();
  await assert.rejects(installing, /cancel|abort/i);
  assert.equal(fsSync.existsSync(path.join(runtimeRoot, "bin")), false);
  assert.equal(fsSync.existsSync(path.join(runtimeRoot, "office")), false);
  assert.deepEqual((await fs.readdir(runtimeRoot)).sort(), ["cache", "python"]);
});

test("sitecustomize configures matplotlib lazily and the smoke command imports all eight packages", async () => {
  assert.deepEqual(smokeImportArgs(), ["-c", SMOKE_IMPORT]);
  assert.equal(
    SMOKE_IMPORT,
    "import docx, pptx, openpyxl, pypdf, reportlab, PIL, matplotlib, pandas",
  );
  assert.deepEqual(venvArgs("3.12", "/tmp/office"), [
    "venv",
    "--python",
    "3.12",
    "--relocatable",
    "/tmp/office",
  ]);
  assert.deepEqual(
    pipInstallArgs("/tmp/office/bin/python", [
      { name: "python-docx", version: "1.2.0" },
      { name: "python-pptx", version: "1.0.2" },
    ]),
    [
      "pip",
      "install",
      "--python",
      "/tmp/office/bin/python",
      "--only-binary",
      ":all:",
      "python-docx==1.2.0",
      "python-pptx==1.0.2",
    ],
  );
  assert.equal(pythonRelPathFor("linux"), "bin/python");
  assert.equal(pythonRelPathFor("darwin"), "bin/python");
  assert.equal(pythonRelPathFor("win32"), "Scripts/python.exe");
  assert.equal(uvBinaryName("linux"), "uv");
  assert.equal(uvBinaryName("win32"), "uv.exe");
  assert.equal(sitePackagesRelative("3.12", "linux"), "lib/python3.12/site-packages");
  assert.equal(sitePackagesRelative("3.12", "win32"), "Lib/site-packages");

  // The chart defaults are one shared asset beside the manifest, read the
  // same way from a checkout and from the packaged resources directory.
  assert.equal(
    sitecustomizePathFor(path.join(REPO, "eng", "office-runtime", MANIFEST)),
    SITECUSTOMIZE_PATH,
  );
  assert.equal(
    sitecustomizePathFor(path.join("/res", MANIFEST)),
    path.join("/res", "sitecustomize.py"),
  );
  const source = await fs.readFile(SITECUSTOMIZE_PATH, "utf8");
  for (const expected of [
    "MPLBACKEND",
    '"Agg"',
    "axes.unicode_minus",
    "Microsoft YaHei",
    "PingFang SC",
    "Hiragino Sans GB",
    "WenQuanYi Zen Hei",
    "Noto Sans CJK SC",
    "SimHei",
    "DejaVu Sans",
    'matplotlib.use("Agg"',
    "try:",
    "except Exception:",
    "_ConfiguredMatplotlibLoader",
    "_MatplotlibFinder",
    "sys.modules",
  ]) {
    assert.ok(source.includes(expected), `sitecustomize.py should contain ${expected}`);
  }
  assert.ok(source.includes("WenQuanYi Zen Hei"), "sitecustomize.py names the Linux CJK font");
  assert.ok(source.includes('os.environ["MPLBACKEND"] = "Agg"'));
  assert.equal(
    /^\s*import matplotlib/m.test(source),
    false,
    "sitecustomize must not import matplotlib eagerly",
  );
  assert.equal(/^\s*from matplotlib/m.test(source), false);
  assert.ok(source.split("\n").length < 130);
});

test("refuses to install when the shared sitecustomize asset is missing beside the manifest", async (t) => {
  const base = await tempDir(t, "neha-office-no-sitecustomize-");
  const home = path.join(base, "home");
  const runtimeRoot = path.join(base, "runtime");
  const fixture = await writeFixture(base, { binary: Buffer.from("fake-uv-asset") });
  await fs.rm(sitecustomizePathFor(fixture.manifestPath));
  const server = await bytesServer(t, fixture.archive);
  const mirror = await bytesServer(t, fixture.archive);
  const fake = fakeUvRunner("linux");
  await assert.rejects(
    ensureOfficeRuntime(
      makeOptions(fixture, runtimeRoot, home, {
        url: server.url(`/${fixture.artifact.archive}`),
        mirror: mirror.url(`/${fixture.artifact.archive}`),
        runCommand: fake.runner,
      }),
    ),
    /sitecustomize\.py is missing beside/,
  );
  assert.deepEqual(server.requests, [], "nothing is downloaded before the asset is verified");
  assert.deepEqual(mirror.requests, []);
  assert.deepEqual(fake.calls, []);
  assert.equal(fsSync.existsSync(runtimeRoot), false);
});

function serviceContext() {
  const live = { key: "local", daemon: { exitCode: null, signalCode: null } };
  const dead = { key: "remote", daemon: undefined };
  const restarts = [];
  const restartOptions = [];
  const logs = [];
  let marked = 0;
  const ctx = {
    quitting: false,
    REPO_ROOT: REPO,
    computerControllers: new Map([
      [live.key, live],
      [dead.key, dead],
    ]),
    controllerDaemonLive: (controller) => Boolean(controller.daemon),
    restartControllerDaemon: (controller, options) => {
      restarts.push(controller);
      restartOptions.push(options);
    },
    markLocalServiceStarted: () => {
      marked += 1;
    },
    log: (...args) => logs.push(args.map(String).join(" ")),
    officeTask: Promise.resolve(),
    officeTasksRunning: 0,
    systemLocale: () => "en-US",
    preferencesView: () => ({ systemTimeZone: "UTC" }),
  };
  return { ctx, live, dead, restarts, restartOptions, logs, marked: () => marked };
}

test("the office runtime scheduler is non-blocking, restarts only live daemons on change, and degrades with a clean log", async () => {
  const service = serviceContext();
  const env = { NEHA_OFFICE_RUNTIME: "1", HOME: "/home/test" };
  const calls = [];
  let finish;
  const scheduler = createOfficeRuntimeScheduler({
    ctx: service.ctx,
    app: { isPackaged: false },
    path,
    process: { env },
    ensure: (options) => {
      calls.push(options);
      return new Promise((resolve) => {
        finish = resolve;
      });
    },
    manifest: "manifest-v1.json",
  });
  scheduler.schedule();
  assert.equal(service.ctx.officeTasksRunning, 1);
  assert.equal(service.marked(), 1);
  assert.equal(calls.length, 0, "schedule returns before the queued task runs");
  await flush();
  assert.equal(calls.length, 1);
  assert.equal(calls[0].manifestPath, path.join(REPO, "eng", "office-runtime", "manifest-v1.json"));
  assert.equal(calls[0].env, env);
  assert.equal(calls[0].locale, "en-US");
  assert.equal(calls[0].timeZone, "UTC");
  assert.equal(calls[0].signal.aborted, false);
  assert.equal(typeof calls[0].log, "function");
  assert.deepEqual(service.restarts, [], "nothing restarts until the install reports a change");
  finish({ changed: true });
  await service.ctx.officeTask;
  assert.deepEqual(service.restarts, [service.live]);
  assert.deepEqual(service.restartOptions, [{ deferIfBusy: true }]);
  assert.equal(service.ctx.officeTasksRunning, 0);

  // changed=false leaves live daemons alone; a rejection only logs.
  service.restarts.length = 0;
  const second = createOfficeRuntimeScheduler({
    ctx: service.ctx,
    app: { isPackaged: true },
    path,
    process: { env, resourcesPath: "/res" },
    ensure: async (options) => {
      calls.push(options);
      return { changed: false };
    },
    manifest: "manifest-v1.json",
  });
  second.schedule();
  await service.ctx.officeTask;
  assert.equal(calls.at(-1).manifestPath, path.join("/res", "manifest-v1.json"));
  assert.deepEqual(service.restarts, []);

  const third = createOfficeRuntimeScheduler({
    ctx: service.ctx,
    app: { isPackaged: false },
    path,
    process: { env },
    ensure: async () => {
      throw new Error("uv download failed");
    },
    manifest: "manifest-v1.json",
  });
  third.schedule();
  await service.ctx.officeTask;
  assert.match(
    service.logs.at(-1),
    /could not prepare the managed office runtime: uv download failed/,
  );
  assert.deepEqual(service.restarts, []);
  assert.equal(service.ctx.officeTasksRunning, 0);
});

test("the office runtime scheduler serializes installs, cancels with a fresh signal, and skips while quitting", async () => {
  const service = serviceContext();
  const resolvers = [];
  let active = 0;
  let maxActive = 0;
  const order = [];
  const scheduler = createOfficeRuntimeScheduler({
    ctx: service.ctx,
    app: { isPackaged: false },
    path,
    process: { env: {} },
    ensure: (options) => {
      active += 1;
      maxActive = Math.max(maxActive, active);
      order.push(options.signal);
      return new Promise((resolve, reject) => {
        options.signal.addEventListener("abort", () => reject(new Error("aborted")), {
          once: true,
        });
        resolvers.push((result) => {
          active -= 1;
          resolve(result);
        });
      });
    },
    manifest: "manifest-v1.json",
  });
  scheduler.schedule();
  scheduler.schedule();
  await flush();
  assert.equal(service.ctx.officeTasksRunning, 2);
  assert.equal(order.length, 1, "the second install waits for the first");
  assert.equal(maxActive, 1);
  resolvers[0]({ changed: true });
  await flush();
  await flush();
  assert.equal(order.length, 2);
  assert.deepEqual(service.restarts, [service.live]);
  assert.deepEqual(service.restartOptions, [{ deferIfBusy: true }]);
  scheduler.cancel();
  assert.equal(order[1].aborted, true);
  await service.ctx.officeTask;
  assert.equal(service.ctx.officeTasksRunning, 0);
  assert.equal(service.logs.length, 0, "a cancellation is not logged as a failure");
  assert.equal(maxActive, 1);

  const fresh = createOfficeRuntimeScheduler({
    ctx: service.ctx,
    app: { isPackaged: false },
    path,
    process: { env: {} },
    ensure: async (options) => {
      assert.equal(options.signal.aborted, false);
      return { changed: false };
    },
    manifest: "manifest-v1.json",
  });
  scheduler.cancel();
  fresh.schedule();
  await service.ctx.officeTask;
  service.ctx.quitting = true;
  fresh.schedule();
  assert.equal(service.ctx.officeTasksRunning, 0);
});

test("installDriver queues the office runtime after the driver without blocking it and restarts on change", async (t) => {
  const base = await tempDir(t, "neha-office-computer-");
  const computerHome = path.join(base, "computer");
  await fs.mkdir(computerHome, { recursive: true });
  await installVerifiedDshCua(computerHome);
  const controller = {
    key: "local",
    home: computerHome,
    configFile: path.join(computerHome, "computer.json"),
    workspace: path.join(base, "workspace"),
    daemon: { exitCode: null, signalCode: null },
    driverState: undefined,
    generation: 0,
  };
  const restarts = [];
  const logs = [];
  const officeCalls = [];
  const responses = [];
  const ensureOfficeRuntimeStub = (options) => {
    officeCalls.push(options);
    const next = responses.shift();
    if (typeof next === "function") return next();
    return Promise.resolve(next ?? { changed: false });
  };
  const env = { HOME: base, NEHA_OFFICE_RUNTIME: "1" };
  const ctx = {
    REPO_ROOT: REPO,
    quitting: false,
    computerControllers: new Map([[controller.key, controller]]),
    computerHome: () => computerHome,
    driverTask: Promise.resolve(),
    driverTasksRunning: 0,
    officeTask: Promise.resolve(),
    officeTasksRunning: 0,
    installMenu: () => {},
    markLocalServiceStarted: () => {},
    log: (...args) => logs.push(args.map(String).join(" ")),
    controllerDaemonLive: (candidate) =>
      Boolean(
        candidate.daemon &&
          candidate.daemon.exitCode === null &&
          candidate.daemon.signalCode === null,
      ),
    restartControllerDaemon: (candidate) => restarts.push(candidate),
    systemLocale: () => "en-US",
    preferencesView: () => ({ systemTimeZone: "UTC" }),
  };
  const lib = {
    MANIFEST: "checksums-v1.4.0.txt",
    OFFICE_RUNTIME_MANIFEST: "manifest-v1.json",
    ensureAgentDesktop: async () => false,
    ensureOfficeRuntime: ensureOfficeRuntimeStub,
    path,
    process: { env },
  };
  const computer = createComputer({ ctx, electron: { app: { isPackaged: false } }, lib });
  assert.equal(typeof computer.cancelOfficeRuntime, "function");

  let finishOffice;
  responses.push(
    () =>
      new Promise((resolve) => {
        finishOffice = resolve;
      }),
  );
  computer.installDriver(controller);
  assert.equal(
    officeCalls.length,
    0,
    "the office install does not start before the driver task settles",
  );
  await ctx.driverTask;
  assert.equal(controller.driverState, "installed");
  await flush();
  assert.equal(officeCalls.length, 1, "the office install is queued after the driver install");
  assert.equal(
    officeCalls[0].manifestPath,
    path.join(REPO, "eng", "office-runtime", "manifest-v1.json"),
  );
  assert.equal(officeCalls[0].env, env);
  assert.equal(officeCalls[0].locale, "en-US");
  assert.equal(officeCalls[0].timeZone, "UTC");
  assert.equal(officeCalls[0].signal.aborted, false);
  assert.deepEqual(restarts, [], "the driver install did not block waiting for the office runtime");
  finishOffice({ changed: true });
  await ctx.officeTask;
  assert.deepEqual(restarts, [controller]);
  assert.equal(ctx.officeTasksRunning, 0);

  responses.push({ changed: false });
  computer.installDriver(controller);
  await ctx.driverTask;
  await flush();
  await ctx.officeTask;
  assert.equal(officeCalls.length, 2);
  assert.deepEqual(restarts, [controller]);

  responses.push(() => Promise.reject(new Error("uv download failed")));
  computer.installDriver(controller);
  await ctx.driverTask;
  await flush();
  await ctx.officeTask;
  assert.match(logs.at(-1), /could not prepare the managed office runtime: uv download failed/);
  assert.deepEqual(restarts, [controller]);
  assert.equal(ctx.officeTasksRunning, 0);

  // A daemon that is no longer live is not restarted.
  controller.daemon = undefined;
  responses.push({ changed: true });
  computer.installDriver(controller);
  await ctx.driverTask;
  await flush();
  await ctx.officeTask;
  assert.deepEqual(restarts, [controller]);
});

test("a same-URL download failure is reported cleanly", async (t) => {
  const base = await tempDir(t, "neha-office-same-url-");
  const home = path.join(base, "home");
  const runtimeRoot = path.join(base, "runtime");
  const fixture = await writeFixture(base, { name: "same-url.json", binary: Buffer.from("uv") });
  const failing = await serve(t, (request, response) => {
    response.writeHead(500);
    response.end("unavailable");
  });
  const url = failing.url(`/${fixture.artifact.archive}`);
  await assert.rejects(
    ensureOfficeRuntime(
      makeOptions(fixture, runtimeRoot, home, {
        env: { HOME: home, NEHA_UV_MIRROR: url },
        url,
        runCommand: fakeUvRunner("linux").runner,
      }),
    ),
    (error) => {
      assert.match(error.message, /uv download failed/i);
      assert.doesNotMatch(error.message, /Cannot read properties/i);
      return true;
    },
  );
  const entries = await fs.readdir(runtimeRoot);
  assert.equal(
    entries.some((name) => name.startsWith(".staging-")),
    false,
    "no staging directory is left behind",
  );
});

test("refuses symlinked managed paths and hidden Neha directories before writing", async (t) => {
  const base = await tempDir(t, "neha-office-symlink-");
  const home = path.join(base, "home");
  await fs.mkdir(home, { recursive: true });
  const protectedDir = path.join(base, "appdata-neha-space");
  await fs.mkdir(protectedDir, { recursive: true });
  const runtimeRoot = path.join(home, ".neha", "runtime");
  await fs.mkdir(path.dirname(runtimeRoot), { recursive: true });
  await fs.symlink(protectedDir, runtimeRoot, process.platform === "win32" ? "junction" : "dir");
  const fixture = await writeFixture(base, { name: "symlink.json", binary: Buffer.from("uv") });
  const options = makeOptions(fixture, undefined, home, {
    env: { HOME: home },
    fetch: async () => {
      throw new Error("download must not start for an unsafe runtime path");
    },
  });
  delete options.runtimeRoot;
  await assert.rejects(ensureOfficeRuntime(options), /real directory|link/i);
  assert.deepEqual(await fs.readdir(protectedDir), [], "the symlink target stays untouched");

  const hiddenRoot = path.join(base, "hidden-runtime");
  await fs.mkdir(hiddenRoot, { recursive: true });
  const hiddenOptions = makeOptions(fixture, hiddenRoot, home, {
    env: { HOME: home, NEHA_HOME: hiddenRoot },
    fetch: async () => {
      throw new Error("download must not start inside NEHA_HOME");
    },
  });
  await assert.rejects(ensureOfficeRuntime(hiddenOptions), /outside Neha/i);
  assert.deepEqual(await fs.readdir(hiddenRoot), [], "NEHA_HOME stays untouched");

  // A child directory whose name merely starts with ".." is still inside
  // NEHA_HOME and must be rejected rather than treated as outside.
  const dotted = path.join(base, "protected", "..runtime");
  const dottedOptions = makeOptions(fixture, dotted, home, {
    env: { HOME: home, NEHA_HOME: path.join(base, "protected") },
    fetch: async () => {
      throw new Error("download must not start inside NEHA_HOME");
    },
  });
  await assert.rejects(ensureOfficeRuntime(dottedOptions), /outside Neha/i);
  await assert.rejects(fs.lstat(dotted), { code: "ENOENT" });

  // The authoritative non-Windows standard config directory is lowercase
  // `neha` under an absolute XDG_CONFIG_HOME or `~/.config`.
  const configHome = path.join(base, "xdg");
  const configRuntime = path.join(configHome, "neha", "runtime");
  const configOptions = makeOptions(fixture, configRuntime, home, {
    env: { HOME: home, XDG_CONFIG_HOME: configHome },
    fetch: async () => {
      throw new Error("download must not start inside the config directory");
    },
  });
  await assert.rejects(ensureOfficeRuntime(configOptions), /outside Neha/i);
  await assert.rejects(fs.lstat(configRuntime), { code: "ENOENT" });

  // A symlinked parent outside home cannot redirect an explicit root into
  // NEHA_HOME: the nearest existing ancestor and the resolved target are both
  // checked.
  const linkedParent = path.join(base, "linked-parent");
  await fs.symlink(protectedDir, linkedParent, process.platform === "win32" ? "junction" : "dir");
  const linkedOptions = makeOptions(fixture, path.join(linkedParent, "runtime"), home, {
    env: { HOME: home, NEHA_HOME: protectedDir },
    fetch: async () => {
      throw new Error("download must not start through a symlinked parent");
    },
  });
  await assert.rejects(ensureOfficeRuntime(linkedOptions), /real directories|outside Neha/i);
  assert.deepEqual(await fs.readdir(protectedDir), [], "the linked target stays untouched");
});

test("a saved paired Space cold start schedules the office runtime", async () => {
  const after = [];
  let officeCalls = 0;
  const daemonStarts = 0;
  const main = loadMain(
    { after: (fn) => after.push(fn) },
    {
      modules: {
        "./office-runtime": {
          MANIFEST: "manifest-v1.json",
          ensureOfficeRuntime: async () => {
            officeCalls += 1;
            return { changed: false };
          },
        },
      },
    },
  );
  try {
    const key = originKey("https://acme.example.com");
    main.context.__key = key;
    vm.runInContext(
      `
        model.remotes = [{ url: "https://acme.example.com", label: "Acme" }];
        computerControllers.set(__key, {
          key: __key,
          credentialRejected: false,
          daemon: undefined,
          watcher: undefined,
          connect: undefined,
          pairing: undefined,
          pairingRequest: null,
          driverState: undefined,
        });
        controllerBusy = () => false;
        pairingState = () => ({ paired: true, error: null });
        spaceOriginFor = () => "https://acme.example.com";
        runLocalComputer = () => { __daemonStarts += 1; };
        __daemonStarts = 0;
        startSavedComputerControllers();
      `,
      main.context,
    );
    for (let index = 0; index < 5; index += 1) await flush();
    assert.equal(main.context.__daemonStarts, 1);
    assert.ok(officeCalls >= 1, "the cold-start daemon path schedules the office runtime");
  } finally {
    for (const fn of after.reverse()) await fn();
  }
});
