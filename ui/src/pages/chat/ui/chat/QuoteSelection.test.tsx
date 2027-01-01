import { cleanup, fireEvent, render, screen } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setLocale } from "@/shared/i18n";
import QuoteSelection from "./QuoteSelection";

function rect(left: number, top: number, width: number, height: number): DOMRect {
  return new DOMRect(left, top, width, height);
}

function textNode(element: Element): Text {
  const node = element.firstChild;
  if (!node || node.nodeType !== Node.TEXT_NODE) throw new Error("Expected a text node");
  return node as Text;
}

function required<T>(value: T | null | undefined): T {
  if (value === null || value === undefined) throw new Error("Expected fixture element");
  return value;
}

describe("QuoteSelection", () => {
  let root: HTMLDivElement;
  let first: HTMLElement;
  let second: HTMLElement;
  let outside: HTMLElement;
  let originalElementFromPoint: PropertyDescriptor | undefined;
  let originalRangeClientRects: PropertyDescriptor | undefined;
  let originalRangeBoundingRect: PropertyDescriptor | undefined;

  beforeEach(() => {
    setLocale("en-US");
    root = document.createElement("div");
    root.innerHTML = `
      <article data-message="m1">
        <div data-quote-source="m1"><p>Hello <strong>quoted world</strong> today. <span>Next sentence.</span></p></div>
      </article>
      <article data-message="m2">
        <div data-quote-source="m2"><p>Another <a href="#link">link</a> and <code>code</code>.</p></div>
      </article>
    `;
    outside = document.createElement("div");
    outside.setAttribute("data-quote-source", "outside");
    outside.textContent = "Outside text";
    document.body.append(root, outside);
    first = required(root.querySelector<HTMLElement>('[data-quote-source="m1"]'));
    second = required(root.querySelector<HTMLElement>('[data-quote-source="m2"]'));

    vi.spyOn(root, "getBoundingClientRect").mockReturnValue(rect(0, 0, 400, 600));
    vi.spyOn(first, "getBoundingClientRect").mockReturnValue(rect(24, 100, 300, 100));
    vi.spyOn(second, "getBoundingClientRect").mockReturnValue(rect(24, 220, 300, 80));
    vi.spyOn(first, "getClientRects").mockReturnValue([
      rect(24, 100, 300, 100),
    ] as unknown as DOMRectList);
    vi.spyOn(second, "getClientRects").mockReturnValue([
      rect(24, 220, 300, 80),
    ] as unknown as DOMRectList);
    originalRangeClientRects = Object.getOwnPropertyDescriptor(Range.prototype, "getClientRects");
    originalRangeBoundingRect = Object.getOwnPropertyDescriptor(
      Range.prototype,
      "getBoundingClientRect",
    );
    Object.defineProperty(Range.prototype, "getClientRects", {
      configurable: true,
      value: vi.fn(() => [rect(100, 120, 120, 20)] as unknown as DOMRectList),
    });
    Object.defineProperty(Range.prototype, "getBoundingClientRect", {
      configurable: true,
      value: vi.fn(() => rect(100, 120, 120, 20)),
    });
    originalElementFromPoint = Object.getOwnPropertyDescriptor(document, "elementFromPoint");
    Object.defineProperty(document, "elementFromPoint", {
      configurable: true,
      value: vi.fn(() => first),
    });
  });

  afterEach(() => {
    cleanup();
    document.getSelection()?.removeAllRanges();
    root.remove();
    outside.remove();
    if (originalElementFromPoint) {
      Object.defineProperty(document, "elementFromPoint", originalElementFromPoint);
    } else {
      Reflect.deleteProperty(document, "elementFromPoint");
    }
    if (originalRangeClientRects) {
      Object.defineProperty(Range.prototype, "getClientRects", originalRangeClientRects);
    } else {
      Reflect.deleteProperty(Range.prototype, "getClientRects");
    }
    if (originalRangeBoundingRect) {
      Object.defineProperty(Range.prototype, "getBoundingClientRect", originalRangeBoundingRect);
    } else {
      Reflect.deleteProperty(Range.prototype, "getBoundingClientRect");
    }
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  function mount(conversation = "c1") {
    const [id, setId] = createSignal(conversation);
    const onQuote = vi.fn();
    const view = render(() => (
      <QuoteSelection root={() => root} conversationId={id()} onQuote={onQuote} />
    ));
    return { view, onQuote, setId };
  }

  function select(range: Range) {
    const selection = document.getSelection();
    selection?.removeAllRanges();
    selection?.addRange(range);
    flush(() => document.dispatchEvent(new Event("selectionchange")));
  }

  function rangeOf(start: Node, startOffset: number, end: Node, endOffset: number): Range {
    const range = document.createRange();
    range.setStart(start, startOffset);
    range.setEnd(end, endOffset);
    return range;
  }

  it("keeps native drag selection and quotes its exact DOM text only when the pill is pressed", () => {
    const { onQuote } = mount();
    const strong = required(first.querySelector("strong"));
    const range = rangeOf(textNode(strong), 0, textNode(strong), 6);

    flush(() => fireEvent.pointerDown(strong, { button: 0 }));
    select(range);
    expect(screen.queryByRole("button", { name: "Quote selection" })).toBeNull();
    expect(onQuote).not.toHaveBeenCalled();

    flush(() => fireEvent.pointerUp(document));
    const take = screen.getByRole<HTMLButtonElement>("button", { name: "Quote selection" });
    expect(take.hasAttribute("data-quote-take")).toBe(true);
    expect(take.textContent).toContain("Quote");
    expect(onQuote).not.toHaveBeenCalled();

    const left = Number.parseFloat(take.style.left);
    const top = Number.parseFloat(take.style.top);
    expect(left).toBeGreaterThanOrEqual(8);
    expect(top).toBeGreaterThanOrEqual(8);
    expect(left + 88).toBeLessThanOrEqual(392);
    expect(top + 36).toBeLessThanOrEqual(592);

    flush(() => fireEvent.click(take));
    expect(onQuote).toHaveBeenCalledExactlyOnceWith({
      messageId: "m1",
      text: "quoted",
      offset: 6,
    });
    expect(screen.queryByRole("button", { name: "Quote selection" })).toBeNull();
    expect(document.getSelection()?.isCollapsed).toBe(true);
  });

  it("rejects another bubble, text outside the root, links, code and empty selections", () => {
    mount();
    const paragraph = required(first.querySelector("p"));
    const otherParagraph = required(second.querySelector("p"));
    const otherText = required(otherParagraph.firstChild);
    const link = required(second.querySelector("a"));
    const code = required(second.querySelector("code"));

    select(rangeOf(textNode(paragraph), 0, otherText, otherText.textContent?.length ?? 0));
    expect(screen.queryByRole("button", { name: "Quote selection" })).toBeNull();

    select(rangeOf(textNode(outside), 0, textNode(outside), 7));
    expect(screen.queryByRole("button", { name: "Quote selection" })).toBeNull();

    select(rangeOf(textNode(link), 0, textNode(link), 4));
    expect(screen.queryByRole("button", { name: "Quote selection" })).toBeNull();

    select(rangeOf(textNode(code), 0, textNode(code), 4));
    expect(screen.queryByRole("button", { name: "Quote selection" })).toBeNull();

    const collapsed = document.createRange();
    collapsed.setStart(textNode(paragraph), 0);
    collapsed.collapse(true);
    select(collapsed);
    expect(screen.queryByRole("button", { name: "Quote selection" })).toBeNull();

    const overlay = document.createElement("div");
    document.body.append(overlay);
    vi.mocked(document.elementFromPoint).mockReturnValue(overlay);
    select(rangeOf(textNode(paragraph), 0, textNode(paragraph), 5));
    expect(screen.queryByRole("button", { name: "Quote selection" })).toBeNull();
    overlay.remove();
  });

  it("lets a phone tap select the tapped sentence without taking over links or scrolling", () => {
    vi.stubGlobal(
      "matchMedia",
      vi.fn((query: string) => ({
        matches: query === "(pointer: coarse)",
        media: query,
        onchange: null,
        addListener: vi.fn(),
        removeListener: vi.fn(),
        addEventListener: vi.fn(),
        removeEventListener: vi.fn(),
        dispatchEvent: vi.fn(),
      })),
    );
    const { onQuote } = mount();
    const strong = required(first.querySelector("strong"));

    flush(() => fireEvent.click(strong, { button: 0, detail: 1 }));
    expect(document.getSelection()?.toString()).toBe("Hello quoted world today.");
    const take = screen.getByRole("button", { name: "Quote selection" });
    expect(onQuote).not.toHaveBeenCalled();

    flush(() => fireEvent.click(take));
    expect(onQuote).toHaveBeenCalledWith({
      messageId: "m1",
      text: "Hello quoted world today.",
      offset: 0,
    });

    const next = required(first.querySelector("span"));
    flush(() => fireEvent.click(next, { button: 0, detail: 1 }));
    expect(document.getSelection()?.toString()).toBe("Next sentence.");
    expect(screen.queryByRole("button", { name: "Quote selection" })).not.toBeNull();

    const link = required(second.querySelector("a"));
    const collapsed = document.createRange();
    collapsed.setStart(textNode(link), 0);
    collapsed.collapse(true);
    select(collapsed);
    flush(() => fireEvent.click(link, { button: 0, detail: 1 }));
    expect(document.getSelection()?.isCollapsed).toBe(true);
    expect(screen.queryByRole("button", { name: "Quote selection" })).toBeNull();
  });

  it("closes on an outside press, Escape, conversation change and disable without drafting", () => {
    const [disabled, setDisabled] = createSignal(false);
    const [conversation, setConversation] = createSignal("c1");
    const onQuote = vi.fn();
    render(() => (
      <QuoteSelection
        root={() => root}
        conversationId={conversation()}
        onQuote={onQuote}
        disabled={disabled()}
      />
    ));
    const strong = required(first.querySelector("strong"));
    const range = rangeOf(textNode(strong), 0, textNode(strong), 6);
    const take = () => screen.queryByRole("button", { name: "Quote selection" });

    select(range);
    expect(take()).not.toBeNull();
    flush(() => fireEvent.pointerDown(document.body, { button: 0 }));
    expect(take()).toBeNull();

    select(range);
    expect(take()).not.toBeNull();
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    expect(take()).toBeNull();
    expect(document.getSelection()?.isCollapsed).toBe(true);

    select(range);
    flush(() => setConversation("c2"));
    expect(take()).toBeNull();

    select(range);
    flush(() => setDisabled(true));
    expect(take()).toBeNull();
    expect(onQuote).not.toHaveBeenCalled();
  });

  it("stays silent while suppressed and leaves the selection in place", () => {
    const onQuote = vi.fn();
    render(() => (
      <QuoteSelection root={() => root} conversationId="c1" onQuote={onQuote} suppress />
    ));
    const strong = required(first.querySelector("strong"));
    const range = rangeOf(textNode(strong), 0, textNode(strong), 6);

    flush(() => fireEvent.pointerDown(strong, { button: 0 }));
    select(range);
    flush(() => fireEvent.pointerUp(document));

    expect(screen.queryByRole("button", { name: "Quote selection" })).toBeNull();
    expect(document.getSelection()?.isCollapsed).toBe(false);
    expect(document.getSelection()?.toString()).toBe("quoted");
    expect(onQuote).not.toHaveBeenCalled();
  });

  it("removes the action and its selection on unmount", () => {
    const { view } = mount();
    const strong = required(first.querySelector("strong"));
    select(rangeOf(textNode(strong), 0, textNode(strong), 6));
    expect(screen.queryByRole("button", { name: "Quote selection" })).not.toBeNull();

    view.unmount();
    expect(document.querySelector("[data-quote-take]")).toBeNull();
    expect(document.getSelection()?.isCollapsed).toBe(true);

    const range = rangeOf(textNode(strong), 0, textNode(strong), 6);
    select(range);
    expect(document.querySelector("[data-quote-take]")).toBeNull();
  });
});
