// The managed Office document engine: the pinned npm artifacts, the verified
// install under ~/.neha/runtime/office-engine, and its scheduling in the shell.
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
const { loadMain } = require("./support/main-harness");
const {
  MANIFEST,
  MIRROR_ENV,
  RECEIPT_FILE,
  ensureOfficeEngine,
  expandMirrorTemplate,
  expandMirrorValue,
  parseManifest,
  resolveEngineDownloadUrls,
  supportsOfficeEngine,
  tarPath,
  validateManifest,
} = require("../src/office-engine");

const REPO = path.resolve(__dirname, "../../..");
const MANIFEST_PATH = path.join(REPO, "eng", "office-engine", MANIFEST);
const DSH_CUA_MANIFEST = path.join(REPO, "eng", "dsh-cua", "manifest-v0.3.0-rc.3.json");
const OFFICIAL = "https://registry.npmjs.org";
const MIRROR = "https://registry.npmmirror.com";
const ENGINE_VERSION = "0.2.4";
const POSIX = process.platform !== "win32";
/** [package, prebuilds platform, size, sha256, integrity] straight from the registry. */
const EXPECTED = {
  "linux-x64": [
    "@deepseek-ai/libreoffice-kit-linux-x64-glibc",
    "linux-x64-glibc",
    104489825,
    "c0c0b6e0f574a2f5378d07827aee7cfe085608f6acf144e1e34f95639836531b",
    "sha512-2OYMgjmWevHh1YcMVAVRkJ2wYfhI0w3raBuUUTWZvNzFcdfTOTVUwzhsaGeUfKh+VRKzvTrsDeBm1yuL0vQGBA==",
  ],
  "linux-arm64": [
    "@deepseek-ai/libreoffice-kit-linux-arm64-glibc",
    "linux-arm64-glibc",
    100546339,
    "0e7bd66516287d2566f585669af10c46ab5d837ff7b1711eddb492002b362210",
    "sha512-EWZOhsJxuM9HP25VGQrdeXBhJqL0o9Bxgimc0dtMxtiE2FeZZmNB0hsN8KYj7XFb2lt37GZpRlxtHCkfnoLmuQ==",
  ],
  "darwin-arm64": [
    "@deepseek-ai/libreoffice-kit-darwin-arm64",
    "darwin-arm64",
    69762616,
    "6a56ca010fd72ad84cfbb2c34da7d47d82bf504b5272d9a4424738126d653918",
    "sha512-j7ubpGbUrLvQailTkV4c4mwuMweStBsqW//BkIfD65ytW2rLrfRGhzHIO2wcg9Vq4kB+xv2VgQATc+mOVO0DjQ==",
  ],
  "darwin-x64": [
    "@deepseek-ai/libreoffice-kit-darwin-x64",
    "darwin-x64",
    71308604,
    "c80cc80fb193a1ab3863d9323cffc139dce519c1b16753e4044b1c57b18beab9",
    "sha512-MR82Kj/1Pb8C98kDRM8CX+5aHvdo07ocupQV1rWlNA/b7UdO97nEy03wc267dCnLoH2G4lNmw5O6hRzphQ7kzw==",
  ],
  "win32-arm64": [
    "@deepseek-ai/libreoffice-kit-win32-arm64",
    "win32-arm64",
    70725324,
    "a8966e4d6d685061aabadddd36f5541d62cc9dcdc81a8956c02436f43d2d862e",
    "sha512-VfUkoflQSSHfEXPOYy1+6rYBITBoOXkR7E9wFvT7K1a0TknJhAaJfCmqRD+AeTN6Lz+AhzVZP2hfq7QCF9ZeCA==",
  ],
  "win32-x64": [
    "@deepseek-ai/libreoffice-kit-win32-x64",
    "win32-x64",
    74335961,
    "c22b27fa1da58ae3b7027e6cb527a48b5c194fd665640bc89b37188753351801",
    "sha512-EbiIjU6pJGO+q2AlVved985IenoPCkIzcM8850nmxarq3BuY8TBAIVUaHlP1cypaQd+mJ3H8gTvANF6Wdptwpg==",
  ],
};
// A real registry tarball, when one was downloaded for an offline check.
const REAL_TARBALL = path.join(
  process.env.NEHA_TEST_ENGINE_TARBALL_DIR ?? "/tmp/lok-tarballs",
  `libreoffice-kit-linux-x64-glibc-${ENGINE_VERSION}.tgz`,
);

const sha256 = (bytes) => createHash("sha256").update(bytes).digest("hex");
const sri = (bytes) => `sha512-${createHash("sha512").update(bytes).digest("base64")}`;
const flush = () => new Promise((resolve) => setImmediate(resolve));
const comparePaths = (a, b) => Buffer.compare(Buffer.from(a), Buffer.from(b));

async function tempDir(t, prefix = "neha-office-engine-") {
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), prefix));
  t.after(() => fs.rm(directory, { recursive: true, force: true, maxRetries: 5 }));
  return directory;
}

async function digestFile(file) {
  const hash256 = createHash("sha256");
  const hash512 = createHash("sha512");
  let size = 0;
  for await (const chunk of fsSync.createReadStream(file)) {
    size += chunk.length;
    hash256.update(chunk);
    hash512.update(chunk);
  }
  return { size, sha256: hash256.digest("hex"), integrity: `sha512-${hash512.digest("base64")}` };
}

async function readTree(directory, prefix = "") {
  const files = [];
  for (const name of await fs.readdir(directory)) {
    const full = path.join(directory, name);
    const relative = prefix ? `${prefix}/${name}` : name;
    if ((await fs.lstat(full)).isDirectory()) files.push(...(await readTree(full, relative)));
    else files.push(relative);
  }
  return files.sort(comparePaths);
}

