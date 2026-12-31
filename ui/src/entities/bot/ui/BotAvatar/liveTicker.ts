// One animation clock for every live avatar. A roster with many Bots should not
// create one requestAnimationFrame loop per avatar; the shared ticker stops
// itself when the last subscriber leaves. Roster-work rest windows use the same
// single-clock discipline: one shared wake timer for the next active window.
type Tick = (now: number) => void;

interface WakeEntry {
  at: number;
  run: () => void;
}

const subscribers = new Set<Tick>();
const wakes = new Set<WakeEntry>();
let frame = 0;
let wakeTimer: ReturnType<typeof setTimeout> | null = null;
let wakeTimerAt = Infinity;

function clockNow(): number {
  if (typeof performance !== "undefined" && typeof performance.now === "function") {
    return performance.now();
  }
  return Date.now();
}

function run(now: number): void {
  frame = 0;
  for (const tick of [...subscribers]) tick(now);
  if (subscribers.size > 0) frame = requestAnimationFrame(run);
}

export function subscribe(tick: Tick): () => void {
  if (typeof requestAnimationFrame !== "function") return () => undefined;
  subscribers.add(tick);
  if (frame === 0) frame = requestAnimationFrame(run);
  return () => {
    subscribers.delete(tick);
    if (subscribers.size === 0 && frame !== 0) {
      cancelAnimationFrame(frame);
      frame = 0;
    }
  };
}

function armWake(): void {
  let earliest = Infinity;
  for (const entry of wakes) {
    if (entry.at < earliest) earliest = entry.at;
  }
  if (earliest === Infinity) {
    if (wakeTimer !== null) {
      clearTimeout(wakeTimer);
      wakeTimer = null;
    }
    wakeTimerAt = Infinity;
    return;
  }
  if (wakeTimer !== null && wakeTimerAt <= earliest) return;
  if (wakeTimer !== null) clearTimeout(wakeTimer);
  wakeTimerAt = earliest;
  wakeTimer = setTimeout(fireWake, Math.max(0, Math.ceil(earliest - clockNow())));
}

function fireWake(): void {
  const due = Math.max(wakeTimerAt, clockNow());
  wakeTimer = null;
  wakeTimerAt = Infinity;
  const ready = [...wakes].filter((entry) => entry.at <= due + 0.5);
  try {
    for (const entry of ready) {
      if (!wakes.delete(entry)) continue;
      entry.run();
    }
  } finally {
    armWake();
  }
}

/**
 * Wakes a resting avatar at the next active window through one shared timer.
 * Releasing the last wake cancels the timer so a resting roster leaves neither
 * a pending frame nor a pending timeout behind.
 */
export function wakeAfter(delayMs: number, runWake: () => void): () => void {
  if (typeof setTimeout !== "function") return () => undefined;
  const entry: WakeEntry = {
    at: clockNow() + Math.max(0, delayMs),
    run: runWake,
  };
  wakes.add(entry);
  armWake();
  return () => {
    if (!wakes.delete(entry)) return;
    if (wakeTimer !== null && entry.at <= wakeTimerAt) {
      clearTimeout(wakeTimer);
      wakeTimer = null;
      wakeTimerAt = Infinity;
      armWake();
    }
  };
}
