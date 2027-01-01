import { createEffect } from "solid-js";
import { compensateStreamPosition, readStreamPosition } from "../threadScroll";

export interface ChromeDepthOptions {
  /** Only the A5 full-screen phone layout floats its chrome over the stream. */
  enabled: () => boolean;
  root: () => HTMLElement | undefined;
  dock: () => HTMLElement | undefined;
  stream: () => HTMLElement | undefined;
  /** Receives the measured top and bottom depths for reading checks. */
  onDepth: (top: number, dock: number) => void;
  /** A caller that already owns a stream ResizeObserver can skip this one. */
  observeStream?: boolean;
}

// Measures the two floating ends of the conversation (the header capsules and
// the bottom dock) and writes their border-box depths as CSS variables. Only a
// real size change writes; the stream's scroll-padding mirrors the same values
// for focus and scrollIntoView, while the padding itself scrolls away with the
// content. Keyboard height changes preserve the reader's place or follow the
// foot.
export function createChromeDepth(options: ChromeDepthOptions): void {
  createEffect(
    () => ({
      root: options.root(),
      dock: options.dock(),
      stream: options.stream(),
      enabled: options.enabled(),
    }),
    ({ root, dock, stream, enabled }) => {
      if (!root || !dock) return;

      if (!enabled) {
        root.style.removeProperty("--top-depth");
        root.style.removeProperty("--dock-depth");
        options.onDepth(0, 0);
        return;
      }

      const topEl = root.querySelector<HTMLElement>(
        ".chat__head, .thread-view__head, .thread-view__head--mobile",
      );
      let lastTop = -1;
      let lastDock = -1;

      const measure = () => {
        const rootRect = root.getBoundingClientRect();
        const top = topEl
          ? Math.max(0, Math.round(topEl.getBoundingClientRect().bottom - rootRect.top))
          : 0;
        const dockRect = dock.getBoundingClientRect();
        const dockDepth =
          dockRect.width > 0 || dockRect.height > 0
            ? Math.max(0, Math.round(rootRect.bottom - dockRect.top))
            : 0;
        if (top === lastTop && dockDepth === lastDock) return;
        lastTop = top;
        lastDock = dockDepth;
        root.style.setProperty("--top-depth", `${top}px`);
        root.style.setProperty("--dock-depth", `${dockDepth}px`);
        options.onDepth(top, dockDepth);
      };

      measure();
      let observer: ResizeObserver | undefined;
      if (typeof ResizeObserver === "function") {
        observer = new ResizeObserver(() => measure());
        observer.observe(topEl ?? root, { box: "border-box" });
        observer.observe(dock, { box: "border-box" });
      }

      let streamObserver: ResizeObserver | undefined;
      let streamPosition = stream ? readStreamPosition(stream) : null;
      let onStreamScroll: (() => void) | undefined;
      if (options.observeStream !== false && stream) {
        onStreamScroll = () => {
          streamPosition = readStreamPosition(stream);
        };
        stream.addEventListener("scroll", onStreamScroll, { passive: true });
      }
      if (options.observeStream !== false && stream && typeof ResizeObserver === "function") {
        streamObserver = new ResizeObserver(() => {
          const next = readStreamPosition(stream);
          if (streamPosition && next.clientHeight !== streamPosition.clientHeight) {
            const target = compensateStreamPosition(
              streamPosition,
              next.clientHeight,
              next.scrollHeight,
            );
            if (Math.abs(stream.scrollTop - target) > 0.5) stream.scrollTop = target;
            streamPosition = { ...next, scrollTop: target };
          } else {
            streamPosition = next;
          }
        });
        streamObserver.observe(stream);
      }

      return () => {
        observer?.disconnect();
        streamObserver?.disconnect();
        if (stream && onStreamScroll) {
          stream.removeEventListener("scroll", onStreamScroll);
        }
      };
    },
  );
}
