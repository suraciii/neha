// The Local Space's desktop-hosted sign-in: the OS-derived owner identity, the
// one-time Setup exchange, the one-use desktop Session ticket, the browser
// handoff, and the guarded 401 recovery.
const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { PassThrough } = require("node:stream");
const { test } = require("node:test");
const vm = require("node:vm");

const {
  desktopOwnerIdentity,
  parseSessionCookie,
  setupTokenFromUrl,
} = require("../src/local-space");
const { emptyModel, withLocal } = require("../src/selection");
const { fakePid, flush, loadMain: loadMainHarness } = require("./support/main-harness");

const ORIGIN = "http://neha-abc.localhost:7337";
const LOOPBACK = "http://127.0.0.1:7337";
const SETUP_TOKEN = "setup-token-secret";

// The Desktop signs in through `probe.request` (loopback connect, canonical
// Host) rather than Node fetch, because Node cannot resolve `*.localhost` on
// every platform. Tests keep their fetch-shaped responders and route them
// through a probe-shaped adapter.
function probeFromFetch(fetchImpl) {
  const call = async (origin, options = {}) => {
    const response = await fetchImpl(`${origin}${options.path ?? "/"}`, {
      method: options.method ?? "GET",
      headers: options.headers ?? {},
      body: options.body ?? undefined,
    });
    const body = await response.text();
    const setCookie =
      typeof response.headers.getSetCookie === "function"
        ? response.headers.getSetCookie()
        : response.headers.get("set-cookie");
    return {
      status: response.status,
      body,
      headers: setCookie === null ? {} : { "set-cookie": setCookie },
    };
  };
  return {
    request: call,
    send: async (origin, options) => ({ status: (await call(origin, options)).status }),
    probe: async (origin, timeout) => (await call(origin, { timeout })).status,
  };
}

function loadMain(t, options = {}) {
  const modules = { ...(options.modules ?? {}) };
  if (typeof options.fetch === "function" && modules["./probe"] === undefined) {
    modules["./probe"] = probeFromFetch(options.fetch);
  }
  const main = loadMainHarness(t, { ...options, modules });
  // These tests own the Local Space child, not its Computer watcher.
  vm.runInContext("resumeLocalComputer = () => {};", main.context);
  return main;
}

function setModel(main, model) {
  main.context.__model = model;
  vm.runInContext("model = __model;", main.context);
}

function installWindow(main) {
  vm.runInContext(
    `
      mainWindow = {
        isDestroyed: () => false,
        isMinimized: () => false,
        show: () => {},
        focus: () => {},
        setTitle: () => {},
        contentView: { addChildView: () => {}, removeChildView: () => {} },
        getContentSize: () => [1200, 800],
      };
    `,
    main.context,
  );
}

function fakePage(loads) {
  const page = new EventEmitter();
  page.destroyed = false;
  page.url = "";
  page.loads = loads;
  page.reloads = 0;
  page.isDestroyed = () => page.destroyed;
  page.getURL = () => page.url;
  page.setWindowOpenHandler = () => {};
  page.loadURL = async (url) => {
    page.url = url;
    loads.push(url);
  };
  page.reload = async () => {
    page.reloads += 1;
  };
  page.send = () => {};
  page.focus = () => {};
  page.close = () => {
    page.destroyed = true;
  };
  return page;
}

function installViews(main, loads) {
  main.context.__loads = loads;
  main.context.__makePage = () => fakePage(loads);
  vm.runInContext(
    "createView = () => ({ setBounds: () => {}, webContents: __makePage() });",
    main.context,
  );
}

function jsonResponse(body, { status = 200, headers = {} } = {}) {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json", ...headers },
  });
}

function hostCookieHeader(value, maxAge = 3600) {
  return `neha_host=${value}; Path=/; HttpOnly; SameSite=Strict; Max-Age=${maxAge}`;
}

function ticketFile(main, ticket, { origin = ORIGIN, url = origin } = {}) {
  const file = vm.runInContext(
    `desktopSessionTicketFileFor(${JSON.stringify(origin)})`,
    main.context,
  );
  assert.equal(typeof file, "string");
  assert.equal(
    path.relative(main.home, file).startsWith(".."),
    false,
    "the ticket lives under the test config directory",
  );
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, JSON.stringify({ ticket, url }), { mode: 0o600 });
  return file;
}

function stubLocalStart(main, { setup = null } = {}) {
  main.context.__started = { setup };
  vm.runInContext(
    `
      startSpace = async () => ({
        child: { pid: 1 },
        listening: ${JSON.stringify(LOOPBACK)},
        setup: __started.setup,
        browser: null,
      });
      discoverOrigin = async () => ${JSON.stringify(ORIGIN)};
    `,
    main.context,
  );
}

function fakeSpaceChild(pid) {
  fakePid(pid);
  const child = new EventEmitter();
  child.pid = pid;
  child.exitCode = null;
  child.signalCode = null;
  child.killed = false;
  child.stdout = new PassThrough();
  child.stderr = new PassThrough();
  child.kill = () => {
    child.killed = true;
    child.exitCode = 0;
    setImmediate(() => child.emit("close", 0, null));
  };
  return child;
}

async function until(check, message, timeoutMs = 5_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (check()) return;
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
  throw new Error(message);
}

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function stopLocalSpace(t, main) {
  t.after(async () => {
    try {
      await vm.runInContext("stopSpace()", main.context);
    } catch {}
  });
}

test("only the Local Space child receives the desktop auth flag", (t) => {
  const main = loadMain(t);
  vm.runInContext('process.env.NEHA_DESKTOP_LOCAL_AUTH = "stale";', main.context);
  assert.equal(vm.runInContext("spaceEnv().NEHA_DESKTOP_LOCAL_AUTH", main.context), "1");
  assert.equal(
    Object.prototype.hasOwnProperty.call(
      vm.runInContext("computerEnv()", main.context),
      "NEHA_DESKTOP_LOCAL_AUTH",
    ),
    false,
    "the Computer daemon never inherits the desktop auth flag",
  );
});

