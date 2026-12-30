// Desktop companion shell: the optional floating Bot orb, unified Quick Ask
// composer bar, and single configurable global shortcut.
//
// Like tray.js and menu.js, pure rules (clamping, shortcut status, snapshot
// sanitization, and orb context-menu templates) stay Electron-free so unit
// tests verify them directly without spawning GUI windows.

const { CHANNELS } = require("./ipc-channels");
const { messages: desktopMessages, normalizeLocale } = require("./i18n");
const { createSleepBlocker } = require("./power");
const { createPointAndChatController, sanitizeContextChips } = require("./point-and-chat");

const ORB_WINDOW_SIZE = 80;
const ORB_EDGE_MARGIN = 24;
const ORB_BOTTOM_MARGIN = 96;
const ORB_SNAP_THRESHOLD = 18;

const BAR_WIDTH = 580;
const BAR_MIN_HEIGHT = 84;
const BAR_MAX_HEIGHT = 640;
const BAR_EDGE_MARGIN = 16;
const BAR_SUBMITTING_TIMEOUT_MS = 10_000;
const ORB_BLUR_GUARD_MS = 350;
const BAR_OPEN_BLUR_GUARD_MS = 250;

const MAX_SNAPSHOT_BOTS = 64;
const MAX_HISTORY_TURNS = 3;
const MAX_HISTORY_PROMPT_CHARS = 240;
const MAX_HISTORY_REPLY_CHARS = 4_000;
const MAX_MESSAGE_CHARS = 32_000;
const MAX_REPLY_CHARS = 32_000;
const MAX_ATTACHMENT_BYTES = 16 * 1024 * 1024;
const MAX_DICTATION_AUDIO_BYTES = 8 * 1024 * 1024;
const MAX_EXTERNAL_LINK_LENGTH = 4096;
// biome-ignore lint/suspicious/noControlCharactersInRegex: ASCII control characters are rejected in external links.
const EXTERNAL_LINK_CONTROL_CHARACTERS = /[\u0000-\u001f\u007f]/;
const INLINE_MENU_BOT_LIMIT = 8;

const ALLOWED_ATTACHMENT_MEDIA_TYPES = new Set(["image/png", "image/jpeg", "image/webp"]);
const ALLOWED_AUDIO_MEDIA_TYPES = new Set([
  "audio/webm",
  "audio/mp4",
  "audio/ogg",
  "audio/mpeg",
  "audio/wav",
  "audio/aac",
]);
const VALID_DICTATION_STATUSES = new Set(["transcribing", "done", "error"]);

/** @param {string} hostname */
function isLoopbackHostname(hostname) {
  if (hostname === "localhost" || hostname === "127.0.0.1" || hostname === "[::1]") {
    return true;
  }
  return (
    hostname.endsWith(".localhost") &&
    hostname.length > ".localhost".length &&
    !hostname.startsWith(".") &&
    !hostname.includes("..")
  );
}
const VALID_BOT_STATES = new Set([
  "idle",
  "working",
  "waiting",
  "blocked",
  "thinking",
  "done",
  "unread",
]);
const VALID_REPLY_STATUSES = new Set([
  "idle",
  "sending",
  "working",
  "streaming",
  "waiting",
  "done",
  "error",
]);
const VALID_PENDING_KINDS = new Set(["approval", "question", "credential", "control_request"]);

/**
 * @typedef {{ active: boolean, botId: string | null, phase: string, muted: boolean, canVoice: boolean, canDictate: boolean }} CompanionVoiceFields
 * @typedef {CompanionVoiceFields & { botName: string | null, spaceKey: string | null, spaceLabel: string }} CompanionVoiceCard
 */

/**
 * Whether this platform and launch mode run the desktop companion surface.
 *
 * Matches the tray/keepalive boundary in specs/client/desktop.md: macOS and
 * Windows support the floating orb and global shortcut; Linux and the
 * headless screenshot harness skip them cleanly.
 *
 * @param {string} platform
 * @param {boolean | string | undefined} capture
 * @returns {boolean}
 */
function companionSupported(platform, capture) {
  return (platform === "darwin" || platform === "win32") && !capture;
}

/**
 * Default landing position for the floating orb inside a display workArea.
 * @param {{ x: number, y: number, width: number, height: number }} workArea
 * @param {number} [size]
 */
function defaultOrbPosition(workArea, size = ORB_WINDOW_SIZE) {
  return {
    x: Math.round(workArea.x + Math.max(ORB_EDGE_MARGIN, workArea.width - size - ORB_EDGE_MARGIN)),
    y: Math.round(
      workArea.y + Math.max(ORB_EDGE_MARGIN, workArea.height - size - ORB_BOTTOM_MARGIN),
    ),
  };
}

/**
 * Clamps a floating orb position to the display workArea and optionally snaps
 * to the left or right screen edge when dropped nearby.
 *
 * @param {{ x: number, y: number } | null | undefined} position
 * @param {{ x: number, y: number, width: number, height: number }} workArea
 * @param {{ size?: number, snap?: boolean }} [options]
 */
function clampOrbPosition(position, workArea, options = {}) {
  const size = options.size ?? ORB_WINDOW_SIZE;
  if (!position || !Number.isFinite(position.x) || !Number.isFinite(position.y)) {
    return defaultOrbPosition(workArea, size);
  }
  const minX = workArea.x;
  const maxX = Math.max(minX, workArea.x + workArea.width - size);
  const minY = workArea.y;
  const maxY = Math.max(minY, workArea.y + workArea.height - size);
  let x = Math.round(Math.min(maxX, Math.max(minX, position.x)));
  const y = Math.round(Math.min(maxY, Math.max(minY, position.y)));
  if (options.snap === true) {
    if (x - minX <= ORB_SNAP_THRESHOLD) x = minX + 8;
    else if (maxX - x <= ORB_SNAP_THRESHOLD) x = Math.max(minX, maxX - 8);
  }
  return { x, y };
}

/**
 * Clamps a Quick Ask bar rectangle to a display workArea while honoring an
 * optional user-dragged preferred anchor so height growth expands upward from
 * bottom-anchored positions and returns cleanly when shrinking.
 *
 * @param {{
 *   workArea: { x: number, y: number, width: number, height: number },
 *   barWidth?: number,
 *   barHeight?: number,
 *   preferred?: { x: number, y: number } | null,
 * }} options
 */
function computeBarBounds({
  workArea,
  barWidth = BAR_WIDTH,
  barHeight = BAR_MIN_HEIGHT,
  preferred = null,
}) {
  const width = Math.min(barWidth, Math.max(320, workArea.width - BAR_EDGE_MARGIN * 2));
  const maxHeight = Math.min(
    BAR_MAX_HEIGHT,
    Math.max(BAR_MIN_HEIGHT, workArea.height - BAR_EDGE_MARGIN * 2),
  );
  const height = Math.max(BAR_MIN_HEIGHT, Math.min(maxHeight, Math.round(barHeight)));
  const minX = workArea.x + BAR_EDGE_MARGIN;
  const maxX = Math.max(minX, workArea.x + workArea.width - width - BAR_EDGE_MARGIN);
  const minY = workArea.y + BAR_EDGE_MARGIN;
  const maxY = Math.max(minY, workArea.y + workArea.height - height - BAR_EDGE_MARGIN);
  const rawX =
    preferred && Number.isFinite(preferred.x)
      ? Math.round(preferred.x)
      : Math.round(workArea.x + (workArea.width - width) / 2);
  const rawY =
    preferred && Number.isFinite(preferred.y)
      ? Math.round(preferred.y)
      : Math.round(workArea.y + Math.min(220, workArea.height * 0.24));
  const x = Math.max(minX, Math.min(maxX, rawX));
  const y = Math.max(minY, Math.min(maxY, rawY));
  return { x, y, width, height };
}

/**
 * Validates and bounds one Bot avatar picture object pushed from a Space view.
 * @param {unknown} raw
 */
function sanitizePicture(raw) {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null;
  const pic = /** @type {Record<string, unknown>} */ (raw);
  if (typeof pic.engine !== "string" || pic.engine.length > 32) return null;
  /** @type {Record<string, unknown>} */
  const clean = { engine: pic.engine };
  for (const field of ["material", "colour", "shape", "gaze", "cat", "companion", "variant"]) {
    if (typeof pic[field] === "string" && pic[field].length <= 32) {
      clean[field] = pic[field];
    }
  }
  return clean;
}

/**
 * Validates and bounds one Space's companion snapshot so an untrusted or buggy
 * page cannot inject huge payloads or malformed structures into companion UI.
 *
 * @param {unknown} raw
 */
