// Native Desktop Point-and-Chat coordinator: manages the persistent
// `neha computer pick-desktop` accessibility helper, per-display transparent
// highlight overlays, semantic parent-chain stepping, and dual-track context
// chips (cropped screenshot + structured accessibility text).

const MAX_CONTEXT_CHIPS = 4;
const MAX_CHIP_TEXT_CHARS = 4_000;
const MAX_CHIP_IMAGE_BYTES = 4 * 1024 * 1024;
const ALLOWED_CHIP_IMAGE_TYPES = new Set(["image/png", "image/jpeg", "image/webp"]);
// biome-ignore lint/suspicious/noControlCharactersInRegex: ASCII control characters are stripped from single-line chip metadata.
const CHIP_CONTROL_CHARS = /[\u0000-\u001f\u007f]/g;
const PERMISSIONS_TIMEOUT_MS = 2_000;
const HIT_TEST_TIMEOUT_MS = 900;
const PROBE_TIMEOUT_MS = 250;
const CAPTURE_TIMEOUT_MS = 5_000;
const WHEEL_DRIFT_RESET_PX = 24;
const SMALL_RECT_EDGE_PX = 32;
const MIN_DRAG_RECT_PX = 6;
const COARSE_MIN_WIDTH_DIP = 360;
const COARSE_MIN_HEIGHT_DIP = 240;
const DRAG_TEXT_MAX_AREA_RATIO = 1.5;
const PICKER_IDLE_REAP_MS = 30_000;
const PICKER_STOP_TIMEOUT_MS = 400;
const PICKER_EXIT_TIMEOUT_MS = 2_000;

/**
 * Normalizes single-line chip metadata by collapsing line breaks into spaces
 * and stripping remaining ASCII control characters before bounding length.
 * @param {unknown} raw
 * @param {number} maxLen
 */
function sanitizeChipLine(raw, maxLen) {
  if (typeof raw !== "string") return "";
  return raw
    .replace(/[\r\n\t]+/g, " ")
    .replace(CHIP_CONTROL_CHARS, "")
    .trim()
    .slice(0, maxLen);
}
const CONTAINER_ROLES = new Set([
  "window",
  "webarea",
  "rootwebarea",
  "document",
  "scrollarea",
  "landmarkmain",
  "pane",
  "application",
  "desktop",
]);

const MACOS_ACCESSIBILITY_SETTINGS_URL =
  "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";
const MACOS_SCREEN_RECORDING_SETTINGS_URL =
  "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";

/**
 * Validates and normalizes a screen-space rectangle.
 * @param {unknown} raw
 * @returns {{ x: number, y: number, width: number, height: number } | null}
 */
function sanitizeRect(raw) {
  if (!raw || typeof raw !== "object") return null;
  const r = /** @type {Record<string, unknown>} */ (raw);
  if (
    typeof r.x !== "number" ||
    typeof r.y !== "number" ||
    typeof r.width !== "number" ||
    typeof r.height !== "number" ||
    !Number.isFinite(r.x) ||
    !Number.isFinite(r.y) ||
    !Number.isFinite(r.width) ||
    !Number.isFinite(r.height) ||
    r.width < 1 ||
    r.height < 1
  ) {
    return null;
  }
  return { x: r.x, y: r.y, width: r.width, height: r.height };
}

/**
 * Converts a global Electron DIP point into the native coordinate system used
 * by `neha computer pick-desktop`.
 *
 * macOS Quartz/AX uses global logical points (same as Electron DIP).
 * Windows UIA under Per-Monitor DPI v2 uses physical screen pixels.
 *
 * @param {{ x: number, y: number }} point
 * @param {string} platform
 * @param {import("electron").Screen | undefined} screen
 */
function dipPointToNative(point, platform, screen) {
  if (platform === "win32" && typeof screen?.dipToScreenPoint === "function") {
    return screen.dipToScreenPoint({ x: Math.round(point.x), y: Math.round(point.y) });
  }
  return { x: point.x, y: point.y };
}

/**
 * Converts a global Electron DIP rectangle into native helper coordinates.
 * @param {{ x: number, y: number, width: number, height: number }} rect
 * @param {string} platform
 * @param {import("electron").Screen | undefined} screen
 */
function dipRectToNative(rect, platform, screen) {
  if (platform === "win32" && typeof screen?.dipToScreenRect === "function") {
    return screen.dipToScreenRect(null, {
      x: Math.round(rect.x),
      y: Math.round(rect.y),
      width: Math.max(1, Math.round(rect.width)),
      height: Math.max(1, Math.round(rect.height)),
    });
  }
  return rect;
}

/**
 * Converts a native helper rectangle back into Electron DIP coordinates for
 * painting inside the overlay BrowserWindow.
 * @param {{ x: number, y: number, width: number, height: number }} rect
 * @param {string} platform
 * @param {import("electron").Screen | undefined} screen
 */
function nativeRectToDip(rect, platform, screen) {
  if (platform === "win32" && typeof screen?.screenToDipRect === "function") {
    return screen.screenToDipRect(null, {
      x: Math.round(rect.x),
      y: Math.round(rect.y),
      width: Math.max(1, Math.round(rect.width)),
      height: Math.max(1, Math.round(rect.height)),
    });
  }
  return rect;
}

/**
 * Returns the center plus four inset corner probe points for a drag-cropped
 * rectangle so password fields near the edges are caught without false negatives.
 * @param {{ x: number, y: number, width: number, height: number }} bounds
 * @returns {Array<{ x: number, y: number }>}
 */
