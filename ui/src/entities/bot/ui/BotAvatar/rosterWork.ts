import type { BotPictureEngine } from "./engine";
import { subscribe, wakeAfter } from "./liveTicker";

/** The Primary Bot portrait must render at least this many CSS pixels square. */
export const ROSTER_WORK_MIN_SIZE_PX = 72;

/** One gentle roster-work cycle. Six --dur-pulse beats of 1400 ms. */
export const ROSTER_WORK_PERIOD_MS = 8400;

/** Pixel Guild nudges only when its 32-cell art lands on whole pixels. */
export function isPixelAlignedWidth(width: number): boolean {
  if (!(width > 0) || !Number.isInteger(width / 32)) return false;
  const dpr = typeof window !== "undefined" ? window.devicePixelRatio || 1 : 1;
  return Number.isInteger(dpr);
}

/** Whether an engine actually plays a visible roster-work motion at this size. */
export function playsRosterWorkMotion(engineId: BotPictureEngine, width: number): boolean {
  switch (engineId) {
    case "cat_coats":
    case "cat_ears":
    case "grokbot":
      return true;
    case "pixel_guild":
      return isPixelAlignedWidth(width);
    default:
      return false;
  }
}

type WidthListener = (width: number) => void;
type VisibilityListener = (visible: boolean) => void;

const widthListeners = new Map<Element, Set<WidthListener>>();
const visibilityListeners = new Map<Element, Set<VisibilityListener>>();

let sizeObserver: ResizeObserver | null = null;
let sizeFallbackAttached = false;
let visibilityObserver: IntersectionObserver | null = null;

function elementWidth(element: Element): number {
  if (typeof element.getBoundingClientRect === "function") {
    const rect = element.getBoundingClientRect();
    if (rect.width > 0) return rect.width;
  }
  return (element as HTMLElement).clientWidth ?? 0;
}

function reportWidth(element: Element): void {
  const listeners = widthListeners.get(element);
  if (!listeners) return;
  const width = elementWidth(element);
  for (const listener of [...listeners]) listener(width);
}

function onWindowResize(): void {
  for (const element of [...widthListeners.keys()]) reportWidth(element);
}

function ensureSizeObserver(): void {
  if (typeof ResizeObserver === "function") {
    if (sizeObserver !== null) return;
    sizeObserver = new ResizeObserver((entries) => {
      for (const entry of entries) {
        const listeners = widthListeners.get(entry.target);
        if (!listeners) continue;
        const width = entry.contentRect ? entry.contentRect.width : elementWidth(entry.target);
        for (const listener of [...listeners]) listener(width);
      }
    });
    return;
  }
  if (!sizeFallbackAttached && typeof window !== "undefined") {
    sizeFallbackAttached = true;
    window.addEventListener("resize", onWindowResize);
  }
}

function releaseSizeObserverIfIdle(): void {
  if (widthListeners.size > 0) return;
  if (sizeObserver !== null) {
    sizeObserver.disconnect();
    sizeObserver = null;
  }
  if (sizeFallbackAttached && typeof window !== "undefined") {
    sizeFallbackAttached = false;
    window.removeEventListener("resize", onWindowResize);
  }
}

/**
 * Watches a roster-work candidate's actual CSS box through one shared
 * ResizeObserver. CSS overrides the `lg` token to 72/76 px, so the enum cannot
 * stand in for the rendered width.
 */
export function observeAvatarSize(element: Element, listener: WidthListener): () => void {
  let listeners = widthListeners.get(element);
  if (!listeners) {
    listeners = new Set();
    widthListeners.set(element, listeners);
    ensureSizeObserver();
    sizeObserver?.observe(element);
  }
  listeners.add(listener);
  listener(elementWidth(element));
  return () => {
    const current = widthListeners.get(element);
    if (!current) return;
    current.delete(listener);
    if (current.size > 0) return;
    widthListeners.delete(element);
    sizeObserver?.unobserve(element);
    releaseSizeObserverIfIdle();
  };
}

export function hasIntersectionObserver(): boolean {
  return typeof IntersectionObserver === "function";
}

function ensureVisibilityObserver(): void {
  if (visibilityObserver !== null || !hasIntersectionObserver()) return;
  visibilityObserver = new IntersectionObserver(
    (entries) => {
      for (const entry of entries) {
        const listeners = visibilityListeners.get(entry.target);
        if (!listeners) continue;
        const visible = entry.isIntersecting === true && entry.intersectionRatio > 0;
        for (const listener of [...listeners]) listener(visible);
      }
    },
    { threshold: [0, 0.001] },
  );
}

function releaseVisibilityObserverIfIdle(): void {
  if (visibilityListeners.size > 0) return;
  visibilityObserver?.disconnect();
  visibilityObserver = null;
}

/**
 * Tracks whether a roster-work candidate is in the viewport through one shared
 * IntersectionObserver. Without IntersectionObserver support the candidate is
 * treated as visible so the clock still runs.
 */
