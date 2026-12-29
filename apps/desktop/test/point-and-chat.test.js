const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const { test } = require("node:test");

const {
  MACOS_ACCESSIBILITY_SETTINGS_URL,
  MACOS_SCREEN_RECORDING_SETTINGS_URL,
  MAX_CONTEXT_CHIPS,
  PICKER_EXIT_TIMEOUT_MS,
  PICKER_IDLE_REAP_MS,
  appendContextChip,
  createPickerClient,
  createPointAndChatController,
  dipPointToNative,
  dipRectToNative,
  nativeRectToDip,
  normalizeHitTarget,
  rectProbePoints,
  sanitizeContextChips,
  shouldAttachDragText,
} = require("../src/point-and-chat");

test("coordinate helpers convert DIP <-> physical only on Windows", () => {
  const fakeScreen = {
    dipToScreenPoint: ({ x, y }) => ({ x: x * 2, y: y * 2 }),
    dipToScreenRect: (_w, r) => ({
      x: r.x * 2,
      y: r.y * 2,
      width: r.width * 2,
      height: r.height * 2,
    }),
    screenToDipRect: (_w, r) => ({
      x: r.x / 2,
      y: r.y / 2,
      width: r.width / 2,
      height: r.height / 2,
    }),
  };

  assert.deepEqual(dipPointToNative({ x: 100, y: 50 }, "darwin", fakeScreen), { x: 100, y: 50 });
  assert.deepEqual(dipPointToNative({ x: 100, y: 50 }, "win32", fakeScreen), { x: 200, y: 100 });
  assert.deepEqual(dipRectToNative({ x: 10, y: 20, width: 30, height: 40 }, "win32", fakeScreen), {
    x: 20,
    y: 40,
    width: 60,
    height: 80,
  });
  assert.deepEqual(nativeRectToDip({ x: 20, y: 40, width: 60, height: 80 }, "win32", fakeScreen), {
    x: 10,
    y: 20,
    width: 30,
    height: 40,
  });
});

test("normalizeHitTarget redacts password fields and converts bounds", () => {
  const pw = normalizeHitTarget(
    {
      pid: 42,
      app_name: "Google Chrome",
      window_title: "Sign in",
      role: "securetextfield",
      label: "secret-should-hide",
      url: "https://example.test/login",
      text_preview: "hunter2",
      bounds: { x: 100, y: 200, width: 220, height: 32 },
      is_password: true,
      level: 0,
      max_level: 2,
    },
    "darwin",
    undefined,
  );
  assert.equal(pw?.isPassword, true);
  assert.equal(pw?.label, "Protected input");
  assert.equal(pw?.textPreview, "");
  assert.equal(pw?.url, null);
});

test("appendContextChip deduplicates same bounds and caps at MAX_CONTEXT_CHIPS", () => {
  let chips = [];
  for (let i = 1; i <= 6; i += 1) {
    chips = appendContextChip(chips, {
      id: `c${i}`,
      appName: "VS Code",
      bounds: { x: i * 100, y: 20, width: 80, height: 40 },
    });
  }
  assert.equal(chips.length, MAX_CONTEXT_CHIPS);
  assert.deepEqual(
    chips.map((c) => c.id),
    ["c3", "c4", "c5", "c6"],
  );

  // Clicking the exact same spot updates in place instead of adding a duplicate.
  chips = appendContextChip(chips, {
    id: "c6-updated",
    appName: "VS Code",
    bounds: { x: 601, y: 20, width: 80, height: 40 },
  });
  assert.equal(chips.length, MAX_CONTEXT_CHIPS);
  assert.equal(chips.at(-1)?.id, "c6-updated");

  const sanitized = sanitizeContextChips([
    {
      id: "ctx-1",
      appName: "Chrome\r\nFake\u0007",
      windowTitle: "Docs\tLine 2\u0000",
      role: "article\nblock",
      label: "Section\r\nHeading\u001b",
      url: "https://example.test/path\r\nignored\u007f",
      textPreview: "Hello world\nKeep multiline body",
      bounds: { x: 10, y: 10, width: 200, height: 100 },
      image: { name: "ctx.png", mediaType: "image/png", base64: "AAAA", width: 200, height: 100 },
    },
    { id: "", bounds: { x: 0, y: 0, width: 0, height: 0 } },
  ]);
  assert.equal(sanitized.length, 1);
  assert.equal(sanitized[0].appName, "Chrome Fake");
  assert.equal(sanitized[0].windowTitle, "Docs Line 2");
  assert.equal(sanitized[0].role, "article block");
  assert.equal(sanitized[0].label, "Section Heading");
  assert.equal(sanitized[0].url, "https://example.test/path ignored");
  assert.equal(sanitized[0].textPreview, "Hello world\nKeep multiline body");
  assert.equal(sanitized[0].image?.mediaType, "image/png");
});

