// The desktop shell's microphone boundary: only a Space page on a saved or
// live Space origin may ask for audio capture, and macOS must also grant the
// operating system's microphone consent first.
const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const path = require("node:path");
const { test } = require("node:test");

const createWindows = require("../src/windows");
const {
  audioOnlyMediaTypes,
  mediaCheckAllowed,
  mediaRequestAllowed,
  permissionOrigin,
  permissionRequesterOrigin,
} = createWindows;
const selection = require("../src/selection");

function makeHarness(options = {}) {
  const platform = options.platform ?? "linux";
  const handlers = { request: null, check: null };
  const registrations = { request: 0, check: 0 };
  const logs = [];
  const views = [];
  const defaultSession = {
    setPermissionRequestHandler: (handler) => {
      registrations.request += 1;
      handlers.request = handler;
    },
    setPermissionCheckHandler: (handler) => {
      registrations.check += 1;
      handlers.check = handler;
    },
    cookies: { get: async () => [], remove: async () => {} },
  };
  class FakeWindow extends EventEmitter {
    constructor() {
      super();
      this.hidden = false;
      this.contentView = { addChildView() {}, removeChildView() {} };
    }
    isDestroyed() {
      return false;
    }
    isMinimized() {
      return false;
    }
    hide() {
      this.hidden = true;
    }
    show() {
      this.hidden = false;
    }
    focus() {}
    restore() {}
    getContentSize() {
      return [1200, 800];
    }
    setTitle() {}
  }
  class FakeView {
    constructor(viewOptions) {
      this.options = viewOptions;
      this.webContents = new EventEmitter();
      Object.assign(this.webContents, {
        loadURL: async () => {},
        setWindowOpenHandler: () => {},
        isDestroyed: () => false,
        getURL: () => "",
        focus: () => {},
        send: () => {},
        close: () => {},
        executeJavaScript: async () => {},
      });
      views.push(this);
    }
    setBounds() {}
  }
  const electron = {
    app: { isPackaged: false },
    BrowserWindow: FakeWindow,
    WebContentsView: FakeView,
    nativeTheme: { shouldUseDarkColors: false },
    protocol: {},
    session: { defaultSession },
    shell: {},
    ...(Object.hasOwn(options, "systemPreferences")
      ? { systemPreferences: options.systemPreferences }
      : {}),
  };
  const ctx = {
    REPO_ROOT: "/repo",
    UI_SCHEME: "neha",
    LAUNCHER_URL: "neha://ui/desktop.html",
    SPACES_URL: "neha://ui/spaces.html",
    LAUNCHER_KEY: "launcher",
    model: selection.emptyModel(),
    spaces: new Map(),
    rootActive: false,
    activeKey: null,
    localOrigin: undefined,
    launcherView: undefined,
    pickerView: undefined,
    rootView: undefined,
    errorView: undefined,
    errorTarget: null,
    rootLoadError: null,
    rootOrigin: null,
    rootReturnKey: null,
    pickerOpen: false,
    installMenu: () => {},
    layout: () => {},
    maybeCapture: () => {},
    refreshSystemLocale: () => {},
    setOnline: () => {},
    effectiveLocale: () => "en-US",
    showMainWindow: () => {},
    log: (message) => logs.push(String(message)),
    labelFor: () => "Space",
    writeModel: (next) => {
      ctx.model = next;
      return next;
    },
    markKeepRunningNoticeSeen: () => true,
  };
  const lib = {
    URL,
    hidesOnClose: () => false,
    logs: { redactUrl: String },
    parseSpaceTitle: () => null,
    path,
    process: { platform, env: {} },
    selection,
  };
  const windows = createWindows({ ctx, electron, lib });
  windows.createWindow();
  return { windows, ctx, handlers, registrations, logs, views };
}

function addSpace(harness, options) {
  const origin = options.origin;
  const key = options.key ?? origin;
  const url = options.url ?? `${origin}/`;
  const remote = options.remote ?? { url };
  if (options.save) {
    harness.ctx.model = {
      ...harness.ctx.model,
      remotes: [...harness.ctx.model.remotes, remote],
    };
  }
  const entry = { key, view: null, origin, url, waiting: 0, online: true, lastUsed: 0 };
  entry.view = harness.windows.createView(url, entry, "space", null);
  harness.ctx.spaces.set(key, entry);
  if (options.active) harness.ctx.activeKey = key;
  return entry;
}