test("desktopOwnerIdentity cleans the OS username and derives a display name", () => {
  assert.deepEqual(desktopOwnerIdentity({ username: "ada" }), {
    username: "ada",
    displayName: "ada",
  });
  assert.deepEqual(
    desktopOwnerIdentity({ username: "  ada \t lovelace \n", fullName: "  Ada  Lovelace " }),
    { username: "ada lovelace", displayName: "Ada Lovelace" },
  );
  assert.deepEqual(desktopOwnerIdentity({ username: "ada\u0000\u0007lovelace" }), {
    username: "ada lovelace",
    displayName: "ada lovelace",
  });
  assert.deepEqual(desktopOwnerIdentity({ username: "ada", gecos: "Ada Lovelace,,," }), {
    username: "ada",
    displayName: "Ada Lovelace",
  });
  const long = "a".repeat(80);
  assert.deepEqual(desktopOwnerIdentity({ username: long, fullName: "b".repeat(80) }), {
    username: "a".repeat(64),
    displayName: "b".repeat(64),
  });
  assert.deepEqual(desktopOwnerIdentity({ username: " \u0001 ", fullName: "   " }), {
    username: "owner",
    displayName: "owner",
  });
  assert.deepEqual(desktopOwnerIdentity(undefined), {
    username: "owner",
    displayName: "owner",
  });
});

test("parseSessionCookie reads the host cookie name, value, and attributes", () => {
  assert.deepEqual(
    parseSessionCookie("neha_host=session-abc==; Path=/; HttpOnly; SameSite=Strict; Max-Age=2592000"),
    {
      name: "neha_host",
      value: "session-abc==",
      maxAge: 2592000,
      secure: false,
      httpOnly: true,
      sameSite: "strict",
    },
  );
  assert.deepEqual(
    parseSessionCookie(
      "__Host-neha_host=abc=def; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age=60",
    ),
    {
      name: "__Host-neha_host",
      value: "abc=def",
      maxAge: 60,
      secure: true,
      httpOnly: true,
      sameSite: "strict",
    },
  );
  assert.deepEqual(parseSessionCookie("neha_host=value"), {
    name: "neha_host",
    value: "value",
    maxAge: null,
    secure: false,
    httpOnly: false,
    sameSite: null,
  });
  for (const malformed of ["", "no-equals", "=value", "neha_host=", null, undefined]) {
    assert.equal(parseSessionCookie(malformed), null, String(malformed));
  }
});

test("the Setup link's fragment carries the one-time token", () => {
  assert.equal(setupTokenFromUrl(`${ORIGIN}/setup#one-time`), "one-time");
  assert.equal(setupTokenFromUrl(`${ORIGIN}/setup#a%2Fb%3Dc`), "a/b=c");
  assert.equal(setupTokenFromUrl(`${ORIGIN}/setup`), null);
  assert.equal(setupTokenFromUrl(`${ORIGIN}/setup#`), null);
  assert.equal(setupTokenFromUrl(`${ORIGIN}/`), null);
  assert.equal(setupTokenFromUrl(`${ORIGIN}/setup#%ZZ`), null);
  assert.equal(setupTokenFromUrl(null), null);
});

test("a fresh Local Space start creates the desktop owner and opens the app instead of Setup", async (t) => {
  const child = fakeSpaceChild(9001);
  const spawns = [];
  const requests = [];
  const main = loadMain(t, {
    childProcess: {
      spawn: (command, args, options) => {
        spawns.push({ command, args, options });
        return child;
      },
    },
    fetch: async (url, init = {}) => {
      requests.push({ url: String(url), init });
      if (String(url) === `${LOOPBACK}/`) {
        return new Response(null, { status: 302, headers: { location: `${ORIGIN}/` } });
      }
      if (String(url) === `${ORIGIN}/api/host/setup/desktop`) {
        const headers = new Headers({ "content-type": "application/json" });
        // Another cookie in the same response must not hide the Host Session.
        headers.append("set-cookie", "theme=dark; Path=/; Max-Age=60");
        headers.append("set-cookie", hostCookieHeader("session-token"));
        return new Response(JSON.stringify({ username: "ada", display_name: "Ada" }), {
          status: 200,
          headers,
        });
      }
      return new Response("Not found", { status: 404 });
    },
  });
  installWindow(main);
  const loads = [];
  installViews(main, loads);
  setModel(main, withLocal(emptyModel(), { localComputer: false }));

  const opening = vm.runInContext("openLocalSpace()", main.context);
  await until(() => spawns.length === 1, "the Local Space child spawned");
  child.stdout.write(`Neha is listening on ${LOOPBACK}\n`);
  child.stdout.write(`Setup: ${ORIGIN}/setup#${SETUP_TOKEN}\n`);
  await opening;

  assert.equal(spawns[0].options.env.NEHA_DESKTOP_LOCAL_AUTH, "1");
  assert.equal(
    Object.prototype.hasOwnProperty.call(
      vm.runInContext("computerEnv()", main.context),
      "NEHA_DESKTOP_LOCAL_AUTH",
    ),
    false,
  );

  const setup = requests.find((request) => request.url === `${ORIGIN}/api/host/setup/desktop`);
  assert.ok(setup, "the desktop exchanged the Setup token");
  assert.equal(setup.init.method, "POST");
  const expected = desktopOwnerIdentity(os.userInfo());
  assert.deepEqual(JSON.parse(setup.init.body), {
    token: SETUP_TOKEN,
    username: expected.username,
    display_name: expected.displayName,
  });
  assert.equal(requests.length, 2, "origin discovery and Setup are the only requests");

  assert.equal(main.cookiesSet.length, 1);
  const cookie = main.cookiesSet[0];
  assert.equal(cookie.url, ORIGIN);
  assert.equal(cookie.name, "neha_host");
  assert.equal(cookie.value, "session-token");
  assert.equal(cookie.path, "/");
  assert.equal(cookie.httpOnly, true);
  assert.equal(cookie.secure, false);
  assert.equal(cookie.sameSite, "strict");
  assert.ok(
    cookie.expirationDate > Math.floor(Date.now() / 1000) + 3500,
    "Max-Age becomes an expiration date",
  );

  assert.equal(vm.runInContext("localUrl", main.context), `${ORIGIN}/`);
  assert.deepEqual(loads, [`${ORIGIN}/`], "the Local view opens the app, not /setup");
  const logs = main.logLines.join("\n");
  assert.equal(logs.includes(SETUP_TOKEN), false, "the Setup token never reaches a log");
  assert.equal(logs.includes("session-token"), false, "the session cookie never reaches a log");
  const echoed = main.stdoutWrites.join("");
  assert.equal(echoed.includes(SETUP_TOKEN), false, "the echoed Setup line carries no token");
  assert.ok(echoed.includes("Setup:"));
  assert.ok(echoed.includes("#<redacted>"));
});

