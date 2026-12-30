import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { CompanionAction, CompanionBridge, CompanionState } from "@/shared/desktop";

const recorderState = vi.hoisted(() => ({
  createCalls: 0,
  cancelCalls: 0,
  stopCalls: 0,
  startError: null as Error | null,
  lastOnLevel: null as ((level: number) => void) | null,
  nextTake: {
    blob: new Blob(["opus-bytes"], { type: "audio/webm" }),
    durationMs: 1200,
    mimeType: "audio/webm",
    silent: false,
  },
}));

vi.mock("@/shared/dictation", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/shared/dictation")>();
  return {
    ...actual,
    openDictationAudioContext: () => null,
    closeDictationAudioContext: () => {},
    createDictationRecorder: (options: { onLevel?: (level: number) => void } | undefined) => {
      recorderState.createCalls += 1;
      recorderState.lastOnLevel = options?.onLevel ?? null;
      return {
        start: async () => {
          if (recorderState.startError !== null) throw recorderState.startError;
        },
        stop: async () => {
          recorderState.stopCalls += 1;
          return recorderState.nextTake;
        },
        cancel: async () => {
          recorderState.cancelCalls += 1;
        },
        dispose: () => {},
      };
    },
  };
});

import CompanionBar from "./CompanionBar";

function baseState(overrides: Partial<CompanionState> = {}): CompanionState {
  return {
    activeSpaceKey: "local",
    spaceLabel: "This computer",
    multiSpace: false,
    spaces: [{ key: "local", label: "This computer", active: true }],
    signedIn: true,
    bots: [{ id: "b1", name: "Grader", state: "idle", waiting: 0, primary: true, chatId: "c1" }],
    activeBotId: "b1",
    barVisible: true,
    reply: null,
    voice: {
      active: false,
      botId: null,
      phase: "idle",
      muted: false,
      canVoice: true,
      canDictate: true,
    },
    settings: {
      supported: true,
      enabled: true,
      orbVisible: true,
      shortcut: null,
      defaultShortcut: "Alt+Space",
      effectiveShortcut: "Alt+Space",
      shortcutRegistered: true,
      shortcutError: null,
    },
    platform: "darwin",
    locale: "en-US",
    ...overrides,
  };
}

afterEach(() => {
  vi.useRealTimers();
  cleanup();
  recorderState.createCalls = 0;
  recorderState.cancelCalls = 0;
  recorderState.stopCalls = 0;
  recorderState.startError = null;
  recorderState.lastOnLevel = null;
  recorderState.nextTake = {
    blob: new Blob(["opus-bytes"], { type: "audio/webm" }),
    durationMs: 1200,
    mimeType: "audio/webm",
    silent: false,
  };
  Reflect.deleteProperty(window, "nehaCompanion");
});