function sanitizeCompanionSnapshot(raw) {
  if (!raw || typeof raw !== "object") {
    return { signedIn: false, bots: [], reply: null, history: [], dictation: null, voice: null };
  }
  const src = /** @type {Record<string, unknown>} */ (raw);
  const signedIn = src.signedIn === true;
  /** @type {Array<{ id: string, name: string, picture: Record<string, unknown> | null, state: string, waiting: number, primary: boolean, chatId: string | null }>} */
  const bots = [];
  if (Array.isArray(src.bots)) {
    for (const item of src.bots.slice(0, MAX_SNAPSHOT_BOTS)) {
      if (!item || typeof item !== "object") continue;
      const b = /** @type {Record<string, unknown>} */ (item);
      if (typeof b.id !== "string" || b.id.trim() === "" || b.id.length > 128) continue;
      const name =
        typeof b.name === "string" && b.name.trim() !== "" ? b.name.trim().slice(0, 120) : "Bot";
      const state = typeof b.state === "string" && VALID_BOT_STATES.has(b.state) ? b.state : "idle";
      const waiting =
        typeof b.waiting === "number" && Number.isFinite(b.waiting) && b.waiting > 0
          ? Math.min(999, Math.trunc(b.waiting))
          : 0;
      const chatId =
        typeof b.chatId === "string" && b.chatId.trim() !== "" && b.chatId.length <= 128
          ? b.chatId.trim()
          : null;
      bots.push({
        id: b.id.trim(),
        name,
        picture: sanitizePicture(b.picture),
        state,
        waiting,
        primary: b.primary === true,
        chatId,
      });
    }
  }
  // Keep Primary Bot first, preserving Space order for the rest.
  bots.sort((a, b) => (a.primary === b.primary ? 0 : a.primary ? -1 : 1));

  let reply = null;
  if (src.reply && typeof src.reply === "object") {
    const r = /** @type {Record<string, unknown>} */ (src.reply);
    const status =
      typeof r.status === "string" && VALID_REPLY_STATUSES.has(r.status) ? r.status : "idle";
    if (status !== "idle") {
      reply = {
        requestId:
          typeof r.requestId === "string" && r.requestId.length <= 128 ? r.requestId : null,
        botId: typeof r.botId === "string" && r.botId.length <= 128 ? r.botId : null,
        chatId: typeof r.chatId === "string" && r.chatId.length <= 128 ? r.chatId : null,
        messageId:
          typeof r.messageId === "string" && r.messageId.length <= 128 ? r.messageId : null,
        status,
        text: typeof r.text === "string" ? r.text.slice(0, MAX_REPLY_CHARS) : "",
        activity: typeof r.activity === "string" ? r.activity.slice(0, 240) : null,
        pendingKind: (() => {
          const normalized = r.pendingKind === "takeover" ? "control_request" : r.pendingKind;
          return typeof normalized === "string" && VALID_PENDING_KINDS.has(normalized)
            ? normalized
            : null;
        })(),
        error: typeof r.error === "string" ? r.error.slice(0, 400) : null,
      };
    }
  }

  /** @type {Array<{ requestId: string, botId: string, prompt: string, replyText: string }>} */
  const history = [];
  if (signedIn && Array.isArray(src.history)) {
    for (const item of src.history.slice(-MAX_HISTORY_TURNS)) {
      if (!item || typeof item !== "object") continue;
      const h = /** @type {Record<string, unknown>} */ (item);
      if (
        typeof h.requestId !== "string" ||
        h.requestId.trim() === "" ||
        h.requestId.length > 128 ||
        typeof h.botId !== "string" ||
        h.botId.trim() === "" ||
        h.botId.length > 128 ||
        typeof h.replyText !== "string" ||
        h.replyText.trim() === ""
      ) {
        continue;
      }
      history.push({
        requestId: h.requestId.trim(),
        botId: h.botId.trim(),
        prompt:
          typeof h.prompt === "string" ? h.prompt.trim().slice(0, MAX_HISTORY_PROMPT_CHARS) : "",
        replyText: h.replyText.slice(0, MAX_HISTORY_REPLY_CHARS),
      });
    }
  }

  let dictation = null;
  if (signedIn && src.dictation && typeof src.dictation === "object") {
    const d = /** @type {Record<string, unknown>} */ (src.dictation);
    const status =
      typeof d.status === "string" && VALID_DICTATION_STATUSES.has(d.status) ? d.status : null;
    const requestId =
      typeof d.requestId === "string" && d.requestId.trim() !== "" && d.requestId.length <= 128
        ? d.requestId.trim()
        : null;
    if (status && requestId) {
      dictation = {
        requestId,
        status,
        text: typeof d.text === "string" ? d.text.slice(0, MAX_MESSAGE_CHARS) : "",
        error: typeof d.error === "string" ? d.error.slice(0, 400) : null,
        errorKind: typeof d.errorKind === "string" ? d.errorKind.slice(0, 64) : null,
        retryable: d.retryable === true,
      };
    }
  }

  let voice = null;
  if (signedIn && src.voice && typeof src.voice === "object") {
    const v = /** @type {Record<string, unknown>} */ (src.voice);
    voice = {
      active: v.active === true,
      botId: typeof v.botId === "string" && v.botId.length <= 128 ? v.botId : null,
      phase: typeof v.phase === "string" && v.phase.length <= 32 ? v.phase : "idle",
      muted: v.muted === true,
      canVoice: v.canVoice === true,
      canDictate: v.canDictate === true,
    };
  }

  return { signedIn, bots, reply, history, dictation, voice };
}

/**
 * Picks which Bot the companion focuses for a Space: saved choice if still
 * present, otherwise the Primary Bot, otherwise the first readable Bot.
 *
 * @param {Array<{ id: string, primary?: boolean }>} bots
 * @param {string | null | undefined} savedBotId
 * @returns {string | null}
 */
function resolveSelectedBotId(bots, savedBotId) {
  if (!Array.isArray(bots) || bots.length === 0) return null;
  if (typeof savedBotId === "string" && bots.some((b) => b.id === savedBotId)) {
    return savedBotId;
  }
  const primary = bots.find((b) => b.primary === true);
  return (primary ?? bots[0]).id;
}

/**
 * Pure Electron Menu template for right-clicking the floating desktop orb.
 *
 * @param {{
 *   locale?: unknown,
 *   appName?: string,
 *   shortcutLabel?: string,
 *   bots?: Array<{ id: string, name: string }>,
 *   activeBotId?: string | null,
 *   canVoice?: boolean,
 *   onQuickAsk?: () => void,
 *   onPointAndChat?: () => void,
 *   onStartVoice?: () => void,
 *   onSelectBot?: (botId: string) => void,
 *   onOpenSettings?: () => void,
 *   onOpenNeha?: () => void,
 *   onHideOrb?: () => void,
 * }} options
 * @returns {import("electron").MenuItemConstructorOptions[]}
 */
function buildOrbContextMenuTemplate({
  locale = "en-US",
  appName = "Neha",
  shortcutLabel = "",
  bots = [],
  activeBotId = null,
  canVoice = true,
  onQuickAsk,
  onPointAndChat,
  onStartVoice,
  onSelectBot,
  onOpenSettings,
  onOpenNeha,
  onHideOrb,
}) {
  const copy = desktopMessages(normalizeLocale(locale), appName);
  /** @type {import("electron").MenuItemConstructorOptions[]} */
  const items = [
    {
      label: copy.companionQuickAsk,
      ...(shortcutLabel ? { accelerator: shortcutLabel } : {}),
      click: onQuickAsk,
    },
    ...(typeof onPointAndChat === "function"
      ? [{ label: copy.companionPointAndChat, click: onPointAndChat }]
      : []),
    {
      label: copy.companionStartVoice,
      enabled: canVoice && bots.length > 0,
      click: onStartVoice,
    },
  ];

  if (bots.length > 0) {
    items.push({ type: "separator" });
    const inlineBots = bots.slice(0, INLINE_MENU_BOT_LIMIT);
    const overflowBots = bots.slice(INLINE_MENU_BOT_LIMIT);
    for (const bot of inlineBots) {
      items.push({
        label: bot.name,
        type: "checkbox",
        checked: bot.id === activeBotId,
        click: () => onSelectBot?.(bot.id),
      });
    }
    if (overflowBots.length > 0) {
      items.push({
        label: copy.companionMoreBots,
        submenu: overflowBots.map((bot) => ({
          label: bot.name,
          type: "checkbox",
          checked: bot.id === activeBotId,
          click: () => onSelectBot?.(bot.id),
        })),
      });
    }
  }

  items.push(
    { type: "separator" },
    { label: copy.companionSettings, click: onOpenSettings },
    { label: copy.openNeha, click: onOpenNeha },
    { label: copy.companionHideFromDesktop, click: onHideOrb },
  );

  return items;
}

/**
 * Validates one optional pasted image attachment from the Quick Ask bar.
 * @param {unknown} raw
 */
function sanitizeAttachment(raw) {
  if (!raw || typeof raw !== "object") return null;
  const att = /** @type {Record<string, unknown>} */ (raw);
  if (typeof att.name !== "string" || att.name.trim() === "" || att.name.length > 120) return null;
  if (typeof att.mediaType !== "string" || !ALLOWED_ATTACHMENT_MEDIA_TYPES.has(att.mediaType)) {
    return null;
  }
  if (typeof att.base64 !== "string" || att.base64.length === 0) return null;
  const approxBytes = Math.floor((att.base64.length * 3) / 4);
  if (approxBytes > MAX_ATTACHMENT_BYTES) return null;
  return {
    name: att.name.trim(),
    mediaType: att.mediaType.slice(0, 64),
    base64: att.base64,
  };
}

/**
 * Normalizes a MediaRecorder MIME string (stripping `;codecs=...`) against the
 * audio container types accepted by Space voice transcription.
 * @param {unknown} raw
 * @returns {string | null}
 */
function normalizeDictationMimeType(raw) {
  if (typeof raw !== "string") return null;
  const base = raw.split(";")[0]?.trim().toLowerCase() ?? "";
  return ALLOWED_AUDIO_MEDIA_TYPES.has(base) ? base : null;
}

/**
 * The shell's desktop companion domain module.
 *
 * @param {import("./shell-context").ShellDeps} deps
 */