export function observeAvatarVisibility(
  element: Element,
  listener: VisibilityListener,
): () => void {
  if (!hasIntersectionObserver()) {
    listener(true);
    return () => undefined;
  }
  let listeners = visibilityListeners.get(element);
  if (!listeners) {
    listeners = new Set();
    visibilityListeners.set(element, listeners);
    ensureVisibilityObserver();
    visibilityObserver?.observe(element);
  }
  listeners.add(listener);
  return () => {
    const current = visibilityListeners.get(element);
    if (!current) return;
    current.delete(listener);
    if (current.size > 0) return;
    visibilityListeners.delete(element);
    visibilityObserver?.unobserve(element);
    releaseVisibilityObserverIfIdle();
  };
}

export interface RosterWorkClockOptions {
  /** One cycle in milliseconds; defaults to the 8,400 ms roster-work period. */
  periodMs?: number;
  /** First cycle time (ms) that needs animation frames. */
  activeStartMs: number;
  /** Cycle time (ms) where animation frames stop and rest begins. */
  activeEndMs: number;
  /** Paints the pose at a cycle time in milliseconds. */
  paint: (phaseMs: number) => void;
}

export interface RosterWorkClock {
  /**
   * Enables or pauses the clock. Pausing preserves the visible cycle time so
   * resuming continues without replaying the time spent off screen. `reset`
   * returns to the cycle start (settled pose) before applying `enabled`.
   */
  setEnabled(enabled: boolean, options?: { reset?: boolean }): void;
  /** Cancels frames and the next wake; the clock cannot be enabled again. */
  release(): void;
}

/**
 * Schedules one shared 8,400 ms roster-work cycle. Frames are requested only
 * inside the active window; outside it the clock keeps one wake for the next
 * active start. Visible time advances only while enabled, so hiding, scrolling
 * away, or reducing motion never catches up on missed beats.
 */
export function createRosterWorkClock(options: RosterWorkClockOptions): RosterWorkClock {
  const periodMs = options.periodMs ?? ROSTER_WORK_PERIOD_MS;
  const activeStartMs = options.activeStartMs;
  const activeEndMs = options.activeEndMs;
  const paint = options.paint;

  let phase = 0;
  let enabled = false;
  let released = false;
  let releaseFrame: (() => void) | null = null;
  let releaseWake: (() => void) | null = null;
  let lastFrameNow = 0;
  let restAnchorNow: number | null = null;

  function cancelScheduling(): void {
    releaseFrame?.();
    releaseFrame = null;
    releaseWake?.();
    releaseWake = null;
  }

  function startFrames(): void {
    if (!enabled || released || releaseFrame !== null) return;
    restAnchorNow = null;
    lastFrameNow = performance.now();
    releaseFrame = subscribe(onFrame);
  }

  function scheduleWake(): void {
    if (!enabled || released) return;
    releaseWake?.();
    releaseWake = null;
    if (phase >= activeStartMs && phase < activeEndMs) {
      startFrames();
      return;
    }
    restAnchorNow = performance.now();
    const delay = phase < activeStartMs ? activeStartMs - phase : periodMs - phase + activeStartMs;
    releaseWake = wakeAfter(delay, () => {
      releaseWake = null;
      if (!enabled || released) return;
      phase = activeStartMs;
      paint(phase);
      startFrames();
    });
  }

  function onFrame(now: number): void {
    if (!enabled || released) return;
    const delta = Math.max(0, now - lastFrameNow);
    lastFrameNow = now;
    phase = Math.min(activeEndMs, phase + delta);
    paint(phase);
    if (phase >= activeEndMs) {
      releaseFrame?.();
      releaseFrame = null;
      scheduleWake();
    }
  }

  function setEnabled(next: boolean, setOptions?: { reset?: boolean }): void {
    if (released) return;
    if (setOptions?.reset === true) {
      enabled = false;
      cancelScheduling();
      restAnchorNow = null;
      phase = 0;
      paint(0);
    }
    if (!next) {
      if (enabled) {
        if (!(phase >= activeStartMs && phase < activeEndMs) && restAnchorNow !== null) {
          const now = performance.now();
          const nextActiveStart = phase < activeStartMs ? activeStartMs : periodMs + activeStartMs;
          const advanced = phase + Math.max(0, now - restAnchorNow);
          const capped = Math.min(nextActiveStart, advanced);
          phase = capped >= periodMs ? capped - periodMs : capped;
        }
        enabled = false;
        cancelScheduling();
        restAnchorNow = null;
      }
      return;
    }
    if (enabled) return;
    enabled = true;
    if (phase >= activeStartMs && phase < activeEndMs) {
      paint(phase);
      startFrames();
    } else {
      scheduleWake();
    }
  }

  return {
    setEnabled,
    release() {
      if (released) return;
      released = true;
      enabled = false;
      cancelScheduling();
    },
  };
}