test("desktop sign-in uses the probe transport, not Node fetch on a localhost name", async (t) => {
  const requests = [];
  const child = fakeSpaceChild(9010);
  const main = loadMain(t, {
    childProcess: {
      spawn: () => child,
    },
    fetch: async () => {
      throw new Error("Node fetch must not resolve a *.localhost origin");
    },
    modules: {
      "./probe": {
        probe: async () => 0,
        send: async () => ({ status: 0 }),
        request: async (origin, options) => {
          requests.push({ origin, options });
          if (options.path === "/api/host/setup/desktop") {
            return {
              status: 200,
              body: "{}",
              headers: { "set-cookie": [hostCookieHeader("probe-session")] },
            };
          }
          return { status: 404, body: "", headers: {} };
        },
      },
    },
  });
  installWindow(main);
  const loads = [];
  installViews(main, loads);
  setModel(main, withLocal(emptyModel(), { localComputer: false }));
  vm.runInContext(`discoverOrigin = async () => ${JSON.stringify(ORIGIN)};`, main.context);

  const opening = vm.runInContext("openLocalSpace()", main.context);
  child.stdout.write(`Neha is listening on ${LOOPBACK}\n`);
  child.stdout.write(`Setup: ${ORIGIN}/setup#${SETUP_TOKEN}\n`);
  await until(() => requests.length === 1, "the probe exchange");
  await opening;

  assert.equal(requests.length, 1);
  assert.equal(requests[0].origin, ORIGIN);
  assert.equal(requests[0].options.method, "POST");
  assert.equal(requests[0].options.path, "/api/host/setup/desktop");
  assert.deepEqual(JSON.parse(requests[0].options.body).token, SETUP_TOKEN);
  assert.equal(main.cookiesSet[0]?.value, "probe-session");
  assert.deepEqual(loads, [`${ORIGIN}/`]);
});

test("a refused desktop setup keeps the Setup link and sets no cookie", async (t) => {
  const setupUrl = `${ORIGIN}/setup#${SETUP_TOKEN}`;
  const requests = [];
  const main = loadMain(t, {
    fetch: async (url, init = {}) => {
      requests.push({ url: String(url), init });
      return new Response("refused", { status: 409 });
    },
  });
  installWindow(main);
  const loads = [];
  installViews(main, loads);
  stubLocalStart(main, { setup: setupUrl });

  await vm.runInContext("openLocalSpace()", main.context);

  assert.equal(vm.runInContext("localUrl", main.context), setupUrl);
  assert.deepEqual(loads, [setupUrl], "the Setup page stays for a manual finish");
  assert.equal(main.cookiesSet.length, 0);
  assert.equal(requests.length, 1);
  assert.equal(requests[0].url, `${ORIGIN}/api/host/setup/desktop`);
  assert.equal(
    main.logLines.some((line) => /refused the desktop account setup \(409\)/.test(line)),
    true,
  );
  assert.equal(main.logLines.join("\n").includes(SETUP_TOKEN), false);
});

test("an existing Local Space restores its Host Session from the desktop ticket before loading", async (t) => {
  const requests = [];
  const main = loadMain(t, {
    fetch: async (url, init = {}) => {
      requests.push({ url: String(url), init });
      if (String(url) === `${ORIGIN}/api/host/session/desktop`) {
        return jsonResponse(
          { username: "ada" },
          { headers: { "set-cookie": hostCookieHeader("restored-token", 86400) } },
        );
      }
      return new Response("Not found", { status: 404 });
    },
  });
  installWindow(main);
  const loads = [];
  installViews(main, loads);
  stubLocalStart(main);
  ticketFile(main, "ticket-secret");

  await vm.runInContext("openLocalSpace()", main.context);

  assert.equal(requests.length, 1);
  assert.equal(requests[0].url, `${ORIGIN}/api/host/session/desktop`);
  assert.equal(requests[0].init.method, "POST");
  // Probe connects to loopback and never follows redirects for auth calls.
  assert.deepEqual(JSON.parse(requests[0].init.body), { ticket: "ticket-secret" });
  assert.equal(main.cookiesSet.length, 1);
  assert.equal(main.cookiesSet[0].name, "neha_host");
  assert.equal(main.cookiesSet[0].value, "restored-token");
  assert.equal(main.cookiesSet[0].httpOnly, true);
  assert.equal(main.cookiesSet[0].sameSite, "strict");
  assert.equal(vm.runInContext("localUrl", main.context), `${ORIGIN}/`);
  assert.deepEqual(loads, [`${ORIGIN}/`]);
  const logs = main.logLines.join("\n");
  assert.equal(logs.includes("ticket-secret"), false);
  assert.equal(logs.includes("restored-token"), false);
});

