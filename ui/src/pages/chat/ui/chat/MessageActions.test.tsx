import { cleanup, fireEvent, render, screen, waitFor } from "@solidjs/testing-library";
import { createRoot, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Commands, RunSummary } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { createAudioPlaybackController } from "@/shared/lib/interaction";
import {
  currentSpeakId,
  type SpeakState,
  speakText,
  stopSpeak,
  stopVoiceSession,
} from "@/shared/voice";
import { domRect } from "@/test/readingLayout";
import {
  createMessageActionsController,
  GroupBylineActions,
  type GroupBylineFacts,
  GroupContinuedActions,
  groupBylineMenuItems,
  groupSheetMoreItems,
  groupSheetQuickItems,
  MessageActions,
} from "./messageActions";

vi.mock("@/shared/voice", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/shared/voice")>();
  return {
    ...actual,
    speakText: vi.fn(),
    stopSpeak: vi.fn(),
    stopVoiceSession: vi.fn(),
    currentSpeakId: vi.fn(() => null),
  };
});

class FakeClipboardItem {
  static calls: Array<Record<string, Blob>> = [];
  constructor(items: Record<string, Blob>) {
    FakeClipboardItem.calls.push(items);
  }
}

function clipboard(
  write: ReturnType<typeof vi.fn> = vi.fn(async () => {}),
  writeText: ReturnType<typeof vi.fn> = vi.fn(async () => {}),
) {
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { write, writeText },
  });
  return { write, writeText };
}

beforeEach(() => {
  setLocale("en-US");
  FakeClipboardItem.calls = [];
  vi.stubGlobal("ClipboardItem", FakeClipboardItem);
  wirePlayer();
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  Reflect.deleteProperty(navigator, "clipboard");
});

const source = "### Notes\n\n**bold** and `code`";

// The real player is a module-level singleton; these helpers stand in for it
// so the tests drive loading, playing, failure, and stop the way the player
// reports them.
let activeId: string | null = null;
let activeListener: ((state: SpeakState) => void) | undefined;

function wirePlayer() {
  activeId = null;
  activeListener = undefined;
  vi.mocked(speakText).mockReset();
  vi.mocked(stopSpeak).mockReset();
  vi.mocked(stopVoiceSession).mockReset();
  vi.mocked(currentSpeakId).mockReset();
  vi.mocked(currentSpeakId).mockImplementation(() => activeId);
  vi.mocked(speakText).mockImplementation((options) => {
    const previousId = activeId;
    const previousListener = activeListener;
    activeId = options.id;
    activeListener = options.onState;
    if (previousId !== null && previousListener) previousListener({ status: "stopped" });
    options.onState?.({ status: "loading" });
  });
  vi.mocked(stopSpeak).mockImplementation(() => {
    const listener = activeListener;
    activeId = null;
    activeListener = undefined;
    listener?.({ status: "stopped" });
  });
}

function emitSpeech(state: SpeakState) {
  const listener = activeListener;
  if (state.status === "ended" || state.status === "failed" || state.status === "stopped") {
    activeId = null;
    activeListener = undefined;
  }
  listener?.(state);
}

function voiceCommands(supported = true): Commands {
  return {
    supportsVoiceSpeech: () => supported,
    connectionRevision: () => 0,
  } as unknown as Commands;
}

async function choose(trigger: HTMLElement, name: string | RegExp) {
  flush(() => fireEvent.click(trigger));
  const item = await screen.findByRole("menuitem", { name });
  flush(() => fireEvent.click(item));
}

function menuButton(view: ReturnType<typeof render>, index = 0): HTMLButtonElement {
  return view.getAllByRole("button", { name: "Message actions" })[index] as HTMLButtonElement;
}

