import { createMemo, createRoot, createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Account, Bot, Chat, Group, Message } from "@/shared/api";
import { findQuoteRange, QUOTE_HIGHLIGHT_NAME, type QuoteRangeMatch } from "./quoteLocate";
import { createMessageTimeline } from "./useMessageTimeline";

function rect(left: number, top: number, width: number, height: number): DOMRect {
  return new DOMRect(left, top, width, height);
}

function textNode(element: Element): Text {
  const node = element.firstChild;
  if (!node || node.nodeType !== Node.TEXT_NODE) throw new Error("Expected a text node");
  return node as Text;
}

function required<T>(value: T | null | undefined): T {
  if (value === null || value === undefined) throw new Error("Expected a test element");
  return value;
}

function quoteSource(html: string): HTMLElement {
  const root = document.createElement("div");
  root.innerHTML = `<article data-message="m1"><div data-quote-source="m1">${html}</div></article>`;
  return root;
}

function rangeText(match: QuoteRangeMatch | null): string | null {
  return match?.range.toString() ?? null;
}

describe("quote range lookup", () => {
  it("verifies a UTF-16 offset across rich text before choosing repeated wording", () => {
    const root = quoteSource("<p>A😀 <strong>The sun rises.</strong>; The sun rises.</p>");
    const strong = required(root.querySelector("strong"));

    const match = findQuoteRange(root, {
      messageId: "m1",
      text: "The sun rises.",
      offset: 4,
    });

    expect(match?.kind).toBe("text");
    expect(rangeText(match)).toBe("The sun rises.");
    expect(match?.range.startContainer).toBe(textNode(strong));
    expect(match?.range.endContainer).toBe(textNode(strong));
  });

  it("rebuilds a unique excerpt without an offset across elements", () => {
    const root = quoteSource("<p>Read <em>this</em> line.</p>");
    const paragraph = required(root.querySelector("p"));

    const match = findQuoteRange(root, { messageId: "m1", text: "Read this line." });

    expect(match?.kind).toBe("text");
    expect(rangeText(match)).toBe("Read this line.");
    expect(match?.range.startContainer).toBe(textNode(paragraph));
    expect(match?.range.endContainer).toBe(paragraph.lastChild);
  });

  it("falls back to the whole real source when repeated wording has no usable offset", () => {
    const root = quoteSource("<p>The sun rises. Then the sun rises.</p>");
    const expected = "The sun rises. Then the sun rises.";

    const missingOffset = findQuoteRange(root, { messageId: "m1", text: "sun rises" });
    const staleOffset = findQuoteRange(root, {
      messageId: "m1",
      text: "sun rises",
      offset: 999,
    });

    expect(missingOffset?.kind).toBe("message");
    expect(rangeText(missingOffset)).toBe(expected);
    expect(staleOffset?.kind).toBe("message");
    expect(rangeText(staleOffset)).toBe(expected);
  });

  it("refuses absent text and a source attached to another Message", () => {
    const root = quoteSource("<p>Only one sentence.</p>");
    expect(findQuoteRange(root, { messageId: "m1", text: "absent" })).toBeNull();

    required(root.querySelector("article")).setAttribute("data-message", "other");
    expect(findQuoteRange(root, { messageId: "m1", text: "Only one" })).toBeNull();
  });

  it("recognizes the complete copied list, but not invented list entries", () => {
    const root = quoteSource("<ul><li>Read</li><li>Write</li></ul>");
    const quote = { messageId: "m1", text: "- Read\n- Write" };
    expect(findQuoteRange(root, quote, "- **Read**\n- Write")?.kind).toBe("message");
    expect(findQuoteRange(root, quote, "- Read\n- Edit")).toBeNull();
  });
});

function botMessage(overrides: Partial<Message> = {}): Message {
  return {
    id: "m1",
    chat: "c1",
    author: { kind: "bot", id: "b1" },
    acting: null,
    text: "Alpha The sun rises. and The sun rises.",
    file: null,
    at: "2026-12-22T00:00:00.000Z",
    seq: "1",
    run: null,
    ...overrides,
  };
}

