import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { CompanionAction, CompanionBridge, CompanionState } from "@/shared/desktop";

const recorderState = vi.hoisted(() => ({
  cancelCalls: 0,
  nextTake: {
    blob: new Blob(["opus-bytes"], { type: "audio/webm" }),
    durationMs: 1200,
    mimeType: "audio/webm",
    silent: false,
  },
}));

vi.mock("@/shared/audio", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/shared/audio")>();
  return {
    ...actual,
    openDictationAudioContext: () => null,
    closeDictationAudioContext: () => {},
    createDictationRecorder: () => ({
      start: async () => {},
      stop: async () => recorderState.nextTake,
      cancel: async () => {
        recorderState.cancelCalls += 1;
      },
      dispose: () => {},
    }),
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
  cleanup();
  recorderState.cancelCalls = 0;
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
});
