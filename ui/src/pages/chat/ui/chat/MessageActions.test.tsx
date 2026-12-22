import { cleanup, fireEvent, render, screen, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Commands } from "@/shared/api";
import {
  currentSpeakId,
  type SpeakState,
  speakText,
  stopSpeak,
  stopVoiceSession,
} from "@/shared/audio";
import { setLocale } from "@/shared/i18n";
import { createAudioPlaybackController } from "@/shared/lib/interaction";
import { MessageActions } from "./MessageTimeline";

vi.mock("@/shared/audio", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/shared/audio")>();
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

function clipboard(write = vi.fn(async () => {}), writeText = vi.fn(async () => {})) {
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

describe("MessageActions smart copy", () => {
  it("copies rich HTML and clean plain text from the single main button", async () => {
    const { write, writeText } = clipboard();
    const view = render(() => <MessageActions compact={false} text={source} />);
    fireEvent.click(view.container.querySelector<HTMLButtonElement>(".chat__copy")!);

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
      expect(view.container.querySelector(".chat__bot-actions")?.getAttribute("data-state")).toBe(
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

  it("shows the failed feedback when the clipboard refuses the copy", async () => {
    clipboard(
      vi.fn(async () => {
        throw new Error("denied");
      }),
      vi.fn(async () => {
        throw new Error("denied");
      }),
    );
    const view = render(() => <MessageActions compact={false} text={source} />);
    fireEvent.click(view.container.querySelector<HTMLButtonElement>(".chat__copy")!);
    await waitFor(() =>
      expect(view.container.querySelector(".chat__bot-actions")?.getAttribute("data-state")).toBe(
        "failed",
      ),
    );
    expect(view.container.textContent).toContain("Copy failed");
  });
});

describe("MessageActions read aloud", () => {
  function speakButton(view: ReturnType<typeof render>) {
    return view.container.querySelector<HTMLButtonElement>(".chat__speak");
  }

  it("offers read aloud only for a Bot message with text on a capable Space", () => {
    const view = render(() => (
      <MessageActions
        compact={false}
        text="Hello"
        botId="b1"
        messageId="m1"
        commands={voiceCommands()}
      />
    ));
    expect(view.getByRole("button", { name: "Read aloud" })).toBeTruthy();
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
    expect(speakButton(unsupported)).toBeNull();
    unsupported.unmount();

    const userMessage = render(() => (
      <MessageActions compact={false} text="Hello" messageId="m1" commands={voiceCommands()} />
    ));
    expect(speakButton(userMessage)).toBeNull();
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
    expect(speakButton(empty)).toBeNull();
  });

  it("loads, plays, stops, and returns to read aloud", () => {
    const view = render(() => (
      <MessageActions
        compact={false}
        text="Hello"
        botId="b1"
        messageId="m1"
        commands={voiceCommands()}
      />
    ));
    flush(() => fireEvent.click(speakButton(view)!));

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
    expect(view.getByRole("button", { name: "Loading audio…" })).toBeTruthy();
    expect(speakButton(view)?.disabled).toBe(true);

    flush(() => emitSpeech({ status: "playing" }));
    expect(view.getByRole("button", { name: "Stop reading" })).toBeTruthy();
    expect(speakButton(view)?.disabled).toBe(false);

    flush(() => fireEvent.click(speakButton(view)!));
    expect(vi.mocked(stopSpeak)).toHaveBeenCalledTimes(1);
    // Stopping a reading is not starting one, so no voice session is disturbed.
    expect(vi.mocked(stopVoiceSession)).toHaveBeenCalledTimes(1);
    expect(view.getByRole("button", { name: "Read aloud" })).toBeTruthy();
  });

  it("stops the previous message when another one starts reading", () => {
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
    const buttons = () => view.container.querySelectorAll<HTMLButtonElement>(".chat__speak");
    expect(buttons()).toHaveLength(2);

    flush(() => fireEvent.click(buttons()[0]!));
    flush(() => emitSpeech({ status: "playing" }));
    expect(buttons()[0]?.getAttribute("aria-label")).toBe("Stop reading");

    flush(() => fireEvent.click(buttons()[1]!));
    expect(buttons()[0]?.getAttribute("aria-label")).toBe("Read aloud");
    expect(buttons()[1]?.getAttribute("aria-label")).toBe("Loading audio…");
    flush(() => emitSpeech({ status: "playing" }));
    expect(buttons()[1]?.getAttribute("aria-label")).toBe("Stop reading");
    expect(vi.mocked(speakText)).toHaveBeenCalledTimes(2);

    flush(() => fireEvent.click(buttons()[1]!));
    expect(vi.mocked(stopSpeak)).toHaveBeenCalledTimes(1);
  });

  it("shows a calmer failure message and offers Settings when no speech Model exists", () => {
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
    flush(() => fireEvent.click(speakButton(view)!));
    flush(() => emitSpeech({ status: "failed", failure: "no-model" }));

    const status = view.container.querySelector(".chat__speak-status");
    expect(status?.textContent).toContain(
      "No speech synthesis Model is connected yet. Add one in Settings → Models.",
    );
    expect(status?.querySelector('[role="status"]')).toBeTruthy();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Open model settings" })));
    expect(onOpenModelsSettings).toHaveBeenCalledTimes(1);

    // A retry starts a new visit and clears the old failure row's meaning.
    flush(() => fireEvent.click(speakButton(view)!));
    expect(vi.mocked(speakText)).toHaveBeenCalledTimes(2);
    flush(() => emitSpeech({ status: "failed", failure: "rate-limited" }));
    expect(view.container.querySelector(".chat__speak-status")?.textContent).toContain(
      "The speech service is busy. Try again shortly.",
    );
    expect(view.queryByRole("button", { name: "Open model settings" })).toBeNull();
  });

  it("stops its own reading on cleanup and leaves another message's reading alone", () => {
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
    flush(() => fireEvent.click(speakButton(first)!));
    flush(() => emitSpeech({ status: "playing" }));
    second.unmount();
    expect(vi.mocked(stopSpeak)).not.toHaveBeenCalled();
    first.unmount();
    expect(vi.mocked(stopSpeak)).toHaveBeenCalledTimes(1);
  });

  it("offers read aloud in the compact menu and hides it without the capability", async () => {
    const view = render(() => (
      <MessageActions
        compact={true}
        text="Hello"
        botId="b1"
        messageId="m1"
        commands={voiceCommands()}
      />
    ));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Message actions" })));
    const play = await screen.findByRole("menuitem", { name: "Read aloud" });
    flush(() => fireEvent.click(play));
    expect(vi.mocked(speakText)).toHaveBeenCalledTimes(1);
    flush(() => emitSpeech({ status: "playing" }));

    flush(() => fireEvent.click(view.getByRole("button", { name: "Message actions" })));
    const stop = await screen.findByRole("menuitem", { name: "Stop reading" });
    flush(() => fireEvent.click(stop));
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
    flush(() => fireEvent.click(unsupported.getByRole("button", { name: "Message actions" })));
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

    flush(() => fireEvent.click(speakButton(view)!));
    flush(() => emitSpeech({ status: "playing" }));
    expect(instance.playing()).toBe(true);

    flush(() => playback.pauseAll());
    expect(vi.mocked(stopSpeak)).toHaveBeenCalledTimes(1);
    expect(instance.playing()).toBe(false);
    expect(view.getByRole("button", { name: "Read aloud" })).toBeTruthy();
  });
});