function rectProbePoints(bounds) {
  const cx = bounds.x + bounds.width / 2;
  const cy = bounds.y + bounds.height / 2;
  if (bounds.width < SMALL_RECT_EDGE_PX || bounds.height < SMALL_RECT_EDGE_PX) {
    return [{ x: cx, y: cy }];
  }
  const insetX = Math.max(4, bounds.width * 0.12);
  const insetY = Math.max(4, bounds.height * 0.12);
  return [
    { x: cx, y: cy },
    { x: bounds.x + insetX, y: bounds.y + insetY },
    { x: bounds.x + bounds.width - insetX, y: bounds.y + insetY },
    { x: bounds.x + insetX, y: bounds.y + bounds.height - insetY },
    { x: bounds.x + bounds.width - insetX, y: bounds.y + bounds.height - insetY },
  ];
}

/**
 * Whether a hit-tested Accessibility element is tight enough to attach its
 * `textPreview` to a user-dragged region without pulling in a full webpage.
 * @param {{ isPassword?: boolean, role?: string, textPreview?: string, bounds?: { width: number, height: number } } | null | undefined} hit
 * @param {{ width: number, height: number }} bounds
 */
function shouldAttachDragText(hit, bounds) {
  if (!hit || hit.isPassword) return false;
  if (typeof hit.textPreview !== "string" || hit.textPreview.trim() === "") return false;
  const role = typeof hit.role === "string" ? hit.role.toLowerCase() : "";
  if (CONTAINER_ROLES.has(role)) return false;
  const rectArea = bounds.width * bounds.height;
  const elemArea = (hit.bounds?.width ?? 0) * (hit.bounds?.height ?? 0);
  if (rectArea <= 0 || elemArea <= 0) return false;
  return elemArea <= rectArea * DRAG_TEXT_MAX_AREA_RATIO;
}

/**
 * Normalizes a `hit_test` result returned by the Rust helper.
 * @param {unknown} raw
 * @param {string} platform
 * @param {import("electron").Screen | undefined} screen
 * @param {{ userStepped?: boolean }} [options]
 */
function normalizeHitTarget(raw, platform, screen, options = {}) {
  if (!raw || typeof raw !== "object") return null;
  const src = /** @type {Record<string, unknown>} */ (raw);
  const nativeBounds = sanitizeRect(src.bounds);
  if (!nativeBounds) return null;
  const bounds = nativeRectToDip(nativeBounds, platform, screen);
  const isPassword = src.is_password === true;
  const cleanUrl = !isPassword ? sanitizeChipLine(src.url, 1024) : "";
  const coarse =
    src.coarse === true &&
    options.userStepped !== true &&
    bounds.width >= COARSE_MIN_WIDTH_DIP &&
    bounds.height >= COARSE_MIN_HEIGHT_DIP;
  return {
    pid: typeof src.pid === "number" && Number.isInteger(src.pid) ? src.pid : 0,
    appName: sanitizeChipLine(src.app_name, 120),
    windowTitle: sanitizeChipLine(src.window_title, 160),
    role: sanitizeChipLine(src.role, 64) || "element",
    label: isPassword ? "Protected input" : sanitizeChipLine(src.label, 160),
    url: cleanUrl || null,
    textPreview:
      !isPassword && typeof src.text_preview === "string"
        ? src.text_preview.slice(0, MAX_CHIP_TEXT_CHARS)
        : "",
    bounds,
    isPassword,
    coarse,
    level:
      typeof src.level === "number" && Number.isInteger(src.level) ? Math.max(0, src.level) : 0,
    maxLevel:
      typeof src.max_level === "number" && Number.isInteger(src.max_level)
        ? Math.max(0, src.max_level)
        : 0,
  };
}

/**
 * Appends a context chip while bounding the list to MAX_CONTEXT_CHIPS and
 * deduplicating repeated clicks on the exact same region.
 *
 * @template {{ id: string, appName: string, bounds: { x: number, y: number, width: number, height: number } }} T
 * @param {T[]} existing
 * @param {T} chip
 * @returns {T[]}
 */
function appendContextChip(existing, chip) {
  /**
   * @param {T} a
   * @param {T} b
   */
  const sameSpot = (a, b) =>
    a.appName === b.appName &&
    Math.abs(a.bounds.x - b.bounds.x) <= 2 &&
    Math.abs(a.bounds.y - b.bounds.y) <= 2 &&
    Math.abs(a.bounds.width - b.bounds.width) <= 2 &&
    Math.abs(a.bounds.height - b.bounds.height) <= 2;

  const filtered = existing.filter((item) => !sameSpot(item, chip));
  const next = [...filtered, chip];
  return next.length > MAX_CONTEXT_CHIPS ? next.slice(next.length - MAX_CONTEXT_CHIPS) : next;
}

/**
 * Validates a list of context chips submitted from the Quick Ask bar before
 * forwarding to the active Space page.
 * @param {unknown} raw
 */