function mediaDetails(origin, mediaTypes = ["audio"]) {
  return {
    requestingUrl: `${origin}/`,
    securityOrigin: origin,
    isMainFrame: true,
    mediaTypes,
  };
}

function checkDetails(origin, mediaType) {
  const details = {
    requestingUrl: `${origin}/`,
    securityOrigin: origin,
    isMainFrame: true,
  };
  if (mediaType !== undefined) details.mediaType = mediaType;
  return details;
}

function requestOnce(harness, contents, permission, details) {
  const calls = [];
  harness.handlers.request(contents, permission, (allowed) => calls.push(allowed), details);
  return calls;
}

function flush() {
  return new Promise((resolve) => setImmediate(resolve));
}

test("the media permission policy allows only Space audio requests", () => {
  const allowedOrigins = new Set(["https://space.example"]);
  assert.equal(
    mediaRequestAllowed({
      permission: "media",
      pageKind: "space",
      origin: "https://space.example",
      mediaTypes: ["audio"],
      allowedOrigins,
    }),
    true,
  );
  for (const mediaTypes of [
    undefined,
    null,
    [],
    ["video"],
    ["audio", "video"],
    ["video", "audio"],
    ["unknown"],
  ]) {
    assert.equal(audioOnlyMediaTypes(mediaTypes), false, JSON.stringify(mediaTypes));
    assert.equal(
      mediaRequestAllowed({
        permission: "media",
        pageKind: "space",
        origin: "https://space.example",
        mediaTypes,
        allowedOrigins,
      }),
      false,
      JSON.stringify(mediaTypes),
    );
  }
  for (const permission of ["geolocation", "notifications", "display-capture", "midi"]) {
    assert.equal(
      mediaRequestAllowed({
        permission,
        pageKind: "space",
        origin: "https://space.example",
        mediaTypes: ["audio"],
        allowedOrigins,
      }),
      false,
      permission,
    );
  }
  for (const pageKind of ["root", "trusted", null]) {
    assert.equal(
      mediaRequestAllowed({
        permission: "media",
        pageKind,
        origin: "https://space.example",
        mediaTypes: ["audio"],
        allowedOrigins,
      }),
      false,
      String(pageKind),
    );
  }
  for (const origin of ["https://evil.example", "null", null]) {
    assert.equal(
      mediaRequestAllowed({
        permission: "media",
        pageKind: "space",
        origin,
        mediaTypes: ["audio"],
        allowedOrigins,
      }),
      false,
      String(origin),
    );
  }

  assert.equal(
    mediaCheckAllowed({
      permission: "media",
      pageKind: "space",
      origin: "https://space.example",
      mediaType: "audio",
      allowedOrigins,
    }),
    true,
  );
  for (const mediaType of ["video", "unknown", undefined, null]) {
    assert.equal(
      mediaCheckAllowed({
        permission: "media",
        pageKind: "space",
        origin: "https://space.example",
        mediaType,
        allowedOrigins,
      }),
      false,
      String(mediaType),
    );
  }
  assert.equal(
    mediaCheckAllowed({
      permission: "geolocation",
      pageKind: "space",
      origin: "https://space.example",
      mediaType: "audio",
      allowedOrigins,
    }),
    false,
  );
});

test("a permission requester's explicit security origin wins over its URL", () => {
  const originKey = selection.originKey;
  assert.equal(
    permissionRequesterOrigin(
      { securityOrigin: "https://space.example", requestingUrl: "https://evil.example/" },
      originKey,
    ),
    "https://space.example",
  );
  assert.equal(
    permissionRequesterOrigin(
      { securityOrigin: "null", requestingUrl: "https://space.example/" },
      originKey,
    ),
    null,
  );
  assert.equal(
    permissionRequesterOrigin(
      { requestingOrigin: "https://space.example", requestingUrl: "https://evil.example/" },
      originKey,
    ),
    "https://space.example",
  );
  assert.equal(
    permissionRequesterOrigin({ requestingUrl: "https://space.example/app?x=1" }, originKey),
    "https://space.example",
  );
  assert.equal(permissionRequesterOrigin({ securityOrigin: "not a url" }, originKey), null);
  assert.equal(
    permissionRequesterOrigin(
      { securityOrigin: "", requestingUrl: "https://space.example/" },
      originKey,
    ),
    null,
  );
  assert.equal(permissionOrigin("data:text/html,hi", originKey), null);
});

