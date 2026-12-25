// Reading a single Chat through the real app entry: locating an item's origin
// from the Library, returning to the reading place, and the top bar's pause
// for audio that kept playing out of view.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { FileSummary, Message } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { fileOf, pageOf, space } from "@/test/fakeSpace";
import {
  domRect,
  installStreamLayout,
  mockScrollIntoView,
  type StreamLayout,
} from "@/test/readingLayout";
import {
  desktop,
  element,
  mobile,
  openChat,
  openComputerPanel,
  renderApp,
  rosterRow,
  useView,
  type View,
} from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

beforeEach(() => {
  setLocale("en-US");
  vi.spyOn(HTMLMediaElement.prototype, "play").mockResolvedValue(undefined);
  vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(() => {});
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

useView();

function docFile(id: string, name: string): FileSummary {
  return fileOf({
    id,
    chat: "h1",
    name,
    media_type: "application/pdf",
    author: { kind: "bot", id: "b1" },
  });
}

function botDoc(id: string, seq: string, fileIds: string[], run: string, at: string): Message {
  return {
    id,
    chat: "h1",
    author: { kind: "bot", id: "b1" },
    acting: "u1",
    text: "",
    at,
    seq,
    run,
    file: fileIds[0] ?? null,
    files: fileIds,
  };
}

function textMessage(
  id: string,
  seq: string,
  text: string,
  at: string,
  overrides: Partial<Message> = {},
): Message {
  return {
    id,
    chat: "h1",
    author: { kind: "user", id: "u1" },
    acting: null,
    text,
    at,
    seq,
    run: null,
    file: null,
    ...overrides,
  };
}

async function openLibrary(view: View) {
  if (!view.container.querySelector(".computer")) {
    await openComputerPanel(view);
  }
  const tab = view.getByRole("tab", { name: "Library" });
  if (tab.getAttribute("aria-selected") !== "true") {
    flush(() => fireEvent.click(tab));
  }
}

describe("reading and returning in a single Chat", () => {
  it("locates the third document of a folded group from the Library and returns to the reading place", async () => {
    desktop();
    const names = [
      "西湖晨读 · 学生版.pdf",
      "西湖晨读 · 教师版.pdf",
      "西湖晨读 · 听力练习.pdf",
      "西湖晨读 · 写作自评表.pdf",
    ];
    const second = ["练习 · 一.pdf", "练习 · 二.pdf", "练习 · 三.pdf", "练习 · 四.pdf"];
    const files = [
      ...names.map((name, index) => docFile(`f${index + 1}`, name)),
      ...second.map((name, index) => docFile(`g${index + 1}`, name)),
    ];
    space.files.push(...files);
    space.messages.push(
      textMessage("m1", "1", "把讲义和配套材料都发给我。", "2026-01-01T00:00:00.000Z"),
      botDoc("m2", "2", ["f1", "f2", "f3", "f4"], "r1", "2026-01-01T00:01:00.000Z"),
      botDoc("m3", "3", ["g1", "g2", "g3", "g4"], "r2", "2026-01-01T00:02:00.000Z"),
    );
    const view = await openChat();
    await waitFor(() =>
      expect(view.container.querySelectorAll(".message-docs__head")).toHaveLength(2),
    );
    const stream = element<HTMLElement>(view, ".chat__stream");
    const layout: StreamLayout = {
      scrollTop: 300,
      scrollHeight: 1600,
      clientHeight: 400,
      tops: { m1: 320, m2: 520, m3: 1100 },
    };
    installStreamLayout(stream, layout);
    fireEvent.scroll(stream);
    const input = element<HTMLTextAreaElement>(view, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "草稿还在" } }));
    const heads = Array.from(
      view.container.querySelectorAll<HTMLButtonElement>(".message-docs__head"),
    );
    // The reader opens the second group themselves before locating anything.
    flush(() => fireEvent.click(heads[1]!, { detail: 1 }));
    await waitFor(() => expect(heads[1]!.getAttribute("aria-expanded")).toBe("true"));

    await openLibrary(view);
    const locate = await waitFor(() =>
      view.getByRole("button", { name: "Show 西湖晨读 · 听力练习.pdf in conversation" }),
    );
    expect(locate.getAttribute("data-library-locate")).toBe("file:f3");
    expect(locate.closest("a, button")).toBe(locate);
    expect(locate.closest("[data-library-file]")).toBeNull();
    const scrolled: Element[] = [];
    const restore = mockScrollIntoView((target) => {
      scrolled.push(target);
      layout.scrollTop = 900;
    });
    try {
      flush(() => fireEvent.click(locate));
      await waitFor(() => expect(view.container.querySelector(".computer")).toBeNull());
      await waitFor(() => {
        const row = view.container.querySelector<HTMLElement>(
          '[data-file="f3"][data-source-message="m2"]',
        );
        expect(row?.getAttribute("data-located")).toBe("true");
      });
      const row = element<HTMLElement>(view, '[data-file="f3"][data-source-message="m2"]');
      expect(row.hidden).toBe(false);
      expect(row.getAttribute("data-locate-highlight")).toBe("true");
      expect(row.contains(document.activeElement)).toBe(true);
      expect(heads[0]!.getAttribute("aria-expanded")).toBe("true");
      expect(scrolled.at(-1)).toBe(row);
      expect(
        element<HTMLButtonElement>(view, '[data-chat-return="previous"]').textContent,
      ).toContain("Back to where I was");

      // A second locate keeps the first return point.
      await openLibrary(view);
      const secondLocate = await waitFor(() =>
        view.getByRole("button", { name: "Show 西湖晨读 · 写作自评表.pdf in conversation" }),
      );
      flush(() => fireEvent.click(secondLocate));
      await waitFor(() => expect(view.container.querySelector(".computer")).toBeNull());
      await waitFor(() =>
        expect(
          element<HTMLElement>(view, '[data-file="f4"][data-source-message="m2"]').getAttribute(
            "data-located",
          ),
        ).toBe("true"),
      );

      // The layout reflows after locating; the original Message and offset
      // still place the reader, not the old absolute scrollTop.
      layout.tops.m1 = 360;
      flush(() =>
        fireEvent.click(element<HTMLButtonElement>(view, '[data-chat-return="previous"]')),
      );
      await waitFor(() => expect(layout.scrollTop).toBe(340));
      await waitFor(() =>
        expect(view.container.querySelector('[data-chat-return="previous"]')).toBeNull(),
      );
      await waitFor(() => expect(heads[0]!.getAttribute("aria-expanded")).toBe("false"));
      expect(heads[1]!.getAttribute("aria-expanded")).toBe("true");
      await waitFor(() => expect(row.hidden).toBe(true));
      expect(document.activeElement).toBe(element(view, 'article[data-message="m1"]'));
      expect(input.value).toBe("草稿还在");
    } finally {
      restore();
    }
  });

  it("locates a Page Card from the Library and returns to the foot when the reader was at the foot", async () => {
    desktop();
    space.pages = [
      pageOf({
        id: "pg1",
        chat: "h1",
        bot: "b1",
        title: "西湖晨读课件",
      }),
    ];
    space.messages.push(textMessage("m1", "1", "把课件发我。", "2026-01-01T00:00:00.000Z"), {
      ...textMessage("m2", "2", "", "2026-01-01T00:01:00.000Z"),
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      run: "r1",
      card: { kind: "page", input: { page: "pg1", version: 1 } },
    });
    const view = await openChat();
    const card = await waitFor(() =>
      element<HTMLButtonElement>(view, '.page-card[data-page="pg1"]'),
    );
    const stream = element<HTMLElement>(view, ".chat__stream");
    const layout: StreamLayout = {
      scrollTop: 900,
      scrollHeight: 900,
      clientHeight: 400,
      tops: { m1: 500, m2: 700 },
    };
    installStreamLayout(stream, layout);
    await openLibrary(view);
    const locate = await waitFor(() =>
      view.getByRole("button", { name: "Show 西湖晨读课件 in conversation" }),
    );
    expect(locate.getAttribute("data-library-locate")).toBe("page:pg1");
    const restore = mockScrollIntoView(() => {
      layout.scrollTop = 200;
    });
    try {
      flush(() => fireEvent.click(locate));
      await waitFor(() => expect(view.container.querySelector(".computer")).toBeNull());
      await waitFor(() => expect(card.getAttribute("data-located")).toBe("true"));
      expect(document.activeElement).toBe(card);
      expect(layout.scrollTop).toBe(200);
      flush(() =>
        fireEvent.click(element<HTMLButtonElement>(view, '[data-chat-return="previous"]')),
      );
      await waitFor(() => expect(layout.scrollTop).toBe(900));
      await waitFor(() => expect(view.container.querySelector("[data-chat-return]")).toBeNull());
      expect(document.activeElement?.matches("article[data-message]")).toBe(true);
    } finally {
      restore();
    }
  });

  it("closes a phone Library overlay through its own Back step and pushes no extra step", async () => {
    mobile();
    const files = [
      docFile("f1", "a.pdf"),
      docFile("f2", "b.pdf"),
      docFile("f3", "c.pdf"),
      docFile("f4", "d.pdf"),
    ];
    space.files.push(...files);
    space.messages.push(
      botDoc("m1", "1", ["f1", "f2", "f3", "f4"], "r1", "2026-01-01T00:01:00.000Z"),
    );
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(view.container.querySelector("form.composer")).toBeTruthy());
    await waitFor(() => expect(view.container.querySelector(".chat__loading")).toBeNull());
    flush();
    const restore = mockScrollIntoView(() => {});
    try {
      flush(() => fireEvent.click(element<HTMLButtonElement>(view, ".chat__name")));
      await waitFor(() => expect(history.state?.view).toBe("bot-overview"));
      const steps = history.length;
      const tab = await view.findByRole("tab", { name: "Library" });
      flush(() => fireEvent.click(tab));
      const locate = await waitFor(() =>
        element<HTMLButtonElement>(view, '[data-library-locate="file:f3"]'),
      );
      flush(() => fireEvent.click(locate));
      await waitFor(() => expect(view.container.querySelector(".computer")).toBeNull());
      expect(history.state?.view).toBe("chats");
      expect(history.length).toBe(steps);
      await waitFor(() =>
        expect(
          element<HTMLElement>(view, '[data-file="f3"][data-source-message="m1"]').getAttribute(
            "data-located",
          ),
        ).toBe("true"),
      );
      // One Back from the Chat reaches the roster: the locate added no step.
      history.back();
      await waitFor(() => expect(view.baseElement.querySelector(".app--detail")).toBeNull());
      expect(history.state?.chat ?? null).toBeNull();
    } finally {
      restore();
    }
  });

  it("shows one pause entry for audio playing off screen and hides it when the control returns", async () => {
    desktop();
    const audio = fileOf({
      id: "aud1",
      chat: "h1",
      name: "朗读.mp3",
      media_type: "audio/mpeg",
      author: { kind: "bot", id: "b1" },
    });
    space.files.push(audio);
    space.messages.push(textMessage("m1", "1", "听一下。", "2026-01-01T00:00:00.000Z"), {
      ...textMessage("m2", "2", "", "2026-01-01T00:01:00.000Z"),
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      run: "r1",
      files: ["aud1"],
      file: "aud1",
    });
    // jsdom has no layout, so the test answers what the playing player's own
    // observer would see against the stream.
    const observers: {
      root: Element | Document | null;
      elements: Set<Element>;
      callback: IntersectionObserverCallback;
    }[] = [];
    class TestIntersectionObserver implements IntersectionObserver {
      readonly root: Element | Document | null;
      readonly rootMargin = "0px";
      readonly scrollMargin = "0px";
      readonly thresholds = [0];
      readonly elements = new Set<Element>();
      constructor(
        readonly callback: IntersectionObserverCallback,
        options: IntersectionObserverInit = {},
      ) {
        this.root = options.root ?? null;
        observers.push(this);
      }
      observe(target: Element) {
        this.elements.add(target);
      }
      unobserve(target: Element) {
        this.elements.delete(target);
      }
      disconnect() {
        this.elements.clear();
      }
      takeRecords(): IntersectionObserverEntry[] {
        return [];
      }
    }
    vi.stubGlobal("IntersectionObserver", TestIntersectionObserver);
    const view = await openChat();
    const stream = element<HTMLElement>(view, ".chat__stream");
    const player = element<HTMLElement>(view, ".audio-player");
    const audioEl = element<HTMLAudioElement>(view, ".audio-player audio");
    const pause = vi.mocked(HTMLMediaElement.prototype.pause);
    pause.mockImplementation(() => {});
    pause.mockClear();

    fireEvent.play(audioEl);
    const observer = await waitFor(() => {
      const found = observers.find((entry) => entry.elements.has(player));
      expect(found).toBeTruthy();
      return found as (typeof observers)[number];
    });
    expect(observer.root).toBe(stream);
    const report = (isIntersecting: boolean) => {
      flush(() =>
        observer.callback(
          [
            {
              isIntersecting,
              intersectionRatio: isIntersecting ? 1 : 0,
              boundingClientRect: domRect(0, 40, 300),
              rootBounds: domRect(0, 400, 600),
              intersectionRect: domRect(0, isIntersecting ? 40 : 0, 300),
              target: player,
              time: 0,
            } as IntersectionObserverEntry,
          ],
          observer as unknown as IntersectionObserver,
        ),
      );
    };
    report(false);
    const button = await waitFor(() =>
      element<HTMLButtonElement>(view, "[data-audio-topbar-pause]"),
    );
    expect(button.closest(".chat__head")).toBeTruthy();
    expect(button.getAttribute("aria-label")).toBe("Pause 朗读.mp3");

    // Returning to the stream's view hides the entry without pausing.
    report(true);
    await waitFor(() =>
      expect(view.container.querySelector("[data-audio-topbar-pause]")).toBeNull(),
    );
    expect(pause).not.toHaveBeenCalled();

    // Leaving the view brings it back and the press pauses this instance.
    report(false);
    const shownAgain = await waitFor(() =>
      element<HTMLButtonElement>(view, "[data-audio-topbar-pause]"),
    );
    pause.mockClear();
    flush(() => fireEvent.click(shownAgain));
    await waitFor(() => expect(pause.mock.contexts).toContain(audioEl));
    fireEvent.pause(audioEl);
    await waitFor(() =>
      expect(view.container.querySelector("[data-audio-topbar-pause]")).toBeNull(),
    );
  });

  it("drops a pending locate when the reader switches to another Chat", async () => {
    desktop();
    space.chats = [space.chat, space.otherChat];
    space.messages.push(
      textMessage("m1", "1", "开始。", "2026-01-01T00:00:00.000Z"),
      botDoc("m2", "2", ["f1", "f2", "f3", "f4"], "r1", "2026-01-01T00:01:00.000Z"),
    );
    space.files.push(
      docFile("f1", "a.pdf"),
      docFile("f2", "b.pdf"),
      docFile("f3", "c.pdf"),
      docFile("f4", "d.pdf"),
    );
    space.otherMessages.push(
      textMessage("n1", "1", "另一个对话。", "2026-01-01T00:00:00.000Z", { chat: "h2" }),
    );
    const view = await openChat();
    const stream = element<HTMLElement>(view, ".chat__stream");
    const layout: StreamLayout = {
      scrollTop: 300,
      scrollHeight: 1200,
      clientHeight: 400,
      tops: { m1: 320, m2: 520 },
    };
    installStreamLayout(stream, layout);
    fireEvent.scroll(stream);
    await openLibrary(view);
    const locate = await waitFor(() =>
      element<HTMLButtonElement>(view, '[data-library-locate="file:f3"]'),
    );
    const restore = mockScrollIntoView(() => {
      layout.scrollTop = 700;
    });
    try {
      flush(() => fireEvent.click(locate));
      // Switch to the other Chat before the locate's deferred layout step runs.
      flush(() =>
        fireEvent.click(
          element<HTMLButtonElement>(view, ".roster__item:nth-of-type(2) .roster__row"),
        ),
      );
      await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Quill"));
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(view.container.querySelector("[data-located]")).toBeNull();
      expect(view.container.querySelector("[data-chat-return]")).toBeNull();
      expect(element<HTMLTextAreaElement>(view, ".composer__input").value).toBe("");
    } finally {
      restore();
    }
  });
});