describe("MessageActions smart copy", () => {
  it("copies rich HTML and clean plain text from the single main button", async () => {
    const { write, writeText } = clipboard();
    const view = render(() => <MessageActions compact={false} text={source} />);
    fireEvent.click(view.getByRole("button", { name: "Copy message" }));

    await waitFor(() => expect(write).toHaveBeenCalledTimes(1));
    expect(writeText).not.toHaveBeenCalled();
    const payload = FakeClipboardItem.calls[0];
    const html = await payload?.["text/html"]?.text();
    const plain = await payload?.["text/plain"]?.text();
    expect(html).toContain("<h3>Notes</h3>");
    expect(html).toContain("<strong>bold</strong>");
    expect(html).toContain("<code>code</code>");
    expect(plain).toContain("Notes");
    expect(plain).toContain("bold and code");
    expect(plain).not.toContain("###");
    expect(plain).not.toContain("**");
    expect(plain).not.toContain("`");
    await waitFor(() =>
      expect(view.container.querySelector("[data-state]")?.getAttribute("data-state")).toBe(
        "copied",
      ),
    );
  });

  it("keeps the Markdown source in the side menu", async () => {
    const { writeText } = clipboard();
    const view = render(() => <MessageActions compact={false} text={source} />);
    flush(() => fireEvent.click(view.getByRole("button", { name: "Message actions" })));
    const item = await screen.findByRole("menuitem", { name: "Copy Markdown" });
    flush(() => fireEvent.click(item));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith(source));
  });

  it("keeps the whole-message quote item in the side menu only when offered", async () => {
    const onQuote = vi.fn();
    const view = render(() => <MessageActions compact={false} text={source} onQuote={onQuote} />);
    flush(() => fireEvent.click(view.getByRole("button", { name: "Message actions" })));
    const item = await screen.findByRole("menuitem", { name: "Quote message" });
    flush(() => fireEvent.click(item));
    expect(onQuote).toHaveBeenCalledTimes(1);
    view.unmount();

    const withoutQuote = render(() => <MessageActions compact={false} text={source} />);
    flush(() => fireEvent.click(withoutQuote.getByRole("button", { name: "Message actions" })));
    expect(await screen.findByRole("menuitem", { name: "Copy Markdown" })).toBeTruthy();
    expect(screen.queryByRole("menuitem", { name: "Quote message" })).toBeNull();
  });

  it("offers smart copy, Markdown source, and process in the compact menu", async () => {
    const { write, writeText } = clipboard();
    const summary = {
      run: "r1",
      action_count: 2,
    } as Parameters<typeof MessageActions>[0]["summary"];
    const view = render(() => <MessageActions compact={true} text={source} summary={summary} />);
    flush(() => fireEvent.click(view.getByRole("button", { name: "Message actions" })));
    const copy = await screen.findByRole("menuitem", { name: "Copy message" });
    expect(screen.getByRole("menuitem", { name: "Copy Markdown" })).toBeTruthy();
    expect(screen.getByRole("menuitem", { name: /View process/ })).toBeTruthy();
    flush(() => fireEvent.click(copy));
    await waitFor(() => expect(write).toHaveBeenCalledTimes(1));
    expect(writeText).not.toHaveBeenCalled();
  });

  it("shows the failed feedback and offers Retry without auto-dismissing", async () => {
    const write = vi
      .fn()
      .mockRejectedValueOnce(new Error("denied"))
      .mockResolvedValueOnce(undefined);
    clipboard(write, vi.fn().mockRejectedValueOnce(new Error("denied")));
    const view = render(() => <MessageActions compact={false} text={source} />);
    fireEvent.click(view.getByRole("button", { name: "Copy message" }));
    await waitFor(() =>
      expect(view.container.querySelector("[data-state]")?.getAttribute("data-state")).toBe(
        "failed",
      ),
    );
    expect(view.container.textContent).toContain("Copy failed");
    const retry = view.getByRole("button", { name: "Retry" });
    flush(() => fireEvent.click(retry));
    await waitFor(() =>
      expect(view.container.querySelector("[data-state]")?.getAttribute("data-state")).toBe(
        "copied",
      ),
    );
    expect(write).toHaveBeenCalledTimes(2);
    expect(view.container.querySelector('[role="alert"]')).toBeNull();
  });

  it("retries Copy Markdown with the exact Markdown source after a failure", async () => {
    const writeText = vi
      .fn<(text: string) => Promise<void>>()
      .mockRejectedValueOnce(new Error("denied"))
      .mockResolvedValue(undefined);
    const write = vi.fn(async () => {});
    clipboard(write, writeText);
    let actions!: ReturnType<typeof createMessageActionsController>;
    const dispose = createRoot((done) => {
      actions = createMessageActionsController({
        text: source,
        botId: "b1",
        botName: "Scout",
        messageId: "m1",
        commands: voiceCommands(),
        onQuote: () => {},
      });
      return done;
    });
    try {
      const view = render(() => (
        <MessageActions controller={actions} variant="dm" text={source} botId="b1" />
      ));
      const item = actions
        .sheetMoreItems(() => document.body)
        .find((entry) => entry.action === "copyMarkdown");
      expect(item).toBeTruthy();
      flush(() => item?.onSelect());
      await waitFor(() => expect(screen.getByRole("button", { name: "Retry" })).toBeTruthy());
      expect(view.container.querySelector(".chat__copy-failure")?.getAttribute("role")).toBe(
        "alert",
      );
      flush(() => fireEvent.click(screen.getByRole("button", { name: "Retry" })));
      await waitFor(() => expect(writeText).toHaveBeenCalledTimes(2));
      expect(writeText.mock.calls[1]?.[0]).toBe(source);
      expect(writeText.mock.calls[1]?.[0]).toContain("### Notes");
      expect(writeText.mock.calls[1]?.[0]).toContain("**bold**");
      expect(writeText.mock.calls[1]?.[0]).toContain("`code`");
      expect(write).not.toHaveBeenCalled();
      await waitFor(() => expect(view.container.querySelector('[role="alert"]')).toBeNull());
    } finally {
      dispose();
    }
  });

  it("retries Copy code with the exact code block, never the surrounding prose", async () => {
    const text = "Here is the explanation.\n\n```toml\n[cover.preview]\nwidth = 2400\n```";
    const code = "[cover.preview]\nwidth = 2400";
    const writeText = vi
      .fn<(text: string) => Promise<void>>()
      .mockRejectedValueOnce(new Error("denied"))
      .mockResolvedValue(undefined);
    const write = vi.fn(async () => {});
    clipboard(write, writeText);
    let actions!: ReturnType<typeof createMessageActionsController>;
    const dispose = createRoot((done) => {
      actions = createMessageActionsController({
        text,
        codeText: code,
        botId: "b1",
        botName: "Scout",
        messageId: "m1",
        commands: voiceCommands(),
        onQuote: () => {},
      });
      return done;
    });
    try {
      const view = render(() => (
        <MessageActions controller={actions} variant="dm" text={text} codeText={code} botId="b1" />
      ));
      const item = actions
        .sheetMoreItems(() => document.body)
        .find((entry) => entry.action === "copyCode");
      expect(item).toBeTruthy();
      flush(() => item?.onSelect());
      await waitFor(() => expect(screen.getByRole("button", { name: "Retry" })).toBeTruthy());
      flush(() => fireEvent.click(screen.getByRole("button", { name: "Retry" })));
      await waitFor(() => expect(writeText).toHaveBeenCalledTimes(2));
      expect(writeText.mock.calls[1]?.[0]).toBe(code);
      expect(writeText.mock.calls[1]?.[0]).not.toContain("explanation");
      expect(write).not.toHaveBeenCalled();
      await waitFor(() => expect(view.container.querySelector('[role="alert"]')).toBeNull());
    } finally {
      dispose();
    }
  });

  it("keeps Group Thread copy failure transient and out of the Thread toolbar row", async () => {
    const write = vi.fn().mockRejectedValueOnce(new Error("denied")).mockResolvedValue(undefined);
    clipboard(write, vi.fn().mockRejectedValueOnce(new Error("denied")));
    const view = render(() => <MessageActions variant="group" compact={false} text={source} />);
    fireEvent.click(view.getByRole("button", { name: "Copy message" }));
    await waitFor(() =>
      expect(view.container.querySelector(".chat__bot-actions")?.getAttribute("data-state")).toBe(
        "failed",
      ),
    );
    expect(view.container.querySelector(".chat__copy-failure")).toBeNull();
    expect(view.container.querySelector('[role="alert"]')).toBeNull();
  });

  it("gives copy success feedback only to the key that performed the copy", async () => {
    const { write, writeText } = clipboard();
    const view = render(() => <MessageActions compact={false} text={source} />);
    const copy = view.getByRole("button", { name: "Copy message" });
    fireEvent.click(copy);
    await waitFor(() => expect(copy.getAttribute("data-state")).toBe("copied"));
    const menuTrigger = view.getByRole("button", { name: "Message actions" });
    expect(menuTrigger.getAttribute("data-state")).toBeNull();
    expect(write).toHaveBeenCalledTimes(1);
    view.unmount();

    const menuView = render(() => <MessageActions compact={false} text={source} />);
    flush(() => fireEvent.click(menuButton(menuView)));
    const markdown = await screen.findByRole("menuitem", { name: "Copy Markdown" });
    flush(() => fireEvent.click(markdown));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith(source));
    const secondTrigger = menuButton(menuView);
    await waitFor(() => expect(secondTrigger.getAttribute("data-state")).toBe("copied"));
    expect(
      menuView.queryByRole("button", { name: "Copy message" })?.getAttribute("data-state"),
    ).toBeNull();
    menuView.unmount();

    const narrow = render(() => <MessageActions narrow text={source} />);
    flush(() => fireEvent.click(menuButton(narrow)));
    const copyItem = await screen.findByRole("menuitem", { name: "Copy message" });
    flush(() => fireEvent.click(copyItem));
    await waitFor(() => expect(menuButton(narrow).getAttribute("data-state")).toBe("copied"));
    expect(menuButton(narrow).querySelector('use[href*="#i-check"]')).toBeTruthy();
    expect(narrow.queryByRole("button", { name: "Copy message" })).toBeNull();
  });

  it("maps a context-menu copy onto the visible key and announces once", async () => {
    const { write, writeText } = clipboard();
    const makeActions = () => {
      let actions!: ReturnType<typeof createMessageActionsController>;
      const dispose = createRoot((done) => {
        actions = createMessageActionsController({
          text: source,
          botId: "b1",
          botName: "Scout",
          messageId: "m1",
          commands: voiceCommands(),
        });
        return done;
      });
      return { actions, dispose };
    };

    const wide = makeActions();
    try {
      const view = render(() => (
        <MessageActions controller={wide.actions} variant="dm" text={source} botId="b1" />
      ));
      const copy = view.getByRole("button", { name: "Copy message" });
      const menu = view.getByRole("button", { name: "Message actions" });
      copy.getBoundingClientRect = () => domRect(20, 28, 28);
      menu.getBoundingClientRect = () => domRect(20, 28, 28);
      flush(() => wide.actions.copyItem("context")?.onSelect());
      await waitFor(() => expect(copy.getAttribute("data-state")).toBe("copied"));
      expect(copy.querySelector('use[href*="#i-check"]')).toBeTruthy();
      expect(menu.getAttribute("data-state")).toBeNull();
      expect(write).toHaveBeenCalledTimes(1);
      expect(
        [...view.container.querySelectorAll('[role="status"]')]
          .map((node) => node.textContent?.trim())
          .filter(Boolean),
      ).toEqual(["Message copied"]);
      view.unmount();
    } finally {
      wide.dispose();
    }

    const narrow = makeActions();
    try {
      const view = render(() => (
        <MessageActions controller={narrow.actions} variant="dm" narrow text={source} botId="b1" />
      ));
      const menu = view.getByRole("button", { name: "Message actions" });
      menu.getBoundingClientRect = () => domRect(20, 28, 28);
      flush(() => narrow.actions.copyItem("context")?.onSelect());
      await waitFor(() => expect(menu.getAttribute("data-state")).toBe("copied"));
      expect(menu.querySelector('use[href*="#i-check"]')).toBeTruthy();
      expect(view.queryByRole("button", { name: "Copy message" })).toBeNull();
      view.unmount();
    } finally {
      narrow.dispose();
    }

    // Copy Markdown from the context menu has no separate visible key; the
    // menu trigger carries its feedback and the live status stays singular.
    const markdown = makeActions();
    try {
      const view = render(() => (
        <MessageActions controller={markdown.actions} variant="dm" text={source} botId="b1" />
      ));
      const copy = view.getByRole("button", { name: "Copy message" });
      const menu = view.getByRole("button", { name: "Message actions" });
      menu.getBoundingClientRect = () => domRect(20, 28, 28);
      flush(() => markdown.actions.markdownItem("context")?.onSelect());
      await waitFor(() => expect(menu.getAttribute("data-state")).toBe("copied"));
      expect(menu.querySelector('use[href*="#i-check"]')).toBeTruthy();
      expect(copy.getAttribute("data-state")).toBeNull();
      expect(writeText).toHaveBeenCalledWith(source);
      expect(
        [...view.container.querySelectorAll('[role="status"]')]
          .map((node) => node.textContent?.trim())
          .filter(Boolean),
      ).toEqual(["Markdown copied"]);
      view.unmount();
    } finally {
      markdown.dispose();
    }
  });

  it("falls back to one quiet receipt when a context-menu copy key is off screen or absent", async () => {
    const { write, writeText } = clipboard();
    const receipts: string[] = [];
    const makeActions = (withReceipt = true) => {
      let actions!: ReturnType<typeof createMessageActionsController>;
      const dispose = createRoot((done) => {
        actions = createMessageActionsController({
          text: source,
          botId: "b1",
          botName: "Scout",
          messageId: "m1",
          commands: voiceCommands(),
          ...(withReceipt ? { onCopyReceipt: (kind) => receipts.push(kind) } : {}),
        });
        return done;
      });
      return { actions, dispose };
    };

    // A long answer's toolbar sits past the readable viewport: no invisible
    // key check, one visible receipt, and still the single live status line.
    const offscreen = makeActions();
    try {
      const view = render(() => (
        <MessageActions controller={offscreen.actions} variant="dm" text={source} botId="b1" />
      ));
      const copy = view.getByRole("button", { name: "Copy message" });
      const menu = view.getByRole("button", { name: "Message actions" });
      copy.getBoundingClientRect = () => domRect(900, 28, 28);
      menu.getBoundingClientRect = () => domRect(900, 28, 28);
      flush(() => offscreen.actions.copyItem("context")?.onSelect());
      await waitFor(() => expect(write).toHaveBeenCalledTimes(1));
      await waitFor(() => expect(receipts).toEqual(["copy"]));
      expect(copy.getAttribute("data-state")).toBeNull();
      expect(menu.getAttribute("data-state")).toBeNull();
      expect(copy.querySelector('use[href*="#i-check"]')).toBeNull();
      expect(
        [...view.container.querySelectorAll('[role="status"]')]
          .map((node) => node.textContent?.trim())
          .filter(Boolean),
      ).toEqual(["Message copied"]);
      view.unmount();
    } finally {
      offscreen.dispose();
    }

    // No desktop toolbar exists at <=900 or on a coarse-pointer Chat: a
    // context copy still leaves one visual receipt.
    const absent = makeActions();
    try {
      flush(() => absent.actions.markdownItem("context")?.onSelect());
      await waitFor(() => expect(writeText).toHaveBeenCalledTimes(1));
      await waitFor(() => expect(receipts).toEqual(["copy", "copyMarkdown"]));
    } finally {
      absent.dispose();
    }
  });

  it("reports Sheet copy successes through the receipt callback by kind", async () => {
    const { write, writeText } = clipboard();
    const receipts: string[] = [];
    let actions!: ReturnType<typeof createMessageActionsController>;
    const dispose = createRoot((done) => {
      actions = createMessageActionsController({
        text: source,
        codeText: "const x = 1;",
        botId: "b1",
        botName: "Scout",
        messageId: "m1",
        commands: voiceCommands(),
        onCopyReceipt: (kind) => receipts.push(kind),
      });
      return done;
    });
    try {
      for (const [collection, action, expectedKind] of [
        ["quick", "copy", "copy"],
        ["more", "copyMarkdown", "copyMarkdown"],
        ["more", "copyCode", "copyCode"],
      ] as const) {
        const item =
          collection === "quick"
            ? actions.sheetQuickItems().find((entry) => entry.action === action)
            : actions.sheetMoreItems(() => document.body).find((entry) => entry.action === action);
        expect(item).toBeTruthy();
        const beforeWrite = write.mock.calls.length;
        const beforeText = writeText.mock.calls.length;
        flush(() => item?.onSelect());
        await waitFor(() =>
          expect(write.mock.calls.length + writeText.mock.calls.length).toBe(
            beforeWrite + beforeText + 1,
          ),
        );
        await waitFor(() => expect(receipts[receipts.length - 1]).toBe(expectedKind));
      }
      expect(receipts).toEqual(["copy", "copyMarkdown", "copyCode"]);
    } finally {
      dispose();
    }
  });
});