function createCompanionShell({ ctx, electron, lib }) {
  const { BrowserWindow, Menu, globalShortcut, screen, shell } = electron;
  const { path, process, selection, URL } = lib;

  /** @type {import("electron").BrowserWindow | null} */
  let orbWindow = null;
  let orbLoaded = false;
  /** @type {import("electron").BrowserWindow | null} */
  let barWindow = null;
  /** @type {string | null} */
  let registeredShortcut = null;
  /** @type {"conflict" | null} */
  let shortcutError = null;
  /** @type {Map<string, ReturnType<typeof sanitizeCompanionSnapshot>>} */
  const snapshots = new Map();
  let barHeight = BAR_MIN_HEIGHT;
  let barVisible = false;
  let barDrafting = false;
  let barDictating = false;
  /** Increments when a call starts so the Bar retires in-bar dictation at once. */
  let barDictationCancelSeq = 0;
  let barPinned = false;
  let barDodging = false;
  /** @type {{ x: number, y: number } | null} */
  let preferredBarPosition = null;
  /** @type {{ offsetX: number, offsetY: number } | null} */
  let barDragGrab = null;
  let barDragMoved = false;
  /** @type {{ offsetX: number, offsetY: number } | null} */
  let orbDragGrab = null;
  let barOpening = false;
  /** @type {string | null} */
  let dismissedReplyRequestId = null;
  let lastBlurDismissAt = -Infinity;
  let lastBarOpenAt = -Infinity;
  /** @type {{ spaceKey: string, requestId: string, priorReplyRequestId: string | null, timer: ReturnType<typeof setTimeout> | null } | null} */
  let barSubmitting = null;
  let displayListenersInstalled = false;
  // A live voice call keeps the machine awake. This holder is deliberately
  // separate from Remote Access's ctx.sleepBlocker so either ending never
  // releases the other, and snapshots can apply the same state repeatedly.
  const voiceSleepBlocker = createSleepBlocker({
    powerSaveBlocker: electron.powerSaveBlocker,
    label: "Voice call",
    log: (message) => ctx.log?.(message),
  });
  ctx.voiceSleepBlocker = voiceSleepBlocker;
  /** Spaces whose hidden view this shell keeps unthrottled for a live call. */
  const voiceKeepAliveSpaces = new Set();
  /** The one Space the shell treats as holding the live voice call. */
  /** @type {string | null} */
  let voiceOwnerKey = null;

  function clearBarSubmitting() {
    if (barSubmitting === null) return false;
    if (barSubmitting.timer !== null) {
      clearTimeout(barSubmitting.timer);
    }
    barSubmitting = null;
    return true;
  }

  /** @param {boolean} active */
  function setBarDodging(active) {
    const next = active === true;
    if (barDodging === next) return;
    barDodging = next;
    if (barWindow && !barWindow.isDestroyed?.()) {
      barWindow.setOpacity?.(next ? 0.18 : 1);
      barWindow.setIgnoreMouseEvents?.(next);
      if (!next && barWindow.isVisible?.()) {
        if (typeof barWindow.setAlwaysOnTop === "function") {
          barWindow.setAlwaysOnTop(true, "pop-up-menu");
        }
        barWindow.moveTop?.();
      }
    }
  }

  /** @param {ReturnType<typeof sanitizeCompanionSnapshot>} snapshot */
  function visibleReplyFor(snapshot) {
    const reply = snapshot.reply;
    if (!reply || reply.status === "idle") return null;
    if (
      dismissedReplyRequestId !== null &&
      (reply.requestId ?? "__dismissed__") === dismissedReplyRequestId
    ) {
      return null;
    }
    return reply;
  }

  function activeSnapshot() {
    const key = activeSpaceKey();
    return (
      (key ? snapshots.get(key) : null) ?? {
        signedIn: false,
        bots: [],
        reply: null,
        history: [],
        dictation: null,
        voice: null,
      }
    );
  }

  function hasActiveContextOrWork() {
    const snapshot = activeSnapshot();
    return (
      barDrafting ||
      barDictating ||
      snapshot.dictation?.status === "transcribing" ||
      barSubmitting !== null ||
      picker.stateView().contexts.length > 0 ||
      picker.isCapturing() ||
      visibleReplyFor(snapshot) !== null
    );
  }

  function shouldAutoDismissOnBlur() {
    // A live call keeps its mute and hang-up controls reachable when the user
    // clicks another window; an explicit close still hides the Bar.
    return (
      !barPinned &&
      !picker.isActive() &&
      !activeVoiceCallState().active &&
      !hasActiveContextOrWork()
    );
  }

  const picker = createPointAndChatController({
    ctx,
    electron,
    lib,
    isSupported,
    isEnabled,
    companionPageUrl,
    lockCompanionNavigation,
    onStateChange: () => {
      if (barDodging && !picker.isActive()) setBarDodging(false);
      broadcastCompanionState();
    },
    onBeforeBarTop: () => {
      if (!barDodging && barWindow && !barWindow.isDestroyed?.() && barWindow.isVisible?.()) {
        if (typeof barWindow.setAlwaysOnTop === "function") {
          barWindow.setAlwaysOnTop(true, "pop-up-menu");
        }
        barWindow.moveTop?.();
      }
    },
  });

  function isSupported() {
    return companionSupported(process.platform, process.env.NEHA_DESKTOP_CAPTURE);
  }

  function companionConfig() {
    return selection.readCompanion(ctx.model?.companion);
  }

  function isEnabled() {
    return isSupported() && companionConfig().enabled === true;
  }

  function effectiveShortcut() {
    const config = companionConfig();
    if (config.shortcut === "") return "";
    return config.shortcut ?? selection.defaultCompanionShortcut(process.platform);
  }

  function companionSettingsView() {
    const config = companionConfig();
    const defaultShortcut = selection.defaultCompanionShortcut(process.platform);
    const activeShortcut = effectiveShortcut();
    const enabled = isEnabled();
    return {
      supported: isSupported(),
      enabled,
      orbVisible: config.orbVisible,
      shortcut: config.shortcut,
      defaultShortcut,
      effectiveShortcut: activeShortcut,
      shortcutRegistered: enabled && activeShortcut !== "" && registeredShortcut === activeShortcut,
      shortcutError: enabled ? shortcutError : null,
    };
  }

  function activeSpaceKey() {
    if (ctx.activeKey && ctx.activeKey !== ctx.LAUNCHER_KEY && ctx.spaces.has(ctx.activeKey)) {
      return ctx.activeKey;
    }
    const last = ctx.model?.last;
    if (typeof last === "string" && ctx.spaces.has(last)) return last;
    const first = ctx.spaces.keys().next();
    return first.done ? null : first.value;
  }

  let lastTrayVoiceCallKey = "";

  /**
   * Picks the single live voice conversation to surface in the tray, the
   * Companion Bar, and mute/hang-up routing. The most recently started call
   * owns the microphone; preempted Spaces are stopped immediately.
   * @returns {{ active: boolean, spaceKey: string | null, spaceLabel: string, botId: string | null, botName: string | null, phase: string, muted: boolean }}
   */
  function activeVoiceCallState() {
    const key = liveVoiceSpaceKeys()[0] ?? null;
    if (key === null) {
      return {
        active: false,
        spaceKey: null,
        spaceLabel: "",
        botId: null,
        botName: null,
        phase: "idle",
        muted: false,
      };
    }
    const snapshot = snapshots.get(key);
    const voice = snapshot?.voice ?? null;
    const bot =
      voice?.botId && snapshot
        ? (snapshot.bots.find((entry) => entry.id === voice.botId) ?? null)
        : null;
    return {
      active: true,
      spaceKey: key,
      spaceLabel: ctx.labelFor(key),
      botId: voice?.botId ?? null,
      botName: bot?.name ?? null,
      phase: voice?.phase ?? "idle",
      muted: voice?.muted === true,
    };
  }

  /** Keeps the tray's call indicator in step with the aggregate snapshot. */
  function syncTrayVoiceCall() {
    const tray = ctx.tray;
    if (!tray) return;
    const call = activeVoiceCallState();
    const key = call.active ? `${call.spaceKey ?? ""}\u0000${call.botName ?? ""}` : "";
    if (key === lastTrayVoiceCallKey) return;
    lastTrayVoiceCallKey = key;
    tray.update({ voiceCall: call.active ? { active: true, botName: call.botName } : null });
  }

  /**
   * The Space whose live view is running the shell's single active voice
   * call. A preempted Space is excluded as soon as stopVoice is dispatched.
   * @returns {string[]}
   */
  function liveVoiceSpaceKeys() {
    if (voiceOwnerKey === null) return [];
    const entry = ctx.spaces.get(voiceOwnerKey);
    if (!entry?.view || entry.view.webContents?.isDestroyed?.()) return [];
    const snapshot = snapshots.get(voiceOwnerKey);
    if (snapshot?.voice?.active !== true) return [];
    return [voiceOwnerKey];
  }

  /**
   * @param {string} spaceKey
   * @param {boolean} active
   */
  function notifySpaceVoiceActive(spaceKey, active) {
    ctx.setSpaceVoiceActive?.(spaceKey, active);
  }

  /**
   * Applies the aggregate call state to the shell: a Space view holding a
   * live call stops being background-throttled, and one sleep blocker covers
   * every live call. Sign-out, destroyed views, and repeated snapshots are
   * idempotent.
   */
  function syncVoiceKeepAlive() {
    const activeKeys = new Set(liveVoiceSpaceKeys());
    for (const key of [...voiceKeepAliveSpaces]) {
      if (activeKeys.has(key)) continue;
      voiceKeepAliveSpaces.delete(key);
      notifySpaceVoiceActive(key, false);
    }
    for (const key of activeKeys) {
      if (voiceKeepAliveSpaces.has(key)) continue;
      voiceKeepAliveSpaces.add(key);
      notifySpaceVoiceActive(key, true);
    }
    voiceSleepBlocker.applyActive(activeKeys.size > 0);
  }

  /** Releases every call keep-alive this shell holds (call end and shutdown). */
  function releaseVoiceKeepAlive() {
    for (const key of [...voiceKeepAliveSpaces]) {
      voiceKeepAliveSpaces.delete(key);
      notifySpaceVoiceActive(key, false);
    }
    voiceSleepBlocker.release();
  }

  function companionStateView() {
    const key = activeSpaceKey();
    if (barSubmitting !== null && barSubmitting.spaceKey !== key) {
      clearBarSubmitting();
    }
    const snapshot = (key ? snapshots.get(key) : null) ?? {
      signedIn: false,
      bots: [],
      reply: null,
      history: [],
      dictation: null,
      voice: null,
    };
    const config = companionConfig();
    const savedBotId = key ? config.lastBotBySpace[key] : null;
    const activeBotId = resolveSelectedBotId(snapshot.bots, savedBotId);
    const savedSpaces = selection.spaceEntries(ctx.model ?? selection.emptyModel(), {
      activeKey: key,
      localLabel: desktopMessages(ctx.effectiveLocale()).menuThisComputer,
    });
    const call = activeVoiceCallState();
    /** @type {CompanionVoiceFields | CompanionVoiceCard | null} */
    let voice = snapshot.voice;
    if (call.active) {
      // Keep the call that owns the microphone visible from every Space: the
      // card carries its Space name and keeps this Space's voice capabilities.
      voice = {
        active: true,
        botId: call.botId,
        phase: call.phase,
        muted: call.muted,
        canVoice: snapshot.voice?.canVoice === true,
        canDictate: snapshot.voice?.canDictate === true,
        botName: call.botName,
        spaceKey: call.spaceKey,
        spaceLabel: call.spaceLabel,
      };
    } else if (voice?.active === true) {
      // A preempted Space may report its old active snapshot briefly after the
      // shell stopped it; never resurface it as the live call.
      voice = { ...voice, active: false, phase: "idle" };
    }
    return {
      activeSpaceKey: key,
      spaceLabel: key ? ctx.labelFor(key) : "",
      multiSpace: savedSpaces.length > 1,
      spaces: savedSpaces.map((entry) => ({
        key: entry.key,
        label: entry.label,
        active: entry.key === key,
      })),
      signedIn: snapshot.signedIn,
      bots: snapshot.bots,
      activeBotId,
      barVisible,
      barDrafting,
      barSubmitting: barSubmitting !== null,
      barDictationCancelSeq,
      barPinned,
      reply: visibleReplyFor(snapshot),
      history: (snapshot.history ?? []).filter((turn) => turn.botId === activeBotId),
      dictation: snapshot.dictation ?? null,
      voice,
      ...picker.stateView(),
      settings: companionSettingsView(),
      platform: process.platform,
      locale: ctx.effectiveLocale(),
    };
  }

  /** @param {unknown} sender */
  function isCompanionBarPage(sender) {
    return Boolean(barWindow && !barWindow.isDestroyed?.() && barWindow.webContents === sender);
  }

  /** @param {unknown} sender
   * @returns {"bar" | "orb" | "picker" | null} */
  function companionWindowRole(sender) {
    if (orbWindow && !orbWindow.isDestroyed?.() && orbWindow.webContents === sender) return "orb";
    if (isCompanionBarPage(sender)) return "bar";
    return picker.isOverlaySender(sender) ? "picker" : null;
  }

  function broadcastCompanionState() {
    const payload = companionStateView();
    for (const win of [orbWindow, barWindow]) {
      if (!win || win.isDestroyed?.()) continue;
      if (!win.webContents || win.webContents.isDestroyed?.()) continue;
      if (typeof win.webContents.send !== "function") continue;
      win.webContents.send(CHANNELS.companionChanged, payload);
    }
    for (const wc of picker.overlayWebContents()) {
      if (typeof wc.send === "function") {
        wc.send(CHANNELS.companionChanged, payload);
      }
    }
    syncTrayVoiceCall();
  }

  /** @param {unknown} payload */
  function broadcastCompanionPreferences(payload) {
    for (const win of [orbWindow, barWindow]) {
      if (!win || win.isDestroyed?.()) continue;
      if (!win.webContents || win.webContents.isDestroyed?.()) continue;
      if (typeof win.webContents.send !== "function") continue;
      win.webContents.send(CHANNELS.preferencesChanged, payload);
    }
    for (const wc of picker.overlayWebContents()) {
      if (typeof wc.send === "function") {
        wc.send(CHANNELS.preferencesChanged, payload);
      }
    }
  }

  /** @param {string} spaceKey */
  function forgetCompanionSnapshot(spaceKey) {
    if (typeof spaceKey !== "string" || spaceKey === "") return;
    const removed = snapshots.delete(spaceKey);
    if (voiceOwnerKey === spaceKey) voiceOwnerKey = null;
    const cleared = barSubmitting?.spaceKey === spaceKey ? clearBarSubmitting() : false;
    if (removed || cleared) {
      broadcastCompanionState();
    }
    syncTrayVoiceCall();
    syncVoiceKeepAlive();
  }

  /**
   * Locks a companion window to its single bundled `neha://ui/<fileName>`
   * document and denies all popups, redirects, and drop-to-navigate attempts.
   * @param {import("electron").BrowserWindow} win
   * @param {string} fileName
   */
  function lockCompanionNavigation(win, fileName) {
    const wc = win.webContents;
    if (!wc) return;
    const expectedPath = `/${fileName}`;
    /** @param {unknown} targetUrl */
    const allowedUrl = (targetUrl) => {
      if (typeof targetUrl !== "string") return false;
      try {
        const parsed = new URL(targetUrl);
        return (
          parsed.protocol === `${ctx.UI_SCHEME}:` &&
          parsed.hostname === "ui" &&
          parsed.pathname === expectedPath
        );
      } catch {
        return false;
      }
    };
    if (typeof wc.setWindowOpenHandler === "function") {
      wc.setWindowOpenHandler(() => ({ action: "deny" }));
    }
    if (typeof wc.on === "function") {
      wc.on("will-navigate", (event, url) => {
        if (!allowedUrl(url)) event.preventDefault();
      });
      wc.on("will-redirect", (event, url) => {
        if (!allowedUrl(url)) event.preventDefault();
      });
    }
  }

  function broadcastCompanionSettings() {
    const payload = companionSettingsView();
    const views = [
      ctx.launcherView,
      ctx.pickerView,
      ...[...ctx.spaces.values()].map((entry) => entry.view),
    ];
    for (const view of views) {
      if (!view || view.webContents?.isDestroyed?.()) continue;
      view.webContents.send(CHANNELS.companionSettingsChanged, payload);
    }
    broadcastCompanionState();
  }

  function primaryWorkArea() {
    if (screen && typeof screen.getPrimaryDisplay === "function") {
      return screen.getPrimaryDisplay().workArea;
    }
    return { x: 0, y: 0, width: 1440, height: 900 };
  }

  function cursorWorkArea() {
    if (screen && typeof screen.getCursorScreenPoint === "function") {
      return displayWorkAreaFor(screen.getCursorScreenPoint());
    }
    return primaryWorkArea();
  }

  /** @param {{ x: number, y: number } | null | undefined} point */
  function displayWorkAreaFor(point) {
    if (point && screen && typeof screen.getDisplayNearestPoint === "function") {
      try {
        return screen.getDisplayNearestPoint(point)?.workArea ?? primaryWorkArea();
      } catch {
        return primaryWorkArea();
      }
    }
    return primaryWorkArea();
  }

  /**
   * Re-clamps the floating Orb and Bar onto the surviving displays and rebuilds
   * an active Picker session whose overlays captured the old geometry.
   */
  function handleDisplayChange() {
    if (orbWindow && !orbWindow.isDestroyed?.()) {
      const current = orbWindow.getBounds?.();
      if (current) {
        const next = clampOrbPosition(current, displayWorkAreaFor(current), {
          size: ORB_WINDOW_SIZE,
        });
        if (next.x !== current.x || next.y !== current.y) {
          orbWindow.setBounds({
            x: next.x,
            y: next.y,
            width: ORB_WINDOW_SIZE,
            height: ORB_WINDOW_SIZE,
          });
        }
      }
    }
    if (barWindow && !barWindow.isDestroyed?.()) {
      const current = barWindow.getBounds?.();
      if (current) {
        const workArea = displayWorkAreaFor(preferredBarPosition ?? current);
        const next = computeBarBounds({
          workArea,
          barWidth: current.width,
          barHeight: current.height,
          preferred: preferredBarPosition,
        });
        if (
          next.x !== current.x ||
          next.y !== current.y ||
          next.width !== current.width ||
          next.height !== current.height
        ) {
          barWindow.setBounds(next);
        }
        if (preferredBarPosition !== null) {
          preferredBarPosition = { x: next.x, y: next.y };
        }
      }
    }
    if (picker.isActive()) {
      picker.stop({ keepContexts: true });
      picker.start();
    }
  }

  function installDisplayListeners() {
    if (displayListenersInstalled || typeof screen?.on !== "function") return;
    displayListenersInstalled = true;
    screen.on("display-removed", handleDisplayChange);
    screen.on("display-metrics-changed", handleDisplayChange);
  }

  function removeDisplayListeners() {
    if (!displayListenersInstalled) return;
    displayListenersInstalled = false;
    if (typeof screen?.removeListener !== "function") return;
    screen.removeListener("display-removed", handleDisplayChange);
    screen.removeListener("display-metrics-changed", handleDisplayChange);
  }

  /**
   * @param {string} fileName
   * @param {Record<string, string>} [extraParams]
   */
  function companionPageUrl(fileName, extraParams) {
    const url = new URL(`${ctx.UI_SCHEME}://ui/${fileName}`);
    url.searchParams.set("locale", ctx.effectiveLocale());
    if (extraParams) {
      for (const [key, value] of Object.entries(extraParams)) {
        url.searchParams.set(key, value);
      }
    }
    return url.toString();
  }

  function ensureOrbWindow() {
    if (!isEnabled() || typeof BrowserWindow !== "function") return null;
    if (orbWindow && !orbWindow.isDestroyed()) return orbWindow;
    const savedPos = companionConfig().orbPosition;
    const workArea = displayWorkAreaFor(savedPos);
    const pos = clampOrbPosition(savedPos, workArea, { size: ORB_WINDOW_SIZE });
    const isMac = process.platform === "darwin";
    const isWin = process.platform === "win32";
    const win = new BrowserWindow({
      x: pos.x,
      y: pos.y,
      width: ORB_WINDOW_SIZE,
      height: ORB_WINDOW_SIZE,
      frame: false,
      transparent: true,
      hasShadow: false,
      resizable: false,
      maximizable: false,
      minimizable: false,
      fullscreenable: false,
      skipTaskbar: true,
      alwaysOnTop: true,
      // On Windows, `focusable: false` (WS_EX_NOACTIVATE) breaks left-mouse
      // click/drag delivery on transparent frameless windows and blocks
      // foreground handoff to Quick Ask. Keep the Windows orb focusable with
      // `type: "toolbar"` (WS_EX_TOOLWINDOW, hidden from taskbar and Alt+Tab)
      // and reveal it via `showInactive()`; on macOS keep non-activating
      // floating behavior with `acceptFirstMouse: true`.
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
    if (typeof win.setContentProtection === "function") {
      win.setContentProtection(true);
    }
    lockCompanionNavigation(win, "companion-orb.html");
    if (typeof win.on === "function") {
      win.on("closed", () => {
        teardownOrbWindow(win);
      });
    }
    if (typeof win.webContents?.on === "function") {
      win.webContents.on("did-finish-load", () => {
        if (orbWindow === win) orbLoaded = true;
        broadcastCompanionState();
        if (isEnabled() && companionConfig().orbVisible && !ctx.quitting && !win.isDestroyed?.()) {
          if (typeof win.showInactive === "function") win.showInactive();
          else if (typeof win.show === "function") win.show();
        }
      });
      win.webContents.on("render-process-gone", () => {
        teardownOrbWindow(win, { destroy: true });
      });
    }
    orbWindow = win;
    orbLoaded = false;
    if (typeof win.loadURL === "function") {
      void win.loadURL(companionPageUrl("companion-orb.html")).catch((error) => {
        ctx.log("cannot load desktop companion orb:", error?.message || String(error));
      });
    }
    return win;
  }

  function ensureBarWindow() {
    if (!isEnabled() || typeof BrowserWindow !== "function") return null;
    if (barWindow && !barWindow.isDestroyed()) return barWindow;
    if (preferredBarPosition === null) {
      preferredBarPosition = companionConfig().barPosition;
    }
    const workArea = preferredBarPosition
      ? displayWorkAreaFor(preferredBarPosition)
      : cursorWorkArea();
    const bounds = computeBarBounds({
      workArea,
      barHeight,
      preferred: preferredBarPosition,
    });
    const win = new BrowserWindow({
      x: bounds.x,
      y: bounds.y,
      width: bounds.width,
      height: bounds.height,
      frame: false,
      transparent: true,
      hasShadow: false,
      resizable: false,
      maximizable: false,
      minimizable: false,
      fullscreenable: false,
      skipTaskbar: true,
      alwaysOnTop: true,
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
      win.setAlwaysOnTop(true, "pop-up-menu");
    }
    if (typeof win.setVisibleOnAllWorkspaces === "function") {
      win.setVisibleOnAllWorkspaces(true, { visibleOnFullScreen: true });
    }
    if (typeof win.setContentProtection === "function") {
      win.setContentProtection(true);
    }
    lockCompanionNavigation(win, "companion-bar.html");
    if (typeof win.on === "function") {
      win.on("close", (event) => {
        if (!ctx.quitting && barWindow === win) {
          event.preventDefault();
          closeCompanionBar();
        }
      });
      win.on("blur", () => {
        // Dismiss calmly on click outside only when unpinned and idle so active
        // replies, captured chips, or Pinned workflows never vanish mid-task.
        const openBlurGuarded =
          barOpening ||
          (process.platform === "win32" && Date.now() - lastBarOpenAt < BAR_OPEN_BLUR_GUARD_MS);
        if (
          !openBlurGuarded &&
          barWindow === win &&
          !win.isDestroyed() &&
          win.isVisible() &&
          shouldAutoDismissOnBlur()
        ) {
          closeCompanionBar({ fromBlur: true });
        }
      });
      win.on("hide", () => {
        if (barWindow === win && (barVisible || barDictating)) {
          const wasDictating = barDictating;
          barVisible = false;
          barDictating = false;
          const cleared = clearActiveSnapshotEphemera({ clearHistory: false });
          if (wasDictating || cleared) {
            dispatchToActiveSpace({ type: "cancelDictation" });
          }
          broadcastCompanionState();
        }
      });
      win.on("closed", () => {
        teardownBarWindow(win);
      });
    }
    if (typeof win.webContents?.on === "function") {
      win.webContents.on("did-finish-load", () => {
        broadcastCompanionState();
      });
      win.webContents.on("render-process-gone", () => {
        teardownBarWindow(win, { destroy: true });
      });
    }
    barWindow = win;
    if (typeof win.loadURL === "function") {
      void win.loadURL(companionPageUrl("companion-bar.html")).catch((error) => {
        ctx.log("cannot load desktop companion bar:", error?.message || String(error));
      });
    }
    return win;
  }

  function syncGlobalShortcut() {
    if (!isSupported() || !globalShortcut) return;
    if (!isEnabled()) {
      if (registeredShortcut) {
        try {
          globalShortcut.unregister(registeredShortcut);
        } catch {
          // Unregistering an already-released accelerator is harmless.
        }
        registeredShortcut = null;
      }
      shortcutError = null;
      return;
    }
    const desired = effectiveShortcut();
    if (registeredShortcut && registeredShortcut !== desired) {
      try {
        globalShortcut.unregister(registeredShortcut);
      } catch {
        // Unregistering an already-released accelerator is harmless.
      }
      registeredShortcut = null;
    }
    if (desired === "") {
      shortcutError = null;
      return;
    }
    if (registeredShortcut === desired) {
      shortcutError = null;
      return;
    }
    try {
      const ok = globalShortcut.register(desired, () => {
        toggleCompanionBar();
      });
      if (ok) {
        registeredShortcut = desired;
        shortcutError = null;
      } else {
        registeredShortcut = null;
        shortcutError = "conflict";
        ctx.log("desktop companion shortcut is already in use:", desired);
      }
    } catch (error) {
      registeredShortcut = null;
      shortcutError = "conflict";
      ctx.log(
        "cannot register desktop companion shortcut:",
        /** @type {{ message?: string }} */ (error)?.message || String(error),
      );
    }
  }

  function syncCompanionOrb() {
    if (!isSupported()) return;
    const visible = isEnabled() && companionConfig().orbVisible === true && !ctx.quitting;
    if (visible) {
      const win = ensureOrbWindow();
      // Wait for did-finish-load on first creation so a blank frame never flashes.
      if (win && orbLoaded && !win.isDestroyed?.() && !win.isVisible?.()) {
        if (typeof win.showInactive === "function") win.showInactive();
        else if (typeof win.show === "function") win.show();
      }
    } else if (orbWindow && !orbWindow.isDestroyed?.()) {
      orbWindow.hide?.();
    }
  }

  function syncCompanion() {
    if (!isSupported()) return;
    // The shell is constructed before Electron is ready to expose screen.
    installDisplayListeners();
    syncGlobalShortcut();
    syncCompanionOrb();
    broadcastCompanionState();
  }

  /** @param {{ startPicker?: boolean }} [options] */
  function openCompanionBar(options = {}) {
    if (!isEnabled()) return;
    const win = ensureBarWindow();
    if (!win || win.isDestroyed()) return;
    setBarDodging(false);
    if (preferredBarPosition === null) {
      preferredBarPosition = companionConfig().barPosition;
    }
    const workArea = preferredBarPosition
      ? displayWorkAreaFor(preferredBarPosition)
      : cursorWorkArea();
    const bounds = computeBarBounds({
      workArea,
      barHeight,
      preferred: preferredBarPosition,
    });
    if (typeof win.setBounds === "function") {
      win.setBounds(bounds);
    }
    if (options?.startPicker === true) {
      picker.start();
    }
    barVisible = true;
    broadcastCompanionState();
    lastBarOpenAt = Date.now();
    barOpening = true;
    try {
      if (typeof win.setAlwaysOnTop === "function") {
        win.setAlwaysOnTop(true, "pop-up-menu");
      }
      win.show();
      win.moveTop?.();
      if (typeof win.focus === "function") win.focus();
    } finally {
      barOpening = false;
    }
  }

  function clearActiveSnapshotEphemera({ clearHistory = true } = {}) {
    const key = activeSpaceKey();
    if (!key) return false;
    const existing = snapshots.get(key);
    if (!existing) return false;
    const hadHistory =
      clearHistory && Array.isArray(existing.history) && existing.history.length > 0;
    const hadDictation = existing.dictation != null;
    const voice = existing.voice;
    const nextVoice =
      voice && voice.active !== true && (voice.phase === "failed" || voice.phase === "closed")
        ? { ...voice, phase: "idle" }
        : voice;
    if (!hadHistory && !hadDictation && nextVoice === voice) return false;
    snapshots.set(key, {
      ...existing,
      ...(clearHistory ? { history: [] } : {}),
      dictation: null,
      voice: nextVoice,
    });
    return true;
  }

  function clearAllSnapshotHistory() {
    let cleared = false;
    for (const [key, existing] of snapshots) {
      if (existing && Array.isArray(existing.history) && existing.history.length > 0) {
        snapshots.set(key, { ...existing, history: [] });
        cleared = true;
      }
    }
    for (const entry of ctx.spaces.values()) {
      if (entry?.view && !entry.view.webContents?.isDestroyed?.()) {
        entry.view.webContents.send(CHANNELS.companionCommand, { type: "clearHistory" });
      }
    }
    return cleared;
  }

  /**
   * Full teardown when the Orb renderer crashes or its window closes. The next
   * sync lazily creates a fresh Orb window.
   * @param {import("electron").BrowserWindow} win
   * @param {{ destroy?: boolean }} [options]
   */
  function teardownOrbWindow(win, { destroy = false } = {}) {
    if (orbWindow !== win) return;
    orbWindow = null;
    orbLoaded = false;
    orbDragGrab = null;
    if (destroy && !win.isDestroyed?.()) {
      win.destroy?.();
    }
  }

  /**
   * Full teardown when the bar window closes unexpectedly or its renderer crashes.
   * @param {import("electron").BrowserWindow} win
   * @param {{ destroy?: boolean }} [options]
   */
  function teardownBarWindow(win, { destroy = false } = {}) {
    if (barWindow !== win) return;
    barWindow = null;
    barVisible = false;
    barDodging = false;
    barDragGrab = null;
    barDragMoved = false;
    barDrafting = false;
    barDictating = false;
    barPinned = false;
    const reply = visibleReplyFor(activeSnapshot());
    if (reply && (reply.status === "done" || reply.status === "error")) {
      dismissedReplyRequestId = reply.requestId ?? "__dismissed__";
    }
    clearAllSnapshotHistory();
    clearActiveSnapshotEphemera({ clearHistory: false });
    dispatchToActiveSpace({ type: "cancelDictation" });
    picker.stop({ keepContexts: false });
    if (destroy && !win.isDestroyed?.()) {
      win.destroy?.();
    }
  }

  /** @param {{ fromBlur?: boolean }} [options] */
  function closeCompanionBar(options = {}) {
    setBarDodging(false);
    barDragGrab = null;
    barDragMoved = false;
    picker.stop({ keepContexts: false });
    const reply = visibleReplyFor(activeSnapshot());
    if (reply && (reply.status === "done" || reply.status === "error")) {
      dismissedReplyRequestId = reply.requestId ?? "__dismissed__";
    }
    const changed = barVisible || barDrafting || barDictating || barPinned;
    const wasPinned = barPinned;
    barVisible = false;
    barDrafting = false;
    barDictating = false;
    barPinned = false;
    let clearedHistory = false;
    if (!wasPinned || options?.fromBlur !== true) {
      clearedHistory = clearAllSnapshotHistory();
    }
    const clearedDictation = clearActiveSnapshotEphemera({ clearHistory: false });
    dispatchToActiveSpace({ type: "cancelDictation" });
    if (options?.fromBlur === true) {
      lastBlurDismissAt = Date.now();
    }
    if (barWindow && !barWindow.isDestroyed()) {
      barWindow.hide();
    }
    if (changed || reply !== null || clearedHistory || clearedDictation) {
      broadcastCompanionState();
    }
  }

  function focusBarWindow() {
    if (!isEnabled() || !barWindow || barWindow.isDestroyed() || !barWindow.isVisible?.()) return;
    setBarDodging(false);
    lastBarOpenAt = Date.now();
    barOpening = true;
    try {
      if (typeof barWindow.setAlwaysOnTop === "function") {
        barWindow.setAlwaysOnTop(true, "pop-up-menu");
      }
      barWindow.show?.();
      barWindow.moveTop?.();
      barWindow.focus?.();
    } finally {
      barOpening = false;
    }
  }

  function toggleCompanionBar() {
    if (barWindow && !barWindow.isDestroyed() && barWindow.isVisible()) {
      if (barPinned) {
        if (picker.isActive()) {
          setBarDodging(false);
          picker.stop({ keepContexts: true });
          focusBarWindow();
        } else {
          picker.start();
          focusBarWindow();
        }
        return;
      }
      if (picker.isActive()) {
        setBarDodging(false);
        picker.stop({ keepContexts: true });
        focusBarWindow();
        return;
      }
      if (hasActiveContextOrWork()) {
        const snapshot = activeSnapshot();
        const focused = typeof barWindow.isFocused === "function" ? barWindow.isFocused() : true;
        const reply = visibleReplyFor(snapshot);
        const dictating = barDictating || snapshot.dictation?.status === "transcribing";
        const busyTransfer = barSubmitting !== null || picker.isCapturing();
        const terminalReply =
          reply !== null && (reply.status === "done" || reply.status === "error");
        if (
          focused &&
          !dictating &&
          !busyTransfer &&
          terminalReply &&
          picker.stateView().contexts.length === 0 &&
          !barDrafting
        ) {
          closeCompanionBar();
          return;
        }
        if (focused && reply === null && !dictating && !busyTransfer) {
          picker.start();
        }
        focusBarWindow();
        return;
      }
      closeCompanionBar();
      return;
    }
    openCompanionBar({ startPicker: false });
  }

  /**
   * Updates companion preferences and synchronizes shortcut, orb, tray, and UI.
   * @param {unknown} rawPatch
   */
  function setCompanionSettings(rawPatch) {
    if (!rawPatch || typeof rawPatch !== "object") {
      return { ok: false, settings: companionSettingsView() };
    }
    const patch = /** @type {Record<string, unknown>} */ (rawPatch);
    /** @type {{ enabled?: boolean, orbVisible?: boolean, shortcut?: string | null, orbPosition?: { x: number, y: number } | null }} */
    const nextPatch = {};
    if (typeof patch.enabled === "boolean") {
      nextPatch.enabled = patch.enabled;
    }
    if (typeof patch.orbVisible === "boolean") {
      nextPatch.orbVisible = patch.orbVisible;
    }
    if (patch.resetShortcut === true) {
      nextPatch.shortcut = null;
    } else if (patch.shortcut !== undefined) {
      if (patch.shortcut === null) {
        nextPatch.shortcut = null;
      } else {
        const normalized = selection.normalizeCompanionShortcut(patch.shortcut);
        if (normalized === null) {
          return { ok: false, code: "invalid_shortcut", settings: companionSettingsView() };
        }
        nextPatch.shortcut = normalized;
      }
    }
    ctx.writeModel(selection.setCompanion(ctx.model, nextPatch));
    if (!isEnabled()) {
      clearBarSubmitting();
      closeCompanionBar();
    }
    syncGlobalShortcut();
    syncCompanionOrb();
    ctx.installMenu?.();
    broadcastCompanionSettings();
    return { ok: true, settings: companionSettingsView() };
  }

  /**
   * @param {string} spaceKey
   * @param {unknown} rawSnapshot
   */
  function updateCompanionSnapshot(spaceKey, rawSnapshot) {
    if (typeof spaceKey !== "string" || spaceKey === "") return;
    const callBefore = activeVoiceCallState();
    const previous = snapshots.get(spaceKey);
    const wasActive = previous?.voice?.active === true;
    const raw =
      rawSnapshot !== null && typeof rawSnapshot === "object"
        ? /** @type {Record<string, unknown>} */ (rawSnapshot)
        : null;
    const startIntent = raw?.voiceStart === true;
    const clean = sanitizeCompanionSnapshot(rawSnapshot);
    snapshots.set(spaceKey, clean);
    const nowActive = clean.voice?.active === true;
    if (startIntent && nowActive) {
      // A page asked for the microphone before it opens a session. Settle
      // ownership unconditionally, even when this Space still has an older
      // active snapshot and another Space holds the current owner.
      cancelBarDictationForVoiceStart();
      stopOtherVoiceSpaces(spaceKey);
      voiceOwnerKey = spaceKey;
    } else if (nowActive) {
      if (!wasActive) {
        cancelBarDictationForVoiceStart();
        if (voiceOwnerKey !== spaceKey) {
          // A call started from the Space page itself (not through the Bar)
          // takes ownership; the previous owner is stopped first.
          stopOtherVoiceSpaces(spaceKey);
          voiceOwnerKey = spaceKey;
        }
      } else if (voiceOwnerKey === null) {
        // The owner's snapshot was forgotten while this Space kept reporting a
        // live call; adopt it instead of hiding a microphone in use.
        stopOtherVoiceSpaces(spaceKey);
        voiceOwnerKey = spaceKey;
      }
    } else if (voiceOwnerKey === spaceKey) {
      voiceOwnerKey = null;
    }
    if (barSubmitting !== null && barSubmitting.spaceKey === spaceKey) {
      const matchedRequest = clean.reply?.requestId === barSubmitting.requestId;
      const supersededByDifferentReply =
        clean.reply !== null &&
        (clean.reply.requestId === null ||
          clean.reply.requestId !== barSubmitting.priorReplyRequestId);
      if (!clean.signedIn || matchedRequest || supersededByDifferentReply) {
        clearBarSubmitting();
      }
    }
    if (!clean.signedIn && spaceKey === activeSpaceKey()) {
      setBarDodging(false);
      barPinned = false;
      barDictating = false;
      dismissedReplyRequestId = null;
      picker.stop({ keepContexts: false });
    }
    syncTrayVoiceCall();
    syncVoiceKeepAlive();
    const callAfter = activeVoiceCallState();
    const callChanged =
      callBefore.active !== callAfter.active ||
      callBefore.spaceKey !== callAfter.spaceKey ||
      callBefore.botId !== callAfter.botId ||
      callBefore.botName !== callAfter.botName ||
      callBefore.phase !== callAfter.phase ||
      callBefore.muted !== callAfter.muted;
    if (spaceKey === activeSpaceKey() || callChanged) {
      broadcastCompanionState();
    }
  }

  /**
   * @param {string | null | undefined} spaceKey
   * @param {Record<string, unknown>} command
   */
  function dispatchToSpace(spaceKey, command) {
    const entry = spaceKey ? ctx.spaces.get(spaceKey) : null;
    if (!entry?.view || entry.view.webContents?.isDestroyed?.()) {
      return false;
    }
    entry.view.webContents.send(CHANNELS.companionCommand, command);
    return true;
  }

  /** @param {Record<string, unknown>} command */
  function dispatchToActiveSpace(command) {
    return dispatchToSpace(activeSpaceKey(), command);
  }

  /**
   * @param {string | null} spaceKey
   * @returns {boolean}
   */
  function stopVoiceInSpace(spaceKey) {
    if (spaceKey === null) return false;
    const snapshot = snapshots.get(spaceKey);
    if (snapshot?.voice?.active !== true) return false;
    return dispatchToSpace(spaceKey, { type: "stopVoice" });
  }

  /**
   * Stops every other Space that still reports a live call. The caller then
   * moves ownership to the new call and releases the preempted keep-alive.
   * @param {string | null} keepKey
   */
  function stopOtherVoiceSpaces(keepKey) {
    for (const [spaceKey, snapshot] of snapshots) {
      if (spaceKey === keepKey) continue;
      if (snapshot.voice?.active !== true) continue;
      stopVoiceInSpace(spaceKey);
    }
  }

  /** Retires an in-bar dictation before a call claims the microphone. */
  function cancelBarDictationForVoiceStart() {
    // Always advance: the Bar may have created its recorder before its
    // setBarDictating IPC reached the main process.
    barDictationCancelSeq += 1;
  }

  /** @param {string} botId */
  function startVoiceInActiveSpace(botId) {
    const targetKey = activeSpaceKey();
    const entry = targetKey ? ctx.spaces.get(targetKey) : null;
    if (!entry?.view || entry.view.webContents?.isDestroyed?.()) {
      return false;
    }
    // Only one call may hold the microphone: stop any other Space first and
    // release its background keep-alive before the new call starts.
    cancelBarDictationForVoiceStart();
    stopOtherVoiceSpaces(targetKey);
    voiceOwnerKey = targetKey;
    syncVoiceKeepAlive();
    // Tell the Bar to retire its recorder before the Space starts capturing.
    broadcastCompanionState();
    const sent = dispatchToSpace(targetKey, { type: "startVoice", botId });
    broadcastCompanionState();
    return sent;
  }

  function openOrbContextMenu() {
    if (!orbWindow || orbWindow.isDestroyed() || typeof Menu?.buildFromTemplate !== "function") {
      return;
    }
    const state = companionStateView();
    const template = buildOrbContextMenuTemplate({
      locale: ctx.effectiveLocale(),
      appName: ctx.appIdentity?.productName ?? "Neha",
      shortcutLabel: state.settings.effectiveShortcut,
      bots: state.bots,
      activeBotId: state.activeBotId,
      canVoice: state.voice?.canVoice !== false,
      onQuickAsk: () => openCompanionBar({ startPicker: false }),
      onPointAndChat: () => openCompanionBar({ startPicker: true }),
      onStartVoice: () => {
        if (!state.activeBotId) return;
        const sent = startVoiceInActiveSpace(state.activeBotId);
        if (!sent) ctx.showMainWindow();
      },
      onSelectBot: (botId) => {
        if (state.activeSpaceKey) {
          ctx.writeModel(selection.setCompanionLastBot(ctx.model, state.activeSpaceKey, botId));
          broadcastCompanionState();
        }
      },
      onOpenSettings: () => {
        ctx.showMainWindow();
        dispatchToActiveSpace({ type: "openSettings" });
      },
      onOpenNeha: () => ctx.showMainWindow(),
      onHideOrb: () => setCompanionSettings({ orbVisible: false }),
    });
    Menu.buildFromTemplate(template).popup({ window: orbWindow });
  }

  /** @param {unknown} rawAction */
  function handleCompanionAction(rawAction) {
    if (!rawAction || typeof rawAction !== "object") return { ok: false };
    const action = /** @type {Record<string, unknown>} */ (rawAction);
    const type = action.type;

    if (type === "closeBar") {
      closeCompanionBar();
      return { ok: true };
    }
    if (type === "setBarDrafting") {
      const visible = Boolean(barWindow && !barWindow.isDestroyed?.() && barWindow.isVisible?.());
      const next = action.active === true && visible;
      if (barDrafting !== next) {
        barDrafting = next;
        broadcastCompanionState();
      }
      return { ok: true };
    }
    if (type === "setBarDictating") {
      const visible = Boolean(barWindow && !barWindow.isDestroyed?.() && barWindow.isVisible?.());
      const next = action.active === true && visible;
      if (barDictating !== next) {
        barDictating = next;
        broadcastCompanionState();
      }
      return { ok: true };
    }
    if (type === "pickerStop") {
      setBarDodging(false);
      picker.stop({ keepContexts: action.keepContexts === true });
      return { ok: true };
    }
    if (type === "pickerCancel") {
      setBarDodging(false);
      picker.stop({ keepContexts: true });
      if (action.closeIfEmpty === true && !barPinned && !hasActiveContextOrWork()) {
        closeCompanionBar();
      } else {
        focusBarWindow();
      }
      return { ok: true };
    }
    if (type === "setPickerDragging") {
      setBarDodging(action.active === true && picker.isActive());
      return { ok: true };
    }
    // Hanging up a live call is always allowed: a call can start from the
    // main Chat even while the experimental companion surface is off.
    if (type === "stopVoice") {
      const call = activeVoiceCallState();
      const sent =
        call.active && call.spaceKey
          ? dispatchToSpace(call.spaceKey, { type: "stopVoice" })
          : false;
      if (!sent) dispatchToActiveSpace({ type: "stopVoice" });
      syncTrayVoiceCall();
      return { ok: true };
    }
    if (type === "setVoiceMuted") {
      if (typeof action.muted !== "boolean") return { ok: false };
      const call = activeVoiceCallState();
      if (!call.active || !call.spaceKey) return { ok: false };
      const sent = dispatchToSpace(call.spaceKey, {
        type: "setVoiceMuted",
        muted: action.muted,
      });
      return sent ? { ok: true, muted: action.muted } : { ok: false };
    }
    if (!isEnabled()) {
      return { ok: false };
    }

    if (type === "openBar") {
      openCompanionBar({ startPicker: action.startPicker === true });
      return { ok: true };
    }
    if (type === "toggleBarFromOrb") {
      orbDragGrab = null;
      if (barWindow && !barWindow.isDestroyed() && barWindow.isVisible()) {
        const focused = typeof barWindow.isFocused === "function" ? barWindow.isFocused() : true;
        if (!focused) {
          focusBarWindow();
          return { ok: true };
        }
        if (!barPinned && !picker.isActive() && !hasActiveContextOrWork()) {
          closeCompanionBar();
        } else {
          focusBarWindow();
        }
        return { ok: true };
      }
      if (Date.now() - lastBlurDismissAt < ORB_BLUR_GUARD_MS) {
        return { ok: true };
      }
      openCompanionBar({ startPicker: false });
      return { ok: true };
    }
    if (type === "setBarPinned") {
      const next = action.pinned === true;
      if (barPinned !== next) {
        barPinned = next;
        broadcastCompanionState();
      }
      return { ok: true, pinned: barPinned };
    }
    if (type === "startBarDrag") {
      if (!barWindow || barWindow.isDestroyed()) return { ok: false };
      barDragMoved = false;
      const current = barWindow.getBounds();
      if (screen && typeof screen.getCursorScreenPoint === "function") {
        const cursor = screen.getCursorScreenPoint();
        barDragGrab = { offsetX: cursor.x - current.x, offsetY: cursor.y - current.y };
      } else {
        barDragGrab = null;
      }
      return { ok: true };
    }
    if (type === "moveBar") {
      if (!barWindow || barWindow.isDestroyed()) return { ok: false };
      const current = barWindow.getBounds();
      let candidate;
      let displayAnchor;
      if (barDragGrab && screen && typeof screen.getCursorScreenPoint === "function") {
        const cursor = screen.getCursorScreenPoint();
        displayAnchor = cursor;
        candidate = {
          x: cursor.x - barDragGrab.offsetX,
          y: cursor.y - barDragGrab.offsetY,
        };
      } else {
        const dx = typeof action.dx === "number" && Number.isFinite(action.dx) ? action.dx : 0;
        const dy = typeof action.dy === "number" && Number.isFinite(action.dy) ? action.dy : 0;
        candidate = { x: current.x + dx, y: current.y + dy };
        displayAnchor = candidate;
      }
      const workArea = displayWorkAreaFor(displayAnchor);
      const nextBounds = computeBarBounds({
        workArea,
        barWidth: current.width,
        barHeight: current.height,
        preferred: candidate,
      });
      if (nextBounds.x !== current.x || nextBounds.y !== current.y) {
        barDragMoved = true;
      }
      preferredBarPosition = { x: nextBounds.x, y: nextBounds.y };
      barWindow.setBounds(nextBounds);
      return { ok: true, position: preferredBarPosition };
    }
    if (type === "endBarDrag") {
      const moved = barDragMoved;
      barDragGrab = null;
      barDragMoved = false;
      if (moved && preferredBarPosition !== null) {
        ctx.writeModel(selection.setCompanion(ctx.model, { barPosition: preferredBarPosition }));
      }
      return { ok: true };
    }
    if (type === "resetBarPosition") {
      barDragGrab = null;
      barDragMoved = false;
      preferredBarPosition = null;
      ctx.writeModel(selection.setCompanion(ctx.model, { barPosition: null }));
      if (barWindow && !barWindow.isDestroyed()) {
        const current = barWindow.getBounds();
        const workArea = displayWorkAreaFor(current);
        const nextBounds = computeBarBounds({
          workArea,
          barWidth: current.width,
          barHeight,
          preferred: null,
        });
        barWindow.setBounds(nextBounds);
      }
      return { ok: true };
    }
    if (type === "openExternal") {
      if (typeof action.url !== "string") return { ok: false };
      if (
        action.url.length > MAX_EXTERNAL_LINK_LENGTH ||
        EXTERNAL_LINK_CONTROL_CHARACTERS.test(action.url)
      ) {
        return { ok: false };
      }
      const rawUrl = action.url.trim();
      if (rawUrl === "") return { ok: false };
      let parsed;
      try {
        parsed = new URL(rawUrl);
      } catch {
        return { ok: false };
      }
      if (parsed.protocol !== "http:" && parsed.protocol !== "https:") return { ok: false };
      const allowed =
        typeof ctx.isAllowedExternalLink === "function"
          ? ctx.isAllowedExternalLink(rawUrl) === true
          : parsed.username === "" &&
            parsed.password === "" &&
            (parsed.protocol === "https:"
              ? parsed.hostname !== ""
              : isLoopbackHostname(parsed.hostname));
      if (!allowed) return { ok: false };
      if (typeof shell?.openExternal !== "function") return { ok: false };
      void shell.openExternal(parsed.toString()).catch(() => {});
      return { ok: true };
    }
    if (type === "openOrbMenu") {
      openOrbContextMenu();
      return { ok: true };
    }
    if (type === "startOrbDrag") {
      if (!orbWindow || orbWindow.isDestroyed()) return { ok: false };
      const current = orbWindow.getBounds();
      if (screen && typeof screen.getCursorScreenPoint === "function") {
        const cursor = screen.getCursorScreenPoint();
        orbDragGrab = { offsetX: cursor.x - current.x, offsetY: cursor.y - current.y };
      } else {
        orbDragGrab = null;
      }
      return { ok: true };
    }
    if (type === "moveOrb" || type === "saveOrbPosition") {
      if (!orbWindow || orbWindow.isDestroyed()) return { ok: false };
      const current = orbWindow.getBounds();
      let candidate;
      let displayAnchor;
      if (orbDragGrab && screen && typeof screen.getCursorScreenPoint === "function") {
        const cursor = screen.getCursorScreenPoint();
        displayAnchor = cursor;
        candidate = {
          x: cursor.x - orbDragGrab.offsetX,
          y: cursor.y - orbDragGrab.offsetY,
        };
      } else {
        const dx = typeof action.dx === "number" && Number.isFinite(action.dx) ? action.dx : 0;
        const dy = typeof action.dy === "number" && Number.isFinite(action.dy) ? action.dy : 0;
        candidate = { x: current.x + dx, y: current.y + dy };
        displayAnchor = candidate;
      }
      const workArea = displayWorkAreaFor(displayAnchor);
      const clamped = clampOrbPosition(candidate, workArea, {
        size: ORB_WINDOW_SIZE,
        snap: type === "saveOrbPosition",
      });
      orbWindow.setBounds({
        x: clamped.x,
        y: clamped.y,
        width: ORB_WINDOW_SIZE,
        height: ORB_WINDOW_SIZE,
      });
      if (type === "saveOrbPosition") {
        orbDragGrab = null;
        ctx.writeModel(selection.setCompanion(ctx.model, { orbPosition: clamped }));
      }
      return { ok: true, position: clamped };
    }
    /** @param {unknown} rawId */
    const boundedId = (rawId) => {
      if (typeof rawId !== "string") return "";
      const trimmed = rawId.trim();
      return trimmed.length > 0 && trimmed.length <= 128 ? trimmed : "";
    };

    if (type === "selectBot") {
      const botId = boundedId(action.botId);
      const key = activeSpaceKey();
      if (!botId || !key) return { ok: false };
      ctx.writeModel(selection.setCompanionLastBot(ctx.model, key, botId));
      broadcastCompanionState();
      return { ok: true };
    }
    if (type === "sendMessage") {
      const text = typeof action.text === "string" ? action.text.slice(0, MAX_MESSAGE_CHARS) : "";
      const attachment = sanitizeAttachment(action.attachment);
      const contexts = Array.isArray(action.contexts)
        ? sanitizeContextChips(action.contexts)
        : picker.stateView().contexts;
      if (text.trim() === "" && !attachment && contexts.length === 0) return { ok: false };
      const state = companionStateView();
      const botId = boundedId(action.botId) || state.activeBotId;
      if (!botId) return { ok: false };
      if (state.activeSpaceKey) {
        ctx.writeModel(selection.setCompanionLastBot(ctx.model, state.activeSpaceKey, botId));
      }
      const requestId =
        typeof action.requestId === "string" && action.requestId.length <= 128
          ? action.requestId
          : `cmp-${Date.now()}`;
      const ok = dispatchToActiveSpace({
        type: "send",
        botId,
        text,
        attachment,
        contexts,
        requestId,
      });
      if (ok) {
        setBarDodging(false);
        barDrafting = false;
        dismissedReplyRequestId = null;
        clearBarSubmitting();
        const submittingSpaceKey = state.activeSpaceKey;
        if (submittingSpaceKey) {
          const priorReplyRequestId = snapshots.get(submittingSpaceKey)?.reply?.requestId ?? null;
          const timer = setTimeout(() => {
            if (barSubmitting?.requestId === requestId) {
              clearBarSubmitting();
              broadcastCompanionState();
            }
          }, BAR_SUBMITTING_TIMEOUT_MS);
          timer?.unref?.();
          barSubmitting = {
            spaceKey: submittingSpaceKey,
            requestId,
            priorReplyRequestId,
            timer,
          };
        }
        picker.stop({ keepContexts: false });
      }
      broadcastCompanionState();
      return { ok, requestId };
    }
    if (type === "stopReply") {
      const requestId = boundedId(action.requestId) || null;
      const cleared = clearBarSubmitting();
      const ok = dispatchToActiveSpace({
        type: "stopRun",
        ...(requestId ? { requestId } : {}),
      });
      if (cleared) broadcastCompanionState();
      return { ok };
    }
    if (type === "transcribeDictation") {
      const requestId = boundedId(action.requestId);
      const mimeType = normalizeDictationMimeType(action.mimeType);
      const audioBase64 = typeof action.audioBase64 === "string" ? action.audioBase64 : "";
      const durationMs =
        typeof action.durationMs === "number" &&
        Number.isFinite(action.durationMs) &&
        action.durationMs >= 0
          ? Math.min(3_600_000, Math.round(action.durationMs))
          : 0;
      const approxBytes = Math.floor((audioBase64.length * 3) / 4);
      if (
        !requestId ||
        !mimeType ||
        audioBase64.length === 0 ||
        approxBytes > MAX_DICTATION_AUDIO_BYTES
      ) {
        return { ok: false };
      }
      const state = companionStateView();
      const botId = boundedId(action.botId) || state.activeBotId || "";
      const ok = dispatchToActiveSpace({
        type: "transcribeDictation",
        requestId,
        botId,
        audioBase64,
        mimeType,
        durationMs,
      });
      return { ok, requestId };
    }
    if (type === "cancelDictation") {
      const requestId = boundedId(action.requestId) || undefined;
      barDictating = false;
      clearActiveSnapshotEphemera({ clearHistory: false });
      dispatchToActiveSpace({
        type: "cancelDictation",
        ...(requestId ? { requestId } : {}),
      });
      broadcastCompanionState();
      return { ok: true };
    }
    if (type === "pickerStart") {
      picker.start();
      return { ok: true };
    }
    if (type === "pickerToggle") {
      setBarDodging(false);
      if (picker.isActive()) {
        picker.stop({ keepContexts: true });
      } else {
        picker.start();
      }
      return { ok: true };
    }
    if (type === "pickerHover") {
      if (typeof action.x === "number" && typeof action.y === "number") {
        picker.hover({ x: action.x, y: action.y });
        return { ok: true };
      }
      return { ok: false };
    }
    if (type === "pickerStep") {
      const delta =
        typeof action.delta === "number" && Number.isFinite(action.delta) ? action.delta : 0;
      const point =
        typeof action.x === "number" && typeof action.y === "number"
          ? { x: action.x, y: action.y }
          : null;
      return picker.stepLevel(delta, point);
    }
    if (type === "pickerSelect") {
      setBarDodging(false);
      const keepOpen = action.keepOpen === true;
      const point =
        typeof action.x === "number" && typeof action.y === "number"
          ? { x: action.x, y: action.y }
          : null;
      return picker.selectAt(point ?? { x: NaN, y: NaN }).then((res) => {
        if (res?.ok && !keepOpen) {
          picker.stop({ keepContexts: true });
        }
        focusBarWindow();
        return res;
      });
    }
    if (type === "pickerSelectRect") {
      setBarDodging(false);
      const keepOpen = action.keepOpen === true;
      return picker.selectRect(/** @type {any} */ (action.bounds)).then((res) => {
        if (res?.ok && !keepOpen) {
          picker.stop({ keepContexts: true });
        }
        focusBarWindow();
        return res;
      });
    }
    if (type === "pickerRemoveContext") {
      const id = boundedId(action.id);
      if (!id) return { ok: false };
      return picker.removeContext(id);
    }
    if (type === "pickerOpenSettings") {
      const kind =
        action.kind === "accessibility" || action.kind === "screenRecording" ? action.kind : null;
      if (!kind) return { ok: false };
      return picker.openPermissionSettings(kind);
    }
    if (type === "openChat") {
      const botId = boundedId(action.botId);
      const chatId = boundedId(action.chatId) || null;
      const messageId = boundedId(action.messageId) || null;
      closeCompanionBar();
      ctx.showMainWindow();
      dispatchToActiveSpace({ type: "openChat", botId, chatId, messageId });
      return { ok: true };
    }
    if (type === "startVoice") {
      const state = companionStateView();
      const botId = boundedId(action.botId) || state.activeBotId;
      if (!botId) return { ok: false };
      const sent = startVoiceInActiveSpace(botId);
      if (!sent) {
        // Keep the Bar open; without a live Space view Neha is the only place
        // the User can see why the call did not start.
        ctx.showMainWindow();
        return { ok: false };
      }
      return { ok: true };
    }
    if (type === "startDictation") {
      const state = companionStateView();
      const botId = boundedId(action.botId) || state.activeBotId;
      if (!botId) return { ok: false };
      closeCompanionBar();
      ctx.showMainWindow();
      dispatchToActiveSpace({ type: "startDictation", botId });
      return { ok: true };
    }
    if (type === "openMain") {
      closeCompanionBar();
      ctx.showMainWindow();
      return { ok: true };
    }
    if (type === "openSettings") {
      closeCompanionBar();
      ctx.showMainWindow();
      dispatchToActiveSpace({ type: "openSettings" });
      return { ok: true };
    }
    if (type === "hideOrb") {
      return setCompanionSettings({ orbVisible: false });
    }
    if (type === "resizeBar") {
      const nextHeight =
        typeof action.height === "number" && Number.isFinite(action.height)
          ? Math.max(BAR_MIN_HEIGHT, Math.min(BAR_MAX_HEIGHT, Math.round(action.height)))
          : BAR_MIN_HEIGHT;
      barHeight = nextHeight;
      if (barWindow && !barWindow.isDestroyed()) {
        const current = barWindow.getBounds();
        const workArea = displayWorkAreaFor(preferredBarPosition ?? current);
        const nextBounds = computeBarBounds({
          workArea,
          barWidth: current.width,
          barHeight,
          preferred: preferredBarPosition,
        });
        if (
          nextBounds.x !== current.x ||
          nextBounds.y !== current.y ||
          nextBounds.width !== current.width ||
          nextBounds.height !== current.height
        ) {
          barWindow.setBounds(nextBounds);
        }
      }
      return { ok: true };
    }
    if (type === "switchSpace") {
      const key = typeof action.key === "string" ? action.key : "";
      if (!key) return { ok: false };
      // Only switch to an already-saved Space: a Hosted-only shell must never
      // auto-start a Local Space through companion Space switching.
      const saved =
        key === selection.LOCAL_KEY
          ? ctx.model?.local != null
          : selection.addressOf(ctx.model, key) !== null;
      if (!saved) return { ok: false };
      setBarDodging(false);
      clearBarSubmitting();
      barDictating = false;
      dismissedReplyRequestId = null;
      clearActiveSnapshotEphemera({ clearHistory: true });
      dispatchToActiveSpace({ type: "clearHistory" });
      dispatchToActiveSpace({ type: "cancelDictation" });
      picker.clearContexts();
      void ctx
        .showSpace(key)
        .then(() => broadcastCompanionState())
        .catch(async (error) => {
          if (
            key === selection.LOCAL_KEY &&
            (error?.spaceRefused === true || ctx.localSpaceRecovery?.spaceRefused === true)
          ) {
            ctx.showMainWindow();
            await ctx.showLocalRecovery();
          } else {
            ctx.log("could not switch the companion Space:", error?.message || String(error));
          }
          broadcastCompanionState();
        });
      return { ok: true };
    }

    return { ok: false };
  }

  /** @param {{ force?: boolean }} [options] */
  function destroyCompanion({ force = false } = {}) {
    removeDisplayListeners();
    voiceOwnerKey = null;
    releaseVoiceKeepAlive();
    setBarDodging(false);
    barDragGrab = null;
    orbDragGrab = null;
    barPinned = false;
    clearBarSubmitting();
    picker.destroy({ force: force || ctx.quitting === true });
    if (registeredShortcut && globalShortcut) {
      try {
        globalShortcut.unregister(registeredShortcut);
      } catch {
        // Ignore teardown errors.
      }
      registeredShortcut = null;
    }
    const existingBar = barWindow;
    barWindow = null;
    if (existingBar && !existingBar.isDestroyed?.()) {
      existingBar.destroy?.();
    }
    const existingOrb = orbWindow;
    orbWindow = null;
    if (existingOrb && !existingOrb.isDestroyed?.()) {
      existingOrb.destroy?.();
    }
    orbLoaded = false;
  }

  /** @param {{ force?: boolean }} [options] */
  async function destroyCompanionAsync(options = {}) {
    destroyCompanion(options);
    await picker.waitForHelperExit();
  }

  return {
    broadcastCompanionPreferences,
    broadcastCompanionSettings,
    broadcastCompanionState,
    closeCompanionBar,
    companionSettingsView,
    companionStateView,
    destroyCompanion,
    destroyCompanionAsync,
    forgetCompanionSnapshot,
    handleCompanionAction,
    isCompanionBarPage,
    companionWindowRole,
    openCompanionBar,
    pickerHelperAlive: () => picker.helperAlive(),
    setCompanionSettings,
    syncCompanion,
    toggleCompanionBar,
    updateCompanionSnapshot,
  };
}

module.exports = {
  BAR_MAX_HEIGHT,
  BAR_MIN_HEIGHT,
  BAR_WIDTH,
  ORB_WINDOW_SIZE,
  buildOrbContextMenuTemplate,
  clampOrbPosition,
  companionSupported,
  computeBarBounds,
  createCompanionShell,
  defaultOrbPosition,
  resolveSelectedBotId,
  sanitizeCompanionSnapshot,
};