test("a missing or refused desktop ticket still loads the normal origin page", async (t) => {
  for (const scenario of ["missing", "refused", "foreign"]) {
    const requests = [];
    const main = loadMain(t, {
      fetch: async (url, init = {}) => {
        requests.push({ url: String(url), init });
        return new Response("unauthorized", { status: 401 });
      },
    });
    installWindow(main);
    const loads = [];
    installViews(main, loads);
    stubLocalStart(main);
    if (scenario === "refused") ticketFile(main, "stale-ticket");
    if (scenario === "foreign") {
      ticketFile(main, "foreign-ticket", { url: "http://neha-other.localhost:7337" });
    }

    await vm.runInContext("openLocalSpace()", main.context);

    assert.deepEqual(loads, [`${ORIGIN}/`], scenario);
    assert.equal(main.cookiesSet.length, 0, scenario);
    assert.equal(requests.length, scenario === "refused" ? 1 : 0, scenario);
    if (scenario === "refused") {
      assert.deepEqual(JSON.parse(requests[0].init.body), { ticket: "stale-ticket" });
      assert.equal(
        main.logLines.some((line) => /refused the desktop session ticket \(401\)/.test(line)),
        true,
      );
    }
    if (scenario === "foreign") {
      assert.equal(
        main.logLines.some((line) => /ticket belongs to another origin/.test(line)),
        true,
        "a ticket naming another origin is refused",
      );
    }
    assert.equal(main.logLines.join("\n").includes("stale-ticket"), false);
    assert.equal(main.logLines.join("\n").includes("foreign-ticket"), false);
  }
});

test("showing a running Local Space restores a missing Host Session before loading", async (t) => {
  const requests = [];
  const main = loadMain(t, {
    fetch: async (url, init = {}) => {
      requests.push({ url: String(url), init });
      if (String(url) === `${ORIGIN}/api/host/session/desktop`) {
        return jsonResponse(
          { username: "ada" },
          { headers: { "set-cookie": hostCookieHeader("show-token") } },
        );
      }
      return new Response("Not found", { status: 404 });
    },
  });
  installWindow(main);
  const loads = [];
  installViews(main, loads);
  ticketFile(main, "show-ticket");
  vm.runInContext(
    `server = { pid: 1 }; localOrigin = ${JSON.stringify(ORIGIN)}; localUrl = ${JSON.stringify(`${ORIGIN}/`)};`,
    main.context,
  );

  await vm.runInContext("openLocalSpace()", main.context);

  assert.equal(requests.length, 1);
  assert.deepEqual(JSON.parse(requests[0].init.body), { ticket: "show-ticket" });
  assert.equal(main.cookiesSet[0].value, "show-token");
  assert.deepEqual(loads, [`${ORIGIN}/`]);
});

test("opening the Local Space in the browser hands a one-use code in the fragment", async (t) => {
  const requests = [];
  const code = "handoff+/=code";
  const main = loadMain(t, {
    cookies: [{ name: "neha_host", value: "session-cookie" }],
    fetch: async (url, init = {}) => {
      requests.push({ url: String(url), init });
      return jsonResponse({ code, expires_in: 60 });
    },
  });
  vm.runInContext(
    `server = { pid: 1 }; localOrigin = ${JSON.stringify(ORIGIN)}; localUrl = ${JSON.stringify(`${ORIGIN}/`)};`,
    main.context,
  );

  const result = await vm.runInContext("openLocalSpaceInBrowser()", main.context);

  assert.deepEqual(JSON.parse(JSON.stringify(result)), { ok: true });
  assert.equal(requests.length, 1);
  assert.equal(requests[0].url, `${ORIGIN}/api/host/session/browser-handoff`);
  assert.equal(requests[0].init.method, "POST");
  // Probe connects to loopback and never follows redirects for auth calls.
  assert.equal(requests[0].init.headers.cookie, "neha_host=session-cookie");
  assert.equal(requests[0].url.includes("session-cookie"), false);
  assert.equal(JSON.stringify(requests[0].init.headers).includes(code), false);
  assert.deepEqual(main.openedExternal, [
    `${ORIGIN}/#browser-handoff=${encodeURIComponent(code)}`,
  ]);
  const logs = main.logLines.join("\n");
  assert.equal(logs.includes("session-cookie"), false);
  assert.equal(logs.includes(code), false);
});

test("opening the Local Space in the browser without a session opens the normal origin", async (t) => {
  let fetches = 0;
  const main = loadMain(t, {
    fetch: async () => {
      fetches += 1;
      return new Response("unexpected", { status: 500 });
    },
  });
  vm.runInContext(
    `server = { pid: 1 }; localOrigin = ${JSON.stringify(ORIGIN)}; localUrl = ${JSON.stringify(`${ORIGIN}/`)};`,
    main.context,
  );

  const result = await vm.runInContext("openLocalSpaceInBrowser()", main.context);

  assert.deepEqual(JSON.parse(JSON.stringify(result)), { ok: true });
  assert.equal(fetches, 0, "no handoff request without a Host Session");
  assert.deepEqual(main.openedExternal, [`${ORIGIN}/`]);
});

test("opening the Local Space in the browser restores a missing session from the ticket", async (t) => {
  const requests = [];
  const main = loadMain(t, {
    fetch: async (url, init = {}) => {
      requests.push({ url: String(url), init });
      if (String(url) === `${ORIGIN}/api/host/session/desktop`) {
        return jsonResponse(
          { username: "ada" },
          { headers: { "set-cookie": hostCookieHeader("restored-token") } },
        );
      }
      if (String(url) === `${ORIGIN}/api/host/session/browser-handoff`) {
        return jsonResponse({ code: "browser-code", expires_in: 60 });
      }
      return new Response("Not found", { status: 404 });
    },
  });
  ticketFile(main, "ticket-secret");
  vm.runInContext(
    `server = { pid: 1 }; localOrigin = ${JSON.stringify(ORIGIN)}; localUrl = ${JSON.stringify(`${ORIGIN}/`)};`,
    main.context,
  );

  const result = await vm.runInContext("openLocalSpaceInBrowser()", main.context);

  assert.deepEqual(JSON.parse(JSON.stringify(result)), { ok: true });
  assert.deepEqual(
    requests.map((request) => request.url),
    [`${ORIGIN}/api/host/session/desktop`, `${ORIGIN}/api/host/session/browser-handoff`],
  );
  assert.equal(requests[1].init.headers.cookie, "neha_host=restored-token");
  assert.deepEqual(main.openedExternal, [`${ORIGIN}/#browser-handoff=browser-code`]);
});