function sanitizeContextChips(raw) {
  if (!Array.isArray(raw)) return [];
  const clean = [];
  for (const item of raw.slice(0, MAX_CONTEXT_CHIPS)) {
    if (!item || typeof item !== "object") continue;
    const chip = /** @type {Record<string, unknown>} */ (item);
    const id =
      typeof chip.id === "string" && chip.id.trim() !== "" ? chip.id.trim().slice(0, 64) : null;
    const bounds = sanitizeRect(chip.bounds);
    if (!id || !bounds) continue;
    let image = null;
    if (chip.image && typeof chip.image === "object") {
      const img = /** @type {Record<string, unknown>} */ (chip.image);
      if (
        typeof img.name === "string" &&
        img.name.trim() !== "" &&
        typeof img.mediaType === "string" &&
        ALLOWED_CHIP_IMAGE_TYPES.has(img.mediaType) &&
        typeof img.base64 === "string" &&
        img.base64.length > 0 &&
        Math.floor((img.base64.length * 3) / 4) <= MAX_CHIP_IMAGE_BYTES
      ) {
        image = {
          name: img.name.trim().slice(0, 120),
          mediaType: img.mediaType.slice(0, 64),
          base64: img.base64,
          width:
            typeof img.width === "number" && Number.isFinite(img.width) ? Math.round(img.width) : 0,
          height:
            typeof img.height === "number" && Number.isFinite(img.height)
              ? Math.round(img.height)
              : 0,
        };
      }
    }
    const cleanUrl = sanitizeChipLine(chip.url, 1024);
    clean.push({
      id,
      appName: sanitizeChipLine(chip.appName, 120),
      windowTitle: sanitizeChipLine(chip.windowTitle, 160),
      role: sanitizeChipLine(chip.role, 64) || "region",
      label: sanitizeChipLine(chip.label, 160),
      url: cleanUrl || null,
      textPreview:
        typeof chip.textPreview === "string" ? chip.textPreview.slice(0, MAX_CHIP_TEXT_CHARS) : "",
      bounds,
      image,
    });
  }
  return clean;
}

/**
 * Persistent stdio JSONL client for `neha computer pick-desktop`.
 *
 * @param {{
 *   binaryPath: () => string,
 *   cliInvocation: typeof import("./cli-process").cliInvocation,
 *   spawn: typeof import("node:child_process").spawn,
 *   env?: NodeJS.ProcessEnv,
 *   log?: (...args: unknown[]) => void,
 *   setTimeout?: typeof globalThis.setTimeout,
 *   clearTimeout?: typeof globalThis.clearTimeout,
 * }} options
 */