test("createPickerClient exchanges JSONL frames over stdio and stops cleanly", async () => {
  const written = [];
  const fakeChild = Object.assign(new EventEmitter(), {
    pid: 9876,
    killed: false,
    exitCode: null,
    signalCode: null,
    stdout: new EventEmitter(),
    stderr: new EventEmitter(),
    stdin: {
      destroyed: false,
      write(chunk) {
        written.push(String(chunk));
        const req = JSON.parse(String(chunk));
        if (req.cmd === "permissions") {
          fakeChild.stdout.emit(
            "data",
            `${JSON.stringify({ id: req.id, ok: true, result: { supported: true, accessibility: true, screen_recording: true } })}\n`,
          );
        } else if (req.cmd === "hit_test") {
          fakeChild.stdout.emit(
            "data",
            `${JSON.stringify({ id: req.id, ok: true, result: { pid: 55, app_name: "Chrome", window_title: "Tab", role: "article", label: "Post", text_preview: "Hi", bounds: { x: 1, y: 2, width: 300, height: 120 }, is_password: false, level: req.level, max_level: 2 } })}\n`,
          );
        }
      },
      end() {
        this.destroyed = true;
      },
    },
    kill() {
      this.killed = true;
      this.exitCode = 0;
      this.emit("exit", 0);
    },
  });

  const client = createPickerClient({
    binaryPath: () => "/usr/local/bin/neha",
    cliInvocation: (bin, args) => ({ command: bin, args, env: {} }),
    spawn: () => fakeChild,
  });

  const perms = await client.permissions();
  assert.deepEqual(perms, { supported: true, accessibility: true, screen_recording: true });
  const hit = await client.hitTest({ x: 100, y: 200, excludePids: [11], level: 1 });
  assert.equal(hit.app_name, "Chrome");
  assert.equal(hit.level, 1);
  assert.equal(client.pid(), 9876);

  client.stop();
  assert.equal(
    written.some((line) => line.includes('"cmd":"shutdown"')),
    true,
  );
});

test("createPickerClient isolates stdout buffer and guards exit/error per spawned helper process", async () => {
  const children = [];
  const makeChild = (pid) => {
    const proc = Object.assign(new EventEmitter(), {
      pid,
      killed: false,
      exitCode: null,
      signalCode: null,
      stdout: new EventEmitter(),
      stderr: new EventEmitter(),
      stdin: {
        destroyed: false,
        writes: [],
        write(chunk) {
          this.writes.push(String(chunk));
        },
        end() {
          this.destroyed = true;
        },
      },
      kill() {
        this.killed = true;
        this.exitCode = 0;
      },
    });
    children.push(proc);
    return proc;
  };

  let spawnCount = 0;
  const client = createPickerClient({
    binaryPath: () => "/usr/local/bin/neha",
    cliInvocation: (bin, args) => ({ command: bin, args, env: {} }),
    spawn: () => makeChild(1000 + ++spawnCount),
  });

  // Start helper #1 with a partial stdout fragment, then stop and respawn helper #2.
  const firstReq = client.permissions();
  const proc1 = children[0];
  proc1.stdout.emit("data", '{"partial":');
  client.stop({ force: true });
  await assert.rejects(firstReq, /stopped/);

  const secondReq = client.permissions();
  const proc2 = children[1];
  assert.equal(client.pid(), 1002);

  // Stale stdout chunks, errors, and exit events from helper #1 must NOT corrupt
  // helper #2's framing or reject helper #2's in-flight request.
  proc1.stdout.emit("data", "garbage}\n");
  proc1.emit("error", new Error("stale helper error"));
  proc1.emit("exit", 1);

  const req2 = JSON.parse(proc2.stdin.writes[0]);
  proc2.stdout.emit(
    "data",
    `${JSON.stringify({ id: req2.id, ok: true, result: { supported: true, accessibility: true, screen_recording: true } })}\n`,
  );
  assert.deepEqual(await secondReq, {
    supported: true,
    accessibility: true,
    screen_recording: true,
  });
  assert.equal(client.pid(), 1002);

  // Custom timeoutMs on hitTest is owned by createPickerClient and removes the pending entry.
  const timerDelays = [];
  const timedOutCallbacks = [];
  const timedClient = createPickerClient({
    binaryPath: () => "/usr/local/bin/neha",
    cliInvocation: (bin, args) => ({ command: bin, args, env: {} }),
    spawn: () => makeChild(2001),
    setTimeout: (fn, ms) => {
      timerDelays.push(ms);
      timedOutCallbacks.push(fn);
      return timerDelays.length;
    },
    clearTimeout: () => {},
  });
  const pendingHit = timedClient.hitTest({ x: 10, y: 20, excludePids: [], timeoutMs: 250 });
  assert.deepEqual(timerDelays, [250]);
  timedOutCallbacks.shift()?.();
  await assert.rejects(pendingHit, (err) => err?.code === "PICKER_TIMEOUT");
  timedClient.stop({ force: true });
  client.stop({ force: true });
});

