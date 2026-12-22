import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  VoiceSessionFailure,
  VoiceSessionLevel,
  VoiceSessionMode,
  VoiceSessionPhase,
  VoiceSessionWait,
} from "@/shared/audio";
import { setLocale } from "@/shared/i18n";
import VoiceDock from "./VoiceDock";

function fakeSession() {
  return {
    pressStart: vi.fn(),
    pressEnd: vi.fn(),
    setMode: vi.fn(),
    setMuted: vi.fn(),
    hangUp: vi.fn(),
  };
}

function mount(options: { mode?: VoiceSessionMode; phase?: VoiceSessionPhase } = {}) {
  const [phase, setPhase] = createSignal<VoiceSessionPhase>(options.phase ?? "listening");
  const [mode, setMode] = createSignal<VoiceSessionMode>(options.mode ?? "hands_free");
  const [muted, setMuted] = createSignal(false);
  const [waiting, setWaiting] = createSignal<VoiceSessionWait | null>(null);
  const [error, setError] = createSignal<VoiceSessionFailure | null>(null);
  const [level, setLevel] = createSignal<VoiceSessionLevel>({ rms: 0, peak: 0 });
  const session = fakeSession();
  const onExit = vi.fn();
  const onOpenModelsSettings = vi.fn();
  const onRetry = vi.fn();
  const view = render(() => (
    <VoiceDock
      session={session}
      phase={phase()}
      mode={mode()}
      muted={muted()}
      level={level()}
      waiting={waiting()}
      error={error()}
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
    setPhase: (value: VoiceSessionPhase) => flush(() => setPhase(value)),
    setMode: (value: VoiceSessionMode) => flush(() => setMode(value)),
    setMuted: (value: boolean) => flush(() => setMuted(value)),
    setWaiting: (value: VoiceSessionWait | null) => flush(() => setWaiting(value)),
    setError: (value: VoiceSessionFailure | null) => flush(() => setError(value)),
    setLevel: (value: VoiceSessionLevel) => flush(() => setLevel(value)),
  };
}

beforeEach(() => {
  setLocale("en-US");
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("VoiceDock", () => {
  it("names the five states and the connecting state", () => {
    const dock = mount();
    const status = () => dock.view.container.querySelector(".voice-dock__state")?.textContent;
    expect(status()).toBe("Listening");
    for (const [phase, text] of [
      ["thinking", "Thinking"],
      ["speaking", "Speaking"],
      ["working", "Working in background"],
      ["waiting", "Waiting for you"],
      ["connecting", "Connecting…"],
      ["listening", "Listening"],
      ["failed", "Voice conversation ended"],
    ] as const) {
      dock.setPhase(phase);
      expect(status()).toBe(text);
    }
  });

  it("switches mode, mutes, and holds to talk in push-to-talk mode", () => {
    const dock = mount();
    const modeButton = () =>
      dock.view.getByRole<HTMLButtonElement>("button", { name: /Switch to hold-to-talk/ });
    expect(modeButton().textContent).toContain("Hands-free");
    expect(dock.view.queryByRole("button", { name: "Hold to talk" })).toBeNull();

    fireEvent.click(modeButton());
    expect(dock.session.setMode).toHaveBeenCalledWith("push_to_talk");

    dock.setMode("push_to_talk");
    expect(
      dock.view.getByRole<HTMLButtonElement>("button", { name: /Switch to hands-free/ })
        .textContent,
    ).toContain("Hold to talk");
    const talk = dock.view.getByRole<HTMLButtonElement>("button", { name: "Hold to talk" });
    flush(() => fireEvent.pointerDown(talk));
    expect(dock.session.pressStart).toHaveBeenCalledTimes(1);
    expect(talk.getAttribute("aria-pressed")).toBe("true");
    expect(talk.getAttribute("aria-label")).toBe("Release to send");
    flush(() => fireEvent.pointerUp(talk));
    expect(dock.session.pressEnd).toHaveBeenCalledTimes(1);
    expect(talk.getAttribute("aria-pressed")).toBe("false");

    // Keyboard hold uses the same press and release pair.
    flush(() => fireEvent.keyDown(talk, { key: "Enter" }));
    expect(dock.session.pressStart).toHaveBeenCalledTimes(2);
    flush(() => fireEvent.keyUp(talk, { key: "Enter" }));
    expect(dock.session.pressEnd).toHaveBeenCalledTimes(2);

    // Mute toggles the device capture and disables the hold control.
    const mute = dock.view.getByRole<HTMLButtonElement>("button", { name: "Mute microphone" });
    fireEvent.click(mute);
    expect(dock.session.setMuted).toHaveBeenCalledWith(true);
    dock.setMuted(true);
    expect(
      dock.view.getByRole<HTMLButtonElement>("button", { name: "Unmute microphone" }),
    ).toBeTruthy();
    expect(talk.disabled).toBe(true);
    fireEvent.click(dock.view.getByRole("button", { name: "Unmute microphone" }));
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

  it("briefs an approval wait without offering any voice approval control", () => {
    const dock = mount();
    dock.setPhase("waiting");
    dock.setWaiting({ kind: "approval", summary: "Run the deployment script" });

    expect(dock.view.getByText("Run the deployment script")).toBeTruthy();
    expect(dock.view.getByText(/An approval is waiting on screen/)).toBeTruthy();
    // No button in the waiting brief, and none that could allow or decline it.
    const waiting = dock.view.container.querySelector(".voice-dock__waiting");
    expect(waiting).toBeTruthy();
    expect(within(waiting as HTMLElement).queryAllByRole("button")).toHaveLength(0);
    expect(
      dock.view.queryByRole("button", { name: /allow|approve|deny|decline|accept/i }),
    ).toBeNull();

    for (const [kind, pattern] of [
      ["credential", /A credential is waiting on the card on screen/],
      ["takeover", /Control is waiting on screen/],
    ] as const) {
      dock.setWaiting({ kind, summary: "On screen" });
      expect(dock.view.getByText(pattern)).toBeTruthy();
    }

    dock.setWaiting({ kind: "question", summary: "Which file should I open?" });
    expect(dock.view.getByText(/answer aloud/i)).toBeTruthy();
    expect(
      within(
        dock.view.container.querySelector(".voice-dock__waiting") as HTMLElement,
      ).queryAllByRole("button"),
    ).toHaveLength(0);

    dock.setWaiting(null);
    expect(dock.view.container.querySelector(".voice-dock__waiting")).toBeNull();
  });

  it("explains a missing model with the model settings shortcut", () => {
    const dock = mount();
    dock.setPhase("failed");
    dock.setError({ kind: "no-model", recoverable: false });
    const alert = dock.view.getByRole("alert");
    expect(alert.textContent).toContain(
      "No speech-to-text Model is connected yet. Add one in Settings → Models.",
    );
    expect(dock.view.queryByRole("button", { name: "Try again" })).toBeNull();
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
    expect(dock.view.container.querySelector(".voice-dock__state")?.textContent).toBe("Listening");
    expect(dock.view.container.querySelector(".voice-dock__failure")?.getAttribute("role")).toBe(
      "status",
    );
    expect(dock.view.container.textContent).toContain("No speech was picked up.");
  });

  it("moves the level meter with the capture level", () => {
    const dock = mount();
    const bar = () =>
      dock.view.container.querySelector<HTMLElement>(".voice-dock__bar")?.style.height ?? "";
    const quiet = bar();
    dock.setLevel({ rms: 0.5, peak: 0.8 });
    expect(bar()).not.toBe(quiet);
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
});
