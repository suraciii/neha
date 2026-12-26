// Safe-moment automatic client updates for open Space tabs.
//
// A Space deployment updates the bundle served at `/api/shell` while existing
// tabs are still open. A compatible update moves the tab onto the newer build
// at the first safe moment (hidden, navigating, or idle with no unsent draft);
// a protocol refusal (`onOutdated`) reloads as soon as no active edit, open
// dialog, or in-flight send would be lost, and keeps re-checking during a
// rolling deployment window when HTTP lags behind the WebSocket Pod.

import { tryAutoReloadCompatibleShell, tryAutoReloadOutdatedShell } from "./shellReload";

/** How long without user input counts as idle for a compatible background update. */
export const CLIENT_UPDATE_IDLE_MS = 5 * 60_000;
/** Minimum spacing between compatible `/api/shell` probes. */
export const CLIENT_UPDATE_CHECK_SPACING_MS = 30_000;
/** Maximum rolling-deploy re-checks after a protocol refusal (1 per minute). */
export const CLIENT_UPDATE_REQUIRED_RETRIES = 10;
/** Cadence of idle and rolling-deploy update checks. */
export const CLIENT_UPDATE_TICK_MS = 60_000;

const INPUT_EVENTS = ["keydown", "pointerdown", "input", "wheel", "touchstart"] as const;

export type ClientUpdateMoment = "hidden" | "navigation" | "idle" | "required";
export type ClientUpdateGuardKind = "work" | "draft";

const workGuards = new Set<() => boolean>();
const draftGuards = new Set<() => boolean>();

/**
 * Registers a mounted surface's in-flight work or unsent draft guard so safe-moment
 * auto-reload checks defer without prop drilling. Returns a cleanup function.
 */
export function registerClientUpdateGuard(
  kind: ClientUpdateGuardKind,
  check: () => boolean,
): () => void {
  const bucket = kind === "work" ? workGuards : draftGuards;
  bucket.add(check);
  return () => {
    bucket.delete(check);
  };
}

function hasRegisteredGuard(bucket: ReadonlySet<() => boolean>): boolean {
  for (const check of bucket) {
    if (check()) return true;
  }
  return false;
}

export interface ClientUpdateDeps {
  /** Whether an in-flight message send or upload would be lost on reload. */
  holdsWorkInFlight: () => boolean;
  /** Whether the active composer holds saved-but-unsent draft text. */
  hasUnsentDraft: () => boolean;
  /** Called when a protocol refusal is deferred because active work or typing is in progress. */
  onRequiredDeferred?: (release: string | null) => void;
  /** Called when a protocol refusal cannot silently reload immediately. */
  onShowExpired?: (release: string | null) => void;
  /** Performs the compatible `/api/shell` probe and reload. */
  reloadCompatible?: (
    targetBuild: string | null,
    beforeNavigate: () => boolean,
  ) => Promise<boolean>;
  /** Performs the protocol-refusal `/api/shell` probe and reload. */
  reloadRequired?: (
    serverRelease: string | null,
    beforeNavigate: () => boolean,
  ) => Promise<boolean>;
  /** Wall clock, injected for deterministic tests. */
  now?: () => number;
  /** Browser document, injected for tests. */
  doc?: Pick<Document, "visibilityState" | "activeElement" | "querySelector">;
  /** Event target for input and visibility listeners, injected for tests. */
  target?: Pick<
    Window,
    "addEventListener" | "removeEventListener" | "setInterval" | "clearInterval"
  >;
}

/** Whether the focused element currently holds typed text that a reload could lose. */
export function hasActiveTypedInput(doc: Pick<Document, "activeElement"> = document): boolean {
  const active = doc.activeElement as
    | (Element & { type?: unknown; value?: unknown; isContentEditable?: boolean })
    | null;
  if (!active) return false;
  if (typeof active.value === "string") {
    const inputType = typeof active.type === "string" ? active.type.toLowerCase() : "";
    if (
      inputType === "checkbox" ||
      inputType === "radio" ||
      inputType === "button" ||
      inputType === "submit" ||
      inputType === "reset"
    ) {
      return false;
    }
    return active.value.trim().length > 0;
  }
  return Boolean(active.isContentEditable && (active.textContent ?? "").trim().length > 0);
}

/** Whether a modal dialog or sheet is open on screen. */
export function hasOpenDialog(doc: Pick<Document, "querySelector"> = document): boolean {
  return doc.querySelector('[role="dialog"], [aria-modal="true"]') !== null;
}

/**
 * Creates a safe-moment client update coordinator.
 *
 * Compatible updates never interrupt active typing, open dialogs, in-flight
 * sends, or unsent drafts. Protocol refusals wait only for active typing,
 * open dialogs, or in-flight sends, showing the expired fallback meanwhile so
 * the reader can still reload manually at any time.
 */