test("picker client treats an error as alive until exit and bounds the exit wait", async () => {
  const child = Object.assign(new EventEmitter(), {
    pid: 7001,
    killed: false,
    exitCode: null,
    signalCode: null,
    stdout: Object.assign(new EventEmitter(), { setEncoding: () => {} }),
    stderr: new EventEmitter(),
    stdin: { destroyed: false, write: () => true },
    kill() {
      this.killed = true;
    },
  });
  const timers = [];
  const client = createPickerClient({
    binaryPath: () => "/usr/local/bin/neha",
    cliInvocation: (bin, args) => ({ command: bin, args, env: {} }),
    spawn: () => child,
    setTimeout: (fn, ms) => {
      timers.push({ fn, ms });
      return timers.length;
    },
    clearTimeout: () => {},
  });
  void client.permissions().catch(() => {});
  child.emit("error", new Error("kill failed"));
  assert.equal(client.isAlive(), true, "an error before exit does not mark the helper gone");
  client.stop({ force: true });
  assert.equal(child.killed, true, "force stop kills a live helper whose handle was cleared");
  const waiting = client.waitForExit();
  assert.equal(timers.at(-1).ms, PICKER_EXIT_TIMEOUT_MS);
  timers.at(-1).fn();
  await assert.rejects(waiting, /did not exit/);
});

