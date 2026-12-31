import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { VoiceSessionMode } from "@/shared/dictation";
import { setLocale, t } from "@/shared/i18n";
import type {
  VoiceSessionEngine,
  VoiceSessionFailure,
  VoiceSessionLevel,
  VoiceSessionPhase,
  VoiceSessionWait,
} from "@/shared/voice";
import VoiceDock from "./VoiceDock";

function fakeSession() {
  return {
    pressStart: vi.fn(),
    pressEnd: vi.fn(),
    setMode: vi.fn(),
    setMuted: vi.fn(),
    setInputDevice: vi.fn(),
    hangUp: vi.fn(),
    stopWork: vi.fn(),
    releaseScreenControl: vi.fn(),
  };
}

function mount(
  options: {
    mode?: VoiceSessionMode;
    phase?: VoiceSessionPhase;
    engine?: VoiceSessionEngine;
    botName?: string;
    canAnswerAloud?: boolean;
    transcript?: string | null;
    aecActive?: boolean;
    screenControlled?: boolean;
    screenOpen?: boolean;
    onOpenScreen?: () => void;
  } = {},
) {
  const [phase, setPhase] = createSignal<VoiceSessionPhase>(options.phase ?? "listening");
  const [mode, setMode] = createSignal<VoiceSessionMode>(options.mode ?? "hands_free");
  const [engine, setEngine] = createSignal<VoiceSessionEngine>(options.engine ?? "cascade");
  const [muted, setMuted] = createSignal(false);
  const [waiting, setWaiting] = createSignal<VoiceSessionWait | null>(null);
  const [error, setError] = createSignal<VoiceSessionFailure | null>(null);
  const [level, setLevel] = createSignal<VoiceSessionLevel>({ rms: 0, peak: 0 });
  const [transcript, setTranscript] = createSignal<string | null>(options.transcript ?? null);
  const [aecActive, setAecActive] = createSignal<boolean | undefined>(options.aecActive);
  const [screenControlled, setScreenControlled] = createSignal(options.screenControlled ?? false);
  const [screenOpen, setScreenOpen] = createSignal(options.screenOpen ?? false);
  const [waitInView, setWaitInView] = createSignal(false);
  const session = fakeSession();
  const onExit = vi.fn();
  const onOpenModelsSettings = vi.fn();
  const onRetry = vi.fn();
  const onJumpToWait = vi.fn();
  const view = render(() => (
    <VoiceDock
      session={session}
      botName={options.botName ?? "Scout"}
      phase={phase()}
      mode={mode()}
      engine={engine()}
      screenControlled={screenControlled()}
      screenOpen={screenOpen()}
      onOpenScreen={options.onOpenScreen}
      muted={muted()}
      level={level()}
      waiting={waiting()}
      error={error()}
      transcript={transcript()}
      aecActive={aecActive()}
      canAnswerAloud={options.canAnswerAloud}
      waitInView={() => waitInView()}
      canJumpToWait={() => true}
      onJumpToWait={onJumpToWait}
      onExit={onExit}
      onOpenModelsSettings={onOpenModelsSettings}
      onRetry={onRetry}
    />
  ));
  return {
    view,
    session,
    onExit,
    onOpenModelsSettings,
    onRetry,
    onJumpToWait,
    setPhase: (value: VoiceSessionPhase) => flush(() => setPhase(value)),
    setMode: (value: VoiceSessionMode) => flush(() => setMode(value)),
    setEngine: (value: VoiceSessionEngine) => flush(() => setEngine(value)),
    setScreenControlled: (value: boolean) => flush(() => setScreenControlled(value)),
    setScreenOpen: (value: boolean) => flush(() => setScreenOpen(value)),
    setMuted: (value: boolean) => flush(() => setMuted(value)),
    setWaiting: (value: VoiceSessionWait | null) => flush(() => setWaiting(value)),
    setError: (value: VoiceSessionFailure | null) => flush(() => setError(value)),
    setLevel: (value: VoiceSessionLevel) => flush(() => setLevel(value)),
    setTranscript: (value: string | null) => flush(() => setTranscript(value)),
    setAecActive: (value: boolean | undefined) => flush(() => setAecActive(value)),
    setWaitInView: (value: boolean) => flush(() => setWaitInView(value)),
  };
}

beforeEach(() => {
  setLocale("en-US");
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  localStorage.clear();
  Reflect.deleteProperty(navigator, "mediaDevices");
});