test("a refused Local Space response restores the session once and reloads", async (t) => {
  const requests = [];
  const main = loadMain(t, {
    cookies: [{ name: "neha_host", value: "expired-cookie" }],
    fetch: async (url, init = {}) => {
      requests.push({ url: String(url), init });
      if (String(url) === `${ORIGIN}/api/host/session/desktop`) {
        return jsonResponse(
          { username: "ada" },
          { headers: { "set-cookie": hostCookieHeader("fresh-cookie") } },
        );
      }
      return new Response("Not found", { status: 404 });
    },
  });
  installWindow(main);
  const loads = [];
  installViews(main, loads);
  stubLocalStart(main);
  ticketFile(main, "recover-ticket");
  await vm.runInContext("openLocalSpace()", main.context);
  assert.equal(requests.length, 0, "the start reused the existing cookie");

  const handler = main.webRequest.onHeadersReceived;
  assert.equal(typeof handler, "function");
  const callbacks = [];
  // A refusal from another origin is never a Local Space session recovery.
  handler(
    { method: "GET", statusCode: 401, url: "https://other.example.com/api/me", responseHeaders: {} },
    (value) => callbacks.push(value),
  );
  handler(
    { method: "GET", statusCode: 401, url: `${ORIGIN}/api/me`, responseHeaders: {} },
    (value) => callbacks.push(value),
  );
  handler(
    { method: "GET", statusCode: 401, url: `${ORIGIN}/api/host/me`, responseHeaders: {} },
    (value) => callbacks.push(value),
  );
  await until(() => main.cookiesSet.length === 1, "the ticket exchange wrote the cookie");
  const page = vm.runInContext("spaces.get('local').view.webContents", main.context);
  await until(() => page.reloads === 1, "the Local view reloaded once");

  assert.equal(callbacks.length, 3);
  assert.equal(requests.length, 1);
  assert.deepEqual(JSON.parse(requests[0].init.body), { ticket: "recover-ticket" });
  assert.equal(main.cookiesSet[0].value, "fresh-cookie");

  // A later refusal must not loop the exchange and reload.
  handler(
    { method: "GET", statusCode: 401, url: `${ORIGIN}/api/me`, responseHeaders: {} },
    () => {},
  );
  await flush();
  await flush();
  assert.equal(requests.length, 1);
  assert.equal(page.reloads, 1);
  const logs = main.logLines.join("\n");
  assert.equal(logs.includes("recover-ticket"), false);
  assert.equal(logs.includes("fresh-cookie"), false);
});

test("page previews wait until the desktop setup session is established", async (t) => {
  const setupRequested = deferred();
  const setupResponse = deferred();
  const previews = [];
  const main = loadMain(t, {
    pagePreviews: true,
    fetch: async (url) => {
      if (String(url) === `${ORIGIN}/api/host/setup/desktop`) {
        setupRequested.resolve();
        return setupResponse.promise;
      }
      return new Response("Not found", { status: 404 });
    },
    sessionFetch: async (url) => {
      previews.push(String(url));
      return jsonResponse({ pages: [] });
    },
  });
  stopLocalSpace(t, main);
  installWindow(main);
  const loads = [];
  installViews(main, loads);
  stubLocalStart(main, { setup: `${ORIGIN}/setup#${SETUP_TOKEN}` });

  const opening = vm.runInContext("openLocalSpace()", main.context);
  await setupRequested.promise;
  await flush();
  await flush();
  assert.equal(previews.length, 0, "no preview poll runs before the Host Session exists");
  assert.equal(main.sessionFetches.length, 0);

  setupResponse.resolve(
    jsonResponse(
      { username: "ada" },
      { headers: { "set-cookie": hostCookieHeader("setup-session") } },
    ),
  );
  await opening;
  await until(
    () => previews.includes(`${ORIGIN}/api/page-previews/pending`),
    "the preview poll starts after setup",
  );
  assert.equal(main.cookiesSet[0]?.value, "setup-session");
  await vm.runInContext("stopSpace()", main.context);
  const polled = previews.length;
  await new Promise((resolve) => setTimeout(resolve, 1_100));
  assert.equal(previews.length, polled, "stopping the Space stops preview polling");
});

test("page previews wait for the ticket session exchange too", async (t) => {
  const exchangeStarted = deferred();
  const exchangeResponse = deferred();
  const previews = [];
  const main = loadMain(t, {
    pagePreviews: true,
    fetch: async (url) => {
      if (String(url) === `${ORIGIN}/api/host/session/desktop`) {
        exchangeStarted.resolve();
        return exchangeResponse.promise;
      }
      return new Response("Not found", { status: 404 });
    },
    sessionFetch: async (url) => {
      previews.push(String(url));
      return jsonResponse({ pages: [] });
    },
  });
  stopLocalSpace(t, main);
  installWindow(main);
  installViews(main, []);
  stubLocalStart(main);
  ticketFile(main, "restore-ticket");

  const opening = vm.runInContext("openLocalSpace()", main.context);
  await exchangeStarted.promise;
  await flush();
  await flush();
  assert.equal(previews.length, 0, "no preview poll runs before the ticket exchange");

  exchangeResponse.resolve(
    jsonResponse(
      { username: "ada" },
      { headers: { "set-cookie": hostCookieHeader("restored-session") } },
    ),
  );
  await opening;
  await until(
    () => previews.includes(`${ORIGIN}/api/page-previews/pending`),
    "the preview poll starts after the ticket exchange",
  );
  assert.equal(main.cookiesSet[0]?.value, "restored-session");
});