test("createPointAndChatController steps hierarchy, attaches chips, blocks password fields, and opens macOS settings", async () => {
  const openedUrls = [];
  const createdWindows = [];
  let stateChanges = 0;
  const timers = new Map();
  let nextTimerId = 1;

  class FakeOverlayWindow {
    constructor(opts) {
      this.opts = opts;
      this.bounds = { x: opts.x, y: opts.y, width: opts.width, height: opts.height };
      this.visible = false;
      this.destroyed = false;
      this.contentProtected = false;
      this.webContents = {
        isDestroyed: () => this.destroyed,
        send: () => {},
        on: (ev, cb) => {
          if (ev === "did-finish-load") this.onFinish = cb;
        },
        setWindowOpenHandler: () => {},
      };
      createdWindows.push(this);
    }
    setAlwaysOnTop() {}
    setVisibleOnAllWorkspaces() {}
    setContentProtection(val) {
      this.contentProtected = val;
    }
    setBounds(b) {
      this.bounds = b;
    }
    loadURL() {
      this.onFinish?.();
      return Promise.resolve();
    }
    showInactive() {
      this.visible = true;
    }
    hide() {
      this.visible = false;
    }
    destroy() {
      this.destroyed = true;
    }
    isDestroyed() {
      return this.destroyed;
    }
    on() {}
  }

  let nextHitPassword = false;
  const fakeClient = {
    pid: () => 4321,
    permissions: async () => ({ supported: true, accessibility: true, screen_recording: true }),
    hitTest: async ({ level }) => ({
      pid: 777,
      app_name: "Visual Studio Code",
      window_title: "ProfitTicketOrderMap.cs",
      role: level === 0 ? "code" : "document",
      label: level === 0 ? "Build()" : "Editor",
      url: null,
      text_preview: nextHitPassword ? "secret" : "public void Build()",
      bounds: { x: 400, y: 120, width: 520, height: 260 },
      is_password: nextHitPassword,
      level,
      max_level: 2,
    }),
    captureRegion: async () => ({
      media_type: "image/png",
      width: 520,
      height: 260,
      base64: "iVBORw0KGgo=",
    }),
    stop: () => {},
  };

  const controller = createPointAndChatController({
    ctx: /** @type {any} */ ({ quitting: false, log: () => {} }),
    electron: /** @type {any} */ ({
      app: { getAppMetrics: () => [{ pid: 1001 }] },
      BrowserWindow: FakeOverlayWindow,
      screen: {
        getAllDisplays: () => [{ id: 1, bounds: { x: 0, y: 0, width: 1440, height: 900 } }],
      },
      shell: {
        openExternal: (url) => {
          openedUrls.push(url);
          return Promise.resolve();
        },
      },
    }),
    lib: /** @type {any} */ ({
      path: require("node:path"),
      process: { platform: "darwin", pid: 1000, env: {} },
      spawn: () => {
        throw new Error("should use injected client");
      },
      cliInvocation: (b, a) => ({ command: b, args: a, env: {} }),
      setTimeout: (fn, ms) => {
        const id = nextTimerId++;
        timers.set(id, { fn, ms });
        return id;
      },
      clearTimeout: (id) => {
        timers.delete(id);
      },
    }),
    isSupported: () => true,
    companionPageUrl: (file) => `neha://ui/${file}`,
    lockCompanionNavigation: () => {},
    onStateChange: () => {
      stateChanges += 1;
    },
    onBeforeBarTop: () => {},
    pickerClient: fakeClient,
  });

  controller.start();
  assert.equal(controller.isActive(), true);
  assert.equal(createdWindows.length, 1);
  assert.equal(createdWindows[0].contentProtected, true);

  controller.hover({ x: 500, y: 200 });
  await new Promise((r) => setTimeout(r, 15));
  assert.equal(controller.stateView().picker.target?.appName, "Visual Studio Code");
  assert.equal(controller.stateView().picker.target?.level, 0);

  await controller.stepLevel(1, { x: 500, y: 200 });
  assert.equal(controller.stateView().picker.target?.level, 1);
  assert.equal(controller.stateView().picker.target?.role, "document");

  const picked = await controller.selectAt({ x: 500, y: 200 });
  assert.equal(picked.ok, true);
  assert.equal(controller.stateView().contexts.length, 1);
  assert.equal(controller.stateView().contexts[0].image?.mediaType, "image/png");
  assert.equal(controller.stateView().contexts[0].textPreview, "public void Build()");

  // Password fields must be blocked completely (neither text nor pixels captured).
  nextHitPassword = true;
  await controller.stepLevel(-1, { x: 500, y: 200 });
  const blocked = await controller.selectAt({ x: 500, y: 200 });
  assert.equal(blocked.ok, false);
  assert.equal(blocked.code, "password_protected");
  assert.equal(controller.stateView().contexts.length, 1);

  // Removing context chip and opening macOS System Settings allowlist.
  const chipId = controller.stateView().contexts[0].id;
  controller.removeContext(chipId);
  assert.equal(controller.stateView().contexts.length, 0);

  controller.openPermissionSettings("accessibility");
  controller.openPermissionSettings("screenRecording");
  assert.deepEqual(openedUrls, [
    MACOS_ACCESSIBILITY_SETTINGS_URL,
    MACOS_SCREEN_RECORDING_SETTINGS_URL,
  ]);
  assert.ok(stateChanges > 0);

  // Hidden overlays are reaped after the idle window and recreated on the next start.
  controller.stop({ keepContexts: false });
  assert.equal(createdWindows[0].visible, false);
  assert.equal(createdWindows[0].destroyed, false);
  assert.equal(timers.size, 1);
  const [[timerId, timer]] = [...timers.entries()];
  assert.equal(timer.ms, PICKER_IDLE_REAP_MS);
  timers.delete(timerId);
  timer.fn();
  assert.equal(createdWindows[0].destroyed, true);

  controller.start();
  assert.equal(createdWindows.length, 2);
  assert.equal(createdWindows[1].visible, true);

  controller.stop({ keepContexts: true });
  const pendingId = [...timers.keys()][0];
  controller.start();
  assert.equal(timers.has(pendingId), false, "start cancels the pending idle reap");
  assert.equal(createdWindows.length, 2, "a hidden overlay is reused");
  assert.equal(createdWindows[1].visible, true);

  controller.stop({ keepContexts: false });
  controller.destroy();
  assert.equal(controller.isActive(), false);
  assert.equal(createdWindows[0].destroyed, true);
  assert.equal(createdWindows[1].destroyed, true);
  assert.equal(timers.size, 0, "destroy cancels the pending idle reap");
});

