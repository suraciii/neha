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

// Tracks which L1 waiting cards are fully visible inside one scroll container.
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
              const root = entry.rootBounds;
              const measurable =
                (root === null || (root.width > 0 && root.height > 0)) &&
                (entry.boundingClientRect.width > 0 || entry.boundingClientRect.height > 0);
              onScreen.set(
                id,
                measurable && entry.isIntersecting && entry.intersectionRatio >= 0.99,
              );
            }
            publish();
          },
          { root: container, threshold: [0, 0.5, 0.99, 1] },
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