test("an aborted start stops the running page preview poller", async (t) => {
  const setupRequested = deferred();
  const setupResponse = deferred();
  const previews = [];
  const main = loadMain(t, {
    pagePreviews: true,
    cookies: [{ name: "neha_host", value: "session-cookie" }],
    fetch: async (url) => {
      if (String(url) === `${ORIGIN}/api/host/setup/desktop`) {
        setupRequested.resolve();
        return setupResponse.promise;
      }
      return new Response("Not found", { status: 404 });
    },
    sessionFetch: async (url) => {
      previews.push(String(url));
      return jsonResponse({ pages: [] });
    },
  });
  stopLocalSpace(t, main);
  installWindow(main);
  installViews(main, []);
  stubLocalStart(main);
  await vm.runInContext("openLocalSpace()", main.context);
  await until(() => previews.length > 0, "previews poll for the running Space");

  // A second start aborted while its setup exchange runs must not leave the
  // previous preview interval behind.
  vm.runInContext("localUrl = null; localOrigin = null;", main.context);
  stubLocalStart(main, { setup: `${ORIGIN}/setup#${SETUP_TOKEN}` });
  const aborting = vm.runInContext("openLocalSpace()", main.context);
  const rejected = assert.rejects(aborting, /quitting/);
  await setupRequested.promise;
  vm.runInContext("quitting = true;", main.context);
  setupResponse.resolve(
    jsonResponse(
      { username: "ada" },
      { headers: { "set-cookie": hostCookieHeader("setup-session") } },
    ),
  );
  await rejected;
  const afterAbort = previews.length;
  await new Promise((resolve) => setTimeout(resolve, 1_100));
  assert.equal(previews.length, afterAbort, "the aborted start stopped preview polling");
});

test("only GET 401s on session-probe routes trigger ticket recovery", async (t) => {
  const requests = [];
  const main = loadMain(t, {
    cookies: [{ name: "neha_host", value: "expired-cookie" }],
    fetch: async (url, init = {}) => {
      requests.push({ url: String(url), init });
      if (String(url) === `${ORIGIN}/api/host/session/desktop`) {
        return jsonResponse(
          { username: "ada" },
          { headers: { "set-cookie": hostCookieHeader("fresh-cookie") } },
        );
      }
      return new Response("Not found", { status: 404 });
    },
  });
  installWindow(main);
  installViews(main, []);
  stubLocalStart(main);
  ticketFile(main, "recover-ticket");
  await vm.runInContext("openLocalSpace()", main.context);
  assert.equal(requests.length, 0, "the start reused the existing cookie");

  const handler = main.webRequest.onHeadersReceived;
  const callbacks = [];
  const respond = (details) =>
    handler({ responseHeaders: {}, ...details }, (value) => callbacks.push(value));
  respond({ method: "POST", statusCode: 401, url: `${ORIGIN}/api/host/login` });
  respond({ method: "GET", statusCode: 401, url: `${ORIGIN}/api/host/login` });
  respond({ method: "POST", statusCode: 401, url: `${ORIGIN}/api/host/logout` });
  respond({ method: "GET", statusCode: 401, url: `${ORIGIN}/api/page-previews/pending` });
  respond({ method: "POST", statusCode: 401, url: `${ORIGIN}/api/me` });
  respond({ method: "PATCH", statusCode: 401, url: `${ORIGIN}/api/host/me` });
  respond({ method: "DELETE", statusCode: 401, url: `${ORIGIN}/api/space/bootstrap` });
  respond({ method: "GET", statusCode: 401, url: `${ORIGIN}/api/me/extra` });
  await flush();
  await flush();
  await flush();
  assert.equal(requests.length, 0, "none of these refusals renews the session");
  assert.equal(callbacks.length, 8);
  const page = vm.runInContext("spaces.get('local').view.webContents", main.context);
  assert.equal(page.reloads, 0);

  respond({ method: "GET", statusCode: 401, url: `${ORIGIN}/api/space/bootstrap` });
  await until(() => requests.length === 1, "the session probe exchanged the ticket");
  assert.deepEqual(JSON.parse(requests[0].init.body), { ticket: "recover-ticket" });
  await until(() => page.reloads === 1, "the Local view reloaded");
  assert.equal(main.cookiesSet[0].value, "fresh-cookie");
});

test("a deliberate sign-out suppresses 401 recovery until the next Local Space start", async (t) => {
  const requests = [];
  const main = loadMain(t, {
    cookies: [{ name: "neha_host", value: "expired-cookie" }],
    fetch: async (url, init = {}) => {
      requests.push({ url: String(url), init });
      if (String(url) === `${ORIGIN}/api/host/session/desktop`) {
        return jsonResponse(
          { username: "ada" },
          { headers: { "set-cookie": hostCookieHeader("fresh-cookie") } },
        );
      }
      return new Response("Not found", { status: 404 });
    },
  });
  installWindow(main);
  installViews(main, []);
  stubLocalStart(main);
  ticketFile(main, "recover-ticket");
  await vm.runInContext("openLocalSpace()", main.context);
  const handler = main.webRequest.onHeadersReceived;
  const page = vm.runInContext("spaces.get('local').view.webContents", main.context);

  handler(
    { method: "POST", statusCode: 200, url: `${ORIGIN}/api/host/logout`, responseHeaders: {} },
    () => {},
  );
  handler(
    { method: "GET", statusCode: 401, url: `${ORIGIN}/api/me`, responseHeaders: {} },
    () => {},
  );
  await flush();
  await flush();
  await flush();
  assert.equal(requests.length, 0, "a 401 after sign-out never signs the User back in");
  assert.equal(page.reloads, 0);

  // The next start clears the sign-out suppression and may recover again.
  vm.runInContext("localUrl = null; localOrigin = null;", main.context);
  await vm.runInContext("openLocalSpace()", main.context);
  handler(
    { method: "GET", statusCode: 401, url: `${ORIGIN}/api/me`, responseHeaders: {} },
    () => {},
  );
  await until(() => requests.length === 1, "the next start can recover from the ticket again");
  assert.deepEqual(JSON.parse(requests[0].init.body), { ticket: "recover-ticket" });
});