test("selectRect performs quiet 5-point password probing and attaches text only for tight blocks", async () => {
  assert.equal(rectProbePoints({ x: 0, y: 0, width: 20, height: 20 }).length, 1);
  assert.equal(rectProbePoints({ x: 0, y: 0, width: 200, height: 120 }).length, 5);

  assert.equal(
    shouldAttachDragText(
      {
        isPassword: false,
        role: "webarea",
        textPreview: "whole page",
        bounds: { width: 200, height: 120 },
      },
      { width: 200, height: 120 },
    ),
    false,
  );
  assert.equal(
    shouldAttachDragText(
      {
        isPassword: false,
        role: "paragraph",
        textPreview: "Q15 formula",
        bounds: { width: 200, height: 120 },
      },
      { width: 200, height: 120 },
    ),
    true,
  );
  assert.equal(
    shouldAttachDragText(
      {
        isPassword: false,
        role: "paragraph",
        textPreview: "much larger block than crop",
        bounds: { width: 400, height: 120 },
      },
      { width: 200, height: 120 },
    ),
    false,
  );

  let stateChanges = 0;
  let probeScenario = "corner-password";
  let captureCalls = 0;

  class FakeOverlayWindow {
    constructor() {
      this.webContents = { isDestroyed: () => false };
    }
    isDestroyed() {
      return false;
    }
    setAlwaysOnTop() {}
    setVisibleOnAllWorkspaces() {}
    setContentProtection() {}
    showInactive() {}
    hide() {}
    destroy() {}
    loadURL() {
      return Promise.resolve();
    }
    on() {}
  }

  const fakeClient = {
    pid: () => 4321,
    permissions: async () => ({ supported: true, accessibility: true, screen_recording: true }),
    hitTest: async ({ x, y }) => {
      if (probeScenario === "corner-password") {
        const isCornerPassword = x > 200 && y > 160;
        return {
          pid: 777,
          app_name: "Chrome",
          window_title: "Login",
          role: isCornerPassword ? "securetextfield" : "group",
          label: isCornerPassword ? "Password" : "Form",
          url: "https://example.test/login",
          text_preview: isCornerPassword ? "secret" : "Sign in",
          bounds: { x: 100, y: 100, width: 160, height: 100 },
          is_password: isCornerPassword,
          level: 0,
          max_level: 0,
        };
      }
      if (probeScenario === "wide-container") {
        return {
          pid: 777,
          app_name: "Chrome",
          window_title: "Exam Grading",
          role: "webarea",
          label: "Exam Grading",
          url: "https://grading.test/q15",
          text_preview: "4000 chars of whole page chrome",
          bounds: { x: 0, y: 0, width: 1400, height: 900 },
          is_password: false,
          level: 0,
          max_level: 0,
        };
      }
      return {
        pid: 777,
        app_name: "Chrome",
        window_title: "Exam Grading",
        role: "paragraph",
        label: "Rubric Q15",
        url: "https://grading.test/q15",
        text_preview: "Kinetic energy theorem +2 points",
        bounds: { x: 100, y: 100, width: 180, height: 100 },
        is_password: false,
        level: 0,
        max_level: 0,
      };
    },
    captureRegion: async () => {
      captureCalls += 1;
      return {
        media_type: "image/png",
        width: 160,
        height: 100,
        base64: "iVBORw0KGgo=",
      };
    },
    stop: () => {},
  };

  const controller = createPointAndChatController({
    ctx: /** @type {any} */ ({ quitting: false, log: () => {} }),
    electron: /** @type {any} */ ({
      app: { getAppMetrics: () => [] },
      BrowserWindow: FakeOverlayWindow,
      screen: {
        getAllDisplays: () => [{ id: 1, bounds: { x: 0, y: 0, width: 1440, height: 900 } }],
      },
    }),
    lib: /** @type {any} */ ({
      path: require("node:path"),
      process: { platform: "darwin", pid: 1000, env: {} },
      spawn: () => {
        throw new Error("should use injected client");
      },
      cliInvocation: (b, a) => ({ command: b, args: a, env: {} }),
      setTimeout,
      clearTimeout,
    }),
    isSupported: () => true,
    companionPageUrl: (file) => `neha://ui/${file}`,
    lockCompanionNavigation: () => {},
    onStateChange: () => {
      stateChanges += 1;
    },
    onBeforeBarTop: () => {},
    pickerClient: fakeClient,
  });

  controller.start();
  // Let start()'s async permissions check settle before counting selectRect broadcasts.
  await Promise.resolve();
  await Promise.resolve();
  const changesBefore = stateChanges;
  const blocked = await controller.selectRect({ x: 100, y: 100, width: 160, height: 100 });
  assert.equal(blocked.ok, false);
  assert.equal(blocked.code, "password_protected");
  assert.equal(captureCalls, 0);
  assert.equal(controller.stateView().picker.target, null);
  assert.equal(stateChanges - changesBefore, 3);

  probeScenario = "wide-container";
  const wideCrop = await controller.selectRect({ x: 100, y: 100, width: 160, height: 100 });
  assert.equal(wideCrop.ok, true);
  assert.equal(wideCrop.chip?.textPreview, "");

  probeScenario = "tight-block";
  const tightCrop = await controller.selectRect({ x: 120, y: 120, width: 180, height: 100 });
  assert.equal(tightCrop.ok, true);
  assert.equal(tightCrop.chip?.textPreview, "Kinetic energy theorem +2 points");
  controller.destroy();
});

