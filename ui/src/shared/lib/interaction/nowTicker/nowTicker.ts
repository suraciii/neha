import { createSignal, onCleanup } from "solid-js";

// The shared clock for relative activity labels and the ten-minute stall
// threshold. Surfaces read one reactive instant instead of starting their own
// intervals, and a return to the tab refreshes it immediately.
export const NOW_TICKER_INTERVAL_MS = 30_000;

interface SharedClock {
  now: () => number;
  refresh: () => void;
  subscribers: number;
  timer: ReturnType<typeof setInterval> | undefined;
  onVisibility: () => void;
}

const clocks = new Map<number, SharedClock>();

function startClock(clock: SharedClock, intervalMs: number): void {
  clock.timer = setInterval(clock.refresh, intervalMs);
  if (typeof document !== "undefined") {
    document.addEventListener("visibilitychange", clock.onVisibility);
  }
  if (typeof window !== "undefined") {
    window.addEventListener("focus", clock.refresh);
  }
  clock.refresh();
}

function stopClock(clock: SharedClock, intervalMs: number): void {
  if (clock.timer !== undefined) {
    clearInterval(clock.timer);
    clock.timer = undefined;
  }
  if (typeof document !== "undefined") {
    document.removeEventListener("visibilitychange", clock.onVisibility);
  }
  if (typeof window !== "undefined") {
    window.removeEventListener("focus", clock.refresh);
  }
  clocks.delete(intervalMs);
}

export function createNowTicker(intervalMs = NOW_TICKER_INTERVAL_MS): () => number {
  let clock = clocks.get(intervalMs);
  if (clock === undefined) {
    const [now, setNow] = createSignal(Date.now(), { ownedWrite: true });
    const refresh = () => setNow(Date.now());
    const onVisibility = () => {
      if (typeof document === "undefined" || document.visibilityState !== "hidden") refresh();
    };
    clock = { now, refresh, subscribers: 0, timer: undefined, onVisibility };
    clocks.set(intervalMs, clock);
  }
  clock.subscribers += 1;
  if (clock.subscribers === 1) {
    startClock(clock, intervalMs);
  } else {
    clock.refresh();
  }
  const subscribed = clock;
  onCleanup(() => {
    subscribed.subscribers -= 1;
    if (subscribed.subscribers === 0) {
      stopClock(subscribed, intervalMs);
    }
  });
  return clock.now;
}