test("concurrent session ensures consume the one-use ticket only once", async (t) => {
  const requests = [];
  const exchangeStarted = deferred();
  const exchangeResponse = deferred();
  const main = loadMain(t, {
    fetch: async (url, init = {}) => {
      requests.push({ url: String(url), init });
      if (String(url) === `${ORIGIN}/api/host/session/desktop`) {
        exchangeStarted.resolve();
        return exchangeResponse.promise;
      }
      return new Response("Not found", { status: 404 });
    },
  });
  ticketFile(main, "one-use-ticket");
  const ensure = () => vm.runInContext(`ensureLocalSession(${JSON.stringify(ORIGIN)})`, main.context);
  const first = ensure();
  const second = ensure();
  const third = ensure();
  await exchangeStarted.promise;
  await flush();
  assert.equal(requests.length, 1, "only one ticket exchange is in flight");
  exchangeResponse.resolve(
    jsonResponse(
      { username: "ada" },
      { headers: { "set-cookie": hostCookieHeader("session-token") } },
    ),
  );
  assert.deepEqual(await Promise.all([first, second, third]), [true, true, true]);
  assert.equal(requests.length, 1, "the one-use ticket was exchanged once");
  assert.equal(main.cookiesSet.length, 1);
  assert.equal(main.logLines.join("\n").includes("one-use-ticket"), false);
});

test("a 401 recovery never reloads the view after the Local origin changed", async (t) => {
  const requests = [];
  const exchangeStarted = deferred();
  const exchangeResponse = deferred();
  const main = loadMain(t, {
    cookies: [{ name: "neha_host", value: "expired-cookie" }],
    fetch: async (url, init = {}) => {
      requests.push({ url: String(url), init });
      if (String(url) === `${ORIGIN}/api/host/session/desktop`) {
        exchangeStarted.resolve();
        return exchangeResponse.promise;
      }
      return new Response("Not found", { status: 404 });
    },
  });
  installWindow(main);
  installViews(main, []);
  stubLocalStart(main);
  ticketFile(main, "recover-ticket");
  await vm.runInContext("openLocalSpace()", main.context);
  const page = vm.runInContext("spaces.get('local').view.webContents", main.context);
  const handler = main.webRequest.onHeadersReceived;
  handler(
    { method: "GET", statusCode: 401, url: `${ORIGIN}/api/host/me`, responseHeaders: {} },
    () => {},
  );
  await exchangeStarted.promise;
  vm.runInContext(`localOrigin = "http://neha-new.localhost:7337";`, main.context);
  exchangeResponse.resolve(
    jsonResponse(
      { username: "ada" },
      { headers: { "set-cookie": hostCookieHeader("fresh-cookie") } },
    ),
  );
  await until(() => main.cookiesSet.length === 1, "the ticket exchange finished");
  await flush();
  await flush();
  await flush();
  assert.equal(requests.length, 1);
  assert.equal(page.reloads, 0, "the old Local view is not reloaded after an origin change");
});

test("a stale cookie is renewed once when the browser handoff is refused", async (t) => {
  const requests = [];
  const code = "handoff+/=code";
  const main = loadMain(t, {
    cookies: [{ name: "neha_host", value: "stale-cookie" }],
    fetch: async (url, init = {}) => {
      requests.push({ url: String(url), init });
      if (String(url) === `${ORIGIN}/api/host/session/desktop`) {
        return jsonResponse(
          { username: "ada" },
          { headers: { "set-cookie": hostCookieHeader("fresh-cookie") } },
        );
      }
      if (String(url) === `${ORIGIN}/api/host/session/browser-handoff`) {
        if (init.headers.cookie === "neha_host=stale-cookie") {
          return jsonResponse({ error: "unauthorized" }, { status: 401 });
        }
        if (init.headers.cookie === "neha_host=fresh-cookie") {
          return jsonResponse({ code, expires_in: 60 });
        }
      }
      return new Response("Not found", { status: 404 });
    },
  });
  ticketFile(main, "renew-ticket");
  vm.runInContext(
    `server = { pid: 1 }; localOrigin = ${JSON.stringify(ORIGIN)}; localUrl = ${JSON.stringify(`${ORIGIN}/`)};`,
    main.context,
  );

  const result = await vm.runInContext("openLocalSpaceInBrowser()", main.context);

  assert.deepEqual(JSON.parse(JSON.stringify(result)), { ok: true });
  assert.deepEqual(
    requests.map((request) => request.url),
    [
      `${ORIGIN}/api/host/session/browser-handoff`,
      `${ORIGIN}/api/host/session/desktop`,
      `${ORIGIN}/api/host/session/browser-handoff`,
    ],
  );
  assert.equal(requests[0].init.headers.cookie, "neha_host=stale-cookie");
  assert.equal(requests[2].init.headers.cookie, "neha_host=fresh-cookie");
  assert.deepEqual(main.openedExternal, [
    `${ORIGIN}/#browser-handoff=${encodeURIComponent(code)}`,
  ]);
  const logs = main.logLines.join("\n");
  for (const secret of ["stale-cookie", "fresh-cookie", "renew-ticket", code]) {
    assert.equal(logs.includes(secret), false, `the log never carries ${secret}`);
  }
});