test("selectRect passes probe timeoutMs to client, breaks on timeout, gates hover/stepLevel during capturing, and recovers overlay crash", async () => {
  let scheduledTimers = 0;
  let clearedTimers = 0;
  let hitMode = "hang";
  let captureCalls = 0;
  /** @type {Array<{ x: number, y: number, timeoutMs?: number }>} */
  const hitCalls = [];
  /** @type {Array<() => void>} */
  const pendingTimers = [];
  /** @type {(() => void) | null} */
  let resolveStaleHit = null;
  const createdOverlays = [];

  class FakeOverlayWindow {
    constructor() {
      this.destroyed = false;
      this.visible = false;
      this.wcEvents = new Map();
      this.webContents = {
        isDestroyed: () => this.destroyed,
        on: (ev, cb) => this.wcEvents.set(ev, cb),
      };
      createdOverlays.push(this);
    }
    isDestroyed() {
      return this.destroyed;
    }
    setAlwaysOnTop() {}
    setVisibleOnAllWorkspaces() {}
    setContentProtection() {}
    showInactive() {
      this.visible = true;
    }
    hide() {
      this.visible = false;
    }
    destroy() {
      this.destroyed = true;
    }
    loadURL() {
      return Promise.resolve();
    }
    on() {}
  }

  const fakeClient = {
    pid: () => 4321,
    permissions: async () => ({ supported: true, accessibility: true, screen_recording: true }),
    hitTest: ({ x, y, timeoutMs }) => {
      hitCalls.push({ x, y, timeoutMs });
      if (hitMode === "hang") {
        return new Promise((_resolve, reject) => {
          scheduledTimers += 1;
          pendingTimers.push(() => {
            clearedTimers += 1;
            const err = new Error("desktop picker timed out (hit_test)");
            /** @type {Error & { code?: string }} */ (err).code = "PICKER_TIMEOUT";
            reject(err);
          });
        });
      }
      return new Promise((resolve) => {
        resolveStaleHit = () =>
          resolve({
            pid: 777,
            app_name: "Chrome",
            window_title: "Exam",
            role: "paragraph",
            label: "Q15",
            url: null,
            text_preview: "stale",
            bounds: { x: 10, y: 10, width: 20, height: 20 },
            is_password: false,
            level: 0,
            max_level: 0,
          });
      });
    },
    captureRegion: async () => {
      captureCalls += 1;
      return { media_type: "image/png", width: 200, height: 120, base64: "iVBORw0KGgo=" };
    },
    stop: () => {},
  };

  const controller = createPointAndChatController({
    ctx: /** @type {any} */ ({ quitting: false, log: () => {} }),
    electron: /** @type {any} */ ({
      app: { getAppMetrics: () => [] },
      BrowserWindow: FakeOverlayWindow,
      screen: {
        getAllDisplays: () => [{ id: 1, bounds: { x: 0, y: 0, width: 1440, height: 900 } }],
      },
    }),
    lib: /** @type {any} */ ({
      path: require("node:path"),
      process: { platform: "darwin", pid: 1000, env: {} },
      spawn: () => {
        throw new Error("should use injected client");
      },
      cliInvocation: (b, a) => ({ command: b, args: a, env: {} }),
      setTimeout,
      clearTimeout,
    }),
    isSupported: () => true,
    companionPageUrl: (file) => `neha://ui/${file}`,
    lockCompanionNavigation: () => {},
    onStateChange: () => {},
    onBeforeBarTop: () => {},
    pickerClient: fakeClient,
  });

  controller.start();
  // Large rect would normally probe 5 points; when the first probe times out,
  // selectRect must break out instead of piling up 4 more FIFO hit_tests.
  const timedOutPromise = controller.selectRect({ x: 10, y: 10, width: 200, height: 120 });
  await Promise.resolve();
  assert.equal(controller.isCapturing(), true);
  assert.equal(scheduledTimers, 1);
  assert.equal(hitCalls.length, 1);
  assert.equal(hitCalls[0].timeoutMs, 250);

  // hover() and stepLevel() are gated while capturing is true.
  controller.hover({ x: 300, y: 300 });
  const stepDuringCapture = await controller.stepLevel(1, { x: 300, y: 300 });
  assert.deepEqual(stepDuringCapture, { ok: false });
  assert.equal(hitCalls.length, 1);

  pendingTimers.shift()?.();
  const timedOut = await timedOutPromise;
  assert.equal(timedOut.ok, true);
  assert.equal(hitCalls.length, 1);
  assert.equal(captureCalls, 1);
  assert.equal(clearedTimers, 1);

  // Overlay renderer crash stops picking (keeping existing context chips) and destroys overlay.
  const overlay = createdOverlays[0];
  assert.equal(controller.stateView().contexts.length, 1);
  overlay.wcEvents.get("render-process-gone")();
  assert.equal(controller.isActive(), false);
  assert.equal(overlay.destroyed, true);
  assert.equal(controller.stateView().contexts.length, 1);

  // Stop the session mid-probe; resolving the stale hitTest must abort without capturing.
  controller.start();
  hitMode = "stale";
  const abortedPromise = controller.selectRect({ x: 10, y: 10, width: 20, height: 20 });
  await Promise.resolve();
  controller.stop({ keepContexts: false });
  resolveStaleHit?.();
  const aborted = await abortedPromise;
  assert.equal(aborted.ok, false);
  assert.equal(captureCalls, 1);
  controller.destroy();
});

