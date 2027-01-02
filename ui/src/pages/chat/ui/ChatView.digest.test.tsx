import { fireEvent, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { BoardTaskOutcome } from "@/shared/api";
import type { AttentionGroups } from "@/shared/lib/domain";
import { installStreamLayout, type StreamLayout } from "@/test/readingLayout";
import type { DigestCardView } from "../model/surface";
import { element, message, useChatViewHooks, view } from "./ChatView.testkit";

useChatViewHooks();

function outcome(overrides: Partial<BoardTaskOutcome> = {}): BoardTaskOutcome {
  return {
    board: "bd1",
    board_name: "Launch Board",
    task: "t1",
    thread: "th1",
    title: "Task",
    state: "completed",
    result_hint: "Done",
    files: [],
    pages: [],
    at: "2026-01-01T09:00:00.000Z",
    seq: "1",
    ...overrides,
  };
}

function digest(overrides: Partial<DigestCardView> = {}): DigestCardView {
  const attention: AttentionGroups = {
    waiting: [],
    summons: [],
    taskRequests: [],
    retryable: [],
    progress: [],
    done: [
      outcome({ task: "t1", title: "First", seq: "1" }),
      outcome({ task: "t2", title: "Second", seq: "2" }),
      outcome({ task: "t3", title: "Third", seq: "3" }),
    ],
    counts: { waiting: 0, retryable: 0, progress: 0, done: 3 },
  };
  return {
    fingerprint: "fp-1",
    summary: "Summary.",
    source: "fallback",
    waiting: 0,
    unreadOutcomes: 3,
    backlog: 3,
    collapsed: false,
    trigger: "away",
    computerUpdates: [],
    attention,
    waitingRequests: 0,
    waitingPreviews: [],
    ...overrides,
  };
}

function installResizeObserver() {
  const observers: Array<{ target: Element; callback: ResizeObserverCallback }> = [];
  class FakeResizeObserver {
    constructor(private callback: ResizeObserverCallback) {}
    observe(target: Element) {
      observers.push({ target, callback: this.callback });
    }
    unobserve() {}
    disconnect() {}
  }
  vi.stubGlobal("ResizeObserver", FakeResizeObserver);
  return observers;
}

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("ChatView digest follow", () => {
  it("follows a growing digest card at the foot and leaves a history reader alone", async () => {
    const observers = installResizeObserver();
    const [card, setCard] = createSignal<DigestCardView | null>(null);
    const screen = view({
      messages: [
        message("m1", "user", "2026-01-01T00:00:00.000Z", "m1"),
        message("m2", "bot", "2026-01-01T00:01:00.000Z", "m2"),
      ],
      digest: card,
    });
    const stream = element<HTMLElement>(screen.container, "[data-chat-stream]");
    const layout: StreamLayout = {
      scrollTop: 0,
      scrollHeight: 1800,
      clientHeight: 500,
      tops: { m1: 100, m2: 700 },
    };
    installStreamLayout(stream, layout);
    await waitFor(() => expect(layout.scrollTop).toBe(1800));

    flush(() => setCard(digest()));
    await waitFor(() => expect(screen.container.querySelector("[data-digest-card]")).toBeTruthy());
    const cardEl = element<HTMLElement>(screen.container, "[data-digest-card]");
    await waitFor(() => expect(observers.some((entry) => entry.target === cardEl)).toBe(true));
    const observed = observers.find((entry) => entry.target === cardEl);
    if (!observed) throw new Error("digest card was not observed");
    await new Promise((resolve) => setTimeout(resolve, 0));

    // Expanding the completed group or reopening the card grows the stream.
    // A real browser clamps scrollTop to scrollHeight - clientHeight.
    layout.scrollTop = layout.scrollHeight - layout.clientHeight;
    layout.scrollHeight = 2100;
    flush(() => observed.callback([], observed as unknown as ResizeObserver));
    await waitFor(() => expect(layout.scrollTop).toBe(2100));

    // A reader scrolled into history keeps their place on the same growth.
    layout.scrollTop = 300;
    fireEvent.scroll(stream);
    layout.scrollHeight = 2400;
    flush(() => observed.callback([], observed as unknown as ResizeObserver));
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(layout.scrollTop).toBe(300);
  });

  it("does not join the foot when a hot mount has a digest and a focused Message", async () => {
    const observers = installResizeObserver();
    const [focusMessage, setFocusMessage] = createSignal<string | null>("m1");
    const onFocused = vi.fn(() => setFocusMessage(null));
    const screen = view({
      messages: [
        message("m1", "user", "2026-01-01T00:00:00.000Z", "m1"),
        message("m2", "bot", "2026-01-01T00:01:00.000Z", "m2"),
      ],
      digest: digest(),
      focusMessage,
      onFocused,
    });
    const stream = element<HTMLElement>(screen.container, "[data-chat-stream]");
    const layout: StreamLayout = {
      scrollTop: 0,
      scrollHeight: 1200,
      clientHeight: 500,
      tops: { m1: 300, m2: 900 },
    };
    installStreamLayout(stream, layout);
    await waitFor(() => expect(onFocused).toHaveBeenCalled());
    const landed = layout.scrollTop;
    expect(landed).toBeGreaterThan(0);
    expect(landed).toBeLessThan(1200);

    const cardEl = element<HTMLElement>(screen.container, "[data-digest-card]");
    await waitFor(() => expect(observers.some((entry) => entry.target === cardEl)).toBe(true));
    const observed = observers.find((entry) => entry.target === cardEl);
    if (!observed) throw new Error("digest card was not observed");
    layout.scrollHeight = 1500;
    flush(() => observed.callback([], observed as unknown as ResizeObserver));
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(layout.scrollTop).toBe(landed);
  });
});
