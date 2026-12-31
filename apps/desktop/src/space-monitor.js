// Lightweight attention monitor for saved remote Spaces beyond the resident cap.
//
// The desktop shell keeps at most MAX_RESIDENT live Space views (and WebSockets)
// open at once. Every other saved remote Space is polled here against
// `GET /api/space/attention` using Chromium's shared `session.defaultSession`
// (inheriting cookies, proxy, and TLS policy) so badges, menu counts, and
// native OS notifications stay live without keeping extra renderers alive.

const { messages: desktopMessages, normalizeLocale } = require("./i18n");
const { spaceEndpoints } = require("./generated/endpoints");

const ACTIVE_POLL_MS = 20_000;
const HIDDEN_POLL_MS = 60_000;
const MAX_BACKOFF_MS = 5 * 60_000;
const FETCH_TIMEOUT_MS = 5_000;
const STAGGER_MS = 1_000;
const MAX_CONCURRENT = 2;
const MAX_ATTENTION_BYTES = 64 * 1024;
const VALID_KINDS = new Set([
  "approval",
  "question",
  "vault",
  "control_request",
  "summon_decision",
  "summon_advice",
  "summon_material",
  "summon_review",
  "summon",
  "blocked",
  "failed",
]);

// Content-free copy for the summon and Task request kinds newer Spaces report.
// The i18n message table owns the legacy wait kinds; these stay local until
// the desktop message table grows keys for them.
const SUMMON_NOTIFICATION_BODIES = Object.freeze({
  "en-US": Object.freeze({
    summon_decision: "Needs your decision.",
    summon_advice: "Wants your input.",
    summon_material: "Needs information from you.",
    summon_review: "Ready for your review.",
    summon: "Waiting for your reply.",
    blocked: "Waiting for your reply.",
    failed: "Could not finish.",
  }),
  "zh-CN": Object.freeze({
    summon_decision: "需要你的决定。",
    summon_advice: "想听听你的意见。",
    summon_material: "需要你提供资料。",
    summon_review: "请你查看确认。",
    summon: "在等你回复。",
    blocked: "在等你回复。",
    failed: "未能完成。",
  }),
});

/**
 * @typedef {"summon_decision" | "summon_advice" | "summon_material" | "summon_review" | "summon" | "blocked" | "failed"} SummonAttentionKind
 * @typedef {"approval" | "question" | "vault" | "control_request" | SummonAttentionKind} AttentionKind
 * @typedef {{ id: string, kind: AttentionKind, botName: string, conversation: string, muted: boolean }} AttentionItemSummary
 * @typedef {{ waitingBots: number, waitingRequests: number | null, items: AttentionItemSummary[] }} AttentionSnapshot
 * @typedef {{
 *   key: string,
 *   origin: string,
 *   waiting: number,
 *   online: boolean,
 *   failures: number,
 *   stopped: null | "auth" | "unsupported",
 *   seenIds: Set<string>,
 *   suppressFirstPoll: boolean,
 *   nextAt: number,
 *   inFlight: boolean,
 *   controller: AbortController | null,
 * }} MonitoredEntry
 */

/**
 * Parses the optional unmuted T1 request count from a newer Space.
 * Returns null when absent or not a number so callers fall back to the legacy
 * Bot count; negative and non-finite numbers clamp to 0.
 * @param {unknown} value
 * @returns {number | null}
 */
function parseWaitingRequests(value) {
  if (value === undefined || value === null) return null;
  if (typeof value !== "number") return null;
  if (!Number.isFinite(value)) return 0;
  return Math.max(0, Math.floor(value));
}

/**
 * Validates and normalizes a `/api/space/attention` JSON payload.
 * Returns null if the body is malformed or not an attention summary.
 * @param {string} raw
 * @returns {AttentionSnapshot | null}
 */