test("the request handler grants audio only to saved or live Space pages", () => {
  const harness = makeHarness();
  const spaceOrigin = "https://space.example";
  const saved = addSpace(harness, { origin: spaceOrigin, save: true, active: true });
  assert.deepEqual(
    requestOnce(harness, saved.view.webContents, "media", mediaDetails(spaceOrigin)),
    [true],
  );

  const localOrigin = "http://neha-local.localhost:7337";
  const local = addSpace(harness, { origin: localOrigin, key: selection.LOCAL_KEY });
  harness.ctx.localOrigin = localOrigin;
  assert.deepEqual(
    requestOnce(harness, local.view.webContents, "media", mediaDetails(localOrigin)),
    [true],
  );

  const singleOrigin = "https://neha.example.com";
  const single = addSpace(harness, {
    origin: singleOrigin,
    save: true,
    remote: { url: `${singleOrigin}/`, addressMode: "single_origin" },
  });
  assert.deepEqual(
    requestOnce(harness, single.view.webContents, "media", mediaDetails(singleOrigin)),
    [true],
  );

  // A saved remote Space is allowed from its own Space view even without a
  // live entry, and an active key can name a Space whose view is current.
  const savedOnlyOrigin = "https://saved-only.example";
  harness.ctx.model = {
    ...harness.ctx.model,
    remotes: [...harness.ctx.model.remotes, { url: `${savedOnlyOrigin}/` }],
  };
  const savedOnlyView = harness.windows.createView(`${savedOnlyOrigin}/`, null, "space");
  assert.deepEqual(
    requestOnce(harness, savedOnlyView.webContents, "media", mediaDetails(savedOnlyOrigin)),
    [true],
  );
  const activeOnlyOrigin = "https://active-only.example";
  harness.ctx.activeKey = activeOnlyOrigin;
  const activeOnlyView = harness.windows.createView(`${activeOnlyOrigin}/`, null, "space");
  assert.deepEqual(
    requestOnce(harness, activeOnlyView.webContents, "media", mediaDetails(activeOnlyOrigin)),
    [true],
  );

  // A Space view cannot use its own page to lend its origin to another site or
  // an opaque frame.
  const spaceView = saved.view.webContents;
  assert.deepEqual(requestOnce(harness, spaceView, "media", mediaDetails("https://evil.example")), [
    false,
  ]);
  assert.deepEqual(
    requestOnce(harness, spaceView, "media", {
      requestingUrl: `${spaceOrigin}/`,
      securityOrigin: "https://evil.example",
      isMainFrame: false,
      mediaTypes: ["audio"],
    }),
    [false],
  );
  assert.deepEqual(
    requestOnce(harness, spaceView, "media", {
      requestingUrl: `${spaceOrigin}/`,
      securityOrigin: "null",
      isMainFrame: true,
      mediaTypes: ["audio"],
    }),
    [false],
  );

  // A Space view whose origin is not saved or live is not a Space origin.
  const unknownView = harness.windows.createView("https://unknown.example/", null, "space");
  assert.deepEqual(
    requestOnce(harness, unknownView.webContents, "media", mediaDetails("https://unknown.example")),
    [false],
  );

  // Media must be audio alone; camera, mixed, empty, and missing lists fail.
  for (const mediaTypes of [["video"], ["audio", "video"], [], undefined]) {
    const details = {
      requestingUrl: `${spaceOrigin}/`,
      securityOrigin: spaceOrigin,
      isMainFrame: true,
      ...(mediaTypes === undefined ? {} : { mediaTypes }),
    };
    assert.deepEqual(
      requestOnce(harness, spaceView, "media", details),
      [false],
      JSON.stringify(mediaTypes),
    );
  }

  // Other permissions never pass, even from the Space page.
  for (const permission of ["geolocation", "notifications", "display-capture", "midi"]) {
    assert.deepEqual(
      requestOnce(harness, spaceView, permission, mediaDetails(spaceOrigin)),
      [false],
      permission,
    );
  }

  // The Console/root view shares a SingleOrigin Space's origin but is not a
  // Space page; launcher and picker pages are trusted pages and fail too.
  const rootView = harness.windows.createView(`${singleOrigin}/console`, null, "root");
  assert.deepEqual(
    requestOnce(harness, rootView.webContents, "media", mediaDetails(singleOrigin)),
    [false],
  );
  const trustedAtSpaceOrigin = harness.windows.createView(
    `${spaceOrigin}/desktop`,
    null,
    "trusted",
  );
  assert.deepEqual(
    requestOnce(harness, trustedAtSpaceOrigin.webContents, "media", mediaDetails(spaceOrigin)),
    [false],
  );
  for (const url of ["neha://ui/desktop.html", "neha://ui/spaces.html"]) {
    const trusted = harness.windows.createView(url);
    assert.deepEqual(
      requestOnce(harness, trusted.webContents, "media", mediaDetails("neha://ui")),
      [false],
      url,
    );
  }
  // A closed Space view or one the shell did not create cannot obtain media.
  const closedView = harness.windows.createView(`${spaceOrigin}/closed`, null, "space");
  closedView.webContents.isDestroyed = () => true;
  assert.deepEqual(
    requestOnce(harness, closedView.webContents, "media", mediaDetails(spaceOrigin)),
    [false],
  );
  assert.deepEqual(requestOnce(harness, null, "media", mediaDetails(spaceOrigin)), [false]);
});

