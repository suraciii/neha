import { type Accessor, createSignal, onCleanup } from "solid-js";

/** A resend window: how many seconds are left and how to begin or clear one. */
export interface ResendCooldown {
  /** Whole seconds left; 0 when the next send is allowed. */
  remaining: Accessor<number>;
  /** Whether a send is currently blocked. */
  active: Accessor<boolean>;
  /** Begins a fresh window. */
  start: () => void;
  /** Clears the window immediately. */
  reset: () => void;
}

/** How often the window recomputes its remaining seconds. */
export const TICK_MILLIS = 250;

/**
 * Counts a resend window down to one wall-clock deadline. Deriving the
 * remaining seconds from the deadline keeps the window honest when a browser
 * throttles timers in a background tab; the interval only wakes the UI.
 */
export function createResendCooldown(seconds = 60): ResendCooldown {
  const [remaining, setRemaining] = createSignal(0);
  let timer: ReturnType<typeof setInterval> | undefined;
  let deadline = 0;

  function stop() {
    if (timer === undefined) return;
    clearInterval(timer);
    timer = undefined;
  }

  function reset() {
    stop();
    deadline = 0;
    setRemaining(0);
  }

  function tick() {
    const left = Math.max(0, Math.ceil((deadline - Date.now()) / 1000));
    setRemaining(left);
    if (left === 0) stop();
  }

  function start() {
    stop();
    deadline = Date.now() + seconds * 1000;
    setRemaining(seconds);
    timer = setInterval(tick, TICK_MILLIS);
  }

  onCleanup(stop);

  return {
    remaining,
    active: () => remaining() > 0,
    start,
    reset,
  };
}