function parseAttentionPayload(raw) {
  let parsed;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return null;
  }
  if (parsed === null || typeof parsed !== "object" || Array.isArray(parsed)) return null;
  const record = /** @type {Record<string, unknown>} */ (parsed);
  if (
    typeof record.waiting_bots !== "number" ||
    !Number.isFinite(record.waiting_bots) ||
    record.waiting_bots < 0
  ) {
    return null;
  }
  if (!Array.isArray(record.items)) return null;
  /** @type {AttentionItemSummary[]} */
  const items = [];
  for (const entry of record.items) {
    if (entry === null || typeof entry !== "object" || Array.isArray(entry)) continue;
    const item = /** @type {Record<string, unknown>} */ (entry);
    if (typeof item.id !== "string" || item.id.trim() === "") continue;
    if (typeof item.conversation !== "string" || item.conversation.trim() === "") continue;
    // Normalize legacy "takeover" kind from N-1 remote Spaces to "control_request".
    const rawKind = item.kind === "takeover" ? "control_request" : item.kind;
    const kind =
      typeof rawKind === "string" && VALID_KINDS.has(rawKind)
        ? /** @type {AttentionKind} */ (rawKind)
        : null;
    if (kind === null) continue;
    items.push({
      id: item.id,
      kind,
      botName: typeof item.bot_name === "string" ? item.bot_name.trim() : "",
      conversation: item.conversation,
      muted: item.muted === true,
    });
  }
  return {
    waitingBots: Math.floor(record.waiting_bots),
    waitingRequests: parseWaitingRequests(record.waiting_requests),
    items,
  };
}

/**
 * Computes bounded exponential backoff for network / 5xx failures.
 * @param {number} failures 1-based consecutive failure count
 * @param {number} baseMs
 */
function backoffDelayMs(failures, baseMs = ACTIVE_POLL_MS) {
  const step = Math.max(0, Math.min(10, Math.floor(failures) - 1));
  return Math.min(MAX_BACKOFF_MS, baseMs * 2 ** step);
}

/**
 * Formats a privacy-preserving OS notification payload for one newly waiting item.
 * Never includes message body or private content.
 * @param {string} spaceLabel
 * @param {AttentionItemSummary} item
 * @param {ReturnType<typeof desktopMessages>} copy
 * @param {unknown} [locale]
 */
function formatMonitorNotification(spaceLabel, item, copy, locale) {
  const title = spaceLabel || item.botName || "Neha";
  let body;
  switch (item.kind) {
    case "approval":
      body = copy.monitorWaitApproval(item.botName);
      break;
    case "question":
      body = copy.monitorWaitQuestion(item.botName);
      break;
    case "vault":
      body = copy.monitorWaitVault(item.botName);
      break;
    case "control_request":
      body = copy.monitorWaitControlRequest(item.botName);
      break;
    case "summon_decision":
    case "summon_advice":
    case "summon_material":
    case "summon_review":
    case "summon":
    case "blocked":
    case "failed": {
      const bodies = SUMMON_NOTIFICATION_BODIES[normalizeLocale(locale)];
      body = bodies[item.kind];
      break;
    }
    default:
      body = copy.monitorWaitDefault(item.botName);
      break;
  }
  return {
    title,
    body,
    chat: item.conversation,
    message: null,
  };
}

/**
 * @param {import("./shell-context").ShellDeps} deps
 */
