import { createSignal, onCleanup } from "solid-js";

// The shared clock for relative activity labels and the ten-minute stall
// threshold. Surfaces read one reactive instant instead of starting their own
// intervals, and a return to the tab refreshes it immediately.
export const NOW_TICKER_INTERVAL_MS = 30_000;

export function createNowTicker(intervalMs = NOW_TICKER_INTERVAL_MS): () => number {
  const [now, setNow] = createSignal(Date.now());
  const refresh = () => setNow(Date.now());
  const timer = setInterval(refresh, intervalMs);
  const onVisibility = () => {
    if (typeof document === "undefined" || document.visibilityState !== "hidden") refresh();
  };
  if (typeof document !== "undefined") {
    document.addEventListener("visibilitychange", onVisibility);
  }
  if (typeof window !== "undefined") {
    window.addEventListener("focus", refresh);
  }
  onCleanup(() => {
    clearInterval(timer);
    if (typeof document !== "undefined") {
      document.removeEventListener("visibilitychange", onVisibility);
    }
    if (typeof window !== "undefined") {
      window.removeEventListener("focus", refresh);
    }
  });
  return now;
}