describe("MessageActions desktop and sheet item sets", () => {
  it("offers wide and narrow desktop controls without duplicate focus targets", async () => {
    const onQuote = vi.fn();
    const onOpenRun = vi.fn();
    const summary = { run: "r1", action_count: 2 } as RunSummary;
    const view = render(() => (
      <MessageActions
        text="Hello"
        botId="b1"
        messageId="m1"
        commands={voiceCommands()}
        onQuote={onQuote}
        summary={summary}
        onOpenRun={onOpenRun}
      />
    ));
    // The wide column shows Copy beside the menu; read-aloud and process live
    // inside the menu.
    expect(view.getAllByRole("button", { name: "Copy message" })).toHaveLength(1);
    expect(view.queryByRole("button", { name: "Read aloud" })).toBeNull();
    expect(view.queryByRole("button", { name: /View process/ })).toBeNull();
    flush(() => fireEvent.click(menuButton(view)));
    expect(
      screen
        .getAllByRole("menuitem")
        .map((item) => item.getAttribute("aria-label") || item.textContent),
    ).toEqual(["Read aloud", "Quote message", "Copy Markdown", "View process · 2 actions"]);
    expect(screen.queryByRole("menuitem", { name: "Copy message" })).toBeNull();
    const process = screen.getByRole("menuitem", { name: "View process · 2 actions" });
    expect(process.getAttribute("aria-haspopup")).toBe("dialog");
    view.unmount();

    const narrow = render(() => (
      <MessageActions
        narrow
        text="Hello"
        botId="b1"
        messageId="m1"
        commands={voiceCommands()}
        onQuote={onQuote}
        summary={summary}
        onOpenRun={onOpenRun}
      />
    ));
    // Narrow columns keep only the menu trigger; Copy moves to the front of
    // its menu.
    expect(narrow.queryByRole("button", { name: "Copy message" })).toBeNull();
    expect(menuButton(narrow)).toBeTruthy();
    flush(() => fireEvent.click(menuButton(narrow)));
    expect(
      screen
        .getAllByRole("menuitem")
        .map((item) => item.getAttribute("aria-label") || item.textContent),
    ).toEqual([
      "Copy message",
      "Read aloud",
      "Quote message",
      "Copy Markdown",
      "View process · 2 actions",
    ]);
  });

  it("builds sheet quick and secondary sets from the same permissions", () => {
    let actions!: ReturnType<typeof createMessageActionsController>;
    let own!: ReturnType<typeof createMessageActionsController>;
    let bare!: ReturnType<typeof createMessageActionsController>;
    const dispose = createRoot((dispose) => {
      actions = createMessageActionsController({
        text: "### Notes\n\n```ts\nconst x = 1;\n```",
        codeText: "const x = 1;",
        botId: "b1",
        botName: "Scout",
        messageId: "m1",
        commands: voiceCommands(),
        onQuote: () => {},
        summary: { run: "r1", action_count: 2 } as RunSummary,
        onOpenRun: () => {},
      });
      own = createMessageActionsController({
        text: "Hello",
        messageId: "m2",
        commands: voiceCommands(),
        onQuote: () => {},
        onOpenRun: () => {},
      });
      bare = createMessageActionsController({ text: "" });
      return dispose;
    });
    try {
      expect(actions.sheetQuickItems().map((item) => item.label)).toEqual([
        "Copy",
        "Quote",
        "Read aloud",
      ]);
      // Read-aloud inside the sheet uses its compact stop label while playing.
      const trigger = document.createElement("button");
      flush(() => actions.toggleSpeech());
      expect(actions.speechStatus()).toBe("loading");
      flush(() => emitSpeech({ status: "playing" }));
      expect(actions.sheetQuickItems().map((item) => item.label)).toEqual([
        "Copy",
        "Quote",
        "Stop",
      ]);
      expect(actions.sheetMoreItems(() => trigger).map((item) => item.label)).toEqual([
        "Copy code",
        "Copy Markdown",
        "View process · 2 actions",
      ]);
      expect(own.sheetQuickItems().map((item) => item.label)).toEqual(["Copy", "Quote"]);
      expect(own.sheetMoreItems(() => trigger)).toEqual([]);
      expect(bare.sheetQuickItems()).toEqual([]);
      expect(bare.sheetMoreItems(() => trigger)).toEqual([]);
    } finally {
      dispose();
    }
  });

  it("builds Group byline and Sheet sets from the same capabilities and permissions", () => {
    let actions!: ReturnType<typeof createMessageActionsController>;
    const dispose = createRoot((dispose) => {
      actions = createMessageActionsController({
        text: "Hello",
        botId: "b1",
        botName: "Scout",
        messageId: "m1",
        commands: voiceCommands(),
        summary: { run: "r1", action_count: 2 } as RunSummary,
        onOpenRun: () => {},
      });
      return dispose;
    });
    try {
      const reply = vi.fn();
      const promote = vi.fn();
      const bot = {
        author: "Scout",
        bot: true,
        root: true,
        hasTask: false,
        canPost: true,
        hideReply: false,
        reply,
        promote,
      };
      expect(
        groupBylineMenuItems(bot, actions, false, () => undefined).map((i) => i.label),
      ).toEqual(["Track as Task", "Copy Markdown", "View process · 2 actions"]);
      expect(groupBylineMenuItems(bot, actions, true, () => undefined).map((i) => i.label)).toEqual(
        [
          "Track as Task",
          "Copy message",
          "Copy Markdown",
          "Read aloud",
          "View process · 2 actions",
        ],
      );
      expect(groupSheetQuickItems(bot, actions).map((i) => i.label)).toEqual([
        "Reply",
        "Copy",
        "Read aloud",
      ]);
      expect(groupSheetMoreItems(bot, actions, () => undefined).map((i) => i.label)).toEqual([
        "Track as Task",
        "Copy Markdown",
        "View process · 2 actions",
      ]);

      const human = { ...bot, author: "Ada", bot: false };
      expect(groupBylineMenuItems(human, actions, false, () => undefined)).toEqual([]);
      expect(
        groupBylineMenuItems(human, actions, true, () => undefined).map((i) => i.label),
      ).toEqual(["Track as Task", "Copy message"]);
      expect(groupSheetQuickItems(human, actions).map((i) => i.label)).toEqual(["Reply", "Copy"]);
      expect(groupSheetMoreItems(human, actions, () => undefined).map((i) => i.label)).toEqual([
        "Track as Task",
      ]);

      const readOnly = { ...human, canPost: false };
      expect(groupSheetMoreItems(readOnly, actions, () => undefined)).toEqual([]);
      expect(
        groupBylineMenuItems(readOnly, actions, true, () => undefined).map((i) => i.label),
      ).toEqual(["Copy message"]);
    } finally {
      dispose();
    }
  });
});