function createSpaceMonitor({ ctx, electron, lib }) {
  const { powerMonitor, session } = electron;
  const { Date: DateCtor, clearTimeout, selection, setTimeout } = lib;
  const AbortCtor = lib.AbortController ?? globalThis.AbortController;

  /** @type {Map<string, MonitoredEntry>} */
  const entries = new Map();
  let started = false;
  let foreground = true;
  let suspended = false;
  let activeCount = 0;
  /** @type {ReturnType<typeof setTimeout> | null} */
  let timer = null;
  let powerListenersInstalled = false;

  function now() {
    return DateCtor.now();
  }

  function currentInterval() {
    return foreground ? ACTIVE_POLL_MS : HIDDEN_POLL_MS;
  }

  function clearTimer() {
    if (timer !== null) {
      clearTimeout(timer);
      timer = null;
    }
  }

  function notifyChanged() {
    ctx.pushAttention?.();
    ctx.installMenu?.();
    ctx.refreshSpaceLists?.();
  }

  function onSuspend() {
    suspended = true;
    clearTimer();
  }

  function onResume() {
    if (!suspended) return;
    suspended = false;
    if (!started) return;
    const t = now();
    let index = 0;
    for (const entry of entries.values()) {
      if (entry.stopped === null && !entry.inFlight) {
        entry.nextAt = t + index * STAGGER_MS;
        index += 1;
      }
    }
    schedule();
  }

  /** @param {MonitoredEntry} entry */
  function abortEntry(entry) {
    if (entry.controller) {
      try {
        entry.controller.abort();
      } catch {}
      entry.controller = null;
    }
  }

  function desiredOrigins() {
    /** @type {Map<string, string>} */
    const map = new Map();
    const remotes = Array.isArray(ctx.model?.remotes) ? ctx.model.remotes : [];
    for (const remote of remotes) {
      // A direct Space is only reachable through its running bridge; the
      // monitor's saved-origin poll would wait on an unroutable peer name.
      if (remote?.direct) continue;
      const key = selection.originKey(remote?.url);
      if (key === null || key === selection.LOCAL_KEY) continue;
      if (ctx.spaces.has(key)) continue;
      if (!map.has(key)) map.set(key, key);
    }
    return map;
  }

  /**
   * Reconciles the monitored set with `ctx.model.remotes` minus resident
   * `ctx.spaces`.
   */
  function sync() {
    const desired = desiredOrigins();
    let changed = false;
    for (const [key, entry] of entries) {
      if (!desired.has(key)) {
        abortEntry(entry);
        entries.delete(key);
        changed = true;
      }
    }
    const base = now();
    let added = 0;
    for (const [key, origin] of desired) {
      if (entries.has(key)) continue;
      entries.set(key, {
        key,
        origin,
        waiting: 0,
        online: false,
        failures: 0,
        stopped: null,
        seenIds: new Set(),
        suppressFirstPoll: true,
        nextAt: base + added * STAGGER_MS,
        inFlight: false,
        controller: null,
      });
      added += 1;
    }
    if (changed) notifyChanged();
    if (started) schedule();
  }

  /**
   * Seeds monitor state for a Space being evicted from `ctx.spaces`.
   *
   * If `waiting > 0`, the first poll after eviction records existing wait IDs
   * without re-showing OS notifications that the resident view already showed.
   * @param {string} key
   * @param {number} waiting
   */
  function seedEvicted(key, waiting) {
    if (key === selection.LOCAL_KEY) return;
    if (
      Array.isArray(ctx.model?.remotes) &&
      ctx.model.remotes.some(
        (/** @type {{ url: string, direct?: unknown }} */ remote) =>
          selection.originKey(remote.url) === key && remote.direct !== undefined,
      )
    ) {
      return;
    }
    const origin = selection.originKey(key);
    if (origin === null) return;
    const count = Math.max(0, Math.floor(Number(waiting) || 0));
    const existing = entries.get(key);
    if (existing) abortEntry(existing);
    entries.set(key, {
      key,
      origin,
      waiting: count,
      online: true,
      failures: 0,
      stopped: null,
      seenIds: new Set(),
      suppressFirstPoll: count > 0,
      nextAt: now() + currentInterval(),
      inFlight: false,
      controller: null,
    });
    if (started) schedule();
  }

  /**
   * Stops monitoring `key` because it is now resident in `ctx.spaces`.
   * @param {string} key
   */
  function onResident(key) {
    const entry = entries.get(key);
    if (!entry) return;
    abortEntry(entry);
    entries.delete(key);
    if (started) schedule();
  }

  /**
   * Forgets `key` completely (e.g. Space removed by the User).
   * @param {string} key
   */
  function forget(key) {
    const entry = entries.get(key);
    if (!entry) return;
    abortEntry(entry);
    entries.delete(key);
    if (started) schedule();
  }

  /**
   * Re-enables auth-stopped Spaces after a root catalog refresh or sign-in.
   */
  function refreshAuth() {
    const base = now();
    let index = 0;
    for (const entry of entries.values()) {
      if (entry.stopped === "auth") {
        entry.stopped = null;
        entry.failures = 0;
        entry.nextAt = base + index * STAGGER_MS;
        index += 1;
      }
    }
    if (started && index > 0) schedule();
  }

  /**
   * Updates foreground/hidden cadence when the main window hides or shows.
   * @param {boolean} isForeground
   */
  function setForeground(isForeground) {
    const next = Boolean(isForeground);
    if (foreground === next) return;
    foreground = next;
    if (!started || suspended) return;
    const t = now();
    const interval = currentInterval();
    for (const entry of entries.values()) {
      if (entry.stopped === null && !entry.inFlight && entry.failures === 0) {
        if (entry.nextAt - t > interval) {
          entry.nextAt = t + interval;
        }
      }
    }
    schedule();
  }

  /**
   * @param {string} key
   * @returns {{ waiting: number, online: boolean } | null}
   */
  function stateFor(key) {
    const entry = entries.get(key);
    if (!entry) return null;
    return { waiting: entry.waiting, online: entry.online };
  }

  /** @returns {Array<[string, { waiting: number, online: boolean }]>} */
  function allStates() {
    /** @type {Array<[string, { waiting: number, online: boolean }]>} */
    const out = [];
    for (const [key, entry] of entries) {
      out.push([key, { waiting: entry.waiting, online: entry.online }]);
    }
    return out;
  }

  function schedule() {
    clearTimer();
    if (!started || suspended) return;
    const t = now();

    // Launch eligible due entries up to MAX_CONCURRENT.
    while (activeCount < MAX_CONCURRENT) {
      /** @type {MonitoredEntry | null} */
      let candidate = null;
      for (const entry of entries.values()) {
        if (entry.stopped !== null || entry.inFlight) continue;
        if (entry.nextAt <= t && (candidate === null || entry.nextAt < candidate.nextAt)) {
          candidate = entry;
        }
      }
      if (candidate === null) break;
      void pollEntry(candidate);
    }

    // Only arm a wake timer while concurrency headroom exists. When already at
    // MAX_CONCURRENT, `pollEntry`'s `finally` block calls `schedule()` as soon
    // as a slot frees up (otherwise due entries would spin a 0ms timer loop).
    if (activeCount < MAX_CONCURRENT) {
      let earliest = Number.POSITIVE_INFINITY;
      for (const entry of entries.values()) {
        if (entry.stopped !== null || entry.inFlight) continue;
        if (entry.nextAt < earliest) earliest = entry.nextAt;
      }
      if (Number.isFinite(earliest)) {
        const delay = Math.max(0, earliest - now());
        timer = setTimeout(() => {
          timer = null;
          schedule();
        }, delay);
        if (timer && typeof timer === "object" && typeof timer.unref === "function") {
          timer.unref();
        }
      }
    }
  }

  /** @param {MonitoredEntry} entry */
  async function pollEntry(entry) {
    const fetcher = session?.defaultSession?.fetch;
    if (typeof fetcher !== "function") {
      entry.nextAt = now() + currentInterval();
      return;
    }
    entry.inFlight = true;
    activeCount += 1;
    const controller = typeof AbortCtor === "function" ? new AbortCtor() : null;
    entry.controller = controller;
    const timeoutId = setTimeout(() => {
      try {
        controller?.abort();
      } catch {}
    }, FETCH_TIMEOUT_MS);
    if (timeoutId && typeof timeoutId === "object" && typeof timeoutId.unref === "function") {
      timeoutId.unref();
    }

    let changed = false;
    try {
      const response = await fetcher(`${entry.origin}${spaceEndpoints.spaceAttention}`, {
        redirect: "error",
        headers: { accept: "application/json" },
        signal: controller?.signal,
      });
      if (!started || entries.get(entry.key) !== entry || ctx.spaces.has(entry.key)) {
        return;
      }
      if (response.status === 401 || response.status === 403) {
        entry.stopped = "auth";
        if (entry.online || entry.waiting !== 0) {
          entry.online = false;
          entry.waiting = 0;
          changed = true;
        }
        return;
      }
      if (response.status === 404) {
        entry.stopped = "unsupported";
        if (entry.online || entry.waiting !== 0) {
          entry.online = false;
          entry.waiting = 0;
          changed = true;
        }
        return;
      }
      if (response.status === 200) {
        const body = await ctx.readLimited(response, MAX_ATTENTION_BYTES);
        if (!started || entries.get(entry.key) !== entry || ctx.spaces.has(entry.key)) {
          return;
        }
        const snapshot = parseAttentionPayload(body);
        if (snapshot !== null) {
          const waiting = snapshot.waitingRequests ?? snapshot.waitingBots;
          entry.failures = 0;
          if (!entry.online || entry.waiting !== waiting) {
            entry.online = true;
            entry.waiting = waiting;
            changed = true;
          }
          const nextSeen = new Set();
          if (entry.suppressFirstPoll) {
            entry.suppressFirstPoll = false;
            for (const item of snapshot.items) nextSeen.add(item.id);
          } else {
            const locale = ctx.effectiveLocale();
            const copy = desktopMessages(locale);
            const spaceLabel = ctx.labelFor(entry.key);
            for (const item of snapshot.items) {
              nextSeen.add(item.id);
              if (!entry.seenIds.has(item.id) && !item.muted) {
                ctx.showSpaceNotification?.(
                  entry.key,
                  formatMonitorNotification(spaceLabel, item, copy, locale),
                );
              }
            }
          }
          entry.seenIds = nextSeen;
          entry.nextAt = now() + currentInterval();
          return;
        }
      }
      // 5xx, unexpected status, or malformed 200 payload -> transient failure.
      entry.failures += 1;
      if (entry.online) {
        entry.online = false;
        changed = true;
      }
      entry.nextAt = now() + backoffDelayMs(entry.failures, currentInterval());
    } catch {
      if (!started || entries.get(entry.key) !== entry || ctx.spaces.has(entry.key)) {
        return;
      }
      entry.failures += 1;
      if (entry.online) {
        entry.online = false;
        changed = true;
      }
      entry.nextAt = now() + backoffDelayMs(entry.failures, currentInterval());
    } finally {
      clearTimeout(timeoutId);
      entry.inFlight = false;
      if (entry.controller === controller) entry.controller = null;
      activeCount = Math.max(0, activeCount - 1);
      if (changed) notifyChanged();
      if (started && !suspended) schedule();
    }
  }

  function start() {
    if (started) return;
    started = true;
    suspended = false;
    if (!powerListenersInstalled && typeof powerMonitor?.on === "function") {
      powerMonitor.on("suspend", onSuspend);
      powerMonitor.on("resume", onResume);
      powerListenersInstalled = true;
    }
    sync();
  }

  function stop() {
    started = false;
    clearTimer();
    if (powerListenersInstalled && typeof powerMonitor?.removeListener === "function") {
      powerMonitor.removeListener("suspend", onSuspend);
      powerMonitor.removeListener("resume", onResume);
      powerListenersInstalled = false;
    }
    for (const entry of entries.values()) {
      abortEntry(entry);
    }
    entries.clear();
  }

  return {
    allStates,
    forget,
    onResident,
    refreshAuth,
    seedEvicted,
    setForeground,
    start,
    stateFor,
    stop,
    sync,
  };
}

module.exports = {
  ACTIVE_POLL_MS,
  HIDDEN_POLL_MS,
  MAX_BACKOFF_MS,
  STAGGER_MS,
  backoffDelayMs,
  createSpaceMonitor,
  formatMonitorNotification,
  parseAttentionPayload,
};
