// Explicit controller registration and bounded pending-command slot for
// Desktop Companion voice / dictation start requests.
//
// When the Companion asks to start voice or dictation on a Bot whose Chat is
// still opening, the request is stored in a single pending slot (bounded by
// `timeoutMs`) instead of polling with timers. As soon as the target Composer
// mounts (or switches to that Bot) and registers/notifies, the pending start
// fires immediately and synchronously.

export type CompanionStartKind = "voice" | "dictation";

export interface CompanionStartController {
  botId: () => string | null | undefined;
  startVoice: () => void;
  startDictation: () => void;
}

export const COMPANION_START_TIMEOUT_MS = 500;

interface PendingStartRequest {
  botId: string;
  timer: ReturnType<typeof setTimeout> | null;
  onHandled?: () => void;
}

const controllers = new Set<CompanionStartController>();
const pending: Record<CompanionStartKind, PendingStartRequest | null> = {
  voice: null,
  dictation: null,
};

function matchesBot(controller: CompanionStartController, botId: string): boolean {
  if (!botId) return true;
  return controller.botId() === botId;
}

function invokeController(controller: CompanionStartController, kind: CompanionStartKind): void {
  if (kind === "voice") controller.startVoice();
  else controller.startDictation();
}

function findMatchingController(botId: string): CompanionStartController | null {
  for (const controller of controllers) {
    if (matchesBot(controller, botId)) return controller;
  }
  return null;
}

function clearPending(kind: CompanionStartKind): void {
  const current = pending[kind];
  if (!current) return;
  pending[kind] = null;
  if (current.timer !== null) clearTimeout(current.timer);
}

function deliverPendingForController(controller: CompanionStartController): void {
  for (const kind of ["voice", "dictation"] as const) {
    const request = pending[kind];
    if (!request || !matchesBot(controller, request.botId)) continue;
    clearPending(kind);
    invokeController(controller, kind);
    request.onHandled?.();
  }
}

/**
 * Registers an active Composer controller. If a pending start request already
 * matches this controller's Bot, it fires immediately and synchronously.
 */
export function registerCompanionStartController(controller: CompanionStartController): () => void {
  controllers.add(controller);
  deliverPendingForController(controller);
  return () => {
    controllers.delete(controller);
  };
}

/**
 * Re-checks pending Companion start requests after an already-mounted
 * controller switches to a different Bot.
 */
export function notifyCompanionStartControllerReady(controller: CompanionStartController): void {
  if (!controllers.has(controller)) return;
  deliverPendingForController(controller);
}

/**
 * Cancels any pending Companion start request for the given kind.
 */
export function cancelCompanionStartRequest(kind: CompanionStartKind): void {
  clearPending(kind);
}

/**
 * Requests a Companion voice or dictation start for `botId`. Fires immediately
 * if a matching controller is already registered; otherwise stores a single
 * pending slot that fires synchronously upon controller registration/readiness
 * within `timeoutMs`. Returns a cancel function for this specific request.
 */
export function requestCompanionStart(
  kind: CompanionStartKind,
  botId: string,
  options?: { timeoutMs?: number; onHandled?: () => void },
): () => void {
  clearPending(kind);
  const ready = findMatchingController(botId);
  if (ready) {
    invokeController(ready, kind);
    options?.onHandled?.();
    return () => {};
  }
  const timeoutMs = options?.timeoutMs ?? COMPANION_START_TIMEOUT_MS;
  const entry: PendingStartRequest = {
    botId,
    timer: null,
    onHandled: options?.onHandled,
  };
  entry.timer = setTimeout(() => {
    if (pending[kind] === entry) {
      pending[kind] = null;
      entry.timer = null;
    }
  }, timeoutMs);
  pending[kind] = entry;
  return () => {
    if (pending[kind] === entry) clearPending(kind);
  };
}