test("an unrenewable refused handoff opens the sign-in page instead of failing", async (t) => {
  const requests = [];
  const main = loadMain(t, {
    cookies: [{ name: "neha_host", value: "stale-cookie" }],
    fetch: async (url, init = {}) => {
      requests.push({ url: String(url), init });
      if (String(url) === `${ORIGIN}/api/host/session/browser-handoff`) {
        return new Response("unauthorized", { status: 401 });
      }
      return new Response("Not found", { status: 404 });
    },
  });
  vm.runInContext(
    `server = { pid: 1 }; localOrigin = ${JSON.stringify(ORIGIN)}; localUrl = ${JSON.stringify(`${ORIGIN}/`)};`,
    main.context,
  );

  const result = await vm.runInContext("openLocalSpaceInBrowser()", main.context);

  assert.deepEqual(JSON.parse(JSON.stringify(result)), { ok: true });
  assert.deepEqual(
    requests.map((request) => request.url),
    [`${ORIGIN}/api/host/session/browser-handoff`],
  );
  assert.deepEqual(main.openedExternal, [`${ORIGIN}/`]);
  assert.equal(
    main.logLines.some((line) => line.includes("refused the browser handoff (401)")),
    true,
  );
});

test("a refused handoff after renewal falls back to the sign-in page once", async (t) => {
  const requests = [];
  const main = loadMain(t, {
    cookies: [{ name: "neha_host", value: "stale-cookie" }],
    fetch: async (url, init = {}) => {
      requests.push({ url: String(url), init });
      if (String(url) === `${ORIGIN}/api/host/session/desktop`) {
        return jsonResponse(
          { username: "ada" },
          { headers: { "set-cookie": hostCookieHeader("fresh-cookie") } },
        );
      }
      if (String(url) === `${ORIGIN}/api/host/session/browser-handoff`) {
        return new Response("unauthorized", { status: 401 });
      }
      return new Response("Not found", { status: 404 });
    },
  });
  ticketFile(main, "renew-ticket");
  vm.runInContext(
    `server = { pid: 1 }; localOrigin = ${JSON.stringify(ORIGIN)}; localUrl = ${JSON.stringify(`${ORIGIN}/`)};`,
    main.context,
  );

  const result = await vm.runInContext("openLocalSpaceInBrowser()", main.context);

  assert.deepEqual(JSON.parse(JSON.stringify(result)), { ok: true });
  assert.equal(requests.length, 3, "the handoff is retried only once");
  assert.deepEqual(main.openedExternal, [`${ORIGIN}/`]);
});

test("a failed menu Open Local Space in Browser reports a localized dialog", async (t) => {
  const main = loadMain(t);
  setModel(main, {
    ...withLocal(emptyModel(), { localComputer: false }),
    locale: "zh-CN",
  });
  vm.runInContext("ensureLocalSpace = async () => { throw new Error('boom'); };", main.context);
  vm.runInContext("installMenu();", main.context);
  const local = main.menu().find((item) => item.label === "本地电脑");
  const item = local.submenu.find((entry) => entry.label === "在浏览器中打开");
  assert.ok(item);
  item.click();
  await until(() => main.dialogs.length === 1, "the failure dialog opens");
  const dialog = main.dialogs[0];
  assert.equal(dialog.type, "error");
  assert.equal(dialog.message, "本地 Space 无法启动。");
  assert.deepEqual(JSON.parse(JSON.stringify(dialog.buttons)), ["好"]);
  await flush();
  assert.equal(main.errors.length, 0, "the failure uses the message dialog, not an error box");
});

test("a menu action whose system browser fails reports a localized dialog", async (t) => {
  const main = loadMain(t);
  setModel(main, {
    ...withLocal(emptyModel(), { localComputer: false }),
    locale: "zh-CN",
  });
  main.electron.shell.openExternal = async () => {
    throw new Error("no browser");
  };
  vm.runInContext(
    `server = { pid: 1 }; localOrigin = ${JSON.stringify(ORIGIN)}; localUrl = ${JSON.stringify(`${ORIGIN}/`)};`,
    main.context,
  );
  vm.runInContext("installMenu();", main.context);
  const local = main.menu().find((item) => item.label === "本地电脑");
  const item = local.submenu.find((entry) => entry.label === "在浏览器中打开");
  assert.ok(item);
  item.click();
  await until(() => main.dialogs.length === 1, "the failure dialog opens");
  assert.equal(main.dialogs[0].message, "无法打开浏览器。");
});

test("the tray Open Local Space in Browser action reports a localized dialog too", async (t) => {
  let trayOptions = null;
  const main = loadMain(t, {
    modules: {
      "./tray": {
        createTray: (options) => {
          trayOptions = options;
          return { update() {}, destroy() {} };
        },
      },
    },
  });
  setModel(main, {
    ...withLocal(emptyModel(), { localComputer: false }),
    locale: "zh-CN",
  });
  vm.runInContext("installTray();", main.context);
  assert.equal(typeof trayOptions?.openLocalSpaceInBrowser, "function");
  vm.runInContext("ensureLocalSpace = async () => { throw new Error('boom'); };", main.context);
  trayOptions.openLocalSpaceInBrowser();
  await until(() => main.dialogs.length === 1, "the tray failure dialog opens");
  assert.equal(main.dialogs[0].message, "本地 Space 无法启动。");
});

test("the application menu wires Open Local Space in Browser to the main action", async (t) => {
  const main = loadMain(t);
  setModel(main, withLocal(emptyModel(), { localComputer: false }));
  let opened = 0;
  main.context.__opened = () => opened++;
  vm.runInContext(
    "openLocalSpaceInBrowser = () => { __opened(); return Promise.resolve({ ok: true }); }; installMenu();",
    main.context,
  );
  const local = main.menu().find((item) => item.label === "Local Computer");
  const item = local.submenu.find((entry) => entry.label === "Open Local Space in Browser");
  assert.ok(item);
  assert.notEqual(item.enabled, false);
  item.click();
  await flush();
  assert.equal(opened, 1);
  await flush();
  assert.equal(main.dialogs.length, 0, "a successful browser open stays quiet");
});
