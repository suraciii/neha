// The Local Space Page preview poller: rendering and returning a PNG from a
// hidden, network-blocked Electron window without ever needing a real Electron.
const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const { test } = require("node:test");

const {
  FAILURE_BACKOFF_MS,
  MAX_HTML_BYTES,
  MAX_PNG_BYTES,
  POLL_INTERVAL_MS,
  PREVIEW_CSP,
  PREVIEW_SCHEME,
  createPagePreviewPoller,
  startPagePreviews,
  withAbort,
} = require("../src/page-preview");

const ORIGIN = "http://neha-abc.localhost:7337";
const SLOW_PAGE = "0190a0a0-0000-7000-8000-00000000000a";
const NEXT_PAGE = "0190a0a0-0000-7000-8000-00000000000b";
const HEALTHY_PAGE = "0190a0a0-0000-7000-8000-00000000000c";
const PNG = Buffer.from("\x89PNG\r\n\x1a\npreview");
const SHRUNK_PNG = Buffer.from("\x89PNG\r\n\x1a\nsmall");
const HTML = "<h1>Weekly report</h1>";

function item(page, version = 1, title = "Page") {
  return {
    page,
    version,
    title,
    content_url: `/api/pages/${page}/content?v=${version}`,
  };
}

function jsonResponse(body, status = 200) {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

function textResponse(body, status = 200) {
  return new Response(body, {
    status,
    headers: { "content-type": "text/html; charset=utf-8" },
  });
}

function emptyResponse(status) {
  return new Response(null, { status });
}

function flush() {
  return new Promise((resolve) => setImmediate(resolve));
}

async function until(predicate) {
  for (let turn = 0; turn < 50; turn += 1) {
    if (predicate()) return;
    await flush();
  }
  throw new Error("test condition was not reached");
}

/** A deterministic timer clock; advancing runs every due callback in order. */
function fakeClock() {
  let now = 0;
  let nextId = 1;
  const timeouts = new Map();
  return {
    now: () => now,
    setTimeout(callback, delay = 0) {
      const id = nextId++;
      timeouts.set(id, { callback, at: now + delay });
      return id;
    },
    clearTimeout(id) {
      timeouts.delete(id);
    },
    timeoutCount: () => timeouts.size,
    advance(milliseconds) {
      const end = now + milliseconds;
      for (;;) {
        const due = [];
        for (const [id, task] of timeouts) {
          if (task.at <= end) due.push({ id, task });
        }
        if (due.length === 0) break;
        due.sort((left, right) => left.task.at - right.task.at);
        const next = due[0];
        now = next.task.at;
        timeouts.delete(next.id);
        next.task.callback();
      }
      now = end;
    },
  };
}

/** The fake Electron session, recording the renderer partition and requests. */
function makeSession(handler) {
  const calls = [];
  const partitions = [];
  const byName = new Map();
  const fetch = async (url, options = {}) => {
    calls.push({ url: String(url), options });
    return handler(String(url), options);
  };
  return {
    calls,
    partitions,
    defaultSession: { fetch },
    fromPartition(name) {
      if (byName.has(name)) return byName.get(name);
      const partition = {
        name,
        handleCalls: 0,
        requestListenerCalls: 0,
        permissionRequestCalls: 0,
        permissionCheckCalls: 0,
        proxies: [],
        proxyApplied: false,
      };
      const webRequest = {
        handlers: [],
        onBeforeRequest(filter, listener) {
          partition.requestListenerCalls += 1;
          webRequest.handlers.push({ filter, listener });
        },
      };
      const protocol = {
        handlers: new Map(),
        handle(scheme, listener) {
          if (protocol.handlers.has(scheme)) {
            throw new Error(`Failed to register protocol: ${scheme}`);
          }
          partition.handleCalls += 1;
          protocol.handlers.set(scheme, listener);
        },
        isProtocolHandled(scheme) {
          return protocol.handlers.has(scheme);
        },
      };
      partition.webRequest = webRequest;
      partition.protocol = protocol;
      partition.setPermissionRequestHandler = () => {
        partition.permissionRequestCalls += 1;
      };
      partition.setPermissionCheckHandler = () => {
        partition.permissionCheckCalls += 1;
      };
      partition.setProxy = (config) => {
        partition.proxies.push(config);
        return Promise.resolve().then(() => {
          partition.proxyApplied = true;
        });
      };
      byName.set(name, partition);
      partitions.push(partition);
      return partition;
    },
  };
}

/** Fake hidden windows; behavior selects a load or capture failure per window. */
function windowFactory(behavior = {}, session = null) {
  const windows = [];
  function createWindow(options) {
    const spec = typeof behavior === "function" ? behavior(windows.length) : behavior;
    const contents = new EventEmitter();
    contents.urls = [];
    contents.captures = [];
    contents.resizes = [];
    contents.muted = false;
    contents.webrtcPolicy = "default";
    contents.webrtcPolicies = [];
    contents.setWebRTCIPHandlingPolicy = (policy) => {
      contents.webrtcPolicies.push(policy);
      contents.webrtcPolicy = policy;
    };
    contents.getWebRTCIPHandlingPolicy = () => contents.webrtcPolicy;
    contents.loadURL = (url) => {
      contents.urls.push(url);
      const partition =
        session?.partitions?.find((entry) => entry.name === "neha-page-preview") ??
        session?.partitions?.[0];
      contents.proxyAppliedAtLoad = partition?.proxyApplied === true;
      const handler = session?.partitions?.[0]?.protocol?.handlers?.get(PREVIEW_SCHEME) ?? null;
      if (handler && url.startsWith(`${PREVIEW_SCHEME}://`)) {
        contents.documentPromise = Promise.resolve(handler({ url }));
      }
      if (spec.load === "hang") return new Promise(() => {});
      if (spec.load === "late-reject") {
        return new Promise((_, reject) => {
          setImmediate(() => reject(new Error("late load failure")));
        });
      }
      if (spec.load === "fail") {
        setImmediate(() => contents.emit("did-fail-load", {}, -2, "failed", url, true));
        return Promise.reject(new Error("load failed"));
      }
      setImmediate(() => contents.emit("did-finish-load"));
      return Promise.resolve();
    };
    contents.capturePage = (rect) => {
      contents.captures.push(rect);
      if (spec.capture === "hang") return new Promise(() => {});
      if (spec.capture === "shrink") {
        return Promise.resolve({
          toPNG: () => Buffer.alloc(MAX_PNG_BYTES + 1, 7),
          resize: ({ width }) => {
            contents.resizes.push(width);
            return { toPNG: () => SHRUNK_PNG };
          },
        });
      }
      if (spec.capture === "oversize") {
        return Promise.resolve({
          toPNG: () => Buffer.alloc(MAX_PNG_BYTES + 1, 7),
          resize: ({ width }) => {
            contents.resizes.push(width);
            return { toPNG: () => Buffer.alloc(MAX_PNG_BYTES + 1, 8) };
          },
        });
      }
      return Promise.resolve({ toPNG: () => spec.png ?? PNG });
    };
    contents.stop = () => {};
    contents.setAudioMuted = (muted) => {
      contents.muted = muted === true;
    };
    const window = {
      options,
      webContents: contents,
      destroyed: 0,
      isDestroyed() {
        return this.destroyed > 0;
      },
      destroy() {
        this.destroyed += 1;
      },
    };
    windows.push(window);
    return window;
  }
  return { windows, createWindow };
}

function posts(calls) {
  return calls.filter((call) => call.options.method === "POST");
}

function contentCalls(calls, page, version = 1) {
  return calls.filter((call) => call.url === `${ORIGIN}/api/pages/${page}/content?v=${version}`);
}

/** One poller wired to fake Electron parts and the deterministic clock. */
function makePoller({
  handler,
  behavior = {},
  clock = fakeClock(),
  options = {},
  session: sharedSession = null,
} = {}) {
  const session = sharedSession ?? makeSession(handler);
  const windows = windowFactory(behavior, session);
  const logs = [];
  const poller = createPagePreviewPoller({
    origin: ORIGIN,
    session,
    createWindow: windows.createWindow,
    log: (message) => logs.push(message),
    settleMs: 0,
    renderTimeoutMs: 100,
    pollTimeoutMs: 100,
    setTimeout: clock.setTimeout,
    clearTimeout: clock.clearTimeout,
    now: clock.now,
    ...options,
  });
  return { poller, session, windows: windows.windows, logs, clock };
}

test("an idle Space creates no window and no renderer session", async () => {
  const { poller, session, windows, logs, clock } = makePoller({
    handler: (url) => {
      assert.equal(url, `${ORIGIN}/api/page-previews/pending?wait_ms=25000`);
      return jsonResponse({ pages: [] });
    },
  });

  assert.equal(await poller.pollOnce(), true);
  assert.equal(session.calls.length, 1);
  assert.equal(session.calls[0].options.method, "GET");
  assert.equal(session.partitions.length, 0);
  assert.equal(windows.length, 0);
  assert.deepEqual(logs, []);
  assert.equal(clock.timeoutCount(), 0);
});

test("a pending Page renders in a locked-down hidden window and uploads its PNG", async () => {
  const { poller, session, windows, logs, clock } = makePoller({
    handler: (url, options) => {
      if (url === `${ORIGIN}/api/page-previews/pending?wait_ms=25000`) {
        return jsonResponse({ pages: [item(SLOW_PAGE, 3, "Report")] });
      }
      if (url === `${ORIGIN}/api/pages/${SLOW_PAGE}/content?v=3`) {
        return textResponse(HTML);
      }
      if (url === `${ORIGIN}/api/page-previews/${SLOW_PAGE}?version=3`) {
        assert.equal(options.method, "POST");
        return emptyResponse(204);
      }
      throw new Error(`unexpected request ${url}`);
    },
  });

  assert.equal(await poller.pollOnce(), true);
  assert.deepEqual(logs, []);
  assert.equal(windows.length, 1);

  const window = windows[0];
  assert.equal(window.options.show, false);
  assert.equal(window.options.width, 1080);
  assert.equal(window.options.height, 1350);
  assert.equal(window.options.paintWhenInitiallyHidden, true);
  assert.equal(window.options.webPreferences.sandbox, true);
  assert.equal(window.options.webPreferences.contextIsolation, true);
  assert.equal(window.options.webPreferences.nodeIntegration, false);
  assert.equal(window.options.webPreferences.javascript, true);
  assert.equal(window.options.webPreferences.backgroundThrottling, false);
  assert.equal(session.partitions.length, 1);
  assert.equal(session.partitions[0].name, "neha-page-preview");
  assert.equal(window.options.webPreferences.session, session.partitions[0]);

  const interceptor = session.partitions[0].webRequest.handlers;
  assert.equal(interceptor.length, 1);
  assert.deepEqual(interceptor[0].filter, { urls: ["<all_urls>"] });
  const answers = [];
  for (const url of [
    "neha-preview://page/report%3A3%3A1",
    "data:text/html;charset=utf-8,hello",
    "https://example.com/steal",
    "http://127.0.0.1:7337/api/me",
    "file:///etc/passwd",
  ]) {
    interceptor[0].listener({ url }, (answer) => answers.push(answer));
  }
  assert.deepEqual(answers, [
    { cancel: false },
    { cancel: false },
    { cancel: true },
    { cancel: true },
    { cancel: true },
  ]);
  assert.deepEqual(session.partitions[0].proxies, [{ proxyRules: "socks5://127.0.0.1:9" }]);
  assert.equal(
    window.webContents.proxyAppliedAtLoad,
    true,
    "the proxy promise is awaited before the first loadURL",
  );
  assert.equal(
    window.webContents.getWebRTCIPHandlingPolicy(),
    "disable_non_proxied_udp",
    "WebRTC policy is set on the hidden WebContents",
  );

  assert.equal(window.webContents.urls.length, 1);
  assert.ok(
    window.webContents.urls[0].startsWith("neha-preview://page/"),
    `the Page loads over the in-memory protocol: ${window.webContents.urls[0]}`,
  );
  const documentResponse = await window.webContents.documentPromise;
  assert.equal(documentResponse.status, 200);
  assert.equal(await documentResponse.text(), HTML);
  const csp = documentResponse.headers.get("content-security-policy");
  assert.equal(csp, PREVIEW_CSP);
  assert.match(csp, /default-src 'none'/);
  assert.match(csp, /sandbox allow-scripts/);
  assert.doesNotMatch(csp, /allow-modals/);
  assert.match(csp, /object-src 'none'/);
  assert.equal(window.webContents.muted, true, "the hidden renderer is muted");

  // External URI schemes and nested navigations are always refused.
  const navEvent = {
    prevented: 0,
    preventDefault() {
      this.prevented += 1;
    },
  };
  window.webContents.emit("will-navigate", navEvent);
  window.webContents.emit("will-redirect", navEvent);
  assert.equal(navEvent.prevented, 2);
  assert.deepEqual(window.webContents.captures, [{ x: 0, y: 0, width: 1080, height: 1350 }]);
  assert.equal(window.destroyed, 1);

  const requests = session.calls.map((call) => `${call.options.method ?? "GET"} ${call.url}`);
  assert.deepEqual(requests, [
    `GET ${ORIGIN}/api/page-previews/pending?wait_ms=25000`,
    `GET ${ORIGIN}/api/pages/${SLOW_PAGE}/content?v=3`,
    `POST ${ORIGIN}/api/page-previews/${SLOW_PAGE}?version=3`,
  ]);
  const content = session.calls[1];
  assert.equal(content.options.redirect, "error");
  assert.ok(content.options.signal instanceof AbortSignal, "content fetch carries an abort signal");
  const upload = posts(session.calls)[0];
  assert.deepEqual(upload.options.headers, { "content-type": "image/png" });
  assert.equal(upload.options.redirect, "error");
  assert.deepEqual(upload.options.body, PNG);
  assert.equal(clock.timeoutCount(), 0);
});

test("a 1.8 MiB Page renders over the in-memory protocol instead of a data URL", async () => {
  const large = `<h1>Large report</h1><p>${"x".repeat(1_800_000)}</p>`;
  assert.ok(Buffer.byteLength(large, "utf8") < MAX_HTML_BYTES);
  const { poller, session, windows, logs, clock } = makePoller({
    handler: (url, options) => {
      if (url === `${ORIGIN}/api/page-previews/pending?wait_ms=25000`) {
        return jsonResponse({ pages: [item(SLOW_PAGE, 1, "Large")] });
      }
      if (url === `${ORIGIN}/api/pages/${SLOW_PAGE}/content?v=1`) {
        return textResponse(large);
      }
      if (options.method === "POST") return emptyResponse(204);
      throw new Error(`unexpected request ${url}`);
    },
  });
  assert.equal(await poller.pollOnce(), true);
  assert.deepEqual(logs, []);
  assert.equal(windows.length, 1);
  const url = windows[0].webContents.urls[0];
  assert.ok(url.startsWith("neha-preview://page/"));
  assert.ok(url.length < 1000, "the Page URL stays short regardless of the HTML size");
  const documentResponse = await windows[0].webContents.documentPromise;
  assert.equal(documentResponse.status, 200);
  assert.equal((await documentResponse.text()).length, large.length);
  assert.equal(posts(session.calls).length, 1);
  assert.equal(windows[0].destroyed, 1);
  assert.equal(clock.timeoutCount(), 0);
});

test("an aborted withAbort attaches rejection handling before throwing", async () => {
  const controller = new AbortController();
  controller.abort();
  const unhandled = [];
  const listener = (reason) => unhandled.push(reason);
  process.on("unhandledRejection", listener);
  try {
    const rejected = Promise.reject(new Error("late upstream rejection"));
    await assert.rejects(withAbort(rejected, controller.signal), /timed out/);
    await new Promise((resolve) => setImmediate(resolve));
    assert.deepEqual(unhandled, []);
  } finally {
    process.removeListener("unhandledRejection", listener);
  }
});

test("a late load rejection after the render deadline stays handled", async () => {
  const clock = fakeClock();
  let pending = [item(SLOW_PAGE)];
  const { poller, session, windows, logs } = makePoller({
    clock,
    behavior: (index) =>
      index === 0
        ? {
            load: "late-reject",
          }
        : {},
    handler: (url, options) => {
      if (url === `${ORIGIN}/api/page-previews/pending?wait_ms=25000`)
        return jsonResponse({ pages: pending });
      if (url === `${ORIGIN}/api/pages/${SLOW_PAGE}/content?v=1`) return textResponse(HTML);
      if (options.method === "POST") return emptyResponse(204);
      throw new Error(`unexpected request ${url}`);
    },
  });
  const unhandled = [];
  const listener = (reason) => unhandled.push(reason);
  process.on("unhandledRejection", listener);
  try {
    const timed = poller.pollOnce();
    await until(() => windows.length === 1);
    clock.advance(100);
    assert.equal(await timed, true);
    await new Promise((resolve) => setImmediate(resolve));
    await new Promise((resolve) => setImmediate(resolve));
    assert.match(logs.join("\n"), /Page preview failed/);
    assert.deepEqual(unhandled, []);
    assert.equal(windows[0].destroyed, 1);
    pending = [];
  } finally {
    process.removeListener("unhandledRejection", listener);
  }
});

test("a restarted poller reuses the protocol and fences on one shared session", async () => {
  let version = 1;
  const handler = (url, options) => {
    if (url === `${ORIGIN}/api/page-previews/pending?wait_ms=25000`) {
      return jsonResponse({ pages: [item(SLOW_PAGE, version)] });
    }
    if (url === `${ORIGIN}/api/pages/${SLOW_PAGE}/content?v=${version}`) {
      return textResponse(HTML);
    }
    if (options.method === "POST") return emptyResponse(204);
    throw new Error(`unexpected request ${url}`);
  };
  const session = makeSession(handler);
  const first = makePoller({ session, handler });
  assert.equal(await first.poller.pollOnce(), true);
  first.poller.stop();

  // A restarted Local Space builds a new poller over the same Electron
  // session; registering the protocol again would throw and break previews.
  version = 2;
  const second = makePoller({ session, handler });
  assert.equal(await second.poller.pollOnce(), true);
  second.poller.stop();

  const partition = session.partitions[0];
  assert.equal(session.partitions.length, 1);
  assert.equal(partition.handleCalls, 1, "the shared protocol registers once");
  assert.equal(partition.requestListenerCalls, 1, "the request fence registers once");
  assert.equal(partition.permissionRequestCalls, 1);
  assert.equal(partition.permissionCheckCalls, 1);
  assert.equal(partition.proxies.length, 1);
  assert.deepEqual(second.logs, []);
  assert.equal(second.windows.length, 1);
  assert.equal(second.windows[0].webContents.proxyAppliedAtLoad, true);
  assert.equal(
    second.windows[0].webContents.getWebRTCIPHandlingPolicy(),
    "disable_non_proxied_udp",
  );
  assert.equal(posts(session.calls).length, 2);
});

test("a failed Page posts nothing, backs off, and polling still renders other Pages", async () => {
  const clock = fakeClock();
  let pending = [item(SLOW_PAGE)];
  let failingStatus = 500;
  const { poller, session, windows, logs } = makePoller({
    clock,
    handler: (url, options) => {
      if (url === `${ORIGIN}/api/page-previews/pending?wait_ms=25000`)
        return jsonResponse({ pages: pending });
      if (url === `${ORIGIN}/api/pages/${SLOW_PAGE}/content?v=1`) {
        return textResponse("not right now", failingStatus);
      }
      if (url === `${ORIGIN}/api/pages/${HEALTHY_PAGE}/content?v=1`) {
        return textResponse(HTML);
      }
      if (options.method === "POST" && url.startsWith(`${ORIGIN}/api/page-previews/`)) {
        return emptyResponse(204);
      }
      throw new Error(`unexpected request ${url}`);
    },
  });

  await poller.pollOnce();
  assert.equal(windows.length, 0, "a failed content read never creates a window");
  assert.equal(posts(session.calls).length, 0);
  assert.match(logs.join("\n"), /Page preview failed/);

  // The same Page version is backed off: it is not fetched again.
  await poller.pollOnce();
  assert.equal(contentCalls(session.calls, SLOW_PAGE).length, 1);

  // Another Page still renders while the failed version waits.
  pending = [item(HEALTHY_PAGE)];
  await poller.pollOnce();
  assert.equal(windows.length, 1);
  assert.equal(posts(session.calls).length, 1);
  assert.equal(
    posts(session.calls)[0].url,
    `${ORIGIN}/api/page-previews/${HEALTHY_PAGE}?version=1`,
  );

  // After the backoff window the failed version is retried and uploaded.
  failingStatus = 200;
  pending = [item(SLOW_PAGE)];
  clock.advance(FAILURE_BACKOFF_MS);
  await poller.pollOnce();
  assert.equal(contentCalls(session.calls, SLOW_PAGE).length, 2);
  assert.equal(posts(session.calls).length, 2);
  assert.equal(windows.length, 2);
  assert.equal(windows[1].destroyed, 1);
  assert.equal(clock.timeoutCount(), 0);
});

test("a timed-out capture destroys its window, uploads nothing, and polling continues", async () => {
  const clock = fakeClock();
  let pending = [item(SLOW_PAGE)];
  const { poller, session, windows, logs } = makePoller({
    clock,
    behavior: (index) => (index === 0 ? { capture: "hang" } : {}),
    handler: (url, options) => {
      if (url === `${ORIGIN}/api/page-previews/pending?wait_ms=25000`)
        return jsonResponse({ pages: pending });
      if (url === `${ORIGIN}/api/pages/${SLOW_PAGE}/content?v=1`) return textResponse(HTML);
      if (url === `${ORIGIN}/api/pages/${NEXT_PAGE}/content?v=1`) return textResponse(HTML);
      if (options.method === "POST" && url.startsWith(`${ORIGIN}/api/page-previews/`)) {
        return emptyResponse(204);
      }
      throw new Error(`unexpected request ${url}`);
    },
  });

  const timed = poller.pollOnce();
  await until(() => windows.length === 1 && windows[0].webContents.captures.length === 1);
  clock.advance(100);
  assert.equal(await timed, true);
  assert.equal(windows[0].destroyed, 1);
  assert.equal(posts(session.calls).length, 0);
  assert.match(logs.join("\n"), /Page preview failed/);
  assert.equal(clock.timeoutCount(), 0);

  pending = [item(NEXT_PAGE)];
  await poller.pollOnce();
  assert.equal(windows.length, 2);
  assert.equal(windows[1].destroyed, 1);
  assert.equal(posts(session.calls).length, 1);
  assert.equal(posts(session.calls)[0].url, `${ORIGIN}/api/page-previews/${NEXT_PAGE}?version=1`);
  assert.equal(clock.timeoutCount(), 0);
});

test("an oversized screenshot is retried at half width and uploaded", async () => {
  const { poller, session, windows, clock } = makePoller({
    behavior: { capture: "shrink" },
    handler: (url, options) => {
      if (url === `${ORIGIN}/api/page-previews/pending?wait_ms=25000`) {
        return jsonResponse({ pages: [item(SLOW_PAGE)] });
      }
      if (url === `${ORIGIN}/api/pages/${SLOW_PAGE}/content?v=1`) return textResponse(HTML);
      if (options.method === "POST") return emptyResponse(204);
      throw new Error(`unexpected request ${url}`);
    },
  });

  await poller.pollOnce();
  assert.equal(windows.length, 1);
  assert.deepEqual(windows[0].webContents.resizes, [540]);
  assert.equal(posts(session.calls).length, 1);
  assert.deepEqual(posts(session.calls)[0].options.body, SHRUNK_PNG);
  assert.equal(windows[0].destroyed, 1);
  assert.equal(clock.timeoutCount(), 0);
});

test("a screenshot that stays over the limit is abandoned without upload", async () => {
  const { poller, session, windows, logs, clock } = makePoller({
    behavior: { capture: "oversize" },
    handler: (url, options) => {
      if (url === `${ORIGIN}/api/page-previews/pending?wait_ms=25000`) {
        return jsonResponse({ pages: [item(SLOW_PAGE)] });
      }
      if (url === `${ORIGIN}/api/pages/${SLOW_PAGE}/content?v=1`) return textResponse(HTML);
      if (options.method === "POST") return emptyResponse(204);
      throw new Error(`unexpected request ${url}`);
    },
  });

  await poller.pollOnce();
  assert.deepEqual(windows[0].webContents.resizes, [540]);
  assert.equal(posts(session.calls).length, 0);
  assert.match(logs.join("\n"), /too large/);
  assert.equal(windows[0].destroyed, 1);
  assert.equal(clock.timeoutCount(), 0);
});

test("a failed poll backs off and stop cancels the next in-flight poll", async () => {
  const clock = fakeClock();
  let failed = false;
  const { poller, session, logs } = makePoller({
    clock,
    handler: (_, { signal }) => {
      if (!failed) {
        failed = true;
        return emptyResponse(503);
      }
      return new Promise((_, reject) =>
        signal.addEventListener("abort", () => reject(signal.reason)),
      );
    },
  });

  poller.start();
  assert.equal(poller.running, true);
  await flush();
  clock.advance(POLL_INTERVAL_MS - 1);
  assert.equal(session.calls.length, 1);
  clock.advance(1);
  assert.equal(session.calls.length, 2);
  const { signal } = session.calls[1].options;
  assert.equal(signal.aborted, false);
  poller.stop();
  assert.equal(poller.running, false);
  assert.equal(signal.aborted, true);
  await flush();

  clock.advance(POLL_INTERVAL_MS * 4);
  assert.equal(session.calls.length, 2, "no poll runs after stop");
  assert.equal(await poller.pollOnce(), false);
  assert.equal(clock.timeoutCount(), 0);
  assert.deepEqual(logs, []);
});

test("a slow failed poll still backs off before retrying while a slow healthy poll re-polls immediately", async () => {
  const clock = fakeClock();
  let attempt = 0;
  let resolveFirst;
  let resolveSecond;
  const { poller, session } = makePoller({
    clock,
    options: { pollTimeoutMs: POLL_INTERVAL_MS * 4 },
    handler: (_, { signal }) => {
      attempt += 1;
      if (attempt === 1) {
        return new Promise((resolve, reject) => {
          signal.addEventListener("abort", () => reject(signal.reason), { once: true });
          resolveFirst = resolve;
        });
      }
      if (attempt === 2) {
        return new Promise((resolve, reject) => {
          signal.addEventListener("abort", () => reject(signal.reason), { once: true });
          resolveSecond = resolve;
        });
      }
      return new Promise((_, reject) =>
        signal.addEventListener("abort", () => reject(signal.reason), { once: true }),
      );
    },
  });

  poller.start();
  await flush();
  assert.equal(session.calls.length, 1);

  // First poll fails after more than one poll interval: must still back off.
  clock.advance(POLL_INTERVAL_MS * 2);
  assert.equal(session.calls[0].options.signal.aborted, false);
  resolveFirst(emptyResponse(503));
  await flush();
  clock.advance(POLL_INTERVAL_MS - 1);
  assert.equal(session.calls.length, 1);
  clock.advance(1);
  assert.equal(session.calls.length, 2);

  // Second poll succeeds after a long wait: re-polls immediately without extra delay.
  clock.advance(POLL_INTERVAL_MS * 2);
  assert.equal(session.calls[1].options.signal.aborted, false);
  resolveSecond(jsonResponse({ pages: [] }));
  await flush();
  clock.advance(0);
  assert.equal(session.calls.length, 3);

  poller.stop();
  await flush();
  assert.equal(clock.timeoutCount(), 0);
});

test("startPagePreviews stays inert without a renderer session", async () => {
  const poller = startPagePreviews(ORIGIN, {
    session: { defaultSession: { fetch: async () => jsonResponse({ pages: [] }) } },
    log() {},
  });
  assert.equal(poller.available, false);
  assert.equal(poller.running, false);
  await poller.pollOnce();
  poller.stop();
});

test("startPagePreviews starts polling through the default session fetch", async () => {
  const clock = fakeClock();
  const session = makeSession(() => jsonResponse({ pages: [] }));
  const poller = startPagePreviews(ORIGIN, {
    session,
    createWindow: windowFactory().createWindow,
    setTimeout: clock.setTimeout,
    clearTimeout: clock.clearTimeout,
    log() {},
  });
  try {
    assert.equal(poller.available, true);
    assert.equal(poller.running, true);
    await until(() => session.calls.length === 1);
    assert.equal(session.calls[0].url, `${ORIGIN}/api/page-previews/pending?wait_ms=25000`);
  } finally {
    poller.stop();
    await flush();
  }
  assert.equal(clock.timeoutCount(), 0);
});
