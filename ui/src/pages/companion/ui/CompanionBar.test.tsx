import { fireEvent, render, waitFor } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { CompanionAction, CompanionBridge, CompanionState } from "@/shared/desktop";
import CompanionBar from "./CompanionBar";

function sampleState(overrides: Partial<CompanionState> = {}): CompanionState {
  return {
    activeSpaceKey: "local",
    spaceLabel: "This computer",
    multiSpace: false,
    spaces: [{ key: "local", label: "This computer", active: true }],
    signedIn: true,
    bots: [
      {
        id: "b1",
        name: "Neha",
        picture: { engine: "gummy", material: "raspberry" },
        state: "idle",
        waiting: 0,
        primary: true,
        chatId: "c1",
      },
      {
        id: "b2",
        name: "Dev",
        picture: { engine: "cat_coats", cat: "calico" },
        state: "idle",
        waiting: 0,
        primary: false,
        chatId: "c2",
      },
    ],
    activeBotId: "b1",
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

describe("CompanionBar", () => {
  afterEach(() => {
    delete window.nehaCompanion;
  });

  it("cycles Bots with Tab, sends messages to the selected Bot, and displays streaming replies", async () => {
    const actions: CompanionAction[] = [];
    const listeners: Array<(next: CompanionState) => void> = [];
    const bridge: CompanionBridge = {
      getState: vi.fn(async () => sampleState()),
      onState: (cb) => {
        listeners.push(cb);
        return () => {
          const idx = listeners.indexOf(cb);
          if (idx >= 0) listeners.splice(idx, 1);
        };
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
    const input = view.container.querySelector<HTMLTextAreaElement>(".companion-bar__input");
    if (!input) throw new Error("missing companion input");
    await waitFor(() => expect(input.placeholder).toContain("Neha"));

    // Tab cycles to the next Bot without leaving the keyboard.
    fireEvent.keyDown(input, { key: "Tab" });
    await waitFor(() => expect(input.placeholder).toContain("Dev"));
    expect(actions).toContainEqual({ type: "selectBot", botId: "b2" });

    // Enter sends directly to the selected Bot.
    fireEvent.input(input, { target: { value: "Summarize the latest build" } });
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() =>
      expect(actions.some((a) => a.type === "sendMessage" && a.botId === "b2")).toBe(true),
    );

    // Pushed streaming reply renders beneath the composer pill.
    for (const listener of listeners) {
      listener(
        sampleState({
          activeBotId: "b2",
          reply: {
            requestId: "r1",
            botId: "b2",
            chatId: "c2",
            messageId: "m1",
            status: "done",
            text: "All checks passed.",
            activity: null,
            pendingKind: null,
            error: null,
          },
        }),
      );
    }
    await waitFor(() =>
      expect(view.container.querySelector(".companion-bar__reply-text")?.textContent).toBe(
        "All checks passed.",
      ),
    );

    // Escape closes the bar calmly.
    fireEvent.keyDown(input, { key: "Escape" });
    expect(actions).toContainEqual({ type: "closeBar" });
  });

  it("renders Point-and-Chat context chips, sends with chips, and shows permission prompts", async () => {
    const actions: CompanionAction[] = [];
    const bridge: CompanionBridge = {
      getState: vi.fn(async () =>
        sampleState({
          picker: {
            active: true,
            permissions: { supported: true, accessibility: false, screenRecording: false },
            target: null,
            capturing: false,
            error: "screen_recording_denied",
          },
          contexts: [
            {
              id: "ctx-1",
              appName: "Google Chrome",
              windowTitle: "Build Log",
              role: "article",
              label: "Error card",
              url: "https://ci.example.test/runs/1",
              textPreview: "exit status 1",
              bounds: { x: 10, y: 20, width: 300, height: 120 },
              image: {
                name: "point-context-1.png",
                mediaType: "image/png",
                base64: "iVBORw0KGgo=",
                width: 300,
                height: 120,
              },
            },
          ],
        }),
      ),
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
    await waitFor(() =>
      expect(view.container.querySelector(".companion-bar__chip-name")?.textContent).toBe(
        "Google Chrome · Error card",
      ),
    );
    expect(view.container.querySelector(".companion-bar__thumb")).toBeTruthy();

    // Clicking Open System Settings triggers the allowlisted macOS settings action.
    const settingsBtn = view.container.querySelector<HTMLButtonElement>(
      ".companion-bar__notice button",
    );
    if (!settingsBtn) throw new Error("missing settings button");
    fireEvent.click(settingsBtn);
    expect(actions).toContainEqual({ type: "pickerOpenSettings", kind: "screenRecording" });

    // Send is enabled even with empty draft when a Point-and-Chat chip is attached.
    const sendBtn = view.container.querySelector<HTMLButtonElement>(".companion-bar__send");
    if (!sendBtn) throw new Error("missing send button");
    fireEvent.click(sendBtn);
    await waitFor(() =>
      expect(
        actions.some(
          (a) =>
            a.type === "sendMessage" &&
            Array.isArray(a.contexts) &&
            a.contexts.length === 1 &&
            a.contexts[0]?.id === "ctx-1",
        ),
      ).toBe(true),
    );
  });
});
