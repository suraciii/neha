import { createSignal, onCleanup } from "solid-js";

// The client's phone boundary. A surface that covers only `.main` on a wide
// screen must leave the Roster keyboard-reachable; on a phone it may be modal.
// jsdom has no matchMedia, so tests default to wide.
export const NARROW_QUERY = "(max-width: 900px)";

export function createMediaQuery(query: string) {
  const media =
    typeof window !== "undefined" && typeof window.matchMedia === "function"
      ? window.matchMedia(query)
      : null;
  const [matches, setMatches] = createSignal(media?.matches ?? false);
  if (media) {
    const onChange = () => setMatches(media.matches);
    media.addEventListener("change", onChange);
    onCleanup(() => media.removeEventListener("change", onChange));
  }
  return matches;
}

export function createNarrowViewport(query = NARROW_QUERY) {
  return createMediaQuery(query);
}

// A mouse-driven desktop reports a fine, hovering primary pointer. Touch and
// coarse pointers render read-only rows instead of compact buttons. jsdom has
// no matchMedia, so tests default to fine-pointer desktop like the viewport.
export const FINE_POINTER_QUERY = "(pointer: fine) and (hover: hover)";

export function createFinePointer(query = FINE_POINTER_QUERY) {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
    return () => true;
  }
  const media = window.matchMedia(query);
  const [matches, setMatches] = createSignal(media.matches);
  const onChange = () => setMatches(media.matches);
  media.addEventListener("change", onChange);
  onCleanup(() => media.removeEventListener("change", onChange));
  return matches;
}

// Keeps the app as tall as the part of the window a phone actually shows.
//
// A phone keyboard shrinks `visualViewport` without changing the layout
// viewport. The CSS uses `--viewport-height` when it is set, so the composer
// stays above the keyboard instead of behind it. The visual viewport may also
// sit below the top of the layout viewport when the page is panned to keep a
// focused field visible, so `--viewport-top` names that offset for a fixed
// surface that covers the visible part of the page.
export function watchViewportHeight(target: Window = window): () => void {
  const root = target.document.documentElement;
  const viewport = target.visualViewport;
  const apply = () => {
    const height = viewport?.height ?? target.innerHeight;
    const top = viewport?.offsetTop ?? 0;
    root.style.setProperty("--viewport-height", `${Math.round(height)}px`);
    root.style.setProperty("--viewport-top", `${Math.round(top)}px`);
  };

  apply();
  target.addEventListener("resize", apply);
  viewport?.addEventListener("resize", apply);
  viewport?.addEventListener("scroll", apply);
  return () => {
    target.removeEventListener("resize", apply);
    viewport?.removeEventListener("resize", apply);
    viewport?.removeEventListener("scroll", apply);
    root.style.removeProperty("--viewport-height");
    root.style.removeProperty("--viewport-top");
  };
}
