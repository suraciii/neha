// A deterministic reading layout for jsdom tests. The browser lays out the
// stream and its Messages; jsdom leaves every rect at zero and never scrolls a
// container, so tests that exercise reading position model the few measurements
// the client reads: the stream viewport, the scroll offset, and each Message's
// top in the stream's scroll content.

export interface StreamLayout {
  scrollTop: number;
  scrollHeight: number;
  clientHeight: number;
  // Each Message's top in the scroll content, before subtracting scrollTop.
  tops: Record<string, number>;
  articleHeight?: number;
}

export function domRect(top: number, height: number, width = 400): DOMRect {
  return {
    top,
    bottom: top + height,
    left: 0,
    right: width,
    width,
    height,
    x: 0,
    y: top,
    toJSON: () => ({}),
  } as DOMRect;
}

export function installStreamLayout(stream: HTMLElement, layout: StreamLayout): void {
  Object.defineProperty(stream, "scrollTop", {
    configurable: true,
    get: () => layout.scrollTop,
    set: (value: number) => {
      layout.scrollTop = value;
    },
  });
  Object.defineProperty(stream, "scrollHeight", {
    configurable: true,
    get: () => layout.scrollHeight,
  });
  Object.defineProperty(stream, "clientHeight", {
    configurable: true,
    get: () => layout.clientHeight,
  });
  stream.getBoundingClientRect = () => domRect(0, layout.clientHeight, 600);
  for (const article of Array.from(stream.querySelectorAll<HTMLElement>("article[data-message]"))) {
    const id = article.dataset.message ?? "";
    article.getBoundingClientRect = () =>
      domRect((layout.tops[id] ?? 0) - layout.scrollTop, layout.articleHeight ?? 80, 500);
  }
}

export function patchArticleRect(article: HTMLElement, layout: StreamLayout): void {
  const id = article.dataset.message ?? "";
  article.getBoundingClientRect = () =>
    domRect((layout.tops[id] ?? 0) - layout.scrollTop, layout.articleHeight ?? 80, 500);
}

// Stubs Element.prototype.scrollIntoView for the case and restores it after.
export function mockScrollIntoView(handler?: (element: Element) => void): () => void {
  const had = Object.getOwnPropertyDescriptor(Element.prototype, "scrollIntoView");
  Element.prototype.scrollIntoView = function scrollIntoView(this: Element) {
    handler?.(this);
  };
  return () => {
    if (had) Object.defineProperty(Element.prototype, "scrollIntoView", had);
    else Reflect.deleteProperty(Element.prototype, "scrollIntoView");
  };
}
