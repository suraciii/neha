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

/**
 * Counts a resend window down one second at a time. The count is a plain
 * counter rather than a clock reading so a test can advance fake timers and
 * see the same numbers a reader sees.
 */
export function createResendCooldown(seconds = 60): ResendCooldown {
  const [remaining, setRemaining] = createSignal(0);
  let timer: ReturnType<typeof setInterval> | undefined;

  function stop() {
    if (timer === undefined) return;
    clearInterval(timer);
    timer = undefined;
  }

  function reset() {
    stop();
    setRemaining(0);
  }

  function start() {
    stop();
    setRemaining(seconds);
    timer = setInterval(() => {
      setRemaining((value) => {
        if (value <= 1) {
          stop();
          return 0;
        }
        return value - 1;
      });
    }, 1000);
  }

  onCleanup(stop);

  return {
    remaining,
    active: () => remaining() > 0,
    start,
    reset,
  };
}