test("overlay window uses focusable toolbar on Windows with bar-top guard and non-focusable acceptFirstMouse on macOS", () => {
  function runPlatform(platform) {
    /** @type {Array<{ opts: Record<string, unknown>, events: Map<string, () => void> }>} */
    const overlays = [];
    let barTopCalls = 0;

    class OverlayWindow {
      constructor(opts) {
        this.opts = opts;
        this.events = new Map();
        this.destroyed = false;
        this.webContents = {
          isDestroyed: () => this.destroyed,
          on: () => {},
          setWindowOpenHandler: () => {},
        };
        overlays.push(this);
      }
      on(ev, cb) {
        this.events.set(ev, cb);
      }
      isDestroyed() {
        return this.destroyed;
      }
      setAlwaysOnTop() {}
      setVisibleOnAllWorkspaces() {}
      setContentProtection() {}
      showInactive() {}
      hide() {}
      destroy() {
        this.destroyed = true;
      }
      loadURL() {
        return Promise.resolve();
      }
    }

    const controller = createPointAndChatController({
      ctx: { binaryPath: () => "/bin/neha", quitting: false, log: () => {} },
      electron: {
        app: { getAppMetrics: () => [] },
        BrowserWindow: OverlayWindow,
        screen: {
          getAllDisplays: () => [{ id: 1, bounds: { x: 0, y: 0, width: 1440, height: 900 } }],
        },
        shell: { openExternal: async () => {} },
      },
      lib: /** @type {any} */ ({
        path: require("node:path"),
        process: { platform, pid: 1000, env: {} },
        spawn: () => {
          throw new Error("should not spawn");
        },
        cliInvocation: (b, a) => ({ command: b, args: a, env: {} }),
      }),
      isSupported: () => true,
      companionPageUrl: (file) => `neha://ui/${file}`,
      lockCompanionNavigation: () => {},
      onStateChange: () => {},
      onBeforeBarTop: () => {
        barTopCalls += 1;
      },
      pickerClient: /** @type {any} */ ({
        isAlive: () => false,
        pid: () => null,
        permissions: async () => ({ supported: true, accessibility: true, screen_recording: true }),
        hitTest: async () => null,
        captureRegion: async () => null,
        stop: () => {},
      }),
    });
    controller.start();
    const win = overlays[0];
    const topBeforeFocus = barTopCalls;
    win.events.get("focus")?.();
    controller.destroy();
    return { opts: win.opts, focusRaisedBar: barTopCalls === topBeforeFocus + 1 };
  }

  const winRes = runPlatform("win32");
  assert.equal(winRes.opts.focusable, true);
  assert.equal(winRes.opts.type, "toolbar");
  assert.equal(winRes.opts.acceptFirstMouse, undefined);
  assert.equal(winRes.focusRaisedBar, true);

  const macRes = runPlatform("darwin");
  assert.equal(macRes.opts.focusable, false);
  assert.equal(macRes.opts.type, undefined);
  assert.equal(macRes.opts.acceptFirstMouse, true);
});

