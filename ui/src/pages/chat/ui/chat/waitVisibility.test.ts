import { createRoot, createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  createWaitCardVisibility,
  isWaitCardVisible,
  WAIT_VISIBILITY_THRESHOLDS,
} from "./waitVisibility";

function entry(options: {
  isIntersecting: boolean;
  intersectionRatio: number;
  rootHeight?: number | null;
  rootWidth?: number;
  cardHeight?: number;
  cardWidth?: number;
  intersectionHeight?: number;
  target?: Element;
}): IntersectionObserverEntry {
  const rootBounds =
    options.rootHeight === null
      ? null
      : ({
          width: options.rootWidth ?? 600,
          height: options.rootHeight ?? 400,
        } as DOMRectReadOnly);
  const boundingClientRect = {
    width: options.cardWidth ?? 500,
    height: options.cardHeight ?? 120,
  } as DOMRectReadOnly;
  return {
    target: options.target ?? document.createElement("div"),
    isIntersecting: options.isIntersecting,
    intersectionRatio: options.intersectionRatio,
    rootBounds,
    boundingClientRect,
    ...(options.intersectionHeight === undefined
      ? {}
      : {
          intersectionRect: {
            width: options.cardWidth ?? 500,
            height: options.intersectionHeight,
          } as DOMRectReadOnly,
        }),
  } as unknown as IntersectionObserverEntry;
}

class FakeIntersectionObserver implements IntersectionObserver {
  static last: FakeIntersectionObserver | null = null;
  readonly root: Element | Document | null;
  readonly rootMargin = "0px";
  readonly scrollMargin = "0px";
  readonly thresholds: readonly number[];
  readonly elements = new Set<Element>();
  private readonly callback: IntersectionObserverCallback;

  constructor(callback: IntersectionObserverCallback, options?: IntersectionObserverInit) {
    this.callback = callback;
    this.root = options?.root ?? null;
    const raw = options?.threshold;
    this.thresholds = Array.isArray(raw) ? raw : raw === undefined ? [0] : [raw];
    FakeIntersectionObserver.last = this;
  }

  observe(element: Element): void {
    this.elements.add(element);
  }

  unobserve(element: Element): void {
    this.elements.delete(element);
  }

  disconnect(): void {
    this.elements.clear();
  }

  takeRecords(): IntersectionObserverEntry[] {
    return [];
  }

  emit(entries: IntersectionObserverEntry[]): void {
    this.callback(entries, this);
  }
}

afterEach(() => {
  FakeIntersectionObserver.last = null;
  vi.unstubAllGlobals();
});

describe("isWaitCardVisible", () => {
  it("requires near-full visibility for a card shorter than the viewport", () => {
    expect(isWaitCardVisible(entry({ isIntersecting: true, intersectionRatio: 0.98 }))).toBe(false);
    expect(isWaitCardVisible(entry({ isIntersecting: true, intersectionRatio: 0.99 }))).toBe(true);
    expect(isWaitCardVisible(entry({ isIntersecting: false, intersectionRatio: 1 }))).toBe(false);
  });

  it("treats a card taller than the viewport as visible once it fills at least half the viewport", () => {
    // Only peeking at the edge (50px of 400px viewport) is not visible.
    expect(
      isWaitCardVisible(
        entry({
          isIntersecting: true,
          intersectionRatio: 0.05,
          rootHeight: 400,
          cardHeight: 1000,
          intersectionHeight: 50,
        }),
      ),
    ).toBe(false);

    // Filling the viewport (400px) or at least half (250px) counts as visible.
    expect(
      isWaitCardVisible(
        entry({
          isIntersecting: true,
          intersectionRatio: 0.4,
          rootHeight: 400,
          cardHeight: 1000,
          intersectionHeight: 400,
        }),
      ),
    ).toBe(true);
    expect(
      isWaitCardVisible(
        entry({
          isIntersecting: true,
          intersectionRatio: 0.25,
          rootHeight: 400,
          cardHeight: 1000,
          intersectionHeight: 250,
        }),
      ),
    ).toBe(true);

    // Stubs that omit intersectionRect fall back to intersectionRatio * rect.height.
    expect(
      isWaitCardVisible(
        entry({
          isIntersecting: true,
          intersectionRatio: 0.05,
          rootHeight: 400,
          cardHeight: 1000,
        }),
      ),
    ).toBe(false);
    expect(
      isWaitCardVisible(
        entry({
          isIntersecting: true,
          intersectionRatio: 0.25,
          rootHeight: 400,
          cardHeight: 1000,
        }),
      ),
    ).toBe(true);
  });

  it("rejects zero-sized boxes and requires full ratio when rootBounds is null", () => {
    expect(
      isWaitCardVisible(
        entry({
          isIntersecting: true,
          intersectionRatio: 1,
          cardWidth: 0,
          cardHeight: 0,
        }),
      ),
    ).toBe(false);
    expect(
      isWaitCardVisible(
        entry({
          isIntersecting: true,
          intersectionRatio: 0.5,
          rootHeight: null,
          cardHeight: 1000,
        }),
      ),
    ).toBe(false);
    expect(
      isWaitCardVisible(
        entry({
          isIntersecting: true,
          intersectionRatio: 0.99,
          rootHeight: null,
          cardHeight: 1000,
        }),
      ),
    ).toBe(true);
  });
});

describe("createWaitCardVisibility", () => {
  it("registers low thresholds and tracks tall wait cards inside the container", () => {
    vi.stubGlobal("IntersectionObserver", FakeIntersectionObserver);
    const container = document.createElement("div");
    const card = document.createElement("div");
    card.dataset.waitCard = "approval:a1";
    container.appendChild(card);

    const [revision] = createSignal(0);
    let visible!: () => ReadonlySet<string>;
    const dispose = createRoot((disposeRoot) => {
      visible = createWaitCardVisibility({
        container: () => container,
        ids: () => ["approval:a1"],
        active: () => true,
        revision,
      });
      return disposeRoot;
    });

    try {
      flush();
      const observer = FakeIntersectionObserver.last;
      expect(observer).not.toBeNull();
      expect(observer?.thresholds).toEqual([...WAIT_VISIBILITY_THRESHOLDS]);
      expect(observer?.thresholds).toContain(0.01);
      expect(observer?.thresholds).toContain(0.25);

      observer?.emit([
        entry({
          target: card,
          isIntersecting: true,
          intersectionRatio: 0.05,
          rootHeight: 400,
          cardHeight: 1000,
          intersectionHeight: 50,
        }),
      ]);
      flush();
      expect(visible().has("approval:a1")).toBe(false);

      observer?.emit([
        entry({
          target: card,
          isIntersecting: true,
          intersectionRatio: 0.4,
          rootHeight: 400,
          cardHeight: 1000,
          intersectionHeight: 400,
        }),
      ]);
      flush();
      expect(visible().has("approval:a1")).toBe(true);
    } finally {
      dispose();
    }
  });
});