describe("MessageActions read aloud", () => {
  it("shows loading and playback on a continuation without disabling its menu", () => {
    let actions!: ReturnType<typeof createMessageActionsController>;
    const onOpen = vi.fn();
    const view = render(() => {
      actions = createMessageActionsController({
        text: source,
        botId: "b1",
        messageId: "m2",
        commands: voiceCommands(),
      });
      return (
        <GroupContinuedActions controller={actions} label="Scout" open={false} onOpen={onOpen} />
      );
    });
    const trigger = view.getByRole("button", { name: "Scout" });
    flush(() => actions.toggleSpeech());
    expect(trigger.getAttribute("aria-busy")).toBe("true");
    expect(trigger.getAttribute("aria-label")).toContain("Loading audio");
    flush(() => emitSpeech({ status: "playing" }));
    expect(trigger.getAttribute("aria-label")).toContain("Stop reading");
    expect(trigger.getAttribute("aria-haspopup")).toBe("menu");
    flush(() => fireEvent.click(trigger));
    expect(onOpen).toHaveBeenCalledWith(trigger);
    flush(() => emitSpeech({ status: "ended" }));
    expect(trigger.getAttribute("aria-label")).toBe("Scout");
  });

  it("keeps narrow byline Reply and More mounted and focused across speech states", () => {
    let actions!: ReturnType<typeof createMessageActionsController>;
    const dispose = createRoot((done) => {
      actions = createMessageActionsController({
        text: "Hello",
        botId: "b1",
        botName: "Scout",
        messageId: "m1",
        commands: voiceCommands(),
      });
      return done;
    });
    const facts: GroupBylineFacts = {
      author: "Scout",
      bot: true,
      root: true,
      hasTask: false,
      canPost: true,
      hideReply: false,
      reply: () => {},
      promote: () => {},
      narrow: true,
      hasText: true,
      menuOpen: false,
      onOpenMenu: () => {},
    };
    const view = render(() => (
      <GroupBylineActions
        controller={actions}
        facts={facts}
        items={groupBylineMenuItems(facts, actions, true, () => undefined)}
      />
    ));
    try {
      const reply = view.getByRole("button", { name: "Reply to Scout" });
      const more = view.getByRole("button", { name: /^Message actions/ });
      more.focus();
      expect(document.activeElement).toBe(more);

      flush(() => actions.toggleSpeech());
      expect(view.getByRole("button", { name: /^Message actions/ })).toBe(more);
      expect(view.getByRole("button", { name: "Reply to Scout" })).toBe(reply);
      expect(document.activeElement).toBe(more);

      flush(() => emitSpeech({ status: "playing" }));
      expect(view.getByRole("button", { name: /^Message actions/ })).toBe(more);
      expect(view.getByRole("button", { name: "Reply to Scout" })).toBe(reply);
      expect(document.activeElement).toBe(more);

      flush(() => actions.toggleSpeech());
      expect(view.getByRole("button", { name: /^Message actions/ })).toBe(more);
      expect(document.activeElement).toBe(more);
    } finally {
      view.unmount();
      dispose();
    }
  });

  it("offers read aloud only for a Bot message with text on a capable Space", async () => {
    const view = render(() => (
      <MessageActions
        compact={false}
        text="Hello"
        botId="b1"
        messageId="m1"
        commands={voiceCommands()}
      />
    ));
    expect(view.queryByRole("button", { name: "Read aloud" })).toBeNull();
    flush(() => fireEvent.click(menuButton(view)));
    expect(await screen.findByRole("menuitem", { name: "Read aloud" })).toBeTruthy();
    view.unmount();

    const unsupported = render(() => (
      <MessageActions
        compact={false}
        text="Hello"
        botId="b1"
        messageId="m1"
        commands={voiceCommands(false)}
      />
    ));
    flush(() => fireEvent.click(menuButton(unsupported)));
    expect(await screen.findByRole("menuitem", { name: "Copy Markdown" })).toBeTruthy();
    expect(screen.queryByRole("menuitem", { name: "Read aloud" })).toBeNull();
    unsupported.unmount();

    const userMessage = render(() => (
      <MessageActions compact={false} text="Hello" messageId="m1" commands={voiceCommands()} />
    ));
    flush(() => fireEvent.click(menuButton(userMessage)));
    expect(await screen.findByRole("menuitem", { name: "Copy Markdown" })).toBeTruthy();
    expect(screen.queryByRole("menuitem", { name: "Read aloud" })).toBeNull();
    userMessage.unmount();

    const empty = render(() => (
      <MessageActions
        compact={false}
        text=""
        botId="b1"
        messageId="m1"
        commands={voiceCommands()}
      />
    ));
    expect(empty.queryByRole("button", { name: "Message actions" })).toBeNull();
  });

  it("loads, plays, stops, and returns to read aloud from the wide menu", async () => {
    const view = render(() => (
      <MessageActions
        compact={false}
        text="Hello"
        botId="b1"
        messageId="m1"
        commands={voiceCommands()}
      />
    ));
    await choose(menuButton(view), "Read aloud");

    expect(vi.mocked(stopVoiceSession)).toHaveBeenCalledTimes(1);
    expect(vi.mocked(stopVoiceSession).mock.invocationCallOrder[0]).toBeLessThan(
      vi.mocked(speakText).mock.invocationCallOrder[0] ?? 0,
    );
    expect(vi.mocked(speakText)).toHaveBeenCalledTimes(1);
    expect(vi.mocked(speakText).mock.calls[0]?.[0]).toMatchObject({
      id: "m1",
      text: "Hello",
      botId: "b1",
      messageId: "m1",
    });
    expect(
      view.container.querySelector("[data-speech-state]")?.getAttribute("data-speech-state"),
    ).toBe("loading");
    flush(() => fireEvent.click(menuButton(view)));
    expect(await screen.findByRole("menuitem", { name: "Loading audio…" })).toBeTruthy();

    flush(() => emitSpeech({ status: "playing" }));
    expect(
      view.container.querySelector("[data-speech-state]")?.getAttribute("data-speech-state"),
    ).toBe("playing");
    flush(() => fireEvent.click(screen.getByRole("menuitem", { name: "Stop reading" })));
    expect(vi.mocked(stopSpeak)).toHaveBeenCalledTimes(1);
    // Stopping a reading is not starting one, so no voice session is disturbed.
    expect(vi.mocked(stopVoiceSession)).toHaveBeenCalledTimes(1);
    expect(
      view.container.querySelector("[data-speech-state]")?.getAttribute("data-speech-state"),
    ).toBe("idle");
  });

  it("stops the previous message when another one starts reading", async () => {
    const view = render(() => (
      <>
        <MessageActions
          compact={false}
          text="First"
          botId="b1"
          messageId="m1"
          commands={voiceCommands()}
        />
        <MessageActions
          compact={false}
          text="Second"
          botId="b1"
          messageId="m2"
          commands={voiceCommands()}
        />
      </>
    ));
    const tools = () => view.container.querySelectorAll<HTMLElement>("[data-speech-state]");
    expect(tools()).toHaveLength(2);

    await choose(menuButton(view, 0), "Read aloud");
    flush(() => emitSpeech({ status: "playing" }));
    expect(tools()[0]?.getAttribute("data-speech-state")).toBe("playing");

    await choose(menuButton(view, 1), "Read aloud");
    expect(tools()[0]?.getAttribute("data-speech-state")).toBe("idle");
    expect(tools()[1]?.getAttribute("data-speech-state")).toBe("loading");
    flush(() => emitSpeech({ status: "playing" }));
    expect(tools()[1]?.getAttribute("data-speech-state")).toBe("playing");
    expect(vi.mocked(speakText)).toHaveBeenCalledTimes(2);

    await choose(menuButton(view, 1), "Stop reading");
    expect(vi.mocked(stopSpeak)).toHaveBeenCalledTimes(1);
  });

  it("shows a calmer failure message and offers Settings when no speech Model exists", async () => {
    const onOpenModelsSettings = vi.fn();
    const view = render(() => (
      <MessageActions
        compact={false}
        text="Hello"
        botId="b1"
        messageId="m1"
        commands={voiceCommands()}
        onOpenModelsSettings={onOpenModelsSettings}
      />
    ));
    await choose(menuButton(view), "Read aloud");
    flush(() => emitSpeech({ status: "failed", failure: "no-model" }));
    expect(
      view.container.querySelector("[data-speech-state]")?.getAttribute("data-speech-state"),
    ).toBe("failed");

    const status = view.getByText(
      "No speech synthesis Model is connected yet. Add one in Settings → Models.",
    );
    expect(status.getAttribute("role")).toBe("status");
    flush(() => fireEvent.click(view.getByRole("button", { name: "Open model settings" })));
    expect(onOpenModelsSettings).toHaveBeenCalledTimes(1);

    // A retry starts a new visit and clears the old failure row's meaning.
    await choose(menuButton(view), "Read aloud");
    expect(vi.mocked(speakText)).toHaveBeenCalledTimes(2);
    flush(() => emitSpeech({ status: "failed", failure: "rate-limited" }));
    expect(view.getByText("The speech service is busy. Try again shortly.")).toBeTruthy();
    expect(view.queryByRole("button", { name: "Open model settings" })).toBeNull();
  });

  it("stops its own reading on cleanup and leaves another message's reading alone", async () => {
    const first = render(() => (
      <MessageActions
        compact={false}
        text="First"
        botId="b1"
        messageId="m1"
        commands={voiceCommands()}
      />
    ));
    const second = render(() => (
      <MessageActions
        compact={false}
        text="Second"
        botId="b1"
        messageId="m2"
        commands={voiceCommands()}
      />
    ));
    await choose(menuButton(first), "Read aloud");
    flush(() => emitSpeech({ status: "playing" }));
    second.unmount();
    expect(vi.mocked(stopSpeak)).not.toHaveBeenCalled();
    first.unmount();
    expect(vi.mocked(stopSpeak)).toHaveBeenCalledTimes(1);
  });

  it("offers read aloud in the narrow menu and hides it without the capability", async () => {
    const view = render(() => (
      <MessageActions
        compact={true}
        text="Hello"
        botId="b1"
        messageId="m1"
        commands={voiceCommands()}
      />
    ));
    await choose(menuButton(view), "Read aloud");
    expect(vi.mocked(speakText)).toHaveBeenCalledTimes(1);
    flush(() => emitSpeech({ status: "playing" }));
    await choose(menuButton(view), "Stop reading");
    expect(vi.mocked(stopSpeak)).toHaveBeenCalledTimes(1);
    view.unmount();

    const unsupported = render(() => (
      <MessageActions
        compact={true}
        text="Hello"
        botId="b1"
        messageId="m1"
        commands={voiceCommands(false)}
      />
    ));
    flush(() => fireEvent.click(menuButton(unsupported)));
    expect(await screen.findByRole("menuitem", { name: "Copy message" })).toBeTruthy();
    expect(screen.queryByRole("menuitem", { name: "Read aloud" })).toBeNull();
  });

  it("registers with the Chat playback registry and pauses on an off-screen pause", async () => {
    const playback = createAudioPlaybackController();
    const view = render(() => (
      <MessageActions
        compact={false}
        text="Hello"
        botId="b1"
        botName="Scout"
        messageId="m1"
        conversationId="c1"
        commands={voiceCommands()}
        playback={playback}
      />
    ));
    await waitFor(() => expect(playback.instances()).toHaveLength(1));
    const instance = playback.instances()[0]!;
    expect(instance.conversation()).toBe("c1");
    expect(instance.name()).toBe("Scout");
    expect(instance.element()).toBeTruthy();
    expect(instance.playing()).toBe(false);

    await choose(menuButton(view), "Read aloud");
    flush(() => emitSpeech({ status: "playing" }));
    expect(instance.playing()).toBe(true);

    flush(() => playback.pauseAll());
    expect(vi.mocked(stopSpeak)).toHaveBeenCalledTimes(1);
    expect(instance.playing()).toBe(false);
    flush(() => fireEvent.click(menuButton(view)));
    expect(await screen.findByRole("menuitem", { name: "Read aloud" })).toBeTruthy();
  });

  it("registers the stable playback element while the touch toolbar is absent and distinguishes loading", async () => {
    const playback = createAudioPlaybackController();
    const article = document.createElement("article");
    article.className = "chat__turn";
    document.body.append(article);
    const view = render(() => (
      <MessageActions
        compact={true}
        text="Hello"
        botId="b1"
        botName="Scout"
        messageId="m1"
        conversationId="c1"
        commands={voiceCommands()}
        playback={playback}
        playbackElement={() => article}
      />
    ));
    await waitFor(() => expect(playback.instances()).toHaveLength(1));
    expect(playback.instances()[0]?.element()).toBe(article);
    await choose(menuButton(view), "Read aloud");
    await waitFor(() => expect(playback.instances()[0]?.playing()).toBe(false));
    expect(menuButton(view).getAttribute("aria-busy")).toBe("true");
    expect(menuButton(view).querySelector('use[href*="#i-clock"]')).toBeTruthy();
    flush(() => emitSpeech({ status: "playing" }));
    await waitFor(() => expect(playback.instances()[0]?.playing()).toBe(true));
    expect(menuButton(view).getAttribute("aria-busy")).toBeNull();
    expect(menuButton(view).querySelector('use[href*="#i-more"]')).toBeTruthy();
    flush(() => playback.pauseAll());
    await waitFor(() => expect(playback.instances()[0]?.playing()).toBe(false));
    expect(vi.mocked(stopSpeak)).toHaveBeenCalled();
    article.remove();
  });
});