test("the check handler applies the same Space rules and refuses video checks", () => {
  const harness = makeHarness();
  const spaceOrigin = "https://space.example";
  const saved = addSpace(harness, { origin: spaceOrigin, save: true, active: true });
  const contents = saved.view.webContents;
  assert.equal(
    harness.handlers.check(contents, "media", spaceOrigin, checkDetails(spaceOrigin, "audio")),
    true,
  );
  // The requestingOrigin argument alone identifies the frame when the details
  // omit securityOrigin.
  assert.equal(
    harness.handlers.check(contents, "media", spaceOrigin, {
      requestingUrl: `${spaceOrigin}/`,
      isMainFrame: true,
      mediaType: "audio",
    }),
    true,
  );
  // Video and unknown checks are not granted, so a camera-only page cannot
  // obtain a camera permission from the check path; the request handler also
  // refuses any media list containing video.
  for (const mediaType of ["video", "unknown", undefined]) {
    assert.equal(
      harness.handlers.check(contents, "media", spaceOrigin, checkDetails(spaceOrigin, mediaType)),
      false,
      String(mediaType),
    );
  }
  assert.equal(
    harness.handlers.check(
      contents,
      "media",
      "https://evil.example",
      checkDetails("https://evil.example", "audio"),
    ),
    false,
  );
  assert.equal(
    harness.handlers.check(contents, "media", "https://evil.example", {
      ...checkDetails(spaceOrigin, "audio"),
      securityOrigin: "https://evil.example",
    }),
    false,
  );
  for (const permission of ["geolocation", "notifications", "display-capture"]) {
    assert.equal(
      harness.handlers.check(contents, permission, spaceOrigin, {
        ...checkDetails(spaceOrigin, "audio"),
      }),
      false,
      permission,
    );
  }
  const rootView = harness.windows.createView(`${spaceOrigin}/console`, null, "root");
  assert.equal(
    harness.handlers.check(
      rootView.webContents,
      "media",
      spaceOrigin,
      checkDetails(spaceOrigin, "audio"),
    ),
    false,
  );
  const launcher = harness.windows.createView("neha://ui/desktop.html");
  assert.equal(
    harness.handlers.check(launcher.webContents, "media", "neha://ui", checkDetails("neha://ui")),
    false,
  );
  const unknownView = harness.windows.createView("https://unknown.example/", null, "space");
  assert.equal(
    harness.handlers.check(
      unknownView.webContents,
      "media",
      "https://unknown.example",
      checkDetails("https://unknown.example", "audio"),
    ),
    false,
  );
  assert.equal(
    harness.handlers.check(null, "media", spaceOrigin, checkDetails(spaceOrigin, "audio")),
    false,
  );
});

test("macOS asks for microphone consent and waits for its answer", async () => {
  const origin = "https://space.example";
  const asks = [];
  const pending = [];
  const harness = makeHarness({
    platform: "darwin",
    systemPreferences: {
      askForMediaAccess: (mediaType) => {
        asks.push(mediaType);
        return new Promise((resolve) => pending.push(resolve));
      },
    },
  });
  const entry = addSpace(harness, { origin, save: true, active: true });
  const results = [];
  harness.handlers.request(
    entry.view.webContents,
    "media",
    (allowed) => results.push(allowed),
    mediaDetails(origin),
  );
  assert.deepEqual(asks, ["microphone"]);
  assert.deepEqual(results, [], "the request waits for the macOS answer");
  pending[0](true);
  await flush();
  assert.deepEqual(results, [true]);

  harness.handlers.request(
    entry.view.webContents,
    "media",
    (allowed) => results.push(allowed),
    mediaDetails(origin),
  );
  assert.deepEqual(asks, ["microphone", "microphone"]);
  pending[1](false);
  await flush();
  assert.deepEqual(results, [true, false]);
  await flush();
  assert.deepEqual(results, [true, false], "each request answers the callback once");
});

