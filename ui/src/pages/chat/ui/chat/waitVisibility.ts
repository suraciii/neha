import { type Accessor, createEffect, createSignal } from "solid-js";

interface WaitVisibilityOptions {
  // The element whose descendants carry data-wait-card and whose box is the
  // viewport the reader sees (the Chat's or Thread's own scroll container).
  container: () => HTMLElement | undefined;
  // The waiting card ids that belong to this surface.
  ids: () => readonly string[];
  // False while the surface is hidden or another Group view is showing.
  active: () => boolean;
  // Reactive values whose change can mount, move, or resize a card.
  revision: () => unknown;
}

export const WAIT_VISIBILITY_THRESHOLDS = [
  0, 0.01, 0.02, 0.05, 0.1, 0.15, 0.2, 0.25, 0.3, 0.4, 0.5, 0.6, 0.75, 0.9, 0.99, 1,
] as const;

// A card counts as visible when fully inside the scroll container, or — when
// the card itself is taller than the container — when it occupies at least
// half the visible viewport height.
export function isWaitCardVisible(entry: IntersectionObserverEntry): boolean {
  const root = entry.rootBounds;
  const rect = entry.boundingClientRect;
  const measurable =
    (root === null || (root.width > 0 && root.height > 0)) && (rect.width > 0 || rect.height > 0);
  if (!measurable || !entry.isIntersecting) return false;
  if (entry.intersectionRatio >= 0.99) return true;
  if (root === null || rect.height < root.height) return false;
  const visibleHeight =
    entry.intersectionRect !== undefined
      ? entry.intersectionRect.height
      : entry.intersectionRatio * rect.height;
  return visibleHeight >= root.height * 0.5;
}

// Tracks which L1 waiting cards are visible inside one scroll container.
// Cards that are absent, hidden in another view, or only partially on screen
// are not in the visible set, so the header treats them as off-screen. When
// IntersectionObserver is unavailable (tests or an old engine), no card counts
// as proven visible and the jump control stays available.
export function createWaitCardVisibility(
  options: WaitVisibilityOptions,
): Accessor<ReadonlySet<string>> {
  const [visible, setVisible] = createSignal<ReadonlySet<string>>(new Set<string>());
  createEffect(
    () => ({
      active: options.active(),
      ids: options.ids(),
      revision: options.revision(),
    }),
    ({ active, ids }) => {
      if (!active || ids.length === 0 || typeof IntersectionObserver !== "function") {
        setVisible(new Set<string>());
        return;
      }
      let disposed = false;
      let observer: IntersectionObserver | null = null;
      let attempts = 0;
      const setup = () => {
        if (disposed) return;
        const container = options.container();
        if (!container) {
          // The ref that names the scroll container lands after the first
          // effect pass on mount; try again once the DOM exists.
          if (attempts++ < 20) queueMicrotask(setup);
          return;
        }
        const wanted = new Set(ids);
        const elements = new Map<string, HTMLElement>();
        for (const element of container.querySelectorAll<HTMLElement>("[data-wait-card]")) {
          const id = element.dataset.waitCard;
          if (id && wanted.has(id)) elements.set(id, element);
        }
        if (elements.size === 0) {
          setVisible(new Set<string>());
          return;
        }
        const onScreen = new Map<string, boolean>();
        const publish = () => {
          const next = new Set<string>();
          for (const [id, isVisible] of onScreen) if (isVisible) next.add(id);
          setVisible(next);
        };
        observer = new IntersectionObserver(
          (entries) => {
            for (const entry of entries) {
              const id = (entry.target as HTMLElement).dataset.waitCard;
              if (!id) continue;
              onScreen.set(id, isWaitCardVisible(entry));
            }
            publish();
          },
          { root: container, threshold: [...WAIT_VISIBILITY_THRESHOLDS] },
        );
        for (const [id, element] of elements) {
          onScreen.set(id, false);
          observer.observe(element);
        }
        publish();
      };
      setup();
      return () => {
        disposed = true;
        observer?.disconnect();
        setVisible(new Set<string>());
      };
    },
  );
  return visible;
}