export function createClientUpdateController(deps: ClientUpdateDeps) {
  const now = deps.now ?? (() => Date.now());
  const doc = deps.doc ?? document;
  const target = deps.target ?? window;
  const reloadCompatible =
    deps.reloadCompatible ??
    ((build, beforeNavigate) =>
      tryAutoReloadCompatibleShell(build, undefined, undefined, beforeNavigate));
  const reloadRequired =
    deps.reloadRequired ??
    ((build, beforeNavigate) =>
      tryAutoReloadOutdatedShell(build, undefined, undefined, beforeNavigate));

  let availableRelease: string | null = null;
  let requiredState: { release: string | null; retries: number; expiredShown: boolean } | null =
    null;
  let pendingRequiredCheck = false;
  let lastInput = now();
  let lastCompatibleCheck = Number.NEGATIVE_INFINITY;
  let checking = false;
  // Incremented on reset (sign-out/boot) so an in-flight probe cannot navigate
  // after the session left the workspace.
  let generation = 0;

  function isSafe(moment: ClientUpdateMoment): boolean {
    if (
      hasActiveTypedInput(doc) ||
      hasOpenDialog(doc) ||
      deps.holdsWorkInFlight() ||
      hasRegisteredGuard(workGuards)
    ) {
      return false;
    }
    if (moment === "required") return true;
    if (deps.hasUnsentDraft() || hasRegisteredGuard(draftGuards)) return false;
    if (moment === "idle") {
      return now() - lastInput >= CLIENT_UPDATE_IDLE_MS;
    }
    return true;
  }

  function flushPendingRequired(): void {
    if (!pendingRequiredCheck || checking || requiredState === null) return;
    pendingRequiredCheck = false;
    void tryRequired(true);
  }

  async function tryCompatible(moment: Exclude<ClientUpdateMoment, "required">): Promise<boolean> {
    const release = availableRelease;
    if (release === null || checking || !isSafe(moment)) return false;
    if (now() - lastCompatibleCheck < CLIENT_UPDATE_CHECK_SPACING_MS) return false;
    const gen = generation;
    checking = true;
    lastCompatibleCheck = now();
    try {
      return await reloadCompatible(release, () => gen === generation && isSafe(moment));
    } finally {
      checking = false;
      flushPendingRequired();
    }
  }

  async function tryRequired(immediate: boolean): Promise<boolean> {
    const state = requiredState;
    if (state === null) return false;
    if (checking) {
      if (immediate) pendingRequiredCheck = true;
      return false;
    }
    if (!isSafe("required")) {
      deps.onRequiredDeferred?.(state.release);
      return false;
    }
    const gen = generation;
    checking = true;
    try {
      const navigated = await reloadRequired(
        state.release,
        () => gen === generation && isSafe("required"),
      );
      if (gen !== generation) return false;
      if (navigated) {
        requiredState = null;
        return true;
      }
      if (!isSafe("required")) {
        deps.onRequiredDeferred?.(state.release);
        return false;
      }
      if (!state.expiredShown) {
        state.expiredShown = true;
        deps.onShowExpired?.(state.release);
      }
      if (!immediate && requiredState !== null) {
        requiredState.retries = Math.max(0, requiredState.retries - 1);
      }
      return false;
    } finally {
      checking = false;
      flushPendingRequired();
    }
  }

  return {
    /** Records a compatible newer release announced on `hello` (or clears on rollback). */
    noteAvailable(release: string | null): void {
      availableRelease = release;
      if (release !== null && doc.visibilityState === "hidden") {
        void tryCompatible("hidden");
      }
    },

    /**
     * Records a protocol version refusal. Reloads immediately when safe and
     * `/api/shell` already serves the matching build; defers non-destructively
     * while active work or typing is in progress, and surfaces the expired view
     * once safe if HTTP still lags during a rolling deployment window.
     */
    noteRequired(release: string | null): Promise<boolean> {
      requiredState = {
        release,
        retries: CLIENT_UPDATE_REQUIRED_RETRIES,
        expiredShown: false,
      };
      return tryRequired(true);
    },

    /** Clears pending update state (for example on sign-out or fresh boot). */
    reset(): void {
      generation += 1;
      availableRelease = null;
      requiredState = null;
      pendingRequiredCheck = false;
      lastCompatibleCheck = Number.NEGATIVE_INFINITY;
    },

    /** Called when the reader switches views or conversations. */
    noteNavigated(): void {
      if (requiredState !== null) {
        void tryRequired(false);
        return;
      }
      void tryCompatible("navigation");
    },

    /** Attaches visibility, input, and periodic check listeners. Returns cleanup. */
    install(): () => void {
      const noteInput = () => {
        lastInput = now();
      };
      const onVisibility = () => {
        if (doc.visibilityState !== "hidden") return;
        if (requiredState !== null) {
          void tryRequired(false);
        } else {
          void tryCompatible("hidden");
        }
      };
      for (const event of INPUT_EVENTS) {
        target.addEventListener(event, noteInput, { passive: true });
      }
      const visTarget = doc as unknown as Pick<
        Document,
        "addEventListener" | "removeEventListener"
      >;
      visTarget.addEventListener?.("visibilitychange", onVisibility);
      const timer = target.setInterval(() => {
        if (requiredState !== null) {
          if (requiredState.retries > 0) void tryRequired(false);
          return;
        }
        void tryCompatible("idle");
      }, CLIENT_UPDATE_TICK_MS);
      return () => {
        for (const event of INPUT_EVENTS) {
          target.removeEventListener(event, noteInput);
        }
        visTarget.removeEventListener?.("visibilitychange", onVisibility);
        target.clearInterval(timer);
      };
    },
  };
}