describe("VoiceDock", () => {
  it("names the Bot in every live state and adds the true send or interrupt hint", () => {
    const dock = mount();
    const state = () => dock.view.container.querySelector(".voice-dock__state")?.textContent;
    const hint = () => dock.view.container.querySelector(".voice-dock__hint")?.textContent ?? null;

    expect(state()).toBe("Scout is listening");
    expect(hint()).toBe("Sent when you finish speaking");

    for (const [phase, text, hintText] of [
      [
        "speaking",
        "Scout is speaking",
        "Speak to add to or redirect this task; use Stop to end it.",
      ],
      [
        "thinking",
        "Scout is thinking",
        "Speak to add to or redirect this task; use Stop to end it.",
      ],
      [
        "working",
        "Scout is working in the background",
        "Speak to add to or redirect this task; use Stop to end it.",
      ],
      ["connecting", "Connecting…", null],
      ["waiting", "Waiting for you", null],
      ["listening", "Scout is listening", "Sent when you finish speaking"],
      ["failed", "Voice conversation ended", null],
    ] as const) {
      dock.setPhase(phase);
      expect(state()).toBe(text);
      expect(hint()).toBe(hintText);
    }

    flush(() => setLocale("zh-CN"));
    dock.setPhase("listening");
    expect(state()).toBe("Scout 在听");
    expect(hint()).toBe("说完就会发送");
  });

  it("offers Stop while the Bot is thinking or working and sends stopWork", () => {
    const dock = mount({ phase: "thinking" });
    const stop = dock.view.getByRole("button", { name: "Stop" });
    fireEvent.click(stop);
    expect(dock.session.stopWork).toHaveBeenCalledTimes(1);
    expect(dock.session.hangUp).not.toHaveBeenCalled();

    dock.setPhase("working");
    fireEvent.click(dock.view.getByRole("button", { name: "Stop" }));
    expect(dock.session.stopWork).toHaveBeenCalledTimes(2);
    dock.setPhase("speaking");
    expect(dock.view.queryByRole("button", { name: "Stop" })).toBeNull();
    dock.setPhase("listening");
    expect(dock.view.queryByRole("button", { name: "Stop" })).toBeNull();
    dock.setPhase("failed");
    expect(dock.view.queryByRole("button", { name: "Stop" })).toBeNull();
  });

  it("shows a quiet live voice tag only while the native engine is active", () => {
    const dock = mount({ engine: "native" });
    expect(dock.view.getByText("Live voice")).toBeTruthy();
    expect(dock.view.container.textContent).not.toContain("gpt");
    expect(dock.view.container.textContent).not.toContain("native");

    dock.setPhase("speaking");
    expect(dock.view.getByText("Live voice")).toBeTruthy();
    dock.setEngine("cascade");
    expect(dock.view.queryByText("Live voice")).toBeNull();
    dock.setEngine("native");
    dock.setPhase("failed");
    expect(dock.view.queryByText("Live voice")).toBeNull();

    dock.setPhase("listening");
    flush(() => setLocale("zh-CN"));
    expect(dock.view.getByText("实时语音")).toBeTruthy();
  });

  it("maps realtime and delegation errors to calm messages", () => {
    const dock = mount();
    dock.setPhase("failed");
    for (const [kind, text] of [
      ["realtime-failed", "Live voice ran into a problem. The conversation can continue."],
      [
        "realtime-unavailable",
        "Live voice is unavailable right now. The conversation can continue.",
      ],
      ["voice-delegation-blocked", "Finish the pending request first, then try again."],
    ] as const) {
      dock.setError({ kind, recoverable: true });
      expect(dock.view.getByRole("alert").textContent).toContain(text);
    }
    flush(() => setLocale("zh-CN"));
    dock.setError({ kind: "voice-delegation-blocked", recoverable: true });
    expect(dock.view.getByRole("alert").textContent).toContain(
      "请先处理当前待处理事项，再试一次。",
    );
  });

  it("shows the controlled-Screen prompt with I'm done and Open screen while the mic stays live", () => {
    const onOpenScreen = vi.fn();
    const dock = mount({ screenControlled: true, screenOpen: false, onOpenScreen });
    const prompt = dock.view.getByText(
      "You are controlling the Screen. Say I'm done or select I'm done.",
    );
    expect(prompt.getAttribute("aria-live")).toBe("polite");
    // The prompt does not read as a wait or pause: the state and microphone
    // controls stay live, and a hold-to-talk press is still available.
    expect(dock.view.container.textContent).not.toContain("Voice input paused");
    expect(dock.view.container.textContent).not.toContain("Waiting for you");
    expect(dock.view.getByRole("status").textContent).toContain("Scout is listening");
    expect(
      dock.view.getByRole<HTMLButtonElement>("button", { name: "Mute microphone" }).disabled,
    ).toBe(false);
    dock.setMode("push_to_talk");
    expect(
      dock.view.getByRole<HTMLButtonElement>("button", { name: "Hold to talk" }).disabled,
    ).toBe(false);

    const done = dock.view.getByRole("button", { name: "I'm done" });
    const open = dock.view.getByRole("button", { name: "Open screen" });
    expect(done.getAttribute("aria-label")).toBe("I'm done");
    expect(open.getAttribute("aria-label")).toBe("Open screen");
    flush(() => fireEvent.click(done));
    expect(dock.session.releaseScreenControl).toHaveBeenCalledTimes(1);
    flush(() => fireEvent.click(open));
    expect(onOpenScreen).toHaveBeenCalledTimes(1);

    // An already-open Screen needs no Open screen action; I'm done remains.
    dock.setScreenOpen(true);
    expect(dock.view.queryByRole("button", { name: "Open screen" })).toBeNull();
    expect(dock.view.getByRole("button", { name: "I'm done" })).toBeTruthy();

    // Returning the Screen removes the prompt without touching the call.
    dock.setScreenControlled(false);
    expect(dock.view.queryByText(/You are controlling the Screen/)).toBeNull();
    expect(dock.view.queryByRole("button", { name: "I'm done" })).toBeNull();
  });

  it("keeps the controlled-Screen text and actions available at 320 and 390 widths", () => {
    const originalWidth = window.innerWidth;
    try {
      for (const width of [320, 390]) {
        Object.defineProperty(window, "innerWidth", { configurable: true, value: width });
        const dock = mount({ screenControlled: true, screenOpen: false, onOpenScreen: vi.fn() });
        expect(dock.view.getByText(/You are controlling the Screen/)).toBeTruthy();
        expect(dock.view.getByRole("button", { name: "I'm done" })).toBeTruthy();
        expect(dock.view.getByRole("button", { name: "Open screen" })).toBeTruthy();
        dock.view.unmount();
      }
    } finally {
      Object.defineProperty(window, "innerWidth", { configurable: true, value: originalWidth });
    }
  });

  it("renders the controlled-Screen prompt and buttons in Chinese", () => {
    const dock = mount({ screenControlled: true, screenOpen: false, onOpenScreen: vi.fn() });
    flush(() => setLocale("zh-CN"));
    expect(dock.view.getByText(t("chatActions.voiceDock.screenControlled"))).toBeTruthy();
    expect(dock.view.getByRole("button", { name: t("screen.done") })).toBeTruthy();
    expect(
      dock.view.getByRole("button", { name: t("chatActions.voiceDock.openScreen") }),
    ).toBeTruthy();
  });

  it("keeps the Screen-controlled error calm and localized", () => {
    const dock = mount();
    dock.setPhase("failed");
    dock.setError({ kind: "screen-controlled", recoverable: true });
    expect(dock.view.getByRole("alert").textContent).toContain(
      "You are controlling the Screen. Select I'm done to return it to the Bot.",
    );
    flush(() => setLocale("zh-CN"));
    expect(dock.view.getByRole("alert").textContent).toContain(
      "你正在控制屏幕，请先点按“我用完了”。",
    );
  });

  it("switches mode with a distinct hands-free control, mutes with a microphone, and holds to talk", () => {
    const dock = mount();
    const modeButton = () =>
      dock.view.getByRole<HTMLButtonElement>("button", { name: /Hands-free/ });
    expect(modeButton().textContent).toContain("Hands-free");
    expect(modeButton().getAttribute("aria-pressed")).toBe("true");
    expect(dock.view.queryByRole("button", { name: "Hold to talk" })).toBeNull();

    fireEvent.click(modeButton());
    expect(dock.session.setMode).toHaveBeenCalledWith("push_to_talk");

    dock.setMode("push_to_talk");
    const handsFree = dock.view.getByRole<HTMLButtonElement>("button", {
      name: "Switch to hands-free",
    });
    expect(handsFree.textContent).toContain("Hands-free");
    expect(handsFree.getAttribute("aria-pressed")).toBe("false");
    fireEvent.click(handsFree);
    expect(dock.session.setMode).toHaveBeenLastCalledWith("hands_free");

    // The hold control is the only one named Hold to talk, and pressing it
    // changes its own label to Release to send.
    const talk = dock.view.getByRole<HTMLButtonElement>("button", {
      name: "Hold to talk",
    });
    expect(dock.view.getByRole("button", { name: /Hold to talk/ })).toBe(talk);
    expect(dock.view.container.querySelector(".voice-dock__hint")?.textContent).toBe(
      "Hold to talk, release to send",
    );
    flush(() => fireEvent.pointerDown(talk));
    expect(dock.session.pressStart).toHaveBeenCalledTimes(1);
    expect(talk.getAttribute("aria-pressed")).toBe("true");
    expect(talk.getAttribute("aria-label")).toBe("Release to send");
    expect(dock.view.container.querySelector(".voice-dock__hint")?.textContent).toBe(
      "Release to send",
    );
    flush(() => fireEvent.pointerUp(talk));
    expect(dock.session.pressEnd).toHaveBeenCalledTimes(1);
    expect(talk.getAttribute("aria-pressed")).toBe("false");

    // Keyboard hold uses the same press and release pair.
    flush(() => fireEvent.keyDown(talk, { key: "Enter" }));
    expect(dock.session.pressStart).toHaveBeenCalledTimes(2);
    flush(() => fireEvent.keyUp(talk, { key: "Enter" }));
    expect(dock.session.pressEnd).toHaveBeenCalledTimes(2);

    // Mute toggles capture, shows the microphone-off icon (not a speaker),
    // and disables the hold control.
    const mute = dock.view.getByRole<HTMLButtonElement>("button", { name: "Mute microphone" });
    expect(mute.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-mic");
    fireEvent.click(mute);
    expect(dock.session.setMuted).toHaveBeenCalledWith(true);
    dock.setMuted(true);
    const unmute = dock.view.getByRole<HTMLButtonElement>("button", {
      name: "Unmute microphone",
    });
    expect(unmute.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-mic-off");
    expect(unmute.getAttribute("aria-pressed")).toBe("true");
    expect(talk.disabled).toBe(true);
    expect(dock.view.container.querySelector(".voice-dock__state")?.textContent).toBe("Muted");
    expect(dock.view.container.querySelector(".voice-dock__hint")?.textContent).toBe(
      "You can still hear replies",
    );
    fireEvent.click(unmute);
    expect(dock.session.setMuted).toHaveBeenLastCalledWith(false);
  });

  it("switches back to the keyboard with hang-up, and stops the session on unmount", () => {
    const keyboard = mount();
    fireEvent.click(keyboard.view.getByRole("button", { name: "Switch to keyboard" }));
    expect(keyboard.session.hangUp).toHaveBeenCalledTimes(1);
    expect(keyboard.onExit).toHaveBeenCalledWith("keyboard");

    const hangup = mount();
    fireEvent.click(hangup.view.getByRole("button", { name: "Hang up" }));
    expect(hangup.session.hangUp).toHaveBeenCalledTimes(1);
    expect(hangup.onExit).toHaveBeenCalledWith("hangup");

    const unmounted = mount();
    unmounted.view.unmount();
    expect(unmounted.session.hangUp).toHaveBeenCalledTimes(1);
  });

  it("pauses voice input for a card wait with only keyboard, hang-up, and an out-of-view jump", () => {
    const dock = mount();
    dock.setPhase("waiting");
    dock.setWaiting({ kind: "approval", summary: "Run the deployment script" });

    const state = () => dock.view.container.querySelector(".voice-dock__state")?.textContent;
    const hint = () => dock.view.container.querySelector(".voice-dock__hint")?.textContent;
    expect(state()).toBe("Voice input paused");
    expect(hint()).toBe("Approve or decline on the card");
    expect(
      dock.view.container.querySelector(".voice-dock__indicator use")?.getAttribute("href"),
    ).toBe("/sprite.svg#i-mic-off");
    expect(dock.view.container.textContent).not.toContain("Run the deployment script");
    // No decision control and no unused mode, hold, or mute control.
    expect(
      dock.view.queryByRole("button", { name: /allow|approve|deny|decline|accept/i }),
    ).toBeNull();
    expect(dock.view.container.querySelector(".voice-dock__mode")).toBeNull();
    expect(dock.view.container.querySelector(".voice-dock__mute")).toBeNull();
    expect(dock.view.queryByRole("button", { name: "Switch to keyboard" })).toBeTruthy();
    expect(dock.view.queryByRole("button", { name: "Hang up" })).toBeTruthy();

    // The jump appears only while the card's actions are out of view.
    expect(dock.view.queryByRole("button", { name: "View card" })).toBeTruthy();
    dock.setWaitInView(true);
    expect(dock.view.queryByRole("button", { name: "View card" })).toBeNull();
    dock.setWaitInView(false);
    fireEvent.click(dock.view.getByRole("button", { name: "View card" }));
    expect(dock.onJumpToWait).toHaveBeenCalledWith("approval");

    for (const [kind, text] of [
      ["credential", "Fill in the credential on the card"],
      ["control_request", "Take control on the card"],
    ] as const) {
      dock.setWaiting({ kind, summary: "On the card" });
      expect(hint()).toBe(text);
    }

    dock.setWaiting({ kind: "question", summary: "Which file should I open?" });
    expect(state()).toBe("Your turn");
    expect(hint()).toBe("Answer aloud, or choose on the card");
    expect(
      within(dock.view.container).queryAllByRole("button", { name: /allow|deny/i }),
    ).toHaveLength(0);
    fireEvent.click(dock.view.getByRole("button", { name: "View card" }));
    expect(dock.onJumpToWait).toHaveBeenLastCalledWith("question");

    dock.setWaiting(null);
    expect(dock.view.container.querySelector(".voice-dock__jump")).toBeNull();
  });

  it("keeps hold-to-talk for a sole question, guards multiple waits, and clears a hold on pause", () => {
    const held = mount({ mode: "push_to_talk", phase: "waiting" });
    held.setWaiting({ kind: "question", summary: "Which one?" });
    const talk = held.view.getByRole<HTMLButtonElement>("button", {
      name: "Hold to talk",
    });
    expect(talk.disabled).toBe(false);
    flush(() => fireEvent.keyDown(talk, { key: " " }));
    held.setMuted(true);
    expect(held.session.pressEnd).toHaveBeenCalledTimes(1);
    held.setMuted(false);
    expect(talk.getAttribute("aria-pressed")).toBe("false");

    const guarded = mount({ mode: "push_to_talk", phase: "waiting", canAnswerAloud: false });
    guarded.setWaiting({ kind: "question", summary: "Which one?" });
    expect(guarded.view.container.querySelector(".voice-dock__hint")?.textContent).toBe(
      "Only a sole question can be answered aloud. Use the card.",
    );
    expect(
      guarded.view.getByRole<HTMLButtonElement>("button", { name: "Hold to talk" }).disabled,
    ).toBe(true);

    // Pressing hold and then receiving a card wait ends the hold and releases
    // the button so it cannot stay pressed after the wait clears.
    const paused = mount({ mode: "push_to_talk" });
    const press = paused.view.getByRole<HTMLButtonElement>("button", {
      name: "Hold to talk",
    });
    flush(() => fireEvent.pointerDown(press));
    expect(paused.session.pressStart).toHaveBeenCalledTimes(1);
    paused.setPhase("waiting");
    paused.setWaiting({ kind: "approval", summary: "Approve the write" });
    expect(paused.session.pressEnd).toHaveBeenCalledTimes(1);
    expect(paused.view.container.querySelector(".voice-dock__talk")).toBeNull();
    paused.setWaiting(null);
    paused.setPhase("listening");
    const released = paused.view.getByRole<HTMLButtonElement>("button", {
      name: "Hold to talk",
    });
    expect(released.getAttribute("aria-pressed")).toBe("false");
  });

  it("does not invite a spoken answer while muted and keeps muted states truthful", () => {
    const dock = mount({ mode: "push_to_talk", phase: "waiting" });
    dock.setMuted(true);
    dock.setWaiting({ kind: "question", summary: "Which one?" });
    expect(dock.view.container.querySelector(".voice-dock__state")?.textContent).toBe("Your turn");
    expect(dock.view.container.querySelector(".voice-dock__hint")?.textContent).toBe(
      "Unmute to answer aloud, or choose on the card",
    );
    expect(
      dock.view.getByRole<HTMLButtonElement>("button", { name: "Hold to talk" }).disabled,
    ).toBe(true);

    dock.setWaiting(null);
    dock.setPhase("working");
    expect(dock.view.container.querySelector(".voice-dock__state")?.textContent).toBe("Muted");
    expect(dock.view.container.querySelector(".voice-dock__hint")?.textContent).toBe(
      "You can still hear replies",
    );
    dock.setPhase("speaking");
    expect(dock.view.container.querySelector(".voice-dock__state")?.textContent).toBe(
      "Scout is speaking",
    );
    expect(dock.view.container.querySelector(".voice-dock__hint")?.textContent).toBe(
      "You can still hear replies",
    );
  });

  it("explains a missing model with the model settings shortcut and points back to typing", () => {
    const dock = mount();
    dock.setPhase("failed");
    dock.setError({ kind: "no-model", recoverable: false });
    const alert = dock.view.getByRole("alert");
    expect(alert.textContent).toContain(
      "No speech-to-text Model is connected yet. Add one in Settings → Models.",
    );
    expect(dock.view.queryByRole("button", { name: "Try again" })).toBeNull();
    expect(dock.view.queryByRole("button", { name: "Switch to keyboard" })).toBeTruthy();
    expect(dock.view.queryByRole("button", { name: "Hang up" })).toBeTruthy();
    expect(dock.view.container.querySelector(".voice-dock__mode")).toBeNull();
    expect(dock.view.container.querySelector(".voice-dock__mute")).toBeNull();
    fireEvent.click(dock.view.getByRole("button", { name: "Open model settings" }));
    expect(dock.onOpenModelsSettings).toHaveBeenCalledTimes(1);

    dock.setError({ kind: "no-tts", recoverable: false });
    expect(dock.view.getByRole("alert").textContent).toContain(
      "No speech Model is connected yet. Add one in Settings → Models.",
    );
  });

  it("offers retry for connection and permission failures and names the browser limits", () => {
    const dock = mount();
    dock.setPhase("failed");
    dock.setError({ kind: "network", recoverable: true });
    expect(dock.view.getByRole("alert").textContent).toContain(
      "The voice conversation could not continue. Try again in a moment.",
    );
    fireEvent.click(dock.view.getByRole("button", { name: "Try again" }));
    expect(dock.onRetry).toHaveBeenCalledTimes(1);

    dock.setError({ kind: "permission", recoverable: false });
    expect(dock.view.getByRole("alert").textContent).toContain("The microphone is blocked.");
    fireEvent.click(dock.view.getByRole("button", { name: "Try again" }));
    expect(dock.onRetry).toHaveBeenCalledTimes(2);

    dock.setError({ kind: "unsupported", recoverable: false });
    expect(dock.view.getByRole("alert").textContent).toContain(
      "This browser or page cannot run a voice conversation.",
    );
    expect(dock.view.queryByRole("button", { name: "Try again" })).toBeNull();
    expect(dock.view.queryByRole("button", { name: "Open model settings" })).toBeNull();

    // A quiet, recoverable notice stays a status line while the session lives.
    dock.setPhase("listening");
    dock.setError({ kind: "no-speech", recoverable: true });
    expect(dock.view.container.querySelector(".voice-dock__state")?.textContent).toBe(
      "Scout is listening",
    );
    expect(dock.view.container.querySelector(".voice-dock__failure")?.getAttribute("role")).toBe(
      "status",
    );
    expect(dock.view.container.textContent).toContain("No speech was picked up.");
  });

  it("scales the waveform bars with the capture level without writing height", () => {
    const dock = mount();
    const bars = () =>
      Array.from(dock.view.container.querySelectorAll<HTMLElement>(".voice-dock__bar"));
    const transforms = () => bars().map((bar) => bar.style.transform);

    // Silence keeps the 20% floor the former 4px min-height gave every bar.
    const quiet = transforms();
    expect(quiet).toEqual([
      "scaleY(0.2)",
      "scaleY(0.2)",
      "scaleY(0.2)",
      "scaleY(0.2)",
      "scaleY(0.2)",
    ]);
    expect(bars().every((bar) => bar.style.height === "")).toBe(true);

    // A loud level grows each bar in proportion to its wave factor, the same
    // rendered height the old percentage `height` gave it.
    dock.setLevel({ rms: 0.5, peak: 0.8 });
    expect(transforms()).toEqual([
      "scaleY(0.63)",
      "scaleY(0.88)",
      "scaleY(1)",
      "scaleY(0.82)",
      "scaleY(0.59)",
    ]);
    expect(bars().every((bar) => bar.style.height === "")).toBe(true);

    // Quieter frames shrink back down rather than staying at the peak.
    dock.setLevel({ rms: 0.02, peak: 0.1 });
    expect(transforms()).not.toEqual(quiet);
  });

  it("shows the unfinished transcript as one quiet preview line and clears it", () => {
    const dock = mount();
    const paragraphs = () => dock.view.container.querySelectorAll("p");
    // The reserved slot is always there so appearing and clearing never move
    // the Dock or the Message stream.
    expect(dock.view.container.querySelector("[data-voice-preview-slot]")).not.toBeNull();
    expect(paragraphs()).toHaveLength(2);

    dock.setTranscript("remind me to");
    const preview = dock.view.getByText("remind me to");
    expect(preview.getAttribute("role")).toBeNull();
    expect(preview.getAttribute("aria-live")).toBe("off");
    expect(paragraphs()).toHaveLength(3);
    // The live status line keeps naming the state instead of repeating speech.
    expect(dock.view.getByText("Scout is listening")).toBeTruthy();

    dock.setTranscript("remind me to call Ada");
    expect(dock.view.getByText("remind me to call Ada")).toBeTruthy();
    expect(dock.view.queryByText("remind me to")).toBeNull();

    dock.setTranscript(null);
    expect(dock.view.queryByText("remind me to call Ada")).toBeNull();
    expect(paragraphs()).toHaveLength(2);
    dock.setTranscript("   ");
    expect(paragraphs()).toHaveLength(2);
  });

  it("suggests headphones or hold-to-talk when hands-free has no echo cancellation", () => {
    const dock = mount({ mode: "hands_free", aecActive: false });
    const aecHint = () => t("chatActions.voiceDock.aecUnavailable");
    expect(dock.view.getByText(aecHint())).toBeTruthy();

    // An unknown AEC result (not reported yet) never shows the echo advice.
    dock.setAecActive(undefined);
    expect(dock.view.queryByText(aecHint())).toBeNull();
    expect(dock.view.getByText(t("chatActions.voiceDock.listeningHint"))).toBeTruthy();

    dock.setAecActive(false);
    expect(dock.view.getByText(aecHint())).toBeTruthy();
    dock.setAecActive(true);
    expect(dock.view.queryByText(aecHint())).toBeNull();
    expect(dock.view.getByText(t("chatActions.voiceDock.listeningHint"))).toBeTruthy();
    dock.setAecActive(false);
    expect(dock.view.getByText(aecHint())).toBeTruthy();

    // Hold-to-talk no longer needs the echo advice.
    dock.setMode("push_to_talk");
    expect(dock.view.queryByText(aecHint())).toBeNull();
    expect(dock.view.getByText(t("chatActions.voiceDock.holdHint"))).toBeTruthy();
    dock.setMode("hands_free");

    // Waiting questions and approvals, speaking, working, and mute keep their
    // own higher-priority guidance.
    dock.setWaiting({ kind: "approval", summary: "Run the command" });
    dock.setPhase("waiting");
    expect(dock.view.queryByText(aecHint())).toBeNull();
    expect(dock.view.getByText(t("chatActions.voiceDock.waitingApproval"))).toBeTruthy();
    dock.setWaiting({ kind: "question", summary: "Which file?" });
    expect(dock.view.queryByText(aecHint())).toBeNull();
    expect(dock.view.getByText(t("chatActions.voiceDock.answerAloudHint"))).toBeTruthy();
    dock.setWaiting(null);
    expect(dock.view.queryByText(t("chatActions.voiceDock.answerAloudHint"))).toBeNull();

    for (const phase of ["speaking", "thinking", "working"] as const) {
      dock.setPhase(phase);
      expect(dock.view.queryByText(aecHint())).toBeNull();
      expect(dock.view.getByText(t("chatActions.voiceDock.interruptHint"))).toBeTruthy();
    }
    dock.setPhase("listening");
    expect(dock.view.getByText(aecHint())).toBeTruthy();
    dock.setMuted(true);
    expect(dock.view.queryByText(aecHint())).toBeNull();
    expect(dock.view.getByText(t("chatActions.voiceDock.mutedHint"))).toBeTruthy();
  });

  it("moves focus into the dock and hangs up on Escape", async () => {
    const dock = mount();
    const root = dock.view.container.querySelector<HTMLDivElement>(".voice-dock");
    expect(root).not.toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(root));

    fireEvent.keyDown(root as HTMLElement, { key: "Escape" });
    expect(dock.session.hangUp).toHaveBeenCalledTimes(1);
    expect(dock.onExit).toHaveBeenCalledWith("hangup");
  });

  it("focuses hold-to-talk when it is the primary action", async () => {
    const dock = mount({ mode: "push_to_talk", phase: "listening" });
    const talk = dock.view.getByRole<HTMLButtonElement>("button", { name: "Hold to talk" });
    await waitFor(() => expect(document.activeElement).toBe(talk));
  });

  it("offers the microphone menu only with multiple inputs and hot-switches the session", async () => {
    const enumerateDevices = vi.fn(async () => [
      {
        kind: "audioinput",
        deviceId: "mic-built-in",
        label: "MacBook Microphone",
        groupId: "",
        toJSON: () => ({}),
      },
      {
        kind: "audioinput",
        deviceId: "mic-usb",
        label: "USB Studio Mic",
        groupId: "",
        toJSON: () => ({}),
      },
    ]);
    Object.defineProperty(navigator, "mediaDevices", {
      configurable: true,
      value: { enumerateDevices, addEventListener: vi.fn(), removeEventListener: vi.fn() },
    });
    const dock = mount();
    const trigger = await dock.view.findByRole("button", {
      name: t("chatActions.voiceDock.microphone"),
    });
    expect(trigger.textContent).toBe("");
    fireEvent.click(trigger);
    const usb = await waitFor(() =>
      within(document.body).getByRole("menuitemradio", { name: "USB Studio Mic" }),
    );
    fireEvent.click(usb);
    expect(dock.session.setInputDevice).toHaveBeenCalledWith("mic-usb");
    await waitFor(() => expect(localStorage.getItem("neha.voice.mic")).toBe("mic-usb"));

    // The chosen device is checked when the menu reopens; default clears it.
    fireEvent.click(trigger);
    const checked = await waitFor(() =>
      within(document.body).getByRole("menuitemradio", { name: "USB Studio Mic" }),
    );
    expect(checked.getAttribute("aria-checked")).toBe("true");
    fireEvent.click(
      within(document.body).getByRole("menuitemradio", {
        name: t("chatActions.voiceDock.defaultMicrophone"),
      }),
    );
    expect(dock.session.setInputDevice).toHaveBeenLastCalledWith(null);
    await waitFor(() => expect(localStorage.getItem("neha.voice.mic")).toBeNull());
  });

  it("restores the previous microphone and preference when a live switch fails", async () => {
    localStorage.setItem("neha.voice.mic", "mic-built-in");
    const enumerateDevices = vi.fn(async () => [
      {
        kind: "audioinput",
        deviceId: "mic-built-in",
        label: "MacBook Microphone",
        groupId: "",
        toJSON: () => ({}),
      },
      {
        kind: "audioinput",
        deviceId: "mic-usb",
        label: "USB Studio Mic",
        groupId: "",
        toJSON: () => ({}),
      },
    ]);
    Object.defineProperty(navigator, "mediaDevices", {
      configurable: true,
      value: { enumerateDevices, addEventListener: vi.fn(), removeEventListener: vi.fn() },
    });
    const dock = mount();
    // Even if a failing session had already touched storage, the Dock puts the
    // previous choice back after the failure.
    dock.session.setInputDevice.mockImplementationOnce(async () => {
      localStorage.setItem("neha.voice.mic", "mic-usb");
      return { ok: false, deviceId: "mic-built-in" };
    });
    const trigger = await dock.view.findByRole("button", {
      name: t("chatActions.voiceDock.microphone"),
    });
    fireEvent.click(trigger);
    fireEvent.click(
      await waitFor(() =>
        within(document.body).getByRole("menuitemradio", { name: "USB Studio Mic" }),
      ),
    );
    await waitFor(() => expect(dock.session.setInputDevice).toHaveBeenCalledWith("mic-usb"));
    await Promise.resolve();
    expect(localStorage.getItem("neha.voice.mic")).toBe("mic-built-in");

    // The old device remains the checked one after a failure.
    fireEvent.click(trigger);
    expect(
      (
        await waitFor(() =>
          within(document.body).getByRole("menuitemradio", { name: "MacBook Microphone" }),
        )
      ).getAttribute("aria-checked"),
    ).toBe("true");
    expect(
      within(document.body)
        .getByRole("menuitemradio", { name: "USB Studio Mic" })
        .getAttribute("aria-checked"),
    ).toBe("false");

    // A rejected switch is treated the same way.
    dock.session.setInputDevice.mockRejectedValueOnce(new Error("switch failed"));
    fireEvent.click(
      within(document.body).getByRole("menuitemradio", {
        name: t("chatActions.voiceDock.defaultMicrophone"),
      }),
    );
    await waitFor(() => expect(dock.session.setInputDevice).toHaveBeenLastCalledWith(null));
    await Promise.resolve();
    expect(localStorage.getItem("neha.voice.mic")).toBe("mic-built-in");

    // If the session already fell back to another device (e.g., system default
    // after a mid-call unplug), a failed switch rolls back to result.deviceId
    // instead of the stale selectedMic.
    dock.session.setInputDevice.mockResolvedValueOnce({ ok: false, deviceId: null });
    fireEvent.click(trigger);
    fireEvent.click(
      await waitFor(() =>
        within(document.body).getByRole("menuitemradio", { name: "USB Studio Mic" }),
      ),
    );
    await waitFor(() => expect(dock.session.setInputDevice).toHaveBeenLastCalledWith("mic-usb"));
    await Promise.resolve();
    expect(localStorage.getItem("neha.voice.mic")).toBeNull();
    fireEvent.click(trigger);
    expect(
      (
        await waitFor(() =>
          within(document.body).getByRole("menuitemradio", {
            name: t("chatActions.voiceDock.defaultMicrophone"),
          }),
        )
      ).getAttribute("aria-checked"),
    ).toBe("true");
  });

  it("commits the actual device reported after a stale-device fallback", async () => {
    localStorage.setItem("neha.voice.mic", "mic-gone");
    const enumerateDevices = vi.fn(async () => [
      {
        kind: "audioinput",
        deviceId: "mic-built-in",
        label: "MacBook Microphone",
        groupId: "",
        toJSON: () => ({}),
      },
      {
        kind: "audioinput",
        deviceId: "mic-usb",
        label: "USB Studio Mic",
        groupId: "",
        toJSON: () => ({}),
      },
    ]);
    Object.defineProperty(navigator, "mediaDevices", {
      configurable: true,
      value: { enumerateDevices, addEventListener: vi.fn(), removeEventListener: vi.fn() },
    });
    const dock = mount();
    // The session could not open the requested USB device and fell back to
    // the system default; the Dock must commit default rather than USB.
    dock.session.setInputDevice.mockResolvedValueOnce({ ok: true, deviceId: null });
    const trigger = await dock.view.findByRole("button", {
      name: t("chatActions.voiceDock.microphone"),
    });
    fireEvent.click(trigger);
    fireEvent.click(
      await waitFor(() =>
        within(document.body).getByRole("menuitemradio", { name: "USB Studio Mic" }),
      ),
    );
    await waitFor(() => expect(localStorage.getItem("neha.voice.mic")).toBeNull());
    fireEvent.click(trigger);
    expect(
      (
        await waitFor(() =>
          within(document.body).getByRole("menuitemradio", {
            name: t("chatActions.voiceDock.defaultMicrophone"),
          }),
        )
      ).getAttribute("aria-checked"),
    ).toBe("true");
  });

  it("hides the microphone menu for one input or before microphone permission", async () => {
    const singleEnumerate = vi.fn(async () => [
      {
        kind: "audioinput",
        deviceId: "mic-built-in",
        label: "MacBook Microphone",
        groupId: "",
        toJSON: () => ({}),
      },
    ]);
    Object.defineProperty(navigator, "mediaDevices", {
      configurable: true,
      value: {
        enumerateDevices: singleEnumerate,
        addEventListener: vi.fn(),
        removeEventListener: vi.fn(),
      },
    });
    const single = mount();
    await waitFor(() => expect(singleEnumerate).toHaveBeenCalled());
    await Promise.resolve();
    expect(
      single.view.queryByRole("button", { name: t("chatActions.voiceDock.microphone") }),
    ).toBeNull();
    single.view.unmount();

    const unpermittedEnumerate = vi.fn(async () => [
      {
        kind: "audioinput",
        deviceId: "mic-a",
        label: "",
        groupId: "",
        toJSON: () => ({}),
      },
      {
        kind: "audioinput",
        deviceId: "mic-b",
        label: "",
        groupId: "",
        toJSON: () => ({}),
      },
    ]);
    Object.defineProperty(navigator, "mediaDevices", {
      configurable: true,
      value: {
        enumerateDevices: unpermittedEnumerate,
        addEventListener: vi.fn(),
        removeEventListener: vi.fn(),
      },
    });
    const beforePermission = mount();
    await waitFor(() => expect(unpermittedEnumerate).toHaveBeenCalled());
    await Promise.resolve();
    expect(
      beforePermission.view.queryByRole("button", { name: t("chatActions.voiceDock.microphone") }),
    ).toBeNull();
  });

  it("does not re-enumerate microphones across active turn phase transitions and drops stale results after closing", async () => {
    const twoMics = [
      {
        kind: "audioinput",
        deviceId: "mic-a",
        label: "Built-in Mic",
        groupId: "",
        toJSON: () => ({}),
      },
      {
        kind: "audioinput",
        deviceId: "mic-b",
        label: "USB Mic",
        groupId: "",
        toJSON: () => ({}),
      },
    ];
    const enumerateDevices = vi.fn(async () => twoMics);
    Object.defineProperty(navigator, "mediaDevices", {
      configurable: true,
      value: { enumerateDevices, addEventListener: vi.fn(), removeEventListener: vi.fn() },
    });

    const dock = mount({ phase: "connecting" });
    await waitFor(() => expect(enumerateDevices).toHaveBeenCalledTimes(1));
    enumerateDevices.mockClear();

    // Entering active conversation enumerates once; later turn phase changes do not.
    dock.setPhase("listening");
    await waitFor(() => expect(enumerateDevices).toHaveBeenCalledTimes(1));
    dock.setPhase("thinking");
    dock.setPhase("working");
    dock.setPhase("speaking");
    dock.setPhase("listening");
    await Promise.resolve();
    await Promise.resolve();
    expect(enumerateDevices).toHaveBeenCalledTimes(1);
    dock.view.unmount();

    // Closing while enumeration is still in flight cancels the stale promise so
    // it cannot overwrite microphone state even after re-entering listening.
    const deferred: { resolve?: (devices: typeof twoMics) => void } = {};
    const pendingEnumerate = vi
      .fn<() => Promise<typeof twoMics>>()
      .mockResolvedValueOnce([])
      .mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            deferred.resolve = resolve;
          }),
      )
      .mockResolvedValueOnce(twoMics.slice(0, 1));
    Object.defineProperty(navigator, "mediaDevices", {
      configurable: true,
      value: {
        enumerateDevices: pendingEnumerate,
        addEventListener: vi.fn(),
        removeEventListener: vi.fn(),
      },
    });
    const closing = mount({ phase: "connecting" });
    await waitFor(() => expect(pendingEnumerate).toHaveBeenCalledTimes(1));
    closing.setPhase("listening");
    await waitFor(() => expect(pendingEnumerate).toHaveBeenCalledTimes(2));
    closing.setPhase("closed");
    closing.setPhase("listening");
    await waitFor(() => expect(pendingEnumerate).toHaveBeenCalledTimes(3));
    deferred.resolve?.(twoMics);
    await Promise.resolve();
    await Promise.resolve();
    expect(
      closing.view.queryByRole("button", { name: t("chatActions.voiceDock.microphone") }),
    ).toBeNull();
  });
});
