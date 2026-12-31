// Pure desktop companion policies: window bounds/clamping, snapshot and
// attachment sanitization, orb context-menu templates, and constants.
//
// Stays Electron-free so unit tests verify every rule directly without
// spawning GUI windows.

const { messages: desktopMessages, normalizeLocale } = require("../i18n");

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

module.exports = {
  BAR_EDGE_MARGIN,
  BAR_MAX_HEIGHT,
  BAR_MIN_HEIGHT,
  BAR_OPEN_BLUR_GUARD_MS,
  BAR_SUBMITTING_TIMEOUT_MS,
  BAR_WIDTH,
  EXTERNAL_LINK_CONTROL_CHARACTERS,
  MAX_DICTATION_AUDIO_BYTES,
  MAX_EXTERNAL_LINK_LENGTH,
  MAX_MESSAGE_CHARS,
  ORB_BLUR_GUARD_MS,
  ORB_WINDOW_SIZE,
  buildOrbContextMenuTemplate,
  clampOrbPosition,
  companionSupported,
  computeBarBounds,
  defaultOrbPosition,
  isLoopbackHostname,
  normalizeDictationMimeType,
  resolveSelectedBotId,
  sanitizeAttachment,
  sanitizeCompanionSnapshot,
  sanitizePicture,
};
