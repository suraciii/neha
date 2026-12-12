import { createSignal, onCleanup } from "solid-js";

// Shared prefers-reduced-motion observer so rosters with many Bots attach at
// most one MediaQueryList listener rather than one per avatar.
const listeners = new Set<(reduced: boolean) => void>();
let media: MediaQueryList | null = null;
let current = false;

function readReduced(): boolean {
  if (typeof window === "undefined") return false;
  return window.matchMedia?.("(prefers-reduced-motion: reduce)").matches === true;
}

function handleChange(event: MediaQueryListEvent): void {
  current = event.matches;
  for (const listener of [...listeners]) listener(current);
}

function subscribeReducedMotion(listener: (reduced: boolean) => void): () => void {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
    return () => undefined;
  }
  if (media == null) {
    media = window.matchMedia("(prefers-reduced-motion: reduce)");
    current = media.matches;
    media.addEventListener("change", handleChange);
  }
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
    if (listeners.size === 0 && media != null) {
      media.removeEventListener("change", handleChange);
      media = null;
    }
  };
}

export function useReducedMotion(): () => boolean {
  const [reduced, setReduced] = createSignal(readReduced());
  const release = subscribeReducedMotion((next) => setReduced(next));
  onCleanup(release);
  return reduced;
}