function createPickerClient({
  binaryPath,
  cliInvocation,
  spawn,
  env = process.env,
  log = () => {},
  setTimeout: schedule = globalThis.setTimeout,
  clearTimeout: cancel = globalThis.clearTimeout,
}) {
  /** @type {import("node:child_process").ChildProcess | null} */
  let child = null;
  let nextId = 1;
  /** @type {Set<import("node:child_process").ChildProcess>} */
  const liveChildren = new Set();
  /** @type {Set<(value?: unknown) => void>} */
  const exitWaiters = new Set();
  /** @type {Map<number, { resolve: (value: unknown) => void, reject: (error: Error) => void, timer: ReturnType<typeof setTimeout> }>} */
  const pending = new Map();

  /** @param {import("node:child_process").ChildProcess} proc */
  function stillRunning(proc) {
    return proc.exitCode === null && proc.signalCode === null;
  }

  function flushExitWaiters() {
    if (liveChildren.size > 0) return;
    for (const resolve of exitWaiters) resolve();
    exitWaiters.clear();
  }

  /** @param {import("node:child_process").ChildProcess} proc */
  function markExited(proc) {
    liveChildren.delete(proc);
    flushExitWaiters();
  }

  function pruneExited() {
    for (const proc of [...liveChildren]) {
      if (!stillRunning(proc)) liveChildren.delete(proc);
    }
    flushExitWaiters();
  }

  /** @param {unknown} reason */
  function rejectAll(reason) {
    const err = reason instanceof Error ? reason : new Error(String(reason));
    for (const [id, entry] of pending) {
      cancel(entry.timer);
      entry.reject(err);
      pending.delete(id);
    }
  }

  /** @param {string} line */
  function handleLine(line) {
    const trimmed = line.trim();
    if (!trimmed) return;
    let parsed;
    try {
      parsed = JSON.parse(trimmed);
    } catch {
      return;
    }
    if (!parsed || typeof parsed !== "object" || typeof parsed.id !== "number") return;
    const entry = pending.get(parsed.id);
    if (!entry) return;
    pending.delete(parsed.id);
    cancel(entry.timer);
    if (parsed.ok === true) {
      entry.resolve(parsed.result ?? null);
    } else {
      entry.reject(new Error(typeof parsed.error === "string" ? parsed.error : "picker error"));
    }
  }

  function ensureStarted() {
    if (child && !child.killed && child.exitCode === null && child.signalCode === null) {
      return child;
    }
    const binary = binaryPath();
    const invocation = cliInvocation(binary, ["computer", "pick-desktop"]);
    const proc = spawn(invocation.command, invocation.args, {
      stdio: ["pipe", "pipe", "pipe"],
      windowsHide: true,
      env: { ...env, ...invocation.env },
    });
    child = proc;
    liveChildren.add(proc);
    let procBuffer = "";
    // Guard against asynchronous EPIPE/ERR_STREAM_DESTROYED crashes if the
    // helper exits mid-write.
    proc.stdin?.on?.("error", () => {});
    // Decode UTF-8 at stream level so multi-byte characters split across chunks
    // are never corrupted by per-chunk String(chunk) coercion.
    proc.stdout?.setEncoding?.("utf8");
    proc.stdout?.on("data", (chunk) => {
      if (child !== proc) return;
      procBuffer += typeof chunk === "string" ? chunk : chunk.toString("utf8");
      let idx = procBuffer.indexOf("\n");
      while (idx >= 0) {
        const line = procBuffer.slice(0, idx);
        procBuffer = procBuffer.slice(idx + 1);
        handleLine(line);
        idx = procBuffer.indexOf("\n");
      }
    });
    proc.stderr?.on("data", (chunk) => {
      const msg = String(chunk).trim();
      if (msg) log("desktop picker stderr:", msg);
    });
    proc.on("error", (error) => {
      // A kill failure reports "error" while the process is still alive.
      if (!stillRunning(proc)) markExited(proc);
      if (child !== proc) return;
      child = null;
      rejectAll(error);
    });
    proc.on("exit", () => {
      markExited(proc);
      if (child !== proc) return;
      child = null;
      rejectAll(new Error("desktop picker exited"));
    });
    proc.on("close", () => {
      markExited(proc);
    });
    return proc;
  }

  /**
   * @param {Record<string, unknown>} payload
   * @param {number} timeoutMs
   */
  function request(payload, timeoutMs) {
    let proc;
    try {
      proc = ensureStarted();
    } catch (error) {
      return Promise.reject(error instanceof Error ? error : new Error(String(error)));
    }
    const stdin = proc.stdin;
    if (!stdin || stdin.destroyed) {
      return Promise.reject(new Error("desktop picker stdin unavailable"));
    }
    const id = nextId++;
    return new Promise((resolve, reject) => {
      const timer = schedule(() => {
        pending.delete(id);
        const err = new Error(`desktop picker timed out (${payload.cmd})`);
        /** @type {Error & { code?: string }} */ (err).code = "PICKER_TIMEOUT";
        reject(err);
      }, timeoutMs);
      timer?.unref?.();
      pending.set(id, { resolve, reject, timer });
      try {
        stdin.write(`${JSON.stringify({ id, ...payload })}\n`);
      } catch (error) {
        pending.delete(id);
        cancel(timer);
        reject(error instanceof Error ? error : new Error(String(error)));
      }
    });
  }

  return {
    isAlive() {
      pruneExited();
      return liveChildren.size > 0;
    },
    pid() {
      return child?.pid ?? null;
    },
    waitForExit() {
      pruneExited();
      if (liveChildren.size === 0) return Promise.resolve();
      return new Promise(
        (
          /** @type {(value?: unknown) => void} */ resolve,
          /** @type {(reason?: unknown) => void} */ reject,
        ) => {
          /** @type {ReturnType<typeof setTimeout> | undefined} */
          let timer;
          const finish = () => {
            if (timer !== undefined) cancel(timer);
            exitWaiters.delete(finish);
            resolve();
          };
          timer = schedule(() => {
            exitWaiters.delete(finish);
            reject(new Error("the desktop picker helper did not exit"));
          }, PICKER_EXIT_TIMEOUT_MS);
          timer?.unref?.();
          exitWaiters.add(finish);
        },
      );
    },
    permissions() {
      return request({ cmd: "permissions" }, PERMISSIONS_TIMEOUT_MS);
    },
    /** @param {{ x: number, y: number, excludePids: number[], level?: number, timeoutMs?: number }} params */
    hitTest({ x, y, excludePids, level = 0, timeoutMs = HIT_TEST_TIMEOUT_MS }) {
      return request({ cmd: "hit_test", x, y, exclude_pids: excludePids, level }, timeoutMs);
    },
    /** @param {{ bounds: { x: number, y: number, width: number, height: number }, excludePids: number[] }} params */
    captureRegion({ bounds, excludePids }) {
      return request(
        { cmd: "capture_region", bounds, exclude_pids: excludePids },
        CAPTURE_TIMEOUT_MS,
      );
    },
    /** @param {{ force?: boolean }} [options] */
    stop({ force = false } = {}) {
      const proc = child;
      child = null;
      rejectAll(new Error("desktop picker stopped"));
      if (proc) {
        try {
          if (proc.stdin && !proc.stdin.destroyed) {
            proc.stdin.write(`${JSON.stringify({ id: nextId++, cmd: "shutdown" })}\n`);
            proc.stdin.end();
          }
        } catch {
          // Ignore write errors during shutdown.
        }
      }
      if (force) {
        // Kill every live helper, including an earlier child still exiting.
        for (const live of liveChildren) {
          if (!stillRunning(live)) continue;
          try {
            live.kill();
          } catch {
            // Ignore kill errors.
          }
        }
        return;
      }
      if (!proc) return;
      const killTimer = schedule(() => {
        if (!stillRunning(proc)) return;
        try {
          proc.kill();
        } catch {
          // Ignore kill errors.
        }
      }, PICKER_STOP_TIMEOUT_MS);
      proc.once?.("exit", () => cancel(killTimer));
      proc.once?.("close", () => cancel(killTimer));
    },
  };
}

/**
 * Coordinates Point-and-Chat overlay windows, live DOM-block hover inspection,
 * scroll-wheel hierarchy stepping, drag-box fallback, and context chips.
 *
 * @param {{
 *   ctx: import("./shell-context").ShellContext,
 *   electron: import("./shell-context").ShellElectron,
 *   lib: import("./shell-context").ShellLib,
 *   isSupported: () => boolean,
 *   isEnabled?: () => boolean,
 *   companionPageUrl: (fileName: string, extraParams?: Record<string, string>) => string,
 *   lockCompanionNavigation: (win: import("electron").BrowserWindow, fileName: string) => void,
 *   onStateChange: () => void,
 *   onBeforeBarTop: () => void,
 *   pickerClient?: ReturnType<typeof createPickerClient>,
 * }} deps
 */