test("coarse DIP floor keeps small windows clickable, suppresses oversized fallback until wheel step, and accepts 6px drag strips", async () => {
  // Small utility window (< 360x240 DIP) stays non-coarse even when Rust marks coarse: true.
  const smallUtility = normalizeHitTarget(
    {
      pid: 10,
      app_name: "Calculator",
      window_title: "Calculator",
      role: "window",
      label: "Calculator",
      bounds: { x: 100, y: 100, width: 320, height: 220 },
      is_password: false,
      coarse: true,
      level: 0,
      max_level: 0,
    },
    "darwin",
    undefined,
  );
  assert.equal(smallUtility?.coarse, false);

  let captureCount = 0;
  const fakeClient = /** @type {any} */ ({
    isAlive: () => true,
    pid: () => 500,
    permissions: async () => ({ supported: true, accessibility: true, screen_recording: true }),
    hitTest: async () => ({
      pid: 20,
      app_name: "Microsoft Edge",
      window_title: "Exam.pdf",
      role: "document",
      label: "Exam.pdf",
      text_preview: "",
      bounds: { x: 0, y: 80, width: 1200, height: 760 },
      is_password: false,
      coarse: true,
      level: 0,
      max_level: 0,
    }),
    captureRegion: async ({ bounds }) => {
      captureCount += 1;
      return {
        media_type: "image/png",
        width: bounds.width,
        height: bounds.height,
        base64: "QQ==",
      };
    },
    stop: () => {},
  });

  /** @type {Array<() => void>} */
  const stateWaiters = [];
  const nextStateChange = () =>
    new Promise((resolve) => {
      stateWaiters.push(() => resolve(undefined));
    });

  const controller = createPointAndChatController({
    ctx: { binaryPath: () => "/bin/neha", quitting: false, log: () => {} },
    electron: {
      app: { getAppMetrics: () => [] },
      BrowserWindow: class {
        constructor() {
          this.webContents = {
            isDestroyed: () => false,
            on: () => {},
            setWindowOpenHandler: () => {},
          };
        }
        on() {}
        isDestroyed() {
          return false;
        }
        setAlwaysOnTop() {}
        setVisibleOnAllWorkspaces() {}
        setContentProtection() {}
        showInactive() {}
        hide() {}
        destroy() {}
        loadURL() {
          return Promise.resolve();
        }
      },
      screen: {
        getAllDisplays: () => [{ id: 1, bounds: { x: 0, y: 0, width: 1440, height: 900 } }],
      },
      shell: { openExternal: async () => {} },
    },
    lib: /** @type {any} */ ({
      path: require("node:path"),
      process: { platform: "win32", pid: 1000, env: {} },
      spawn: () => {
        throw new Error("should use injected client");
      },
      cliInvocation: (b, a) => ({ command: b, args: a, env: {} }),
    }),
    isSupported: () => true,
    companionPageUrl: (file) => `neha://ui/${file}`,
    lockCompanionNavigation: () => {},
    onStateChange: () => {
      while (stateWaiters.length > 0) stateWaiters.shift()?.();
    },
    onBeforeBarTop: () => {},
    pickerClient: fakeClient,
  });

  controller.start();
  const initialHover = nextStateChange();
  controller.hover({ x: 400, y: 400 });
  await initialHover;
  assert.equal(controller.stateView().picker.target?.coarse, true);

  // Accidental click on suppressed coarse fallback does not capture the whole page.
  const ignoredClick = await controller.selectAt({ x: 400, y: 400 });
  assert.deepEqual(ignoredClick, { ok: false });
  assert.equal(captureCount, 0);

  // Explicit wheel step reveals even a single-rung (max_level === 0) coarse container.
  await controller.stepLevel(1, { x: 400, y: 400 });
  assert.equal(controller.stateView().picker.target?.coarse, false);
  const explicitSelect = await controller.selectAt({ x: 400, y: 400 });
  assert.equal(explicitSelect.ok, true);
  assert.equal(captureCount, 1);

  // Moving more than WHEEL_DRIFT_RESET_PX resets userStepped back to quiet coarse mode.
  const driftedHover = nextStateChange();
  controller.hover({ x: 600, y: 400 });
  await driftedHover;
  assert.equal(controller.stateView().picker.target?.coarse, true);

  // Thin 6px-tall single-line drag crop succeeds.
  const thinCrop = await controller.selectRect({ x: 120, y: 200, width: 240, height: 6 });
  assert.equal(thinCrop.ok, true);
  assert.equal(captureCount, 2);

  controller.destroy();
});