describe("CompanionBar in-bar dictation", () => {
  it("records in place alongside context chips, transcribes via IPC, inserts text, and cancels cleanly on hide", async () => {
    const actions: CompanionAction[] = [];
    const listeners = new Set<(state: CompanionState) => void>();
    const push = (next: CompanionState) => {
      for (const fn of listeners) fn(next);
    };

    const bridge: CompanionBridge = {
      getState: vi.fn(async () =>
        baseState({
          contexts: [
            {
              id: "ctx-1",
              appName: "Chrome",
              windowTitle: "Paper #12",
              role: "region",
              label: "Paper #12",
              url: null,
              textPreview: "",
              bounds: { x: 0, y: 0, width: 120, height: 90 },
              image: null,
            },
          ],
        }),
      ),
      onState: (cb) => {
        listeners.add(cb);
        return () => listeners.delete(cb);
      },
      act: vi.fn(async (action) => {
        actions.push(action);
        return { ok: true };
      }),
      getPreferences: async () => null,
      onPreferencesChanged: () => () => {},
      platform: "darwin",
    };
    window.nehaCompanion = bridge;

    const view = render(() => <CompanionBar />);
    await view.findByText("Chrome · Paper #12");
    const micBtn = view.getByRole("button", { name: "Voice input" });
    fireEvent.click(micBtn);
    const finishBtn = await view.findByRole("button", { name: "Finish voice input" });
    expect(actions).toContainEqual({ type: "setBarDictating", active: true });

    // Finish recording -> sends transcribeDictation -> receives transcript -> inserts into textbox.
    fireEvent.click(finishBtn);
    await waitFor(() => expect(actions.some((a) => a.type === "transcribeDictation")).toBe(true));
    const transcribe = actions.find((a) => a.type === "transcribeDictation") as Extract<
      CompanionAction,
      { type: "transcribeDictation" }
    >;

    // Retryable dictation error offers Retry and mints a fresh requestId.
    push(
      baseState({
        dictation: {
          requestId: transcribe.requestId,
          status: "error",
          text: "",
          error: "Upstream timeout",
          errorKind: "upstream",
          retryable: true,
        },
      }),
    );
    const retryBtn = await view.findByRole("button", { name: "Retry" });
    fireEvent.click(retryBtn);
    await waitFor(() =>
      expect(actions.filter((a) => a.type === "transcribeDictation")).toHaveLength(2),
    );
    const retried = actions.filter((a) => a.type === "transcribeDictation")[1] as Extract<
      CompanionAction,
      { type: "transcribeDictation" }
    >;
    expect(retried.requestId).not.toBe(transcribe.requestId);

    push(
      baseState({
        dictation: {
          requestId: retried.requestId,
          status: "done",
          text: "Deduct 2 points",
          error: null,
          errorKind: null,
          retryable: false,
        },
      }),
    );

    const input = view.getByRole("textbox") as HTMLTextAreaElement;
    await waitFor(() => expect(input.value).toBe("Deduct 2 points"));

    // Silent take reports calm warning without dispatching transcribeDictation.
    recorderState.nextTake = {
      blob: new Blob(["silence"], { type: "audio/webm" }),
      durationMs: 400,
      mimeType: "audio/webm",
      silent: true,
    };
    fireEvent.click(view.getByRole("button", { name: "Voice input" }));
    fireEvent.click(await view.findByRole("button", { name: "Finish voice input" }));
    expect(await view.findByText("No speech detected. Try again.")).toBeTruthy();
    expect(actions.filter((a) => a.type === "transcribeDictation")).toHaveLength(2);

    // no-model error surfaces Open Settings action.
    recorderState.nextTake = {
      blob: new Blob(["speech"], { type: "audio/webm" }),
      durationMs: 900,
      mimeType: "audio/webm",
      silent: false,
    };
    fireEvent.click(view.getByRole("button", { name: "Voice input" }));
    fireEvent.click(await view.findByRole("button", { name: "Finish voice input" }));
    await waitFor(() =>
      expect(actions.filter((a) => a.type === "transcribeDictation")).toHaveLength(3),
    );
    const third = actions.filter((a) => a.type === "transcribeDictation")[2] as Extract<
      CompanionAction,
      { type: "transcribeDictation" }
    >;
    push(
      baseState({
        dictation: {
          requestId: third.requestId,
          status: "error",
          text: "",
          error: null,
          errorKind: "no-model",
          retryable: false,
        },
      }),
    );
    fireEvent.click(await view.findByRole("button", { name: "Open Settings" }));
    expect(actions).toContainEqual({ type: "openSettings" });

    // Escape cancels active recording cleanly without closing the bar.
    fireEvent.click(view.getByRole("button", { name: "Voice input" }));
    await view.findByRole("button", { name: "Finish voice input" });
    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() => expect(recorderState.cancelCalls).toBe(1));
    expect(actions.filter((a) => a.type === "closeBar")).toHaveLength(0);

    // Starting recording again and hiding barWindow immediately cancels MediaRecorder.
    fireEvent.click(view.getByRole("button", { name: "Voice input" }));
    await view.findByRole("button", { name: "Finish voice input" });
    push(baseState({ barVisible: false }));
    await waitFor(() => expect(recorderState.cancelCalls).toBe(2));
    expect(view.queryByText("Recording…")).toBeNull();
  });

  it("holds Ctrl/Cmd+D in the focused empty bar to record, release to finish, ignore repeat, and cancel on blur", async () => {
    const actions: CompanionAction[] = [];
    const listeners = new Set<(state: CompanionState) => void>();
    let holdStartGate: { promise: Promise<{ ok: boolean }>; resolve: () => void } | null = null;
    const gateNextHoldStart = () => {
      let resolve: () => void = () => {};
      const promise = new Promise<{ ok: boolean }>((done) => {
        resolve = () => done({ ok: true });
      });
      const gate = { promise, resolve };
      holdStartGate = gate;
      return gate;
    };
    const push = (next: CompanionState) => {
      for (const fn of listeners) fn(next);
    };
    const bridge: CompanionBridge = {
      getState: vi.fn(async () => baseState()),
      onState: (cb) => {
        listeners.add(cb);
        return () => listeners.delete(cb);
      },
      act: vi.fn(async (action) => {
        actions.push(action);
        if (action.type === "setBarDictating" && action.active === true && holdStartGate !== null) {
          const pending = holdStartGate;
          holdStartGate = null;
          return pending.promise;
        }
        return { ok: true };
      }),
      getPreferences: async () => null,
      onPreferencesChanged: () => () => {},
      platform: "darwin",
    };
    window.nehaCompanion = bridge;

    const view = render(() => <CompanionBar />);
    const input = (await view.findByRole("textbox")) as HTMLTextAreaElement;
    await waitFor(() => expect(bridge.getState).toHaveBeenCalled());

    // Holding the shortcut starts in-bar dictation; a repeated keydown while
    // held is ignored.
    fireEvent.keyDown(input, { key: "d", ctrlKey: true });
    await view.findByRole("button", { name: "Finish voice input" });
    expect(actions).toContainEqual({ type: "setBarDictating", active: true });
    expect(recorderState.createCalls).toBe(1);
    fireEvent.keyDown(input, { key: "d", ctrlKey: true, repeat: true });
    expect(recorderState.createCalls).toBe(1);

    // Releasing finishes the take and dispatches transcription.
    fireEvent.keyUp(window, { key: "d", ctrlKey: true });
    await waitFor(() => expect(actions.some((a) => a.type === "transcribeDictation")).toBe(true));
    const transcribe = actions.find((a) => a.type === "transcribeDictation") as Extract<
      CompanionAction,
      { type: "transcribeDictation" }
    >;
    push(
      baseState({
        dictation: {
          requestId: transcribe.requestId,
          status: "done",
          text: "held words",
          error: null,
          errorKind: null,
          retryable: false,
        },
      }),
    );
    await waitFor(() => expect(input.value).toBe("held words"));

    // A non-empty draft does not start a hold recording.
    const afterDone = view.getByRole("textbox") as HTMLTextAreaElement;
    fireEvent.keyDown(afterDone, { key: "d", metaKey: true });
    await Promise.resolve();
    expect(recorderState.createCalls).toBe(1);
    expect(view.queryByRole("button", { name: "Finish voice input" })).toBeNull();
    view.unmount();

    // A fresh empty bar: holding then blurring the window cancels the
    // recording cleanly and leaves nothing recording.
    const second = render(() => <CompanionBar />);
    const freshInput = (await second.findByRole("textbox")) as HTMLTextAreaElement;
    await waitFor(() => expect(freshInput.placeholder).toContain("Grader"));
    fireEvent.keyDown(freshInput, { key: "d", ctrlKey: true });
    await second.findByRole("button", { name: "Finish voice input" });
    const cancelsBeforeBlur = recorderState.cancelCalls;
    window.dispatchEvent(new Event("blur"));
    await waitFor(() => expect(recorderState.cancelCalls).toBe(cancelsBeforeBlur + 1));
    expect(second.queryByRole("button", { name: "Finish voice input" })).toBeNull();

    // A release before the recorder starts cancels the starting phase too.
    const createsBeforeQuickRelease = recorderState.createCalls;
    const pendingGate = gateNextHoldStart();
    freshInput.dispatchEvent(
      new KeyboardEvent("keydown", {
        key: "d",
        ctrlKey: true,
        bubbles: true,
        cancelable: true,
      }),
    );
    await Promise.resolve();
    window.dispatchEvent(new KeyboardEvent("keyup", { key: "d", ctrlKey: true }));
    pendingGate.resolve();
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(recorderState.createCalls).toBe(createsBeforeQuickRelease);
    expect(second.queryByRole("button", { name: "Finish voice input" })).toBeNull();
  });

  it("finishes and transcribes a held recording on blur when speech was heard", async () => {
    const actions: CompanionAction[] = [];
    const bridge: CompanionBridge = {
      getState: vi.fn(async () => baseState()),
      onState: () => () => {},
      act: vi.fn(async (action) => {
        actions.push(action);
        return { ok: true };
      }),
      getPreferences: async () => null,
      onPreferencesChanged: () => () => {},
      platform: "darwin",
    };
    window.nehaCompanion = bridge;

    const view = render(() => <CompanionBar />);
    const input = (await view.findByRole("textbox")) as HTMLTextAreaElement;
    await waitFor(() => expect(bridge.getState).toHaveBeenCalled());
    fireEvent.keyDown(input, { key: "d", ctrlKey: true });
    await view.findByRole("button", { name: "Finish voice input" });
    recorderState.lastOnLevel?.(0.2);
    window.dispatchEvent(new Event("blur"));
    await waitFor(() => expect(recorderState.stopCalls).toBe(1));
    expect(recorderState.cancelCalls).toBe(0);
    await waitFor(() => expect(actions.some((a) => a.type === "transcribeDictation")).toBe(true));
  });

  it("disables in-bar dictation during a live call and retires a recording that was already running", async () => {
    const actions: CompanionAction[] = [];
    const listeners = new Set<(state: CompanionState) => void>();
    const push = (next: CompanionState) => {
      for (const fn of listeners) fn(next);
    };
    const bridge: CompanionBridge = {
      getState: vi.fn(async () => baseState()),
      onState: (cb) => {
        listeners.add(cb);
        return () => listeners.delete(cb);
      },
      act: vi.fn(async (action) => {
        actions.push(action);
        return { ok: true };
      }),
      getPreferences: async () => null,
      onPreferencesChanged: () => () => {},
      platform: "darwin",
    };
    window.nehaCompanion = bridge;

    const view = render(() => <CompanionBar />);
    const input = (await view.findByRole("textbox")) as HTMLTextAreaElement;
    await waitFor(() => expect(bridge.getState).toHaveBeenCalled());
    fireEvent.keyDown(input, { key: "d", ctrlKey: true });
    await view.findByRole("button", { name: "Finish voice input" });
    expect(recorderState.createCalls).toBe(1);

    // A call starts elsewhere; the in-bar recording retires and the microphone
    // control becomes disabled with an accessible explanation.
    push(
      baseState({
        voice: {
          active: true,
          botId: "b1",
          botName: "Grader",
          phase: "listening",
          muted: false,
          canVoice: true,
          canDictate: true,
        },
      }),
    );
    await waitFor(() => expect(recorderState.cancelCalls).toBe(1));
    await waitFor(() =>
      expect(view.queryByRole("button", { name: "Finish voice input" })).toBeNull(),
    );
    const mic = view.getByRole<HTMLButtonElement>("button", { name: "Voice input" });
    expect(mic.disabled).toBe(true);
    const describedBy = mic.getAttribute("aria-describedby");
    expect(describedBy).toBeTruthy();
    expect(document.getElementById(describedBy ?? "")?.textContent).toContain(
      "Voice input is unavailable during a call.",
    );

    const barInput = view.getByRole("textbox") as HTMLTextAreaElement;
    const startsBeforeShortcut = actions.filter(
      (action) => action.type === "setBarDictating" && action.active === true,
    ).length;
    const shortcut = new KeyboardEvent("keydown", {
      key: "d",
      ctrlKey: true,
      bubbles: true,
      cancelable: true,
    });
    flush(() => barInput.dispatchEvent(shortcut));
    expect(shortcut.defaultPrevented).toBe(true);
    expect(recorderState.createCalls).toBe(1);
    expect(
      actions.filter((action) => action.type === "setBarDictating" && action.active === true),
    ).toHaveLength(startsBeforeShortcut);
  });

  it("keeps the permission failure notice when a held shortcut is released", async () => {
    recorderState.startError = Object.assign(new Error("denied"), {
      name: "NotAllowedError",
      kind: "permission",
    });
    const actions: CompanionAction[] = [];
    const bridge: CompanionBridge = {
      getState: vi.fn(async () => baseState()),
      onState: () => () => {},
      act: vi.fn(async (action) => {
        actions.push(action);
        return { ok: true };
      }),
      getPreferences: async () => null,
      onPreferencesChanged: () => () => {},
      platform: "darwin",
    };
    window.nehaCompanion = bridge;

    const view = render(() => <CompanionBar />);
    const input = (await view.findByRole("textbox")) as HTMLTextAreaElement;
    await waitFor(() => expect(bridge.getState).toHaveBeenCalled());
    fireEvent.keyDown(input, { key: "d", ctrlKey: true });
    expect(await view.findByText("Microphone access is needed for voice input.")).toBeTruthy();

    // Releasing the held key only ends the hold; the calm failure notice stays.
    fireEvent.keyUp(window, { key: "d", ctrlKey: true });
    await Promise.resolve();
    expect(view.queryByText("Microphone access is needed for voice input.")).not.toBeNull();
    expect(view.queryByRole("button", { name: "Finish voice input" })).toBeNull();
  });

  it("keeps a no-model notice visible through a held shortcut press and release", async () => {
    const actions: CompanionAction[] = [];
    const listeners = new Set<(state: CompanionState) => void>();
    const push = (next: CompanionState) => {
      for (const fn of listeners) fn(next);
    };
    const bridge: CompanionBridge = {
      getState: vi.fn(async () => baseState()),
      onState: (cb) => {
        listeners.add(cb);
        return () => listeners.delete(cb);
      },
      act: vi.fn(async (action) => {
        actions.push(action);
        return { ok: true };
      }),
      getPreferences: async () => null,
      onPreferencesChanged: () => () => {},
      platform: "darwin",
    };
    window.nehaCompanion = bridge;

    const view = render(() => <CompanionBar />);
    const input = (await view.findByRole("textbox")) as HTMLTextAreaElement;
    await waitFor(() => expect(bridge.getState).toHaveBeenCalled());
    // Finish one held take and let the Space report that no speech Model exists.
    fireEvent.keyDown(input, { key: "d", ctrlKey: true });
    await view.findByRole("button", { name: "Finish voice input" });
    fireEvent.keyUp(window, { key: "d", ctrlKey: true });
    await waitFor(() => expect(actions.some((a) => a.type === "transcribeDictation")).toBe(true));
    const transcribe = actions.find((a) => a.type === "transcribeDictation") as Extract<
      CompanionAction,
      { type: "transcribeDictation" }
    >;
    push(
      baseState({
        voice: {
          active: false,
          botId: null,
          phase: "idle",
          muted: false,
          canVoice: true,
          canDictate: false,
        },
        dictation: {
          requestId: transcribe.requestId,
          status: "error",
          text: "",
          error: null,
          errorKind: "no-model",
          retryable: false,
        },
      }),
    );
    expect(
      await view.findByText("Configure a voice model in Settings to use voice input."),
    ).toBeTruthy();

    // Pressing and releasing the shortcut while dictation is unavailable
    // leaves the notice and its settings action in place.
    const afterError = view.getByRole("textbox") as HTMLTextAreaElement;
    fireEvent.keyDown(afterError, { key: "d", ctrlKey: true });
    fireEvent.keyUp(window, { key: "d", ctrlKey: true });
    await Promise.resolve();
    expect(
      view.queryByText("Configure a voice model in Settings to use voice input."),
    ).not.toBeNull();
    fireEvent.click(view.getByRole("button", { name: "Open Settings" }));
    expect(actions).toContainEqual({ type: "openSettings" });
  });

  it("cancels active recording or transcription on submit and clears consumed dictation from snapshot", async () => {
    const actions: CompanionAction[] = [];
    const listeners = new Set<(state: CompanionState) => void>();
    const push = (next: CompanionState) => {
      for (const fn of listeners) fn(next);
    };

    const bridge: CompanionBridge = {
      getState: vi.fn(async () => baseState()),
      onState: (cb) => {
        listeners.add(cb);
        return () => listeners.delete(cb);
      },
      act: vi.fn(async (action) => {
        actions.push(action);
        return { ok: true };
      }),
      getPreferences: async () => null,
      onPreferencesChanged: () => () => {},
      platform: "darwin",
    };
    window.nehaCompanion = bridge;

    const view = render(() => <CompanionBar />);
    const input = (await view.findByPlaceholderText(/Grader/)) as HTMLTextAreaElement;

    // 1. Submitting while recording cancels the recorder while keeping Send visible.
    fireEvent.input(input, { target: { value: "Typed prompt" } });
    fireEvent.click(view.getByRole("button", { name: "Voice input" }));
    await view.findByRole("button", { name: "Finish voice input" });
    expect(view.getByRole("button", { name: "Send" })).toBeTruthy();

    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(recorderState.cancelCalls).toBe(1));
    expect(actions.some((a) => a.type === "sendMessage" && a.text === "Typed prompt")).toBe(true);

    // 2. Submitting while transcribing dispatches cancelDictation and ignores late transcripts.
    fireEvent.click(view.getByRole("button", { name: "Voice input" }));
    fireEvent.click(await view.findByRole("button", { name: "Finish voice input" }));
    await waitFor(() => expect(actions.some((a) => a.type === "transcribeDictation")).toBe(true));
    const inFlight = actions.find((a) => a.type === "transcribeDictation") as Extract<
      CompanionAction,
      { type: "transcribeDictation" }
    >;

    // Allow sending again by clearing sending state via snapshot push.
    push(baseState({ barSubmitting: false, reply: null }));
    fireEvent.input(input, { target: { value: "Second prompt" } });
    fireEvent.click(await view.findByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(actions).toContainEqual({ type: "cancelDictation", requestId: inFlight.requestId }),
    );

    // Late transcript for the cancelled request must not pollute the cleared draft.
    push(
      baseState({
        dictation: {
          requestId: inFlight.requestId,
          status: "done",
          text: "Stale transcript",
          error: null,
          errorKind: null,
          retryable: false,
        },
      }),
    );
    expect(input.value).toBe("");

    // 3. Consuming a done or error dictation result sends cancelDictation to clear snapshot.
    fireEvent.click(view.getByRole("button", { name: "Voice input" }));
    fireEvent.click(await view.findByRole("button", { name: "Finish voice input" }));
    await waitFor(() =>
      expect(actions.filter((a) => a.type === "transcribeDictation")).toHaveLength(2),
    );
    const second = actions.filter((a) => a.type === "transcribeDictation")[1] as Extract<
      CompanionAction,
      { type: "transcribeDictation" }
    >;
    push(
      baseState({
        dictation: {
          requestId: second.requestId,
          status: "done",
          text: "Fresh text",
          error: null,
          errorKind: null,
          retryable: false,
        },
      }),
    );
    await waitFor(() => expect(input.value).toBe("Fresh text"));
    expect(actions).toContainEqual({ type: "cancelDictation", requestId: second.requestId });

    fireEvent.click(view.getByRole("button", { name: "Voice input" }));
    fireEvent.click(await view.findByRole("button", { name: "Finish voice input" }));
    await waitFor(() =>
      expect(actions.filter((a) => a.type === "transcribeDictation")).toHaveLength(3),
    );
    const third = actions.filter((a) => a.type === "transcribeDictation")[2] as Extract<
      CompanionAction,
      { type: "transcribeDictation" }
    >;
    push(
      baseState({
        dictation: {
          requestId: third.requestId,
          status: "error",
          text: "",
          error: "Timed out",
          errorKind: "upstream",
          retryable: true,
        },
      }),
    );
    await view.findByText("Timed out");
    expect(actions).toContainEqual({ type: "cancelDictation", requestId: third.requestId });
  });

  it("aborts pending dictation startup on unmount without creating a recorder", async () => {
    let resolveDictating!: (value: { ok: boolean }) => void;
    const bridge: CompanionBridge = {
      getState: vi.fn(async () => baseState()),
      onState: () => () => {},
      act: vi.fn((action) => {
        if (action.type === "setBarDictating" && action.active) {
          return new Promise<{ ok: boolean }>((resolve) => {
            resolveDictating = resolve;
          });
        }
        return Promise.resolve({ ok: true });
      }),
      getPreferences: async () => null,
      onPreferencesChanged: () => () => {},
      platform: "darwin",
    };
    window.nehaCompanion = bridge;

    const view = render(() => <CompanionBar />);
    await view.findByPlaceholderText(/Grader/);
    const micBtn = view.getByRole("button", { name: "Voice input" });
    fireEvent.click(micBtn);
    await waitFor(() => expect(resolveDictating).toBeTypeOf("function"));

    view.unmount();
    resolveDictating({ ok: true });
    await Promise.resolve();
    await Promise.resolve();
    expect(recorderState.createCalls).toBe(0);
  });

  it("places role=status on the phase label only, hides the timer from screen readers, and auto-finishes at 5 minutes", async () => {
    vi.useFakeTimers({ toFake: ["Date", "setInterval", "clearInterval"] });
    const actions: CompanionAction[] = [];
    const bridge: CompanionBridge = {
      getState: vi.fn(async () => baseState()),
      onState: () => () => {},
      act: vi.fn(async (action) => {
        actions.push(action);
        return { ok: true };
      }),
      getPreferences: async () => null,
      onPreferencesChanged: () => () => {},
      platform: "darwin",
    };
    window.nehaCompanion = bridge;

    const view = render(() => <CompanionBar />);
    await view.findByPlaceholderText(/Grader/);
    const micBtn = view.getByRole("button", { name: "Voice input" });
    fireEvent.click(micBtn);
    await view.findByRole("button", { name: "Finish voice input" });

    // role="status" wraps only the phase label, not the 1s timer.
    const status = view.getByRole("status");
    expect(status.textContent).toBe("Recording…");
    const timer = view.getByText("0:00");
    expect(timer.getAttribute("aria-hidden")).toBe("true");
    expect(status.contains(timer)).toBe(false);

    // Advancing to the 5-minute cap automatically finishes recording and dispatches transcribeDictation.
    vi.setSystemTime(Date.now() + 5 * 60_000);
    await vi.advanceTimersByTimeAsync(100);
    vi.useRealTimers();
    await waitFor(() => expect(actions.some((a) => a.type === "transcribeDictation")).toBe(true));
  });

  it("retires an in-bar dictation before starting a voice call, without waiting for the call snapshot", async () => {
    const actions: CompanionAction[] = [];
    const bridge: CompanionBridge = {
      getState: vi.fn(async () => baseState()),
      onState: () => () => {},
      act: vi.fn(async (action) => {
        actions.push(action);
        return { ok: true };
      }),
      getPreferences: async () => null,
      onPreferencesChanged: () => () => {},
      platform: "darwin",
    };
    window.nehaCompanion = bridge;

    const view = render(() => <CompanionBar />);
    const input = (await view.findByRole("textbox")) as HTMLTextAreaElement;
    await waitFor(() => expect(bridge.getState).toHaveBeenCalled());
    fireEvent.keyDown(input, { key: "d", ctrlKey: true });
    await view.findByRole("button", { name: "Finish voice input" });
    expect(recorderState.createCalls).toBe(1);

    // The call button cancels the recorder locally in the same click; no
    // active-call snapshot has arrived yet.
    fireEvent.click(view.getByRole("button", { name: "Start voice chat" }));
    expect(recorderState.cancelCalls).toBe(1);
    await waitFor(() =>
      expect(actions).toContainEqual({ type: "startVoice", botId: "b1" }),
    );
    await waitFor(() =>
      expect(actions).toContainEqual({ type: "setBarDictating", active: false }),
    );
    expect(view.queryByRole("button", { name: "Finish voice input" })).toBeNull();
  });

  it("ends Cmd+D hold-to-talk when Meta is released without keyup(d) on macOS", async () => {
    const actions: CompanionAction[] = [];
    const bridge: CompanionBridge = {
      getState: vi.fn(async () => baseState()),
      onState: () => () => {},
      act: vi.fn(async (action) => {
        actions.push(action);
        return { ok: true };
      }),
      getPreferences: async () => null,
      onPreferencesChanged: () => () => {},
      platform: "darwin",
    };
    window.nehaCompanion = bridge;

    const view = render(() => <CompanionBar />);
    const input = (await view.findByRole("textbox")) as HTMLTextAreaElement;
    await waitFor(() => expect(bridge.getState).toHaveBeenCalled());

    fireEvent.keyDown(input, { key: "d", metaKey: true });
    await view.findByRole("button", { name: "Finish voice input" });

    // On macOS, releasing Command swallows keyup("d") and only fires keyup("Meta").
    fireEvent.keyUp(window, { key: "Meta" });
    await waitFor(() => expect(actions.some((a) => a.type === "transcribeDictation")).toBe(true));
  });
});