async function serve(t, handler) {
  const requests = [];
  const server = http.createServer((request, response) => {
    requests.push(request.url);
    handler(request, response);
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

function bytesServer(t, bytes) {
  return serve(t, (_request, response) => {
    response.writeHead(200, { "content-type": "application/octet-stream" });
    response.end(bytes);
  });
}

function failingServer(t, status = 503) {
  return serve(t, (_request, response) => {
    response.writeHead(status, { "content-type": "text/plain" });
    response.end("unavailable");
  });
}

/** Answers with the first bytes of the archive and then never finishes. */
function stalledServer(t, bytes, onRequest = () => {}) {
  return serve(t, (_request, response) => {
    response.writeHead(200, { "content-type": "application/octet-stream" });
    response.write(bytes.subarray(0, 16));
    onRequest();
  });
}

/** A minimal ustar writer for small, and sometimes hostile, package archives. */
function tarGz(entries) {
  const chunks = [];
  for (const entry of entries) {
    const data = Buffer.from(entry.data ?? "");
    const header = Buffer.alloc(512);
    const name = Buffer.from(entry.name);
    assert.ok(name.length <= 100, `test tar name is too long: ${entry.name}`);
    name.copy(header, 0);
    header.write(`${(entry.mode ?? 0o644).toString(8).padStart(7, "0")}\0`, 100, "latin1");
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
    if (data.length > 0) {
      const padded = Buffer.alloc(Math.ceil(data.length / 512) * 512);
      data.copy(padded);
      chunks.push(padded);
    }
  }
  chunks.push(Buffer.alloc(1024));
  return zlib.gzipSync(Buffer.concat(chunks));
}

function programDirectoryFor(platform) {
  // The macOS package keeps its program inside the app bundle; every other
  // package uses `program/program`. The installer must read, not infer, this.
  return platform === "darwin"
    ? "program/LibreOfficeDev.app/Contents/Resources"
    : "program/program";
}

/**
 * A small package shaped like the real one: the file tree, its prebuilds
 * manifest, the tarball, and a copy of the pinned manifest whose host
 * artifact describes exactly that tarball.
 */
async function writeFixture(
  base,
  {
    platform = process.platform,
    arch = process.arch,
    name = "manifest-v1.json",
    extraFiles,
    omit = [],
    leadingEntries,
    extraEntries,
    mutatePrebuilds,
    entries,
    modes,
    archive,
    mutateArtifact,
    mutateManifest,
  } = {},
) {
  const real = parseManifest(await fs.readFile(MANIFEST_PATH));
  const artifact = { ...real.engine.artifacts[`${platform}-${arch}`] };
  const programDirectory = programDirectoryFor(platform);
  const files = {
    [artifact.executable]: "#!/bin/sh\necho dsoffice\n",
    [`${programDirectory}/bootstraprc`]: "[Bootstrap]\n",
    [`${programDirectory}/libsofficeapp.so`]: "fake-library",
    "program/LICENSE": "MPL-2.0\n",
    "sources/engine/native/worker.cxx": "// source under MPL-2.0\n",
    "licenses/MPL-2.0.txt": "Mozilla Public License 2.0\n",
    ...extraFiles,
  };
  // Everything the prebuilds manifest lists, even a member the archive omits.
  const prebuilds = {
    schemaVersion: 1,
    version: ENGINE_VERSION,
    platform: artifact.platform,
    status: "built",
    engine: {
      kind: "native",
      executable: artifact.executable,
      programDirectory,
      ...(platform === "linux" ? { glibcMinimum: "2.28" } : {}),
    },
    files: Object.fromEntries(
      Object.entries(files).map(([relative, data]) => [relative, sha256(Buffer.from(data))]),
    ),
  };
  mutatePrebuilds?.(prebuilds);
  const bytes =
    archive ??
    tarGz(
      entries ?? [
        ...(leadingEntries ?? []),
        ...Object.entries(files)
          .filter(([relative]) => !omit.includes(relative))
          .map(([relative, data]) => ({
            name: `package/${relative}`,
            data,
            mode: modes?.[relative] ?? (relative.startsWith("bin/") ? 0o755 : 0o644),
          })),
        { name: "package/prebuilds.json", data: `${JSON.stringify(prebuilds, null, 2)}\n` },
        {
          name: "package/package.json",
          data: `${JSON.stringify({ name: artifact.package, version: ENGINE_VERSION })}\n`,
        },
        ...(extraEntries ?? []),
      ],
    );
  const manifest = JSON.parse(await fs.readFile(MANIFEST_PATH, "utf8"));
  manifest.engine.artifacts[`${platform}-${arch}`] = {
    ...artifact,
    size: bytes.length,
    sha256: sha256(bytes),
    integrity: sri(bytes),
    ...mutateArtifact,
  };
  mutateManifest?.(manifest);
  const directory = path.join(base, "manifests");
  await fs.mkdir(directory, { recursive: true });
  const manifestPath = path.join(directory, name);
  const manifestBytes = Buffer.from(`${JSON.stringify(manifest, null, 2)}\n`);
  await fs.writeFile(manifestPath, manifestBytes);
  return {
    manifestPath,
    digest: sha256(manifestBytes),
    artifact: manifest.engine.artifacts[`${platform}-${arch}`],
    archive: bytes,
    files,
    prebuilds,
    platform,
    arch,
    programDirectory,
  };
}

function baseOptions(fixture, runtimeRoot, home) {
  return {
    manifestPath: fixture.manifestPath,
    runtimeRoot,
    home,
    platform: fixture.platform,
    arch: fixture.arch,
    env: { HOME: home, LANG: "C", LC_ALL: "C", TZ: "UTC" },
    locale: "en-US",
    timeZone: "UTC",
    allowInsecureHttp: true,
    tar: tarPath(),
    log: () => {},
    now: () => Date.parse("2026-12-23T00:00:00.000Z"),
  };
}

/** Options whose official and mirror sources are two loopback servers for the fixture archive. */
async function loopbackOptions(t, fixture, runtimeRoot, home) {
  const pathname = `/${fixture.artifact.archive}`;
  const official = await bytesServer(t, fixture.archive);
  const mirror = await bytesServer(t, fixture.archive);
  return {
    options: {
      ...baseOptions(fixture, runtimeRoot, home),
      url: official.url(pathname),
      mirror: mirror.url(pathname),
    },
    pathname,
    official,
    mirror,
  };
}

async function stagingDirs(runtimeRoot) {
  return (await fs.readdir(runtimeRoot)).filter((name) => name.startsWith(".staging-"));
}

/** Serves `fixture.archive` through one server used as both sources. */
async function singleSource(t, fixture, options) {
  const server = await bytesServer(t, fixture.archive);
  const url = server.url(`/${fixture.artifact.archive}`);
  return { ...options, url, mirror: url };
}

async function installVerifiedDrivers(home) {
  // The real driver installers must short-circuit on a verified copy so the
  // shell wiring tests never reach the network.
  const computerHome = path.join(home, "computer");
  const dshCua = JSON.parse(await fs.readFile(DSH_CUA_MANIFEST, "utf8"));
  const artifact = dshCua.artifacts[`${process.platform}-${process.arch}`];
  if (artifact) {
    const target = path.join(computerHome, "dsh-cua", dshCua.version);
    const required = [
      ...new Set([artifact.entry, "cua-helper.json", ...artifact.files.map((f) => f.target)]),
    ].sort(comparePaths);
    const lines = [];
    for (const relative of required) {
      const file = path.join(target, ...relative.split("/"));
      await fs.mkdir(path.dirname(file), { recursive: true });
      await fs.writeFile(file, `stub-${relative}`);
      lines.push(`${sha256(`stub-${relative}`)}  ${relative}`);
    }
    await fs.writeFile(path.join(target, "SHA256SUMS"), `${lines.join("\n")}\n`);
  }
  const names = {
    win32: ["agent-desktop.exe"],
    darwin: ["agent-desktop", "agent-desktop-macos-helper"],
    linux: ["agent-desktop", "agent-desktop-linux-clipboard-owner"],
  }[process.platform];
  const directory = path.join(computerHome, "agent-desktop", "1.4.0");
  await fs.mkdir(directory, { recursive: true });
  const sums = [];
  for (const name of names) {
    const file = path.join(directory, name);
    await fs.writeFile(file, name, { mode: 0o700 });
    sums.push(`${sha256(name)}  ${name}`);
  }
  await fs.writeFile(path.join(directory, "SHA256SUMS"), `${sums.join("\n")}\n`);
}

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

test("the pinned manifest matches the @deepseek-ai/libreoffice-kit 0.2.5 npm facts", async () => {
  const bytes = await fs.readFile(MANIFEST_PATH);
  const manifest = parseManifest(bytes);
  assert.deepEqual(manifest.kit, {
    name: "@deepseek-ai/libreoffice-kit",
    version: "0.2.5",
    license: "MPL-2.0",
    repository: "https://github.com/deepseek-ai/dsh-libreoffice-kit",
  });
  assert.equal(manifest.engine.version, ENGINE_VERSION);
  assert.equal(manifest.engine.license, "MPL-2.0");
  assert.equal(manifest.engine.mirrorTemplate, `${MIRROR}/@deepseek-ai/{name}/-/{archive}`);
  assert.deepEqual(Object.keys(manifest.engine.artifacts).sort(), Object.keys(EXPECTED).sort());
  for (const [key, [pkg, prebuildsPlatform, size, digest, integrity]] of Object.entries(EXPECTED)) {
    const name = pkg.slice("@deepseek-ai/".length);
    const archive = `${name}-${ENGINE_VERSION}.tgz`;
    const artifact = manifest.engine.artifacts[key];
    assert.deepEqual(
      artifact,
      {
        package: pkg,
        platform: prebuildsPlatform,
        archive,
        url: `${OFFICIAL}/${pkg}/-/${archive}`,
        size,
        sha256: digest,
        integrity,
        executable: key.startsWith("win32-") ? "bin/dsoffice.exe" : "bin/dsoffice",
      },
      key,
    );
    assert.deepEqual(
      resolveEngineDownloadUrls(manifest, artifact, { env: {} }),
      {
        official: `${OFFICIAL}/${pkg}/-/${archive}`,
        mirror: `${MIRROR}/@deepseek-ai/${name}/-/${archive}`,
      },
      key,
    );
  }
  // The validator keeps every field the file carries.
  assert.deepEqual(manifest, JSON.parse(bytes.toString("utf8")));
  assert.deepEqual(parseManifest(JSON.stringify(manifest)), manifest);
  assert.deepEqual(parseManifest(Buffer.from(JSON.stringify(manifest))), manifest);
  assert.throws(() => parseManifest("{not json"), /Invalid office engine manifest JSON/);
});

test("the pinned linux-x64 artifact matches a real registry tarball when one is at hand", {
  skip: !fsSync.existsSync(REAL_TARBALL) && "no downloaded tarball",
}, async () => {
  const artifact = parseManifest(await fs.readFile(MANIFEST_PATH)).engine.artifacts["linux-x64"];
  assert.deepEqual(await digestFile(REAL_TARBALL), {
    size: artifact.size,
    sha256: artifact.sha256,
    integrity: artifact.integrity,
  });
});

test("the real linux-x64 package installs and verifies end to end when its tarball is at hand", {
  skip:
    !(POSIX && process.arch === "x64" && fsSync.existsSync(REAL_TARBALL)) &&
    "needs an x64 POSIX host and the real tarball",
}, async (t) => {
  const base = await tempDir(t);
  const runtimeRoot = path.join(base, "runtime");
  const server = await serve(t, (_request, response) => {
    response.writeHead(200, { "content-type": "application/octet-stream" });
    fsSync.createReadStream(REAL_TARBALL).pipe(response);
  });
  const options = {
    manifestPath: MANIFEST_PATH,
    runtimeRoot,
    home: path.join(base, "home"),
    platform: "linux",
    arch: "x64",
    env: {},
    locale: "en-US",
    timeZone: "UTC",
    allowInsecureHttp: true,
    tar: tarPath(),
  };
  assert.deepEqual(
    await ensureOfficeEngine({
      ...options,
      url: server.url("/a.tgz"),
      mirror: server.url("/m.tgz"),
    }),
    {
      changed: true,
    },
  );
  const engineRoot = path.join(runtimeRoot, "office-engine");
  const executable = await fs.stat(path.join(engineRoot, "bin/dsoffice"));
  assert.ok(executable.isFile());
  assert.equal(executable.mode & 0o111, 0o111);
  for (const directory of ["program", "sources", "licenses", "program/program"]) {
    assert.ok(
      (await fs.stat(path.join(engineRoot, ...directory.split("/")))).isDirectory(),
      directory,
    );
  }
  const receipt = JSON.parse(await fs.readFile(path.join(engineRoot, RECEIPT_FILE), "utf8"));
  assert.equal(receipt.manifestDigest, sha256(await fs.readFile(MANIFEST_PATH)));
  assert.equal(receipt.programDirectoryRelPath, "program/program");
  assert.equal(receipt.platform, "linux-x64");
  assert.deepEqual(await stagingDirs(runtimeRoot), []);
  assert.deepEqual(await ensureOfficeEngine(options), { changed: false, ready: true });
  assert.equal(server.requests.length, 1);
});

test("supports the six desktop platforms", () => {
  for (const [platform, arch] of [
    ["win32", "x64"],
    ["win32", "arm64"],
    ["darwin", "arm64"],
    ["darwin", "x64"],
    ["linux", "x64"],
    ["linux", "arm64"],
  ]) {
    assert.equal(supportsOfficeEngine(platform, arch), true, `${platform}-${arch}`);
  }
  for (const [platform, arch] of [
    ["freebsd", "x64"],
    ["linux", "ia32"],
    ["win32", "ia32"],
    ["darwin", "ia32"],
  ]) {
    assert.equal(supportsOfficeEngine(platform, arch), false, `${platform}-${arch}`);
  }
});

/** Sets (or, with `undefined`, deletes) one dotted field of a plain object. */
function setPath(object, dotted, value) {
  const keys = dotted.split(".");
  const last = /** @type {string} */ (keys.pop());
  const parent = keys.reduce((node, key) => node[key], object);
  if (value === undefined) delete parent[last];
  else parent[last] = value;
}

test("the manifest validator refuses anything but the six well-formed npm artifacts", async () => {
  const original = JSON.parse(await fs.readFile(MANIFEST_PATH, "utf8"));
  const linux = original.engine.artifacts["linux-x64"];
  /** [expected error, the mutated field and its replacement, or a mutator] */
  const mutations = [
    // `assert.throws` matches the regular expression against `String(error)`.
    [/Invalid office engine manifest$/, "schemaVersion", 2],
    [/manifest kit/, "kit.name", "@deepseek-ai/other-kit"],
    [/manifest kit/, "kit.version", "0.2"],
    [/manifest repository/, "kit.repository", undefined],
    [/engine version/, "engine.version", "0.2"],
    [/mirror template/, "engine.mirrorTemplate", "https://registry.npmmirror.com/{archive}"],
    [
      /mirror template/,
      "engine.mirrorTemplate",
      "http://registry.npmmirror.com/@deepseek-ai/{name}/-/{archive}",
    ],
    [/manifest platforms/, "engine.artifacts.linux-arm64", undefined],
    [
      /manifest platforms/,
      (m) => {
        m.engine.artifacts["linux-riscv64"] = linux;
      },
    ],
    [
      /manifest package: linux-x64/,
      "engine.artifacts.linux-x64.package",
      "@other/libreoffice-kit-linux-x64-glibc",
    ],
    [
      /manifest archive: linux-x64/,
      "engine.artifacts.linux-x64.archive",
      "libreoffice-kit-linux-x64-glibc-0.2.5.tgz",
    ],
    [
      /manifest URL: linux-x64/,
      "engine.artifacts.linux-x64.url",
      "https://registry.npmjs.org/@deepseek-ai/libreoffice-kit-linux-x64-glibc/-/other.tgz",
    ],
    [
      /manifest URL: linux-x64/,
      "engine.artifacts.linux-x64.url",
      linux.url.replace("https:", "http:"),
    ],
    [/manifest platform: linux-x64/, "engine.artifacts.linux-x64.platform", "linux-arm64-glibc"],
    [/manifest executable: win32-x64/, "engine.artifacts.win32-x64.executable", "bin/dsoffice"],
    [/manifest sha256: darwin-arm64/, "engine.artifacts.darwin-arm64.sha256", "z".repeat(64)],
    [/manifest integrity: darwin-arm64/, "engine.artifacts.darwin-arm64.integrity", "sha384-abc"],
    [/manifest size: darwin-arm64/, "engine.artifacts.darwin-arm64.size", 1.5],
    [/manifest size: darwin-arm64/, "engine.artifacts.darwin-arm64.size", 300 * 1024 * 1024],
  ];
  for (const [pattern, target, replacement] of mutations) {
    const manifest = structuredClone(original);
    if (typeof target === "function") target(manifest);
    else setPath(manifest, target, replacement);
    assert.throws(() => validateManifest(manifest), pattern, String(target));
  }
  assert.deepEqual(
    validateManifest(structuredClone(original)),
    parseManifest(await fs.readFile(MANIFEST_PATH)),
  );
});

test("a mirror override expands a template, an exact archive URL, or a registry base", async () => {
  const manifest = parseManifest(await fs.readFile(MANIFEST_PATH));
  const artifact = manifest.engine.artifacts["linux-x64"];
  const { archive } = artifact;
  const name = artifact.package.slice("@deepseek-ai/".length);
  const exact = `https://registry.example/@deepseek-ai/${name}/-/${archive}`;
  const cases = [
    [
      "https://registry.npmmirror.com",
      `https://registry.npmmirror.com/${artifact.package}/-/${archive}`,
    ],
    ["https://registry.example/", `https://registry.example/${artifact.package}/-/${archive}`],
    [
      "https://registry.example/repository/npm-group",
      `https://registry.example/repository/npm-group/${artifact.package}/-/${archive}`,
    ],
    [exact, exact],
    ["https://registry.example/@deepseek-ai/{name}/-/{archive}", exact],
    ["{scope}://{name}/{version}/{archive}", `@deepseek-ai://${name}/${ENGINE_VERSION}/${archive}`],
  ];
  for (const [value, expected] of cases) {
    assert.equal(expandMirrorValue(value, artifact, ENGINE_VERSION), expected, value);
  }
  assert.equal(
    expandMirrorTemplate("{scope}/{name}/{version}/{archive}", {
      scope: "@deepseek-ai",
      name: "x",
      version: "1.0.0",
      archive: "x-1.0.0.tgz",
    }),
    "@deepseek-ai/x/1.0.0/x-1.0.0.tgz",
  );
  for (const value of ["", "   ", "not a url", "https://registry.example/{unknown}"]) {
    assert.throws(
      () => expandMirrorValue(value, artifact, ENGINE_VERSION),
      /Invalid office engine mirror/,
    );
  }
  assert.deepEqual(
    resolveEngineDownloadUrls(manifest, artifact, {
      env: { [MIRROR_ENV]: "https://registry.example" },
    }),
    { official: artifact.url, mirror: `https://registry.example/${artifact.package}/-/${archive}` },
  );
  assert.throws(
    () =>
      resolveEngineDownloadUrls(manifest, artifact, {
        env: { [MIRROR_ENV]: "http://registry.example" },
      }),
    /office engine mirror requires an https:\/\/ URL/,
  );
  assert.throws(
    () =>
      resolveEngineDownloadUrls(manifest, artifact, {
        env: {},
        url: "https://user:pw@registry.npmjs.org/x.tgz",
      }),
    /Invalid office engine download URL/,
  );
  // The loopback hook admits plain HTTP only for 127.0.0.1.
  assert.equal(
    resolveEngineDownloadUrls(manifest, artifact, {
      env: {},
      url: "http://127.0.0.1:1/x.tgz",
      allowInsecureHttp: true,
    }).official,
    "http://127.0.0.1:1/x.tgz",
  );
  assert.throws(
    () =>
      resolveEngineDownloadUrls(manifest, artifact, {
        env: {},
        url: "http://example.com/x.tgz",
        allowInsecureHttp: true,
      }),
    /requires an https:\/\/ URL/,
  );
});

test("installs the verified engine atomically and takes the fast path afterwards", async (t) => {
  const base = await tempDir(t);
  const home = path.join(base, "home");
  const runtimeRoot = path.join(base, "runtime");
  const fixture = await writeFixture(base);
  const { options, pathname, official, mirror } = await loopbackOptions(
    t,
    fixture,
    runtimeRoot,
    home,
  );
  const logs = [];
  assert.deepEqual(
    await ensureOfficeEngine({ ...options, log: (...args) => logs.push(args.join(" ")) }),
    { changed: true },
  );
  assert.deepEqual(
    official.requests,
    [pathname],
    "an English host leads with the official registry",
  );
  assert.deepEqual(mirror.requests, []);
  assert.deepEqual(logs, []);

  // The package contents sit at the root of the live directory beside the receipt.
  const engineRoot = path.join(runtimeRoot, "office-engine");
  assert.deepEqual(
    await readTree(runtimeRoot),
    [...Object.keys(fixture.files), "engine-receipt.json", "package.json", "prebuilds.json"]
      .map((name) => `office-engine/${name}`)
      .sort(comparePaths),
  );
  assert.deepEqual(await stagingDirs(runtimeRoot), [], "no staging directory survives");
  for (const [name, data] of Object.entries(fixture.files)) {
    assert.equal(await fs.readFile(path.join(engineRoot, ...name.split("/")), "utf8"), data, name);
  }
  assert.deepEqual(JSON.parse(await fs.readFile(path.join(engineRoot, RECEIPT_FILE), "utf8")), {
    schemaVersion: 1,
    manifestDigest: fixture.digest,
    platform: `${process.platform}-${process.arch}`,
    package: fixture.artifact.package,
    version: ENGINE_VERSION,
    executableRelPath: fixture.artifact.executable,
    programDirectoryRelPath: fixture.programDirectory,
    verifiedAt: "2026-12-23T00:00:00.000Z",
  });
  if (POSIX) {
    assert.equal(
      (await fs.stat(path.join(engineRoot, ...fixture.artifact.executable.split("/")))).mode &
        0o700,
      0o700,
      "the owner executable bit is preserved",
    );
    assert.equal(
      (await fs.stat(path.join(engineRoot, RECEIPT_FILE))).mode & 0o777,
      0o600,
      "the receipt stays private",
    );
    assert.equal((await fs.stat(engineRoot)).mode & 0o777, 0o700);
    assert.equal((await fs.stat(runtimeRoot)).mode & 0o777, 0o700);
  }

  // The fast path: same manifest, executable and program directory present.
  assert.deepEqual(await ensureOfficeEngine(options), { changed: false, ready: true });
  assert.equal(official.requests.length, 1, "the fast path downloads nothing");
  const reinstall = async () => {
    assert.deepEqual(await ensureOfficeEngine(options), { changed: true });
  };
  // A missing program directory, a missing executable, a symlinked executable,
  // or a receipt for another manifest digest each force a reinstall.
  await fs.rm(path.join(engineRoot, ...fixture.programDirectory.split("/")), {
    recursive: true,
    force: true,
    maxRetries: 5,
    retryDelay: 50,
  });
  await reinstall();
  assert.equal(official.requests.length, 2);
  await fs.rm(path.join(engineRoot, ...fixture.artifact.executable.split("/")), {
    force: true,
    maxRetries: 5,
    retryDelay: 50,
  });
  await reinstall();
  assert.equal(official.requests.length, 3);
  if (POSIX) {
    const executable = path.join(engineRoot, ...fixture.artifact.executable.split("/"));
    await fs.rename(executable, `${executable}.real`);
    await fs.symlink(`${executable}.real`, executable);
    await reinstall();
    assert.equal(official.requests.length, 4);
    assert.equal((await fs.lstat(executable)).isSymbolicLink(), false);
  }
  await fs.rm(path.join(engineRoot, "prebuilds.json"), {
    force: true,
    maxRetries: 5,
    retryDelay: 50,
  });
  await reinstall();
  assert.equal(official.requests.length, POSIX ? 5 : 4);
  await fs.writeFile(
    path.join(engineRoot, RECEIPT_FILE),
    JSON.stringify({
      ...JSON.parse(await fs.readFile(path.join(engineRoot, RECEIPT_FILE), "utf8")),
      manifestDigest: "0".repeat(64),
    }),
  );
  await reinstall();
  assert.equal(official.requests.length, POSIX ? 6 : 5);
  assert.deepEqual(await stagingDirs(runtimeRoot), []);
  // Explicit directory members are accepted beside the regular files.
  const withDirectories = await writeFixture(base, {
    name: "directories.json",
    extraEntries: [
      { name: "package/", type: "5", mode: 0o755 },
      { name: "package/bin/", type: "5", mode: 0o755 },
    ],
  });
  const directoryServer = await bytesServer(t, withDirectories.archive);
  const directoryUrl = directoryServer.url(`/${withDirectories.artifact.archive}`);
  assert.deepEqual(
    await ensureOfficeEngine({
      ...options,
      manifestPath: withDirectories.manifestPath,
      url: directoryUrl,
      mirror: directoryUrl,
    }),
    { changed: true },
  );
  assert.deepEqual(await stagingDirs(runtimeRoot), []);
});

test("a damaged, tampered, or hostile replacement is refused and the previous engine stays", async (t) => {
  const base = await tempDir(t);
  const home = path.join(base, "home");
  const runtimeRoot = path.join(base, "runtime");
  const good = await writeFixture(base, { name: "good.json" });
  const { options } = await loopbackOptions(t, good, runtimeRoot, home);
  assert.deepEqual(await ensureOfficeEngine(options), { changed: true });
  const engineRoot = path.join(runtimeRoot, "office-engine");
  const before = await readTree(engineRoot);
  const receiptBefore = await fs.readFile(path.join(engineRoot, RECEIPT_FILE), "utf8");

  const second = await writeFixture(base, {
    name: "second.json",
    extraFiles: { "program/share/second.txt": "second\n" },
  });
  const tamper = (bytes, offset) => {
    const copy = Buffer.from(bytes);
    copy[offset < 0 ? copy.length + offset : offset] ^= 0x55;
    return copy;
  };
  /** @type {Array<[string, { manifestPath: string, artifact: { archive: string } }, Buffer | null, RegExp]>} */
  const cases = [
    [
      "truncated download",
      second,
      second.archive.subarray(0, second.archive.length - 200),
      /archive size mismatch/,
    ],
    [
      "oversized download",
      second,
      Buffer.concat([second.archive, Buffer.alloc(1024)]),
      /archive is too large/,
    ],
    ["tampered download", second, tamper(second.archive, -300), /Checksum mismatch/],
    [
      "integrity mismatch",
      await writeFixture(base, {
        name: "integrity.json",
        mutateArtifact: { integrity: sri("other") },
      }),
      null,
      /Integrity mismatch/,
    ],
    [
      "hash-consistent garbage",
      await writeFixture(base, {
        name: "garbage.json",
        archive: Buffer.from("not a gzip tarball"),
      }),
      null,
      /office engine archive step failed/,
    ],
    [
      "path traversal",
      await writeFixture(base, {
        name: "traversal.json",
        archive: tarGz([{ name: "../evil", data: "x" }]),
      }),
      null,
      /Invalid office engine archive member: \.\.\/evil/,
    ],
    [
      "absolute member",
      await writeFixture(base, {
        name: "absolute.json",
        archive: tarGz([{ name: "/etc/passwd", data: "x" }]),
      }),
      null,
      /Invalid office engine archive member: \/etc\/passwd/,
    ],
    [
      "backslash member",
      await writeFixture(base, {
        name: "backslash.json",
        archive: tarGz([{ name: "package/..\\evil", data: "x" }]),
      }),
      null,
      /Invalid office engine archive member/,
    ],
    [
      "foreign top level",
      await writeFixture(base, {
        name: "foreign.json",
        archive: tarGz([
          { name: "evil.txt", data: "x" },
          { name: "package/prebuilds.json", data: "{}" },
        ]),
      }),
      null,
      /Unexpected office engine archive top-level member/,
    ],
    [
      "symlink member",
      await writeFixture(base, {
        name: "symlink.json",
        archive: tarGz([{ name: "package/bin/link", type: "2", linkname: "/etc" }]),
      }),
      null,
      /Unsupported office engine archive member type: package\/bin\/link/,
    ],
    [
      "hardlink member",
      await writeFixture(base, {
        name: "hardlink.json",
        archive: tarGz([{ name: "package/bin/link", type: "1", linkname: "/etc/passwd" }]),
      }),
      null,
      /Unsupported office engine archive member type/,
    ],
    [
      "duplicate member",
      await writeFixture(base, {
        name: "duplicate.json",
        archive: tarGz([
          { name: "package/a", data: "1" },
          { name: "package/a", data: "2" },
        ]),
      }),
      null,
      /Duplicate office engine archive member/,
    ],
    [
      "empty archive",
      await writeFixture(base, { name: "empty.json", archive: tarGz([]) }),
      null,
      /archive is empty/,
    ],
    [
      "unlisted package member",
      await writeFixture(base, {
        name: "unlisted.json",
        extraEntries: [{ name: "package/extra.bin", data: "x" }],
      }),
      null,
      /Unexpected office engine package member: extra\.bin/,
    ],
    [
      "missing prebuilds",
      await writeFixture(base, {
        name: "noprebuilds.json",
        archive: tarGz([{ name: "package/package.json", data: "{}" }]),
      }),
      null,
      /Invalid office engine prebuilds manifest/,
    ],
    [
      "prebuilds with an unknown schema",
      await writeFixture(base, {
        name: "schema.json",
        archive: tarGz([{ name: "package/prebuilds.json", data: '{"schemaVersion":2}' }]),
      }),
      null,
      /Invalid office engine prebuilds manifest/,
    ],
    [
      "stale prebuilds digest",
      await writeFixture(base, {
        name: "stale.json",
        mutatePrebuilds: (p) => {
          p.files["program/LICENSE"] = sha256("tampered\n");
        },
      }),
      null,
      /Checksum mismatch for office engine file: program\/LICENSE/,
    ],
    [
      "prebuilds platform",
      await writeFixture(base, {
        name: "platform.json",
        mutatePrebuilds: (p) => {
          p.platform = p.platform === "linux-arm64-glibc" ? "linux-x64-glibc" : "linux-arm64-glibc";
        },
      }),
      null,
      /prebuild platform mismatch/,
    ],
    [
      "prebuilds version",
      await writeFixture(base, {
        name: "version.json",
        mutatePrebuilds: (p) => {
          p.version = "0.2.3";
        },
      }),
      null,
      /prebuild version mismatch/,
    ],
    [
      "prebuilds status",
      await writeFixture(base, {
        name: "status.json",
        mutatePrebuilds: (p) => {
          p.status = "pending";
        },
      }),
      null,
      /prebuild is not built/,
    ],
    [
      "prebuilds executable",
      await writeFixture(base, {
        name: "executable.json",
        mutatePrebuilds: (p) => {
          p.engine.executable = "bin/other";
        },
      }),
      null,
      /Invalid office engine prebuild engine/,
    ],
    [
      "prebuilds kind",
      await writeFixture(base, {
        name: "kind.json",
        mutatePrebuilds: (p) => {
          p.engine.kind = "wasm";
        },
      }),
      null,
      /Invalid office engine prebuild engine/,
    ],
    [
      "prebuilds program directory",
      await writeFixture(base, {
        name: "program.json",
        mutatePrebuilds: (p) => {
          p.engine.programDirectory = "program/nowhere";
        },
      }),
      null,
      /office engine program directory is missing/,
    ],
    [
      "prebuilds escaping file",
      await writeFixture(base, {
        name: "escape.json",
        mutatePrebuilds: (p) => {
          p.files["../escape"] = "0".repeat(64);
        },
      }),
      null,
      /Invalid office engine prebuilds file/,
    ],
    [
      "prebuilds lists an absent member",
      await writeFixture(base, {
        name: "absent.json",
        mutatePrebuilds: (p) => {
          p.files["program/absent.txt"] = "0".repeat(64);
        },
      }),
      null,
      /Missing office engine package member: program\/absent\.txt/,
    ],
    [
      "archive omits the executable",
      await writeFixture(base, { name: "noexecutable.json", omit: [second.artifact.executable] }),
      null,
      /Missing office engine package member: bin\/dsoffice/,
    ],
  ];
  if (POSIX) {
    if (process.getuid?.() !== 0) {
      cases.push([
        "untraversable directory member",
        await writeFixture(base, {
          name: "closed-directory.json",
          // Emit the directory member before its children: bsdtar (macOS)
          // without `-p` skips lowering permissions on a directory that an
          // earlier file entry already created implicitly.
          leadingEntries: [{ name: "package/bin/", type: "5", mode: 0o644 }],
        }),
        null,
        /EACCES|permission denied/i,
      ]);
    }
    cases.push([
      "executable without the bit",
      await writeFixture(base, {
        name: "nobit.json",
        modes: { [second.artifact.executable]: 0o644 },
      }),
      null,
      /executable is not executable/,
    ]);
  }

  for (const [label, candidate, served, pattern] of cases) {
    const server = await bytesServer(t, served ?? candidate.archive);
    const url = server.url(`/${candidate.artifact.archive}`);
    await assert.rejects(
      ensureOfficeEngine({ ...options, manifestPath: candidate.manifestPath, url, mirror: url }),
      pattern,
      label,
    );
    assert.deepEqual(await readTree(engineRoot), before, `${label}: the previous engine stays`);
    assert.equal(
      await fs.readFile(path.join(engineRoot, RECEIPT_FILE), "utf8"),
      receiptBefore,
      label,
    );
    assert.deepEqual(await stagingDirs(runtimeRoot), [], `${label}: staging is cleaned`);
  }
});

test("a transport failure retries once with the other source, and an integrity verdict is final", async (t) => {
  const base = await tempDir(t);
  const home = path.join(base, "home");
  const fixture = await writeFixture(base);
  const pathname = `/${fixture.artifact.archive}`;
  const logs = [];
  const failing = await failingServer(t, 503);
  const mirror = await bytesServer(t, fixture.archive);
  assert.deepEqual(
    await ensureOfficeEngine({
      ...baseOptions(fixture, path.join(base, "runtime"), home),
      url: failing.url(pathname),
      mirror: mirror.url(pathname),
      log: (...args) => logs.push(args.join(" ")),
    }),
    { changed: true },
  );
  assert.deepEqual(failing.requests, [pathname]);
  assert.deepEqual(mirror.requests, [pathname]);
  assert.match(
    logs.at(-1),
    /office engine: the official download failed \(HTTP 503\); retrying with the mirror source/,
  );

  // An integrity failure never spends a second download.
  const second = await writeFixture(base, {
    name: "second.json",
    extraFiles: { "program/share/second.txt": "2" },
  });
  const truncated = await bytesServer(t, second.archive.subarray(0, second.archive.length - 100));
  const untouched = await bytesServer(t, second.archive);
  const secondRoot = path.join(base, "runtime-2");
  await assert.rejects(
    ensureOfficeEngine({
      ...baseOptions(second, secondRoot, home),
      url: truncated.url(pathname),
      mirror: untouched.url(pathname),
    }),
    /archive size mismatch/,
  );
  assert.deepEqual(untouched.requests, []);
  assert.deepEqual(await fs.readdir(secondRoot), []);

  // Both sources failing reports the last transport failure.
  await assert.rejects(
    ensureOfficeEngine({
      ...baseOptions(fixture, path.join(base, "runtime-3"), home),
      url: failing.url(pathname),
      mirror: failing.url(pathname),
    }),
    /Office engine download failed: HTTP 503/,
  );
  assert.deepEqual(await fs.readdir(path.join(base, "runtime-3")), []);
});

test("a Chinese locale or time zone leads with the domestic mirror, and the env override wins", async (t) => {
  const base = await tempDir(t);
  const home = path.join(base, "home");
  const cases = [
    { locale: "zh-CN" },
    { timeZone: "Asia/Shanghai" },
    { env: { HOME: home, LANG: "zh_CN.UTF-8" } },
    { env: { HOME: home, [MIRROR_ENV]: "https://registry.example" } },
  ];
  for (const [index, extra] of cases.entries()) {
    const fixture = await writeFixture(base, {
      name: `mirror-${index}.json`,
      extraFiles: { [`program/share/case-${index}.txt`]: String(index) },
    });
    const pathname = `/${fixture.artifact.archive}`;
    const official = await bytesServer(t, fixture.archive);
    const mirror = await bytesServer(t, fixture.archive);
    const options = {
      ...baseOptions(fixture, path.join(base, `runtime-${index}`), home),
      ...extra,
    };
    options.url = official.url(pathname);
    options.mirror = mirror.url(pathname);
    assert.deepEqual(await ensureOfficeEngine(options), { changed: true }, JSON.stringify(extra));
    assert.deepEqual(mirror.requests, [pathname], JSON.stringify(extra));
    assert.deepEqual(official.requests, [], JSON.stringify(extra));
  }
  // The same URL for both sources is one attempt.
  const fixture = await writeFixture(base, { name: "same.json" });
  const failing = await failingServer(t, 500);
  const url = failing.url(`/${fixture.artifact.archive}`);
  await assert.rejects(
    ensureOfficeEngine({
      ...baseOptions(fixture, path.join(base, "runtime-same"), home),
      url,
      mirror: url,
    }),
    /Office engine download failed: HTTP 500/,
  );
  assert.deepEqual(failing.requests, [`/${fixture.artifact.archive}`]);
});

test("a stalled download is a transport failure that moves to the other source", async (t) => {
  const base = await tempDir(t);
  const home = path.join(base, "home");
  const runtimeRoot = path.join(base, "runtime");
  const fixture = await writeFixture(base);
  const pathname = `/${fixture.artifact.archive}`;
  const logs = [];
  const stalled = await stalledServer(t, fixture.archive);
  const mirror = await bytesServer(t, fixture.archive);
  assert.deepEqual(
    await ensureOfficeEngine({
      ...baseOptions(fixture, runtimeRoot, home),
      url: stalled.url(pathname),
      mirror: mirror.url(pathname),
      // Generous enough that the healthy loopback fallback never hits the
      // stall watchdog under parallel test load while still tripping quickly
      // on the permanently stalled primary source.
      stallTimeoutMs: 500,
      log: (...args) => logs.push(args.join(" ")),
    }),
    { changed: true },
  );
  assert.deepEqual(stalled.requests, [pathname]);
  assert.deepEqual(mirror.requests, [pathname]);
  assert.match(
    logs.at(-1),
    /the official download failed \(timed out\); retrying with the mirror source/,
  );
  assert.deepEqual(await stagingDirs(runtimeRoot), []);
});

test("cancelling mid-download aborts without a fallback and leaves no staging behind", async (t) => {
  const base = await tempDir(t);
  const home = path.join(base, "home");
  const runtimeRoot = path.join(base, "runtime");
  const fixture = await writeFixture(base);
  const pathname = `/${fixture.artifact.archive}`;
  const abort = new AbortController();
  const stalled = await stalledServer(t, fixture.archive);
  const mirror = await bytesServer(t, fixture.archive);
  await assert.rejects(
    ensureOfficeEngine({
      ...baseOptions(fixture, runtimeRoot, home),
      url: stalled.url(pathname),
      mirror: mirror.url(pathname),
      signal: abort.signal,
      fetch: async (input, init) => {
        const response = await globalThis.fetch(input, init);
        // Abort after response headers arrive so `downloadArchive` cancels
        // while streaming through `pipeline` and must still surface AbortError.
        abort.abort();
        return response;
      },
    }),
    { name: "AbortError" },
  );
  assert.deepEqual(mirror.requests, [], "a cancellation is not a transport failure");
  assert.deepEqual(await fs.readdir(runtimeRoot), []);
  await assert.rejects(
    ensureOfficeEngine({
      ...baseOptions(fixture, path.join(base, "elsewhere"), home),
      signal: abort.signal,
    }),
    /office engine install was cancelled/,
  );
  assert.equal(fsSync.existsSync(path.join(base, "elsewhere")), false);
});

test("NEHA_OFFICE_RUNTIME=0 and unsupported hosts skip without touching disk", async (t) => {
  const base = await tempDir(t);
  const runtimeRoot = path.join(base, "runtime");
  const missingManifest = path.join(base, "missing.json");
  for (const options of [
    { platform: "freebsd", arch: "x64", env: { HOME: base } },
    { platform: "linux", arch: "x64", env: { HOME: base, NEHA_OFFICE_RUNTIME: " 0 " } },
  ]) {
    assert.deepEqual(
      await ensureOfficeEngine({ manifestPath: missingManifest, runtimeRoot, ...options }),
      { changed: false, skipped: true },
    );
  }
  assert.equal(fsSync.existsSync(runtimeRoot), false);
  await assert.rejects(
    ensureOfficeEngine({ manifestPath: missingManifest, runtimeRoot, home: base, env: {} }),
    /ENOENT/,
  );
  assert.equal(fsSync.existsSync(runtimeRoot), false);
});

test("the engine root must be a real directory outside Neha's hidden and user-data directories", async (t) => {
  const base = await tempDir(t);
  const home = path.join(base, "home");
  await fs.mkdir(home);
  const fixture = await writeFixture(base);
  const { options } = await loopbackOptions(t, fixture, path.join(base, "runtime"), home);
  const attempts = [
    [
      "NEHA_HOME",
      {
        runtimeRoot: path.join(base, "neha-home", "runtime"),
        env: { HOME: home, NEHA_HOME: path.join(base, "neha-home") },
      },
      /must stay outside Neha's hidden and user-data directories/,
    ],
    [
      "NEHA_COMPUTER_HOME",
      {
        runtimeRoot: path.join(base, "computer"),
        env: { HOME: home, NEHA_COMPUTER_HOME: path.join(base, "computer") },
      },
      /must stay outside/,
    ],
    [
      "NEHA_HOME above the root",
      {
        runtimeRoot: path.join(base, "neha-home", "x", "runtime"),
        env: { HOME: home, NEHA_HOME: path.join(base, "neha-home", "x") },
      },
      /must stay outside/,
    ],
    [
      "XDG config",
      {
        runtimeRoot: path.join(base, "config", "neha", "runtime"),
        platform: "linux",
        arch: "x64",
        env: { HOME: home, XDG_CONFIG_HOME: path.join(base, "config") },
      },
      /must stay outside/,
    ],
    [
      "macOS userData",
      {
        runtimeRoot: path.join(home, "Library", "Application Support", "Neha", "runtime"),
        platform: "darwin",
        arch: "arm64",
        env: { HOME: home },
      },
      /must stay outside/,
    ],
    [
      "Windows userData",
      {
        runtimeRoot: path.join(home, "AppData", "Roaming", "Neha Dev", "runtime"),
        platform: "win32",
        arch: "x64",
        env: { HOME: home },
      },
      /must stay outside/,
    ],
  ];
  if (POSIX) {
    // `linked/runtime` on the home path and `outside/linked` both resolve
    // through a symlink; neither may become the engine root.
    const real = path.join(base, "real");
    await fs.mkdir(real);
    await fs.mkdir(path.join(home, "linked"));
    await fs.symlink(real, path.join(home, "linked", "runtime"));
    await fs.mkdir(path.join(base, "outside"));
    await fs.symlink(real, path.join(base, "outside", "linked"));
    attempts.push(
      [
        "a linked path component",
        { runtimeRoot: path.join(home, "linked", "runtime") },
        /real directory, not a link/,
      ],
      [
        "a linked root outside the home",
        { runtimeRoot: path.join(base, "outside", "linked") },
        /real directories, not links/,
      ],
    );
  }
  for (const [label, attempt, pattern] of attempts) {
    await assert.rejects(ensureOfficeEngine({ ...options, ...attempt }), pattern, label);
  }
  assert.equal(
    fsSync.existsSync(path.join(base, "runtime")),
    false,
    "a refused root is never created",
  );

  // NEHA_OFFICE_RUNTIME_ROOT relocates the whole runtime tree, engine included.
  const relocated = path.join(base, "elsewhere");
  assert.deepEqual(
    await ensureOfficeEngine({
      ...options,
      runtimeRoot: undefined,
      env: { HOME: home, NEHA_OFFICE_RUNTIME_ROOT: relocated },
    }),
    { changed: true },
  );
  assert.ok(fsSync.existsSync(path.join(relocated, "office-engine", RECEIPT_FILE)));
  // A live engine that is a file rather than a directory is refused.
  await fs.rm(path.join(relocated, "office-engine"), {
    recursive: true,
    force: true,
    maxRetries: 5,
    retryDelay: 50,
  });
  await fs.writeFile(path.join(relocated, "office-engine"), "not a directory");
  await assert.rejects(
    ensureOfficeEngine({
      ...options,
      runtimeRoot: undefined,
      env: { HOME: home, NEHA_OFFICE_RUNTIME_ROOT: relocated },
    }),
    /real directories?, not links?/,
  );
  assert.equal(await fs.readFile(path.join(relocated, "office-engine"), "utf8"), "not a directory");
});

test("a failed publish restores the previous engine, and a failed rollback keeps staging", async (t) => {
  const base = await tempDir(t);
  const home = path.join(base, "home");
  const runtimeRoot = path.join(base, "runtime");
  const engineRoot = path.join(runtimeRoot, "office-engine");
  const first = await writeFixture(base, { name: "first.json" });
  assert.deepEqual(
    await ensureOfficeEngine(await singleSource(t, first, baseOptions(first, runtimeRoot, home))),
    {
      changed: true,
    },
  );
  const receipt = () => fs.readFile(path.join(engineRoot, RECEIPT_FILE), "utf8");
  const firstReceipt = await receipt();

  // Windows scanners can refuse a rename twice; the publish waits them out.
  const second = await writeFixture(base, {
    name: "second.json",
    extraFiles: { "program/share/second.txt": "second\n" },
  });
  let eperm = 2;
  assert.deepEqual(
    await ensureOfficeEngine({
      ...(await singleSource(t, second, baseOptions(second, runtimeRoot, home))),
      rename: async (from, to) => {
        if (to === engineRoot && !from.endsWith("previous") && eperm > 0) {
          eperm -= 1;
          throw Object.assign(new Error("scanner"), { code: "EPERM" });
        }
        return fs.rename(from, to);
      },
    }),
    { changed: true },
  );
  assert.equal(eperm, 0);
  const secondReceipt = await receipt();
  assert.notEqual(secondReceipt, firstReceipt);
  assert.ok(fsSync.existsSync(path.join(engineRoot, "program/share/second.txt")));

  // A failed publish restores the previous engine and reports the failure.
  const third = await writeFixture(base, {
    name: "third.json",
    extraFiles: { "program/share/third.txt": "third\n" },
  });
  const thirdOptions = await singleSource(t, third, baseOptions(third, runtimeRoot, home));
  await assert.rejects(
    ensureOfficeEngine({
      ...thirdOptions,
      rename: async (from, to) => {
        if (to === engineRoot && !from.endsWith("previous")) {
          throw Object.assign(new Error("locked"), { code: "EACCES" });
        }
        return fs.rename(from, to);
      },
    }),
    /locked/,
  );
  assert.equal(await receipt(), secondReceipt);
  assert.ok(!fsSync.existsSync(path.join(engineRoot, "program/share/third.txt")));
  assert.deepEqual(await stagingDirs(runtimeRoot), []);

  // When even the rollback fails, the staging directory keeps the previous
  // engine for recovery and the log says so.
  const logs = [];
  await assert.rejects(
    ensureOfficeEngine({
      ...thirdOptions,
      log: (...args) => logs.push(args.join(" ")),
      rename: async (from, to) => {
        if (from.endsWith("previous")) throw Object.assign(new Error("rollback"), { code: "EIO" });
        if (to === engineRoot) throw Object.assign(new Error("locked"), { code: "EACCES" });
        return fs.rename(from, to);
      },
    }),
    /locked/,
  );
  const kept = await stagingDirs(runtimeRoot);
  assert.equal(kept.length, 1);
  assert.equal(
    await fs.readFile(path.join(runtimeRoot, kept[0], "previous", RECEIPT_FILE), "utf8"),
    secondReceipt,
  );
  assert.ok(logs.includes("could not restore the previous office engine: rollback"));
  assert.ok(logs.some((line) => /^office engine staging kept for recovery: /.test(line)));
  assert.equal(fsSync.existsSync(engineRoot), false);
});

test("the engine scheduler shares the runtime's chain, restarts only live daemons on change, and logs failures", async () => {
  const service = serviceContext();
  const env = { NEHA_OFFICE_RUNTIME: "1", HOME: "/home/test" };
  const calls = [];
  const resolvers = [];
  const hanging = (label) => (options) => {
    calls.push({ label, options });
    return new Promise((resolve) => resolvers.push(resolve));
  };
  const runtime = createComputer.createOfficeRuntimeScheduler({
    ctx: service.ctx,
    app: { isPackaged: false },
    path,
    process: { env },
    ensure: hanging("runtime"),
    manifest: "manifest-v1.json",
  });
  const engine = createComputer.createOfficeEngineScheduler({
    ctx: service.ctx,
    app: { isPackaged: false },
    path,
    process: { env },
    ensure: hanging("engine"),
    manifest: MANIFEST,
  });
  runtime.schedule();
  engine.schedule();
  assert.equal(service.ctx.officeTasksRunning, 2);
  assert.equal(service.marked(), 2);
  await flush();
  assert.deepEqual(
    calls.map((call) => call.label),
    ["runtime"],
    "the engine waits for the runtime",
  );
  resolvers[0]({ changed: true });
  await flush();
  await flush();
  assert.deepEqual(
    calls.map((call) => call.label),
    ["runtime", "engine"],
  );
  const call = calls[1].options;
  assert.equal(call.manifestPath, path.join(REPO, "eng", "office-engine", MANIFEST));
  assert.equal(call.env, env);
  assert.equal(call.locale, "en-US");
  assert.equal(call.timeZone, "UTC");
  assert.equal(call.signal.aborted, false);
  assert.equal(typeof call.log, "function");
  assert.deepEqual(
    service.restarts,
    [service.live],
    "the runtime's change restarted the live daemon once",
  );
  resolvers[1]({ changed: true });
  await service.ctx.officeTask;
  assert.deepEqual(service.restarts, [service.live, service.live]);
  assert.deepEqual(service.restartOptions, [{ deferIfBusy: true }, { deferIfBusy: true }]);
  assert.equal(service.ctx.officeTasksRunning, 0);

  // Packaged builds read the engine manifest from its own resource directory.
  const packaged = createComputer.createOfficeEngineScheduler({
    ctx: service.ctx,
    app: { isPackaged: true },
    path,
    process: { env, resourcesPath: "/res" },
    ensure: async (options) => {
      calls.push({ label: "packaged", options });
      return { changed: false, ready: true };
    },
    manifest: MANIFEST,
  });
  packaged.schedule();
  await service.ctx.officeTask;
  assert.equal(calls.at(-1).options.manifestPath, path.join("/res", "office-engine", MANIFEST));
  assert.deepEqual(
    service.restarts,
    [service.live, service.live],
    "an unchanged engine restarts nothing",
  );

  // A rejection degrades with one clean log line.
  const failing = createComputer.createOfficeEngineScheduler({
    ctx: service.ctx,
    app: { isPackaged: false },
    path,
    process: { env },
    ensure: async () => {
      throw new Error("Checksum mismatch for libreoffice-kit-linux-x64-glibc-0.2.4.tgz");
    },
    manifest: MANIFEST,
  });
  failing.schedule();
  await service.ctx.officeTask;
  assert.match(
    service.logs.at(-1),
    /could not prepare the managed office engine: Checksum mismatch for libreoffice-kit-linux-x64-glibc-0\.2\.4\.tgz/,
  );
  assert.equal(service.ctx.officeTasksRunning, 0);
});

test("the engine scheduler cancels with a fresh signal and skips while quitting", async () => {
  const service = serviceContext();
  const signals = [];
  const resolvers = [];
  const scheduler = createComputer.createOfficeEngineScheduler({
    ctx: service.ctx,
    app: { isPackaged: false },
    path,
    process: { env: {} },
    ensure: (options) =>
      new Promise((resolve, reject) => {
        signals.push(options.signal);
        resolvers.push(resolve);
        options.signal.addEventListener("abort", () => reject(new Error("aborted")), {
          once: true,
        });
      }),
    manifest: MANIFEST,
  });
  scheduler.schedule();
  scheduler.schedule();
  await flush();
  assert.equal(signals.length, 1, "the second install waits for the first");
  scheduler.cancel();
  await service.ctx.officeTask;
  assert.equal(signals[0].aborted, true);
  assert.equal(service.ctx.officeTasksRunning, 0);
  assert.equal(service.logs.length, 0, "a cancellation is not logged as a failure");
  // A task queued before the cancel never runs; a later one gets a fresh signal.
  scheduler.schedule();
  scheduler.cancel();
  scheduler.schedule();
  await flush();
  await flush();
  assert.equal(signals.length, 2, "the task queued before the cancel was skipped");
  assert.equal(signals[1].aborted, false);
  resolvers[1]({ changed: false });
  await service.ctx.officeTask;
  assert.equal(service.ctx.officeTasksRunning, 0);
  service.ctx.quitting = true;
  scheduler.schedule();
  assert.equal(service.ctx.officeTasksRunning, 0);
  assert.equal(signals.length, 2);
});

test("createComputer schedules the engine after the runtime and works without an engine installer", async (t) => {
  const base = await tempDir(t);
  await installVerifiedDrivers(base);
  const controller = {
    key: "local",
    home: base,
    configFile: path.join(base, "computer", "computer.json"),
    workspace: path.join(base, "workspace"),
    daemon: { exitCode: null, signalCode: null },
    driverState: undefined,
    generation: 0,
  };
  const calls = [];
  const restarts = [];
  const logs = [];
  const ctx = {
    REPO_ROOT: REPO,
    quitting: false,
    computerControllers: new Map([[controller.key, controller]]),
    computerHome: () => path.join(base, "computer"),
    driverTask: Promise.resolve(),
    driverTasksRunning: 0,
    officeTask: Promise.resolve(),
    officeTasksRunning: 0,
    installMenu: () => {},
    markLocalServiceStarted: () => {},
    log: (...args) => logs.push(args.map(String).join(" ")),
    controllerDaemonLive: (candidate) =>
      Boolean(candidate.daemon && candidate.daemon.exitCode === null),
    restartControllerDaemon: (candidate, options) => restarts.push([candidate, options]),
    systemLocale: () => "en-US",
    preferencesView: () => ({ systemTimeZone: "UTC" }),
  };
  const env = { HOME: base, NEHA_OFFICE_RUNTIME: "1" };
  const lib = {
    MANIFEST: "checksums-v1.4.0.txt",
    OFFICE_RUNTIME_MANIFEST: "manifest-v1.json",
    ensureAgentDesktop: async () => false,
    ensureOfficeRuntime: async (options) => {
      calls.push(["runtime", options]);
      return { changed: true };
    },
    ensureOfficeEngine: async (options) => {
      calls.push(["engine", options]);
      return { changed: false, ready: true };
    },
    path,
    process: { env },
  };
  const computer = createComputer({ ctx, electron: { app: { isPackaged: false } }, lib });
  assert.equal(typeof computer.cancelOfficeRuntime, "function");
  computer.installDriver(controller);
  await ctx.driverTask;
  await flush();
  await ctx.officeTask;
  assert.deepEqual(
    calls.map(([label, options]) => [label, options.manifestPath, options.env]),
    [
      ["runtime", path.join(REPO, "eng", "office-runtime", "manifest-v1.json"), env],
      ["engine", path.join(REPO, "eng", "office-engine", MANIFEST), env],
    ],
  );
  assert.deepEqual(
    restarts,
    [[controller, { deferIfBusy: true }]],
    "only the runtime's change restarted the daemon",
  );
  assert.equal(ctx.officeTasksRunning, 0);
  assert.deepEqual(logs, []);

  // Without an injected installer nothing is scheduled for the engine, and
  // cancelling the runtime install leaves the shell usable.
  const plain = createComputer({
    ctx,
    electron: { app: { isPackaged: false } },
    lib: { ...lib, ensureOfficeEngine: undefined },
  });
  const before = calls.length;
  plain.installDriver(controller);
  await ctx.driverTask;
  await flush();
  await ctx.officeTask;
  assert.equal(calls.length, before + 1);
  assert.equal(calls.at(-1)[0], "runtime");
  plain.cancelOfficeRuntime();
  assert.equal(ctx.officeTasksRunning, 0);
});

test("main.js injects the engine installer beside the runtime's on the same switch", async (t) => {
  const calls = [];
  const main = loadMain(t, {
    allowDriverInstall: true,
    modules: {
      "./office-runtime": {
        MANIFEST: "manifest-v1.json",
        ensureOfficeRuntime: async (options) => {
          calls.push(["runtime", options]);
          return { changed: false };
        },
      },
      "./office-engine": {
        MANIFEST,
        ensureOfficeEngine: async (options) => {
          calls.push(["engine", options]);
          return { changed: false };
        },
      },
      "./agent-desktop": {
        MANIFEST: "checksums-v1.4.0.txt",
        ensureAgentDesktop: async () => false,
      },
    },
  });
  await installVerifiedDrivers(main.home);
  vm.runInContext(`installDriver(computerController("local"))`, main.context);
  await vm.runInContext("driverTask", main.context);
  await vm.runInContext("officeTask", main.context);
  assert.deepEqual(
    calls.map(([label, options]) => [label, options.manifestPath, options.env.NEHA_OFFICE_RUNTIME]),
    [
      ["runtime", path.join(REPO, "eng", "office-runtime", "manifest-v1.json"), "0"],
      ["engine", path.join(REPO, "eng", "office-engine", MANIFEST), "0"],
    ],
  );
  assert.equal(typeof vm.runInContext("cancelOfficeRuntime", main.context), "function");
});