function chat(overrides: Partial<Chat> = {}): Chat {
  return {
    id: "c1",
    owner: "u1",
    bot: "b1",
    status: "idle",
    active_run: null,
    plan: null,
    ...overrides,
  };
}

class MockHighlight {
  readonly ranges: Range[];

  constructor(...ranges: Range[]) {
    this.ranges = ranges;
  }
}

describe("message timeline quote locate", () => {
  let stream: HTMLDivElement;
  let article: HTMLElement;
  let input: HTMLTextAreaElement;
  let registry: Map<string, MockHighlight>;
  let rangeDocumentTop: number;
  let disposers: Array<() => void>;
  let originalCSS: PropertyDescriptor | undefined;
  let originalHighlight: PropertyDescriptor | undefined;
  let originalRangeRects: PropertyDescriptor | undefined;
  let originalRangeBox: PropertyDescriptor | undefined;

  beforeEach(() => {
    registry = new Map();
    disposers = [];
    originalCSS = Object.getOwnPropertyDescriptor(globalThis, "CSS");
    originalHighlight = Object.getOwnPropertyDescriptor(globalThis, "Highlight");
    originalRangeRects = Object.getOwnPropertyDescriptor(Range.prototype, "getClientRects");
    originalRangeBox = Object.getOwnPropertyDescriptor(Range.prototype, "getBoundingClientRect");
    Object.defineProperty(globalThis, "CSS", {
      configurable: true,
      value: {
        highlights: registry,
      },
    });
    Object.defineProperty(globalThis, "Highlight", {
      configurable: true,
      value: MockHighlight,
    });

    rangeDocumentTop = 580;
    const currentRangeRect = () => rect(20, rangeDocumentTop - stream.scrollTop, 120, 20);
    Object.defineProperty(Range.prototype, "getClientRects", {
      configurable: true,
      value: vi.fn(() => [currentRangeRect()] as unknown as DOMRectList),
    });
    Object.defineProperty(Range.prototype, "getBoundingClientRect", {
      configurable: true,
      value: vi.fn(() => currentRangeRect()),
    });

    stream = document.createElement("div");
    stream.innerHTML = `
      <article data-message="m1">
        <div data-quote-source="m1"><p>Alpha <strong>The sun rises.</strong> and The sun rises.</p></div>
      </article>
    `;
    article = required(stream.querySelector("article"));
    input = document.createElement("textarea");
    input.value = "Keep my draft";
    document.body.append(stream, input);
    input.focus();
    input.setSelectionRange(2, 7);

    vi.spyOn(stream, "getBoundingClientRect").mockReturnValue(rect(0, 0, 400, 400));
    vi.spyOn(article, "getBoundingClientRect").mockReturnValue(rect(0, 40, 400, 200));
    Object.defineProperties(stream, {
      clientHeight: { configurable: true, value: 400 },
      clientTop: { configurable: true, value: 0 },
      scrollHeight: { configurable: true, value: 2000 },
    });
    stream.scrollTop = 500;
  });

  afterEach(() => {
    for (const dispose of disposers.splice(0)) dispose();
    stream?.remove();
    input?.remove();
    vi.useRealTimers();
    vi.restoreAllMocks();
    if (originalRangeRects) {
      Object.defineProperty(Range.prototype, "getClientRects", originalRangeRects);
    } else {
      Reflect.deleteProperty(Range.prototype, "getClientRects");
    }
    if (originalRangeBox) {
      Object.defineProperty(Range.prototype, "getBoundingClientRect", originalRangeBox);
    } else {
      Reflect.deleteProperty(Range.prototype, "getBoundingClientRect");
    }
    if (originalCSS) Object.defineProperty(globalThis, "CSS", originalCSS);
    else Reflect.deleteProperty(globalThis, "CSS");
    if (originalHighlight) Object.defineProperty(globalThis, "Highlight", originalHighlight);
    else Reflect.deleteProperty(globalThis, "Highlight");
  });

  async function mount(
    options: {
      conversationId?: string;
      message?: Message;
      chat?: Chat | null;
      bot?: Bot | null;
      group?: Group | null;
      loaded?: boolean;
    } = {},
  ) {
    const [conversationId, setConversation] = createSignal(options.conversationId ?? "c1");
    const message = options.message ?? botMessage();
    const props = {
      account: { id: "u1" } as Account,
      activity: null,
      activities: [],
      bot: options.bot === undefined ? ({ id: "b1" } as Bot) : options.bot,
      chat: options.chat === undefined ? chat() : options.chat,
      get conversationId() {
        return conversationId();
      },
      conversationLoaded: options.loaded ?? true,
      group: options.group ?? null,
      messages: [message],
      status: "idle",
      // Hold the automatic foot landing still; this suite owns the stream's
      // measured scroll position and exercises only quote navigation.
      focus: "test-hold",
      focusMessage: null,
      onFocused: vi.fn(),
      credentials: [],
      questions: {},
      retiring: false,
      onRetired: vi.fn(),
      stopped: null,
    } as Parameters<typeof createMessageTimeline>[0];
    let timeline!: ReturnType<typeof createMessageTimeline>;
    let dispose!: () => void;
    createRoot((cleanup) => {
      dispose = cleanup;
      timeline = createMessageTimeline(props, {
        approvalCards: () => [],
        waiting: createMemo(() => []),
        controlRequest: () => null,
      });
    });
    disposers.push(dispose);
    flush();
    // Let the initial landing microtask finish while the controller still has
    // no stream, then install the measured view owned by this test.
    await Promise.resolve();
    timeline.setStream(stream);
    return { timeline, dispose, setConversation };
  }

  const savedQuote = { messageId: "m1", text: "The sun rises.", offset: 6 };

  it("highlights the exact in-view text without scrolling, focusing, or adding a return", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const { timeline } = await mount();

    await expect(timeline.locateQuote(savedQuote)).resolves.toBe("ok");

    expect(stream.scrollTop).toBe(500);
    expect(timeline.returnPoint()).toBeNull();
    expect(timeline.readingNote()).toBeNull();
    expect(document.activeElement).toBe(input);
    expect(input.value).toBe("Keep my draft");
    expect(input.selectionStart).toBe(2);
    expect(input.selectionEnd).toBe(7);
    const highlight = registry.get(QUOTE_HIGHLIGHT_NAME);
    expect(highlight?.ranges).toHaveLength(1);
    expect(highlight?.ranges[0]?.toString()).toBe("The sun rises.");
    expect(highlight?.ranges[0]?.startContainer).toBe(article.querySelector("strong")?.firstChild);

    vi.advanceTimersByTime(1799);
    expect(registry.has(QUOTE_HIGHLIGHT_NAME)).toBe(true);
    vi.advanceTimersByTime(1);
    expect(registry.has(QUOTE_HIGHLIGHT_NAME)).toBe(false);
  });

  it("uses unique text after offset loss and the real bubble for ambiguous text", async () => {
    const { timeline } = await mount();

    await expect(timeline.locateQuote({ messageId: "m1", text: "Alpha" })).resolves.toBe("ok");
    expect(registry.get(QUOTE_HIGHLIGHT_NAME)?.ranges[0]?.toString()).toBe("Alpha");

    await expect(timeline.locateQuote({ messageId: "m1", text: "The sun rises." })).resolves.toBe(
      "ok",
    );
    const highlight = registry.get(QUOTE_HIGHLIGHT_NAME);
    expect(highlight?.ranges[0]?.toString()).toBe("Alpha The sun rises. and The sun rises.");
    expect(highlight?.ranges[0]?.startContainer).toBe(stream.querySelector("[data-quote-source]"));
    expect(timeline.returnPoint()).toBeNull();
  });

  it("scrolls an off-screen excerpt, records one return point, and preserves the draft", async () => {
    const { timeline } = await mount();
    rangeDocumentTop = 600;
    vi.mocked(article.getBoundingClientRect).mockReturnValue(rect(0, -50, 400, 300));
    stream.scrollTop = 700;

    await expect(timeline.locateQuote(savedQuote)).resolves.toBe("ok");

    expect(stream.scrollTop).toBe(440);
    expect(timeline.returnPoint()).toEqual({
      conversationId: "c1",
      atFoot: false,
      messageId: "m1",
      offset: -50,
    });
    expect(document.activeElement).toBe(input);
    expect(input.value).toBe("Keep my draft");
    expect(input.selectionStart).toBe(2);
    expect(input.selectionEnd).toBe(7);
    expect(registry.has(QUOTE_HIGHLIGHT_NAME)).toBe(true);

    await expect(timeline.returnToPlace()).resolves.toBe("returned");
    expect(timeline.returnPoint()).toBeNull();
    expect(registry.has(QUOTE_HIGHLIGHT_NAME)).toBe(false);
    expect(input.value).toBe("Keep my draft");
    expect(input.selectionStart).toBe(2);
    expect(input.selectionEnd).toBe(7);
  });

  it("rejects another Chat, another Bot, another User, and a Group before moving", async () => {
    const cases: Array<NonNullable<Parameters<typeof mount>[0]>> = [
      { message: botMessage({ chat: "other" }) },
      { message: botMessage({ author: { kind: "bot", id: "other" } }) },
      { message: botMessage({ author: { kind: "user", id: "u2" } }) },
      { chat: chat({ bot: "other" }) },
      { group: { id: "g1" } as Group },
    ];
    for (const options of cases) {
      const { timeline } = await mount(options);
      const before = stream.scrollTop;
      await expect(timeline.locateQuote(savedQuote)).resolves.toBe(
        options.group ? "stale" : "missing",
      );
      expect(stream.scrollTop).toBe(before);
      expect(timeline.returnPoint()).toBeNull();
      expect(registry.size).toBe(0);
      expect(document.activeElement).toBe(input);
    }
  });

  it("accepts the reader's own User Message in the same Chat", async () => {
    const { timeline } = await mount({
      message: botMessage({ author: { kind: "user", id: "u1" } }),
    });
    await expect(timeline.locateQuote(savedQuote)).resolves.toBe("ok");
    expect(registry.has(QUOTE_HIGHLIGHT_NAME)).toBe(true);
  });

  it("reports absent text inline, but still locates the source without the Highlight API", async () => {
    const { timeline } = await mount();
    const before = stream.scrollTop;

    await expect(
      timeline.locateQuote({ messageId: "m1", text: "Not in the message" }),
    ).resolves.toBe("missing");
    expect(timeline.readingNote()).toBe("chat.quote.missing");
    expect(registry.size).toBe(0);
    expect(stream.scrollTop).toBe(before);

    Reflect.deleteProperty(globalThis, "Highlight");
    await expect(timeline.locateQuote(savedQuote)).resolves.toBe("ok");
    expect(timeline.readingNote()).toBeNull();
    expect(stream.querySelector("[data-quote-source][data-located]")).not.toBeNull();
    expect(registry.size).toBe(0);
    expect(stream.scrollTop).toBe(before);
    expect(document.activeElement).toBe(input);
  });

  it("drops a pending locate when the Conversation changes", async () => {
    const { timeline, setConversation } = await mount();
    const before = stream.scrollTop;

    const pending = timeline.locateQuote(savedQuote);
    setConversation("c2");

    await expect(pending).resolves.toBe("stale");
    expect(stream.scrollTop).toBe(before);
    expect(timeline.readingNote()).toBeNull();
    expect(registry.size).toBe(0);
  });
});