function createPointAndChatController({
  ctx,
  electron,
  lib,
  isSupported,
  isEnabled = isSupported,
  companionPageUrl,
  lockCompanionNavigation,
  onStateChange,
  onBeforeBarTop,
  pickerClient: injectedClient,
}) {
  const { app, BrowserWindow, screen, shell } = electron;
  const {
    path,
    process,
    spawn,
    cliInvocation,
    setTimeout: schedule = globalThis.setTimeout,
    clearTimeout: cancel = globalThis.clearTimeout,
  } = lib;

  const client =
    injectedClient ??
    createPickerClient({
      binaryPath: () => ctx.binaryPath(),
      cliInvocation,
      spawn,
      env: process.env,
      log: (...args) => ctx.log?.(...args),
      setTimeout: lib.setTimeout,
      clearTimeout: lib.clearTimeout,
    });

  /** @type {Map<number, { win: import("electron").BrowserWindow, bounds: { x: number, y: number, width: number, height: number } }>} */
  const overlayWindows = new Map();

  let active = false;
  let permissions = {
    supported: isSupported(),
    accessibility: process.platform === "win32",
    screenRecording: process.platform === "win32",
    checked: process.platform === "win32",
  };
  /** @type {ReturnType<typeof normalizeHitTarget>} */
  let target = null;
  let level = 0;
  let userStepped = false;
  /** @type {{ x: number, y: number } | null} */
  let lastPoint = null;
  /** @type {{ x: number, y: number } | null} */
  let wheelAnchor = null;
  let capturing = false;
  /** @type {string | null} */
  let errorCode = null;
  /** @type {Array<{ id: string, appName: string, windowTitle: string, role: string, label: string, url: string | null, textPreview: string, bounds: { x: number, y: number, width: number, height: number }, image: { name: string, mediaType: string, base64: string, width: number, height: number } | null }>} */
  let contexts = [];
  let chipSeq = 1;

  // Single-flight hover queue so fast pointer movement coalesces cleanly.
  let hoverInFlight = false;
  /** @type {{ x: number, y: number } | null} */
  let queuedHover = null;
  let sessionGen = 0;
  /** @type {ReturnType<typeof setTimeout> | null} */
  let idleReapTimer = null;

  function cancelIdleReap() {
    if (idleReapTimer === null) return;
    cancel(idleReapTimer);
    idleReapTimer = null;
  }

  function scheduleIdleReap() {
    cancelIdleReap();
    idleReapTimer = schedule(() => {
      idleReapTimer = null;
      if (!active) destroyOverlayWindows();
    }, PICKER_IDLE_REAP_MS);
    idleReapTimer?.unref?.();
  }

  function collectExcludePids() {
    const pids = new Set();
    if (typeof process.pid === "number" && process.pid > 0) pids.add(process.pid);
    const helperPid = client.pid?.();
    if (typeof helperPid === "number" && helperPid > 0) pids.add(helperPid);
    if (typeof app?.getAppMetrics === "function") {
      try {
        for (const metric of app.getAppMetrics()) {
          if (typeof metric?.pid === "number" && metric.pid > 0) pids.add(metric.pid);
        }
      } catch {
        // Ignore metrics lookup failure.
      }
    }
    return [...pids];
  }

  function allDisplays() {
    if (screen && typeof screen.getAllDisplays === "function") {
      const list = screen.getAllDisplays();
      if (Array.isArray(list) && list.length > 0) return list;
    }
    return [{ id: 1, bounds: { x: 0, y: 0, width: 1440, height: 900 } }];
  }

  function ensureOverlayWindows() {
    if (!isEnabled() || typeof BrowserWindow !== "function") return;
    const displays = allDisplays();
    const keepIds = new Set(displays.map((d) => d.id));
    for (const [id, entry] of overlayWindows) {
      if (!keepIds.has(id) || entry.win.isDestroyed?.()) {
        if (!entry.win.isDestroyed?.()) entry.win.destroy?.();
        overlayWindows.delete(id);
      }
    }

    for (const display of displays) {
      const b = display.bounds;
      const existing = overlayWindows.get(display.id);
      const boundsChanged =
        existing &&
        (existing.bounds.x !== b.x ||
          existing.bounds.y !== b.y ||
          existing.bounds.width !== b.width ||
          existing.bounds.height !== b.height);
      if (existing && boundsChanged && !existing.win.isDestroyed?.()) {
        // Recreate when monitor geometry changed so the overlay page receives
        // fresh display origin coordinates without stale pointer offsets.
        existing.win.destroy?.();
        overlayWindows.delete(display.id);
      }

      let win = overlayWindows.get(display.id)?.win;
      if (!win || win.isDestroyed?.()) {
        const isMac = process.platform === "darwin";
        const isWin = process.platform === "win32";
        win = new BrowserWindow({
          x: b.x,
          y: b.y,
          width: b.width,
          height: b.height,
          frame: false,
          transparent: true,
          hasShadow: false,
          resizable: false,
          movable: false,
          maximizable: false,
          minimizable: false,
          fullscreenable: false,
          skipTaskbar: true,
          alwaysOnTop: true,
          // Keep the Windows overlay focusable as a Win32 toolbar window
          // (WS_EX_TOOLWINDOW, out of taskbar & Alt+Tab) so left-click drag,
          // pointer capture, Escape, and Alt work reliably; keep macOS
          // non-activating with acceptFirstMouse enabled.
          focusable: !isMac,
          ...(isWin ? { type: "toolbar" } : {}),
          ...(isMac ? { acceptFirstMouse: true } : {}),
          show: false,
          webPreferences: {
            preload: path.join(__dirname, "preload.js"),
            additionalArguments: ["--neha-companion"],
            contextIsolation: true,
            nodeIntegration: false,
            sandbox: true,
            backgroundThrottling: false,
          },
        });
        if (typeof win.setAlwaysOnTop === "function") {
          win.setAlwaysOnTop(true, "floating");
        }
        if (typeof win.setVisibleOnAllWorkspaces === "function") {
          win.setVisibleOnAllWorkspaces(true, { visibleOnFullScreen: true });
        }
        // Exclude the highlight overlay from OS screen captures (macOS + Win10/11).
        if (typeof win.setContentProtection === "function") {
          win.setContentProtection(true);
        }
        lockCompanionNavigation(win, "companion-picker.html");
        const overlay = win;
        const capturedDisplayId = display.id;
        overlay.on?.("focus", () => {
          // On Windows, activating a topmost overlay raises it above the Quick
          // Ask bar unless we immediately keep the bar on top when not dodging.
          if (active) onBeforeBarTop();
        });
        overlay.on?.("closed", () => {
          if (overlayWindows.get(capturedDisplayId)?.win === overlay) {
            overlayWindows.delete(capturedDisplayId);
          }
        });
        overlay.webContents?.on?.("did-finish-load", () => {
          onStateChange();
          if (active && !ctx.quitting && !overlay.isDestroyed?.()) {
            if (typeof overlay.showInactive === "function") overlay.showInactive();
            else overlay.show?.();
            onBeforeBarTop();
          }
        });
        overlay.webContents?.on?.("render-process-gone", () => {
          if (overlayWindows.get(capturedDisplayId)?.win === overlay) {
            overlayWindows.delete(capturedDisplayId);
          }
          stop({ keepContexts: true });
          if (!overlay.isDestroyed?.()) overlay.destroy?.();
        });
        overlayWindows.set(display.id, {
          win: overlay,
          bounds: { x: b.x, y: b.y, width: b.width, height: b.height },
        });
        if (typeof overlay.loadURL === "function") {
          const url = companionPageUrl("companion-picker.html", {
            displayId: String(display.id),
            dx: String(b.x),
            dy: String(b.y),
            dw: String(b.width),
            dh: String(b.height),
          });
          void overlay.loadURL(url).catch((error) => {
            ctx.log?.("cannot load desktop companion picker:", error?.message || String(error));
          });
        }
      }
      if (active && !win.isDestroyed?.()) {
        if (typeof win.showInactive === "function") win.showInactive();
        else win.show?.();
      }
    }
    onBeforeBarTop();
  }

  function hideOverlayWindows() {
    for (const { win } of overlayWindows.values()) {
      if (!win.isDestroyed?.()) win.hide?.();
    }
  }

  function destroyOverlayWindows() {
    cancelIdleReap();
    for (const { win } of overlayWindows.values()) {
      if (!win.isDestroyed?.()) win.destroy?.();
    }
    overlayWindows.clear();
  }

  function stateView() {
    return {
      picker: {
        active,
        permissions: { ...permissions },
        target,
        capturing,
        error: errorCode,
      },
      contexts: contexts.map((chip) => ({ ...chip })),
    };
  }

  async function refreshPermissions() {
    if (!isEnabled()) return permissions;
    try {
      const res = await client.permissions();
      if (res && typeof res === "object") {
        const r = /** @type {Record<string, unknown>} */ (res);
        permissions = {
          supported: r.supported === true,
          accessibility: r.accessibility === true,
          screenRecording: r.screen_recording === true,
          checked: true,
        };
      }
    } catch {
      // Keep last known permissions if helper is not yet available (e.g. unit tests without binary).
    }
    return permissions;
  }

  /**
   * @param {{ x: number, y: number }} point
   * @param {number} requestedLevel
   */
  async function runHitTest(point, requestedLevel) {
    const gen = sessionGen;
    const nativePt = dipPointToNative(point, process.platform, screen);
    try {
      const raw = await client.hitTest({
        x: nativePt.x,
        y: nativePt.y,
        excludePids: collectExcludePids(),
        level: requestedLevel,
      });
      if (gen !== sessionGen || !active) return null;
      const next = normalizeHitTarget(raw, process.platform, screen, { userStepped });
      target = next;
      if (next) level = next.level;
      errorCode = null;
      onStateChange();
      return next;
    } catch {
      if (gen !== sessionGen || !active) return null;
      target = null;
      onStateChange();
      return null;
    }
  }

  /** @param {{ x: number, y: number }} point */
  function resetWheelIfDrifted(point) {
    if (!wheelAnchor) return false;
    const dist = Math.hypot(point.x - wheelAnchor.x, point.y - wheelAnchor.y);
    if (dist <= WHEEL_DRIFT_RESET_PX) return false;
    level = 0;
    userStepped = false;
    wheelAnchor = null;
    return true;
  }

  async function drainHoverQueue() {
    if (hoverInFlight) return;
    hoverInFlight = true;
    try {
      while (queuedHover && active && !capturing) {
        const nextPoint = queuedHover;
        queuedHover = null;
        resetWheelIfDrifted(nextPoint);
        lastPoint = nextPoint;
        await runHitTest(nextPoint, level);
      }
    } finally {
      hoverInFlight = false;
    }
  }

  function start() {
    if (!isEnabled()) return;
    cancelIdleReap();
    if (active) {
      ensureOverlayWindows();
      return;
    }
    sessionGen += 1;
    active = true;
    target = null;
    level = 0;
    userStepped = false;
    wheelAnchor = null;
    errorCode = null;
    ensureOverlayWindows();
    onStateChange();
    const gen = sessionGen;
    void refreshPermissions().then(() => {
      if (gen === sessionGen && active) onStateChange();
    });
  }

  function stop({ keepContexts = false, force = false } = {}) {
    sessionGen += 1;
    active = false;
    target = null;
    level = 0;
    userStepped = false;
    lastPoint = null;
    wheelAnchor = null;
    queuedHover = null;
    capturing = false;
    errorCode = null;
    if (!keepContexts) contexts = [];
    hideOverlayWindows();
    client.stop({ force });
    if (overlayWindows.size > 0) scheduleIdleReap();
    onStateChange();
  }

  /** @param {{ force?: boolean }} [options] */
  function destroy({ force = ctx.quitting === true } = {}) {
    stop({ force });
    destroyOverlayWindows();
  }

  /** @param {{ x: number, y: number }} point */
  function hover(point) {
    if (!active || capturing) return;
    if (
      !point ||
      typeof point.x !== "number" ||
      typeof point.y !== "number" ||
      !Number.isFinite(point.x) ||
      !Number.isFinite(point.y)
    ) {
      return;
    }
    queuedHover = { x: point.x, y: point.y };
    void drainHoverQueue();
  }

  /**
   * Steps up (+1) or down (-1) the semantic Accessibility parent chain.
   * @param {number} delta
   * @param {{ x: number, y: number } | null | undefined} point
   */
  async function stepLevel(delta, point) {
    if (!active || capturing) return { ok: false };
    const anchor =
      point && Number.isFinite(point.x) && Number.isFinite(point.y) ? point : lastPoint;
    if (!anchor) return { ok: false };
    const maxLevel = target?.maxLevel ?? 8;
    const step = delta > 0 ? 1 : -1;
    level = Math.max(0, Math.min(maxLevel, level + step));
    userStepped = true;
    wheelAnchor = { x: anchor.x, y: anchor.y };
    lastPoint = { x: anchor.x, y: anchor.y };
    await runHitTest(anchor, level);
    return { ok: true, level };
  }

  /**
   * Captures a region and attaches it as a dual-track context chip.
   * Callers hold `capturing = true` across the full selection lifecycle.
   * @param {{
   *   gen: number,
   *   bounds: { x: number, y: number, width: number, height: number },
   *   meta?: { appName?: string, windowTitle?: string, role?: string, label?: string, url?: string | null, textPreview?: string },
   * }} params
   */
  async function captureAndAttach({ gen, bounds, meta = {} }) {
    const perm = await refreshPermissions();
    if (gen !== sessionGen || !active) return { ok: false };
    if (!perm.screenRecording && process.platform === "darwin") {
      errorCode = "screen_recording_denied";
      onStateChange();
      return { ok: false, code: "screen_recording_denied" };
    }
    errorCode = null;
    onStateChange();
    try {
      const nativeBounds = dipRectToNative(bounds, process.platform, screen);
      const rawCapture = await client.captureRegion({
        bounds: nativeBounds,
        excludePids: collectExcludePids(),
      });
      if (gen !== sessionGen || !active) return { ok: false };
      if (!rawCapture || typeof rawCapture !== "object") {
        throw new Error("empty capture response");
      }
      const cap = /** @type {Record<string, unknown>} */ (rawCapture);
      const mediaType = typeof cap.media_type === "string" ? cap.media_type : "image/png";
      const safeMediaType = ALLOWED_CHIP_IMAGE_TYPES.has(mediaType) ? mediaType : "image/png";
      const ext =
        safeMediaType === "image/jpeg" ? "jpg" : safeMediaType === "image/webp" ? "webp" : "png";
      const base64 = typeof cap.base64 === "string" ? cap.base64 : "";
      if (!base64) throw new Error("missing image payload");
      const seq = chipSeq++;
      const id = `ctx-${Date.now()}-${seq}`;
      const chip = {
        id,
        appName: meta.appName ?? "",
        windowTitle: meta.windowTitle ?? "",
        role: meta.role ?? "region",
        label: meta.label || meta.windowTitle || meta.appName || "Selection",
        url: meta.url ?? null,
        textPreview: (meta.textPreview ?? "").slice(0, MAX_CHIP_TEXT_CHARS),
        bounds,
        image: {
          name: `point-context-${seq}.${ext}`,
          mediaType: safeMediaType,
          base64,
          width: typeof cap.width === "number" ? cap.width : Math.round(bounds.width),
          height: typeof cap.height === "number" ? cap.height : Math.round(bounds.height),
        },
      };
      contexts = appendContextChip(contexts, chip);
      onStateChange();
      return { ok: true, chip };
    } catch (error) {
      if (gen !== sessionGen || !active) return { ok: false };
      const msg = error instanceof Error ? error.message : String(error);
      errorCode = msg.includes("screen_recording") ? "screen_recording_denied" : "capture_failed";
      onStateChange();
      return { ok: false, code: errorCode };
    }
  }

  /**
   * @param {{ x: number, y: number }} pt
   * @param {{ x: number, y: number, width: number, height: number }} bounds
   */
  function pointInBounds(pt, bounds) {
    return (
      pt.x >= bounds.x &&
      pt.y >= bounds.y &&
      pt.x <= bounds.x + bounds.width &&
      pt.y <= bounds.y + bounds.height
    );
  }

  /** @param {{ x: number, y: number }} point */
  async function selectAt(point) {
    if (!active || capturing) return { ok: false };
    const anchor =
      point && Number.isFinite(point.x) && Number.isFinite(point.y) ? point : lastPoint;
    if (!anchor) return { ok: false };

    const gen = sessionGen;
    capturing = true;
    onStateChange();
    try {
      const drifted = resetWheelIfDrifted(anchor);
      let chosen = target;
      const stale =
        drifted ||
        !chosen ||
        !chosen.bounds ||
        queuedHover !== null ||
        !pointInBounds(anchor, chosen.bounds);
      if (stale) {
        queuedHover = null;
        chosen = await runHitTest(anchor, level);
      }
      if (gen !== sessionGen || !active || !chosen) return { ok: false };
      if (chosen.coarse) return { ok: false };
      if (chosen.isPassword) {
        errorCode = "password_protected";
        onStateChange();
        return { ok: false, code: "password_protected" };
      }
      return await captureAndAttach({
        gen,
        bounds: chosen.bounds,
        meta: {
          appName: chosen.appName,
          windowTitle: chosen.windowTitle,
          role: chosen.role,
          label: chosen.label,
          url: chosen.url,
          textPreview: chosen.textPreview,
        },
      });
    } finally {
      if (gen === sessionGen) {
        capturing = false;
        onStateChange();
      }
    }
  }

  /**
   * Quiet single-point Accessibility probe that neither mutates hover `target`
   * nor broadcasts state updates, bounded to a short per-point timeout owned
   * by the picker client.
   * @param {{ x: number, y: number }} point
   * @returns {Promise<{ timedOut: boolean, target: ReturnType<typeof normalizeHitTarget> }>}
   */
  async function probePoint(point) {
    const gen = sessionGen;
    const nativePt = dipPointToNative(point, process.platform, screen);
    try {
      const raw = await client.hitTest({
        x: nativePt.x,
        y: nativePt.y,
        excludePids: collectExcludePids(),
        level: 0,
        timeoutMs: PROBE_TIMEOUT_MS,
      });
      if (gen !== sessionGen || !active || !raw) {
        return { timedOut: false, target: null };
      }
      return { timedOut: false, target: normalizeHitTarget(raw, process.platform, screen) };
    } catch (error) {
      const code =
        error instanceof Error ? /** @type {{ code?: string }} */ (error).code : undefined;
      const timedOut =
        error instanceof Error &&
        (code === "PICKER_TIMEOUT" || error.message.includes("timed out"));
      return { timedOut, target: null };
    }
  }

  /** @param {{ x: number, y: number, width: number, height: number }} rawBounds */
  async function selectRect(rawBounds) {
    if (!active || capturing) return { ok: false };
    const bounds = sanitizeRect(rawBounds);
    if (!bounds || bounds.width < MIN_DRAG_RECT_PX || bounds.height < MIN_DRAG_RECT_PX) {
      return { ok: false };
    }

    const gen = sessionGen;
    queuedHover = null;
    capturing = true;
    onStateChange();
    try {
      // Quietly probe center + inset corners to guard against password fields
      // anywhere inside the drag box without flashing hover highlights.
      const points = rectProbePoints(bounds);
      let primaryTarget = null;
      for (const pt of points) {
        const { timedOut, target: probed } = await probePoint(pt);
        if (gen !== sessionGen || !active) return { ok: false };
        if (probed?.isPassword) {
          errorCode = "password_protected";
          onStateChange();
          return { ok: false, code: "password_protected" };
        }
        if (primaryTarget === null && probed !== null) {
          primaryTarget = probed;
        }
        if (timedOut) {
          // Stop queuing further probes so a slow Accessibility tree does not
          // build a FIFO backlog ahead of captureRegion().
          break;
        }
      }
      const textPreview = shouldAttachDragText(primaryTarget, bounds)
        ? (primaryTarget?.textPreview ?? "")
        : "";
      return await captureAndAttach({
        gen,
        bounds,
        meta: {
          appName: primaryTarget?.appName ?? "",
          windowTitle: primaryTarget?.windowTitle ?? "",
          role: "region",
          label: primaryTarget?.windowTitle || primaryTarget?.appName || "Screen selection",
          url: primaryTarget?.url ?? null,
          textPreview,
        },
      });
    } finally {
      if (gen === sessionGen) {
        capturing = false;
        onStateChange();
      }
    }
  }

  /** @param {string} chipId */
  function removeContext(chipId) {
    const before = contexts.length;
    contexts = contexts.filter((chip) => chip.id !== chipId);
    if (contexts.length !== before) onStateChange();
    return { ok: true };
  }

  function clearContexts() {
    if (contexts.length > 0) {
      contexts = [];
      onStateChange();
    }
    return { ok: true };
  }

  /** @param {"accessibility" | "screenRecording"} kind */
  function openPermissionSettings(kind) {
    if (process.platform !== "darwin" || typeof shell?.openExternal !== "function") {
      return { ok: false };
    }
    const url =
      kind === "accessibility"
        ? MACOS_ACCESSIBILITY_SETTINGS_URL
        : kind === "screenRecording"
          ? MACOS_SCREEN_RECORDING_SETTINGS_URL
          : null;
    if (!url) return { ok: false };
    void shell.openExternal(url).catch(() => {});
    return { ok: true };
  }

  /** @param {unknown} sender */
  function isOverlaySender(sender) {
    for (const { win } of overlayWindows.values()) {
      if (!win.isDestroyed?.() && win.webContents === sender) return true;
    }
    return false;
  }

  function overlayWebContents() {
    const list = [];
    for (const { win } of overlayWindows.values()) {
      if (!win.isDestroyed?.() && win.webContents && !win.webContents.isDestroyed?.()) {
        list.push(win.webContents);
      }
    }
    return list;
  }

  return {
    clearContexts,
    destroy,
    helperAlive: () => client.isAlive?.() === true,
    hover,
    isActive: () => active,
    isCapturing: () => capturing,
    isOverlaySender,
    openPermissionSettings,
    overlayWebContents,
    removeContext,
    selectAt,
    selectRect,
    start,
    stateView,
    stepLevel,
    stop,
    waitForHelperExit: () => client.waitForExit?.() ?? Promise.resolve(),
  };
}

module.exports = {
  MACOS_ACCESSIBILITY_SETTINGS_URL,
  MACOS_SCREEN_RECORDING_SETTINGS_URL,
  MAX_CONTEXT_CHIPS,
  PICKER_IDLE_REAP_MS,
  PICKER_EXIT_TIMEOUT_MS,
  appendContextChip,
  createPickerClient,
  createPointAndChatController,
  dipPointToNative,
  dipRectToNative,
  nativeRectToDip,
  normalizeHitTarget,
  rectProbePoints,
  sanitizeContextChips,
  sanitizeRect,
  shouldAttachDragText,
};