test("macOS failures deny the request and non-macOS never asks", async () => {
  const origin = "https://space.example";
  const denied = makeHarness({
    platform: "darwin",
    systemPreferences: { askForMediaAccess: async () => false },
  });
  const deniedEntry = addSpace(denied, { origin, save: true, active: true });
  const deniedCalls = [];
  denied.handlers.request(
    deniedEntry.view.webContents,
    "media",
    (allowed) => deniedCalls.push(allowed),
    mediaDetails(origin),
  );
  await flush();
  assert.deepEqual(deniedCalls, [false]);

  const rejecting = makeHarness({
    platform: "darwin",
    systemPreferences: {
      askForMediaAccess: async () => {
        throw new Error("TCC unavailable");
      },
    },
  });
  const rejectingEntry = addSpace(rejecting, { origin, save: true, active: true });
  const rejectingCalls = [];
  rejecting.handlers.request(
    rejectingEntry.view.webContents,
    "media",
    (allowed) => rejectingCalls.push(allowed),
    mediaDetails(origin),
  );
  await flush();
  assert.deepEqual(rejectingCalls, [false]);
  assert.ok(rejecting.logs.some((line) => line.includes("microphone access")));

  const throwing = makeHarness({
    platform: "darwin",
    systemPreferences: {
      askForMediaAccess: () => {
        throw new Error("no TCC");
      },
    },
  });
  const throwingEntry = addSpace(throwing, { origin, save: true, active: true });
  const throwingCalls = [];
  throwing.handlers.request(
    throwingEntry.view.webContents,
    "media",
    (allowed) => throwingCalls.push(allowed),
    mediaDetails(origin),
  );
  assert.deepEqual(throwingCalls, [false]);

  const missing = makeHarness({ platform: "darwin", systemPreferences: null });
  const missingEntry = addSpace(missing, { origin, save: true, active: true });
  assert.deepEqual(
    requestOnce(missing, missingEntry.view.webContents, "media", mediaDetails(origin)),
    [false],
  );

  const asks = [];
  const linux = makeHarness({
    platform: "linux",
    systemPreferences: {
      askForMediaAccess: (mediaType) => {
        asks.push(mediaType);
        return Promise.resolve(false);
      },
    },
  });
  const linuxEntry = addSpace(linux, { origin, save: true, active: true });
  assert.deepEqual(requestOnce(linux, linuxEntry.view.webContents, "media", mediaDetails(origin)), [
    true,
  ]);
  assert.deepEqual(asks, [], "non-macOS never asks for system microphone consent");

  // macOS does not ask for a disallowed request, and a check never triggers an
  // asynchronous system prompt.
  const darwinAsks = [];
  const darwin = makeHarness({
    platform: "darwin",
    systemPreferences: {
      askForMediaAccess: (mediaType) => {
        darwinAsks.push(mediaType);
        return Promise.resolve(true);
      },
    },
  });
  const darwinEntry = addSpace(darwin, { origin, save: true, active: true });
  assert.deepEqual(
    requestOnce(darwin, darwinEntry.view.webContents, "media", mediaDetails(origin, ["video"])),
    [false],
  );
  assert.deepEqual(
    requestOnce(
      darwin,
      darwinEntry.view.webContents,
      "media",
      mediaDetails("https://evil.example"),
    ),
    [false],
  );
  assert.deepEqual(
    requestOnce(darwin, darwinEntry.view.webContents, "geolocation", mediaDetails(origin)),
    [false],
  );
  assert.equal(
    darwin.handlers.check(
      darwinEntry.view.webContents,
      "media",
      origin,
      checkDetails(origin, "audio"),
    ),
    true,
  );
  assert.deepEqual(darwinAsks, []);
});

test("creating the window again replaces permission handlers without stacking", () => {
  const harness = makeHarness();
  assert.equal(harness.registrations.request, 1);
  assert.equal(harness.registrations.check, 1);
  harness.windows.createWindow();
  assert.equal(harness.registrations.request, 2);
  assert.equal(harness.registrations.check, 2);
  const origin = "https://space.example";
  const entry = addSpace(harness, { origin, save: true, active: true });
  assert.deepEqual(requestOnce(harness, entry.view.webContents, "media", mediaDetails(origin)), [
    true,
  ]);
  assert.equal(
    harness.handlers.check(entry.view.webContents, "media", origin, checkDetails(origin, "audio")),
    true,
  );
});
