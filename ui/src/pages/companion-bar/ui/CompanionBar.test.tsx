import { cleanup, fireEvent, render, screen, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { CompanionAction, CompanionBridge, CompanionState } from "@/shared/desktop";
import { setLocale } from "@/shared/i18n";
import { setTheme, THEME_MEDIA_QUERY } from "@/shared/lib/interaction";
import { stubMatchMedia } from "@/test/browserEnv";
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
        picture: { engine: "vermilion" },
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

function installBridge(initial: CompanionState, actions: CompanionAction[] = []) {
  const listeners = new Set<(next: CompanionState) => void>();
  const push = (next: CompanionState) => {
    for (const listener of [...listeners]) listener(next);
  };
  const bridge: CompanionBridge = {
    getState: vi.fn(async () => initial),
    onState: (callback) => {
      listeners.add(callback);
      return () => {
        listeners.delete(callback);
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
  return { bridge, actions, push };
}

describe("CompanionBar", () => {
  afterEach(() => {
    cleanup();
    delete window.nehaCompanion;
    flush(() => setTheme("system"));
  });

  it("cycles Bots with Ctrl+Tab without hijacking bare Tab, sends messages, and displays streaming replies", async () => {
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

    // Bare Tab stays free for standard keyboard navigation and never switches Bots.
    fireEvent.keyDown(input, { key: "Tab" });
    expect(actions).not.toContainEqual({ type: "selectBot", botId: "b2" });

    // Ctrl+Tab cycles to the next Bot explicitly.
    fireEvent.keyDown(input, { key: "Tab", ctrlKey: true });
    await waitFor(() => expect(input.placeholder).toContain("Dev"));
    expect(actions).toContainEqual({ type: "selectBot", botId: "b2" });

    // Enter sends directly to the selected Bot, emitting drafting cues after IME commit
    // and staying latched across subsequent IME words.
    fireEvent.compositionStart(input);
    fireEvent.input(input, { target: { value: "ni" } });
    expect(actions).not.toContainEqual({ type: "setBarDrafting", active: true });
    fireEvent.compositionEnd(input, { target: { value: "你好" } });
    await waitFor(() => expect(actions).toContainEqual({ type: "setBarDrafting", active: true }));
    const clearCountBeforeSecondWord = actions.filter(
      (a) => a.type === "setBarDrafting" && a.active === false,
    ).length;
    fireEvent.compositionStart(input);
    fireEvent.input(input, { target: { value: "你好shijie" } });
    fireEvent.compositionEnd(input, { target: { value: "Summarize the latest build" } });
    expect(actions.filter((a) => a.type === "setBarDrafting" && a.active === false).length).toBe(
      clearCountBeforeSecondWord,
    );

    // Focusing the bar again with an existing draft re-syncs drafting state after a hide/reopen.
    fireEvent.focus(window);
    expect(
      actions.filter((a) => a.type === "setBarDrafting" && a.active === true).length,
    ).toBeGreaterThanOrEqual(2);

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
    await view.findByText("All checks passed.");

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

  it("switches Bots through the shared menu, renders reply errors as alerts, and tracks OS theme changes", async () => {
    const device = stubMatchMedia({ theme: "light" });
    try {
      flush(() => setTheme("system"));
      const actions: CompanionAction[] = [];
      const bridge: CompanionBridge = {
        getState: vi.fn(async () =>
          sampleState({
            reply: {
              requestId: "r-err",
              botId: "b1",
              chatId: "c1",
              messageId: null,
              status: "error",
              text: "",
              activity: null,
              pendingKind: null,
              error: "The Space is offline.",
            },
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
      const alert = await view.findByRole("alert");
      expect(alert.textContent).toContain("The Space is offline.");

      const botTrigger = await view.findByRole("button", { name: /Switch Bot/ });
      fireEvent.click(botTrigger);
      await screen.findByRole("menuitemradio", { name: "Dev" });

      // Escape unwinds the portaled menu via the shortcut layer and restores
      // keyboard focus to the trigger without closing the Quick Ask bar.
      fireEvent.keyDown(window, { key: "Escape" });
      await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
      expect(document.activeElement).toBe(botTrigger);
      expect(actions).not.toContainEqual({ type: "closeBar" });

      fireEvent.click(botTrigger);
      const devItem = await screen.findByRole("menuitemradio", { name: "Dev" });
      fireEvent.click(devItem);
      expect(actions).toContainEqual({ type: "selectBot", botId: "b2" });

      expect(document.documentElement.dataset.theme).toBe("light");
      flush(() => device.setTheme("dark"));
      expect(document.documentElement.dataset.theme).toBe("dark");

      view.unmount();
      expect(device.listenerCount(THEME_MEDIA_QUERY)).toBe(0);
    } finally {
      device.restore();
    }
  });

  it("renders Markdown replies with Copy, safe external links, Pin toggle, and queued Enter while capturing", async () => {
    const actions: CompanionAction[] = [];
    const listeners: Array<(next: CompanionState) => void> = [];
    const writeText = vi.fn(async () => {});
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });

    const initial = sampleState({
      barPinned: false,
      picker: {
        active: true,
        permissions: { supported: true, accessibility: true, screenRecording: true },
        target: null,
        capturing: true,
        error: null,
      },
      reply: {
        requestId: "r-md",
        botId: "b1",
        chatId: "c1",
        messageId: "m1",
        status: "done",
        text: "**Score: 9/12**\n\n- Formula correct (+4)\n- See [rubric](https://school.example/rubric)",
        activity: null,
        pendingKind: null,
        error: null,
      },
    });
    const bridge: CompanionBridge = {
      getState: vi.fn(async () => initial),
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
    await view.findByText("Score: 9/12");
    expect(view.getByText("Capturing…")).toBeTruthy();

    // Markdown link routes through openExternal instead of navigating the bar.
    const link = view.getByRole("link", { name: "rubric" });
    fireEvent.click(link);
    expect(actions).toContainEqual({
      type: "openExternal",
      url: "https://school.example/rubric",
    });

    // Copy button writes the Markdown reply text and updates its label.
    const copyBtn = view.getByRole("button", { name: "Copy reply" });
    fireEvent.click(copyBtn);
    await waitFor(() => expect(writeText).toHaveBeenCalledWith(initial.reply?.text));
    await view.findByRole("button", { name: "Copied" });

    // Pin button dispatches setBarPinned.
    fireEvent.click(view.getByRole("button", { name: "Pin on top" }));
    expect(actions).toContainEqual({ type: "setBarPinned", pinned: true });

    // Pressing Enter while capturing queues the send until capture finishes.
    const input = view.getByRole("textbox");
    fireEvent.keyDown(input, { key: "Enter" });
    expect(actions.some((a) => a.type === "sendMessage")).toBe(false);

    for (const listener of listeners) {
      listener(
        sampleState({
          barPinned: true,
          picker: {
            active: false,
            permissions: { supported: true, accessibility: true, screenRecording: true },
            target: null,
            capturing: false,
            error: null,
          },
          contexts: [
            {
              id: "ctx-exam",
              appName: "Chrome",
              windowTitle: "Exam #15",
              role: "region",
              label: "Exam #15",
              url: null,
              textPreview: "",
              bounds: { x: 10, y: 10, width: 300, height: 200 },
              image: null,
            },
          ],
        }),
      );
    }
    await waitFor(() => expect(actions.some((a) => a.type === "sendMessage")).toBe(true));

    // Escape on a Pinned bar with picker closed does not close the bar.
    fireEvent.keyDown(window, { key: "Escape" });
    expect(actions).not.toContainEqual({ type: "closeBar" });

    // Arming Enter during capture is disarmed if the user cancels with Escape or types a note,
    // and never fires an unintended send when capture ends without a new chip.
    const sendCountBefore = actions.filter((a) => a.type === "sendMessage").length;
    for (const listener of listeners) {
      listener(
        sampleState({
          barPinned: true,
          picker: {
            active: true,
            permissions: { supported: true, accessibility: true, screenRecording: true },
            target: null,
            capturing: true,
            error: null,
          },
          contexts: [
            {
              id: "ctx-exam",
              appName: "Chrome",
              windowTitle: "Exam #15",
              role: "region",
              label: "Exam #15",
              url: null,
              textPreview: "",
              bounds: { x: 10, y: 10, width: 300, height: 200 },
              image: null,
            },
          ],
        }),
      );
    }
    fireEvent.keyDown(input, { key: "Enter" });
    fireEvent.keyDown(window, { key: "Escape" });
    for (const listener of listeners) {
      listener(
        sampleState({
          barPinned: true,
          picker: {
            active: false,
            permissions: { supported: true, accessibility: true, screenRecording: true },
            target: null,
            capturing: false,
            error: null,
          },
          contexts: [
            {
              id: "ctx-exam",
              appName: "Chrome",
              windowTitle: "Exam #15",
              role: "region",
              label: "Exam #15",
              url: null,
              textPreview: "",
              bounds: { x: 10, y: 10, width: 300, height: 200 },
              image: null,
            },
          ],
        }),
      );
    }
    expect(actions.filter((a) => a.type === "sendMessage")).toHaveLength(sendCountBefore);
  });

  it("previews context chip thumbnails inline, unwinds preview on Escape, rejects svg images, and opens history links safely", async () => {
    const actions: CompanionAction[] = [];
    const bridge: CompanionBridge = {
      getState: vi.fn(async () =>
        sampleState({
          barPinned: true,
          contexts: [
            {
              id: "ctx-preview",
              appName: "Chrome",
              windowTitle: "Paper #12",
              role: "region",
              label: "Paper #12",
              url: null,
              textPreview: "",
              bounds: { x: 0, y: 0, width: 200, height: 140 },
              image: {
                name: "paper.png",
                mediaType: "image/png",
                base64: "iVBORw0KGgo=",
                width: 200,
                height: 140,
              },
            },
            {
              id: "ctx-svg",
              appName: "Chrome",
              windowTitle: "Bad SVG",
              role: "region",
              label: "Bad SVG",
              url: null,
              textPreview: "",
              bounds: { x: 0, y: 0, width: 100, height: 100 },
              image: {
                name: "bad.svg",
                mediaType: "image/svg+xml",
                base64: "PHN2Zz48L3N2Zz4=",
                width: 100,
                height: 100,
              },
            },
          ],
          history: [
            {
              requestId: "r-prev",
              botId: "b1",
              prompt: "Paper #11",
              replyText: "**Score: 10/12** — [rubric](https://example.com/rubric)",
            },
          ],
          reply: {
            requestId: "r-curr",
            botId: "b1",
            chatId: "c1",
            messageId: "m2",
            status: "done",
            text: "**Score: 8/12**",
            activity: null,
            pendingKind: null,
            error: null,
          },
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
    // SVG image chip must not offer an inline preview button.
    expect(view.queryByRole("button", { name: "Preview Chrome · Bad SVG" })).toBeNull();

    // Open PNG chip preview, then unwind it with Escape without closing the bar.
    const previewBtn = await view.findByRole("button", { name: "Preview Chrome · Paper #12" });
    fireEvent.click(previewBtn);
    expect(await view.findByRole("img", { name: "Paper #12" })).toBeTruthy();

    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() => expect(view.queryByRole("img", { name: "Paper #12" })).toBeNull());
    expect(actions.filter((a) => a.type === "closeBar")).toHaveLength(0);

    // Re-open preview, then opening Previous replies closes preview mutually exclusively.
    fireEvent.click(previewBtn);
    expect(await view.findByRole("img", { name: "Paper #12" })).toBeTruthy();
    const historyBtn = view.getByRole("button", { name: "Previous replies (1)" });
    fireEvent.click(historyBtn);
    await waitFor(() => expect(view.queryByRole("img", { name: "Paper #12" })).toBeNull());
    expect(await view.findByText("Score: 10/12")).toBeTruthy();

    // Clicking an https link inside a previous reply delegates to openExternal.
    const historyLink = await view.findByRole("link", { name: "rubric" });
    fireEvent.click(historyLink);
    expect(actions).toContainEqual({ type: "openExternal", url: "https://example.com/rubric" });

    // Escape unwinds expanded history before closing the bar.
    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() => expect(view.queryByText("Score: 10/12")).toBeNull());
    expect(actions.filter((a) => a.type === "closeBar")).toHaveLength(0);
  });

  it("stabilizes chip and history DOM nodes across cloned streaming IPC pushes and escapes BiDi controls in chip labels", async () => {
    const listeners: Array<(next: CompanionState) => void> = [];
    const makePayload = (replyText: string): CompanionState =>
      sampleState({
        barPinned: true,
        contexts: [
          {
            id: "ctx-stable",
            appName: "Chrome",
            windowTitle: "Spec",
            role: "region",
            label: "a\u202eb.png",
            url: null,
            textPreview: "",
            bounds: { x: 0, y: 0, width: 200, height: 100 },
            image: {
              name: "spec.png",
              mediaType: "image/png",
              base64: "iVBORw0KGgo=",
              width: 200,
              height: 100,
            },
          },
        ],
        history: [
          {
            requestId: "r-prev-1",
            botId: "b1",
            prompt: "Previous question",
            replyText: "**Previous answer**",
          },
        ],
        reply: {
          requestId: "r-stream",
          botId: "b1",
          chatId: "c1",
          messageId: "m-stream",
          status: "streaming",
          text: replyText,
          activity: null,
          pendingKind: null,
          error: null,
        },
      });

    const bridge: CompanionBridge = {
      getState: vi.fn(async () => makePayload("Token 1")),
      onState: (cb) => {
        listeners.push(cb);
        return () => {
          const idx = listeners.indexOf(cb);
          if (idx >= 0) listeners.splice(idx, 1);
        };
      },
      act: vi.fn(async () => ({ ok: true })),
      getPreferences: async () => null,
      onPreferencesChanged: () => () => {},
      platform: "darwin",
    };
    window.nehaCompanion = bridge;

    const view = render(() => <CompanionBar />);
    await view.findByText("Token 1");
    // BiDi override character in chip label is escaped visibly.
    const chipBtnBefore = await view.findByRole("button", {
      name: "Preview Chrome · a\\u{202e}b.png",
    });
    const chipNodeBefore = chipBtnBefore.parentElement;
    expect(chipNodeBefore).toBeTruthy();

    // Expand previous replies so history items are mounted.
    fireEvent.click(view.getByRole("button", { name: "Previous replies (1)" }));
    const historyTextBefore = await view.findByText("Previous answer");
    const historyNodeBefore = historyTextBefore.closest("article");
    expect(historyNodeBefore).toBeTruthy();

    // Push cloned streaming broadcasts (simulating Electron IPC structured clone).
    for (const token of ["Token 1 Token 2", "Token 1 Token 2 Token 3"]) {
      for (const listener of listeners) {
        listener(makePayload(token));
      }
    }
    await view.findByText("Token 1 Token 2 Token 3");

    expect(
      view.getByRole("button", { name: "Preview Chrome · a\\u{202e}b.png" }).parentElement,
    ).toBe(chipNodeBefore);
    expect(view.getByText("Previous answer").closest("article")).toBe(historyNodeBefore);
  });

  it("keeps sending locked while barSubmitting is true and filters visibleReply by active Bot", async () => {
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
    const input = await view.findByPlaceholderText(/Neha/);

    // Submit first message; shell pushes barSubmitting: true with reply: null.
    fireEvent.input(input, { target: { value: "First question" } });
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(actions.filter((a) => a.type === "sendMessage")).toHaveLength(1));
    for (const listener of listeners) {
      listener(sampleState({ barSubmitting: true, reply: null }));
    }

    // Typing and pressing Enter while barSubmitting is still true must not double-submit.
    fireEvent.input(input, { target: { value: "Duplicate while uploading" } });
    fireEvent.keyDown(input, { key: "Enter" });
    expect(actions.filter((a) => a.type === "sendMessage")).toHaveLength(1);

    // Once barSubmitting clears and a reply arrives for b1, b1 sees it with b1's name.
    for (const listener of listeners) {
      listener(
        sampleState({
          activeBotId: "b1",
          barSubmitting: false,
          reply: {
            requestId: "r-b1",
            botId: "b1",
            chatId: "c1",
            messageId: "m1",
            status: "done",
            text: "Reply from Neha",
            activity: null,
            pendingKind: null,
            error: null,
          },
        }),
      );
    }
    await view.findByText("Reply from Neha");
    expect(view.getByText("Neha")).toBeTruthy();

    // Switching activeBot to b2 hides b1's reply instead of misattributing it to Dev.
    for (const listener of listeners) {
      listener(
        sampleState({
          activeBotId: "b2",
          barSubmitting: false,
          reply: {
            requestId: "r-b1",
            botId: "b1",
            chatId: "c1",
            messageId: "m1",
            status: "done",
            text: "Reply from Neha",
            activity: null,
            pendingKind: null,
            error: null,
          },
        }),
      );
    }
    await waitFor(() => expect(view.queryByText("Reply from Neha")).toBeNull());
  });

  it("supports Stop + lossless Retry on error, ArrowUp recall, waiting-Bot banner, double-click reset, proactive macOS permission banner, and pasted-image preview", async () => {
    const actions: CompanionAction[] = [];
    const listeners = new Set<(state: CompanionState) => void>();
    const push = (next: CompanionState) => {
      for (const fn of listeners) fn(next);
    };

    const bridge: CompanionBridge = {
      getState: vi.fn(async () =>
        sampleState({
          barVisible: true,
          bots: [
            { id: "b1", name: "Grader", state: "idle", waiting: 0, primary: true, chatId: "c1" },
            {
              id: "b2",
              name: "Planner",
              state: "waiting",
              waiting: 2,
              primary: false,
              chatId: "c2",
            },
          ],
          activeBotId: "b1",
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

    // Waiting-Bot banner surfaces Planner's 2 pending items and opens Planner's Chat.
    expect(await view.findByText("Planner has 2 pending in Neha.")).toBeTruthy();
    fireEvent.click(view.getByRole("button", { name: "Open in Neha" }));
    expect(actions).toContainEqual({ type: "openChat", botId: "b2", chatId: "c2" });

    // Double-clicking the top drag toolbar dispatches resetBarPosition.
    const toolbar = view.getByRole("toolbar");
    fireEvent.dblClick(toolbar);
    expect(actions).toContainEqual({ type: "resetBarPosition" });

    // Send a prompt, verify ArrowUp recalls it when input is empty, then test Stop + Retry.
    const input = view.getByRole("textbox") as HTMLTextAreaElement;
    fireEvent.input(input, { target: { value: "Grade Q15 carefully" } });
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(actions.some((a) => a.type === "sendMessage")).toBe(true));
    const firstSend = actions.find((a) => a.type === "sendMessage") as Extract<
      CompanionAction,
      { type: "sendMessage" }
    >;

    // ArrowUp on empty draft recalls lastSentPrompt.
    fireEvent.keyDown(input, { key: "ArrowUp" });
    expect(input.value).toBe("Grade Q15 carefully");
    fireEvent.input(input, { target: { value: "" } });

    // Working reply displays Stop button -> clicking Stop dispatches stopReply.
    push(
      sampleState({
        barVisible: true,
        reply: {
          requestId: firstSend.requestId ?? "r-1",
          botId: "b1",
          chatId: "c1",
          messageId: null,
          status: "working",
          text: "",
          activity: "Analyzing",
          pendingKind: null,
          error: null,
        },
      }),
    );
    const stopBtn = await view.findByRole("button", { name: "Stop" });
    fireEvent.click(stopBtn);
    expect(actions).toContainEqual({ type: "stopReply", requestId: firstSend.requestId });

    // Send again, transition through working -> error -> Retry re-sends with a fresh requestId.
    fireEvent.input(input, { target: { value: "Grade Q16" } });
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(actions.filter((a) => a.type === "sendMessage")).toHaveLength(2));
    const secondSend = actions.filter((a) => a.type === "sendMessage")[1] as Extract<
      CompanionAction,
      { type: "sendMessage" }
    >;

    push(
      sampleState({
        barVisible: true,
        reply: {
          requestId: secondSend.requestId ?? "r-2",
          botId: "b1",
          chatId: "c1",
          messageId: null,
          status: "working",
          text: "",
          activity: null,
          pendingKind: null,
          error: null,
        },
      }),
    );
    push(
      sampleState({
        barVisible: true,
        reply: {
          requestId: secondSend.requestId ?? "r-2",
          botId: "b1",
          chatId: "c1",
          messageId: null,
          status: "error",
          text: "",
          activity: null,
          pendingKind: null,
          error: "Temporary network error",
        },
      }),
    );
    const retryBtn = await view.findByRole("button", { name: "Retry" });
    fireEvent.click(retryBtn);
    await waitFor(() => expect(actions.filter((a) => a.type === "sendMessage")).toHaveLength(3));
    const retried = actions.filter((a) => a.type === "sendMessage")[2] as Extract<
      CompanionAction,
      { type: "sendMessage" }
    >;
    expect(retried.text).toBe("Grade Q16");
    expect(retried.requestId).not.toBe(secondSend.requestId);

    // Proactive macOS Screen Recording banner appears only once permissions.checked === true.
    push(
      sampleState({
        barVisible: true,
        platform: "darwin",
        picker: {
          active: true,
          permissions: {
            supported: true,
            accessibility: false,
            screenRecording: false,
            checked: false,
          },
          target: null,
          capturing: false,
          error: null,
        },
      }),
    );
    expect(
      view.queryByText("Screen Recording permission is needed to attach screen regions."),
    ).toBeNull();

    push(
      sampleState({
        barVisible: true,
        platform: "darwin",
        picker: {
          active: true,
          permissions: {
            supported: true,
            accessibility: false,
            screenRecording: false,
            checked: true,
          },
          target: null,
          capturing: false,
          error: null,
        },
      }),
    );
    expect(
      await view.findByText("Screen Recording permission is needed to attach screen regions."),
    ).toBeTruthy();

    // Mic button remains visible even while context chips are attached (so users can dictate alongside Point and Chat).
    push(
      sampleState({
        barVisible: true,
        contexts: [
          {
            id: "ctx-mic",
            appName: "Chrome",
            windowTitle: "Paper #12",
            role: "region",
            label: "Paper #12",
            url: null,
            textPreview: "",
            bounds: { x: 0, y: 0, width: 200, height: 140 },
            image: null,
          },
        ],
      }),
    );
    expect(await view.findByRole("button", { name: "Voice input" })).toBeTruthy();
    expect(view.getByRole("button", { name: "Send" })).toBeTruthy();

    // Pasting a PNG image shows an inline previewable thumbnail; SVG paste is rejected.
    const pngFile = new File([new Uint8Array([137, 80, 78, 71])], "scan.png", {
      type: "image/png",
    });
    const svgFile = new File(["<svg/>"], "evil.svg", { type: "image/svg+xml" });
    fireEvent.paste(input, {
      clipboardData: {
        items: [{ type: "image/svg+xml", getAsFile: () => svgFile }],
      },
    });
    expect(view.queryByRole("button", { name: "Preview evil.svg" })).toBeNull();

    fireEvent.paste(input, {
      clipboardData: {
        items: [{ type: "image/png", getAsFile: () => pngFile }],
      },
    });
    const attPreviewBtn = await view.findByRole("button", { name: "Preview scan.png" });
    fireEvent.click(attPreviewBtn);
    expect(await view.findByRole("img", { name: "scan.png" })).toBeTruthy();
  });

  it("recovers Stop button on IPC failure/request change, guards IME on Enter/Escape/ArrowUp, and deduplicates resizeBar until reshow", async () => {
    const actions: CompanionAction[] = [];
    const listeners = new Set<(state: CompanionState) => void>();
    const push = (next: CompanionState) => {
      for (const fn of listeners) fn(next);
    };
    let stopMode: "fail" | "reject" | "ok" = "fail";

    const bridge: CompanionBridge = {
      getState: vi.fn(async () =>
        sampleState({
          barVisible: true,
          reply: {
            requestId: "r-1",
            botId: "b1",
            chatId: "c1",
            messageId: null,
            status: "working",
            text: "",
            activity: "Working",
            pendingKind: null,
            error: null,
          },
        }),
      ),
      onState: (cb) => {
        listeners.add(cb);
        return () => listeners.delete(cb);
      },
      act: vi.fn(async (action) => {
        actions.push(action);
        if (action.type === "stopReply") {
          if (stopMode === "fail") return { ok: false };
          if (stopMode === "reject") throw new Error("IPC failed");
        }
        return { ok: true };
      }),
      getPreferences: async () => null,
      onPreferencesChanged: () => () => {},
      platform: "darwin",
    };
    window.nehaCompanion = bridge;

    const view = render(() => <CompanionBar />);
    const stopBtn = (await view.findByRole("button", { name: "Stop" })) as HTMLButtonElement;

    // 1. Stop button re-enables when stopReply returns { ok: false }.
    fireEvent.click(stopBtn);
    await waitFor(() => expect(stopBtn.disabled).toBe(false));

    // 2. Stop button re-enables when stopReply rejects.
    stopMode = "reject";
    fireEvent.click(stopBtn);
    await waitFor(() => expect(stopBtn.disabled).toBe(false));

    // 3. Stop button resets when a new reply requestId arrives even while still working.
    stopMode = "ok";
    fireEvent.click(stopBtn);
    await waitFor(() => expect(stopBtn.disabled).toBe(true));
    push(
      sampleState({
        barVisible: true,
        reply: {
          requestId: "r-2",
          botId: "b1",
          chatId: "c1",
          messageId: null,
          status: "working",
          text: "",
          activity: "Next",
          pendingKind: null,
          error: null,
        },
      }),
    );
    await waitFor(() => expect(stopBtn.disabled).toBe(false));

    // 4. IME composition (keyCode 229 & compositionStart) guards Enter, Escape, and ArrowUp.
    const input = view.getByRole("textbox") as HTMLTextAreaElement;
    fireEvent.input(input, { target: { value: "Previous prompt" } });
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(actions.filter((a) => a.type === "sendMessage")).toHaveLength(1));
    push(sampleState({ barVisible: true, barSubmitting: false, reply: null }));
    flush();

    // ArrowUp with keyCode 229 does not recall prompt.
    fireEvent.keyDown(input, { key: "ArrowUp", keyCode: 229 });
    expect(input.value).toBe("");

    // Enter with keyCode 229 does not submit.
    fireEvent.input(input, { target: { value: "nihao" } });
    fireEvent.keyDown(input, { key: "Enter", keyCode: 229 });
    expect(actions.filter((a) => a.type === "sendMessage")).toHaveLength(1);

    // Enter & Escape during compositionStart do not submit or close the bar.
    fireEvent.compositionStart(input);
    fireEvent.keyDown(input, { key: "Enter" });
    fireEvent.keyDown(window, { key: "Escape" });
    expect(actions.filter((a) => a.type === "sendMessage")).toHaveLength(1);
    expect(actions.filter((a) => a.type === "closeBar")).toHaveLength(0);
    fireEvent.compositionEnd(input, { target: { value: "你好" } });

    // Escape with keyCode 229 does not close the bar.
    fireEvent.keyDown(window, { key: "Escape", keyCode: 229 });
    expect(actions.filter((a) => a.type === "closeBar")).toHaveLength(0);

    // After composition ends, normal Enter submits.
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(actions.filter((a) => a.type === "sendMessage")).toHaveLength(2));

    // 5. resizeBar is deduplicated when unchanged, and re-emits after hide/reshow.
    const resizeCountBefore = actions.filter((a) => a.type === "resizeBar").length;
    push(sampleState({ barVisible: true, reply: null }));
    await Promise.resolve();
    expect(actions.filter((a) => a.type === "resizeBar")).toHaveLength(resizeCountBefore);

    push(sampleState({ barVisible: false, reply: null }));
    push(sampleState({ barVisible: true, reply: null }));
    await waitFor(() =>
      expect(actions.filter((a) => a.type === "resizeBar").length).toBeGreaterThan(
        resizeCountBefore,
      ),
    );
  });

  it("offers Start voice chat while idle and starts the active Bot", async () => {
    const actions: CompanionAction[] = [];
    installBridge(sampleState(), actions);
    const view = render(() => <CompanionBar />);
    const start = await view.findByRole("button", { name: "Start voice chat" });
    await waitFor(() => expect((start as HTMLButtonElement).disabled).toBe(false));
    expect(view.queryByRole("button", { name: "Mute" })).toBeNull();
    fireEvent.click(start);
    await waitFor(() => expect(actions).toContainEqual({ type: "startVoice", botId: "b1" }));
  });

  it("shows active call controls with Bot name, phase, mute toggle, and hang up while keeping the composer usable", async () => {
    const actions: CompanionAction[] = [];
    const { push } = installBridge(
      sampleState({
        voice: {
          active: true,
          botId: "b2",
          phase: "listening",
          muted: false,
          canVoice: true,
          canDictate: true,
        },
      }),
      actions,
    );
    const view = render(() => <CompanionBar />);
    await waitFor(() => expect(view.getByText("Dev")).toBeTruthy());
    expect(view.getByText("Listening")).toBeTruthy();
    expect(view.getByRole("region", { name: "Voice call" })).toBeTruthy();
    expect(view.queryByRole("button", { name: "Start voice chat" })).toBeNull();

    const mute = view.getByRole("button", { name: "Mute" });
    expect(mute.getAttribute("aria-pressed")).toBe("false");
    const hangUp = view.getByRole("button", { name: "Hang up" });
    const input = view.getByRole("textbox") as HTMLTextAreaElement;
    expect(view.getByRole("button", { name: "Voice input" })).toBeTruthy();

    // Text, send, and dictation remain usable during a live call; the start
    // voice button stays hidden even when the draft makes Send available.
    fireEvent.input(input, { target: { value: "side question" } });
    await waitFor(() => expect(view.getByRole("button", { name: "Send" })).toBeTruthy());
    expect(view.queryByRole("button", { name: "Start voice chat" })).toBeNull();

    fireEvent.click(mute);
    expect(actions).toContainEqual({ type: "setVoiceMuted", muted: true });

    push(
      sampleState({
        voice: {
          active: true,
          botId: "b2",
          phase: "speaking",
          muted: true,
          canVoice: true,
          canDictate: true,
        },
      }),
    );
    await waitFor(() => expect(view.getByRole("button", { name: "Unmute" })).toBeTruthy());
    expect(view.getByRole("button", { name: "Unmute" }).getAttribute("aria-pressed")).toBe("true");
    expect(view.getByText("Speaking")).toBeTruthy();
    fireEvent.click(view.getByRole("button", { name: "Unmute" }));
    expect(actions).toContainEqual({ type: "setVoiceMuted", muted: false });
    fireEvent.click(hangUp);
    expect(actions).toContainEqual({ type: "stopVoice" });
    expect(view.getByRole("textbox")).toBeTruthy();
    expect(view.getByRole("button", { name: "Voice input" })).toBeTruthy();
  });

  it("retires call controls on failure and offers retry plus Open in Neha", async () => {
    const actions: CompanionAction[] = [];
    installBridge(
      sampleState({
        voice: {
          active: true,
          botId: "b2",
          phase: "failed",
          muted: false,
          canVoice: true,
          canDictate: true,
        },
      }),
      actions,
    );
    const view = render(() => <CompanionBar />);
    await waitFor(() =>
      expect(view.getByText("The voice call ended. Start again or open Neha.")).toBeTruthy(),
    );
    expect(view.queryByRole("button", { name: "Mute" })).toBeNull();
    expect(view.queryByRole("button", { name: "Unmute" })).toBeNull();
    expect(view.queryByRole("button", { name: "Hang up" })).toBeNull();
    const start = view.getByRole("button", { name: "Start voice chat" });
    expect((start as HTMLButtonElement).disabled).toBe(false);
    fireEvent.click(start);
    expect(actions).toContainEqual({ type: "startVoice", botId: "b1" });
    fireEvent.click(view.getByRole("button", { name: "Open in Neha" }));
    expect(actions).toContainEqual({ type: "openMain" });
  });

  it("shows the owning Space and Bot name for a live call from another Space", async () => {
    const actions: CompanionAction[] = [];
    installBridge(
      sampleState({
        multiSpace: true,
        activeSpaceKey: "local",
        spaces: [
          { key: "local", label: "This computer", active: true },
          { key: "space-b", label: "Study", active: false },
        ],
        bots: [
          {
            id: "b1",
            name: "Neha",
            state: "idle",
            waiting: 0,
            primary: true,
            chatId: "c1",
          },
        ],
        voice: {
          active: true,
          botId: "b2",
          botName: "Planner",
          spaceKey: "space-b",
          spaceLabel: "Study",
          phase: "listening",
          muted: false,
          canVoice: true,
          canDictate: true,
        },
      }),
      actions,
    );
    const view = render(() => <CompanionBar />);
    await waitFor(() => expect(view.getByText("Planner")).toBeTruthy());
    expect(view.getByText("In Study")).toBeTruthy();
    expect(view.getByRole("button", { name: "Hang up" })).toBeTruthy();
    expect(view.queryByRole("button", { name: "Start voice chat" })).toBeNull();
    fireEvent.click(view.getByRole("button", { name: "Hang up" }));
    expect(actions).toContainEqual({ type: "stopVoice" });
  });

  it("localizes the live call status and controls", async () => {
    flush(() => setLocale("zh-CN"));
    try {
      installBridge(
        sampleState({
          voice: {
            active: true,
            botId: "b2",
            phase: "speaking",
            muted: true,
            canVoice: true,
            canDictate: true,
          },
        }),
      );
      const view = render(() => <CompanionBar />);
      await waitFor(() => expect(view.getByText("正在说")).toBeTruthy());
      expect(view.getByText("Dev")).toBeTruthy();
      expect(view.getByRole("region", { name: "语音通话" })).toBeTruthy();
      expect(view.getByRole("button", { name: "取消静音" }).getAttribute("aria-pressed")).toBe(
        "true",
      );
      expect(view.getByRole("button", { name: "挂断" })).toBeTruthy();
    } finally {
      flush(() => setLocale("en-US"));
    }
  });

  it("keeps active call controls available at 320 and 390 widths and under reduced motion", async () => {
    const device = stubMatchMedia({
      width: 320,
      queries: { "(prefers-reduced-motion: reduce)": true },
    });
    installBridge(
      sampleState({
        voice: {
          active: true,
          botId: "b2",
          phase: "working",
          muted: false,
          canVoice: true,
          canDictate: true,
        },
      }),
    );
    for (const width of [320, 390]) {
      device.setWidth(width);
      const view = render(() => <CompanionBar />);
      await waitFor(() => expect(view.getByText("Working")).toBeTruthy());
      expect(view.getByText("Dev")).toBeTruthy();
      expect(view.getByRole("button", { name: "Mute" })).toBeTruthy();
      expect(view.getByRole("button", { name: "Hang up" })).toBeTruthy();
      view.unmount();
    }
  });

  it("exits in-bar dictation cleanly on microphone unplug or MediaRecorder error", async () => {
    const actions: CompanionAction[] = [];
    installBridge(sampleState({ barVisible: true }), actions);

    type TrackListener = () => void;
    const refs: {
      trackEnded: TrackListener | null;
      recorder: {
        onerror: ((event: Event) => void) | null;
        onstop: (() => void) | null;
        ondataavailable: ((event: { data: Blob }) => void) | null;
        state: string;
        stop: () => void;
      } | null;
    } = { trackEnded: null, recorder: null };

    const origMediaDevices = Object.getOwnPropertyDescriptor(navigator, "mediaDevices");
    const origMediaRecorder = globalThis.MediaRecorder;
    const origAudioContext = globalThis.AudioContext;

    class StubMediaRecorder {
      static isTypeSupported = () => true;
      mimeType = "audio/webm;codecs=opus";
      state = "inactive";
      ondataavailable: ((event: { data: Blob }) => void) | null = null;
      onerror: ((event: Event) => void) | null = null;
      onstop: (() => void) | null = null;
      constructor() {
        refs.recorder = this;
      }
      start() {
        this.state = "recording";
      }
      stop() {
        if (this.state === "inactive") return;
        this.state = "inactive";
        this.ondataavailable?.({ data: new Blob(["voice"], { type: "audio/webm" }) });
        this.onstop?.();
      }
    }

    Object.defineProperty(navigator, "mediaDevices", {
      configurable: true,
      value: {
        getUserMedia: vi.fn(async () => ({
          getTracks: () => [
            {
              stop: vi.fn(),
              addEventListener: (event: string, listener: TrackListener) => {
                if (event === "ended") refs.trackEnded = listener;
              },
              removeEventListener: vi.fn(),
            },
          ],
        })),
      },
    });
    Object.defineProperty(globalThis, "MediaRecorder", {
      configurable: true,
      value: StubMediaRecorder,
    });
    Object.defineProperty(globalThis, "AudioContext", {
      configurable: true,
      value: undefined,
    });

    try {
      const view = render(() => <CompanionBar />);
      // Wait for initial companion state to hydrate so activeBot() is ready.
      await view.findByRole("button", { name: "Switch Bot (Neha)" });
      const micBtn = await view.findByRole("button", { name: "Voice input" });

      // 1. Track ended (mic unplugged) finishes the recording and submits it for transcription.
      fireEvent.click(micBtn);
      await waitFor(() => expect(refs.recorder?.state).toBe("recording"));
      refs.trackEnded?.();
      await waitFor(() =>
        expect(actions.some((action) => action.type === "transcribeDictation")).toBe(true),
      );

      // Cancel transcribing to return to idle, then test MediaRecorder.onerror.
      fireEvent.keyDown(window, { key: "Escape" });
      await waitFor(() => expect(view.getByRole("button", { name: "Voice input" })).toBeTruthy());

      // 2. MediaRecorder error exits recording cleanly with a failure notice instead of hanging.
      fireEvent.click(view.getByRole("button", { name: "Voice input" }));
      await waitFor(() => expect(refs.recorder?.state).toBe("recording"));
      refs.recorder?.onerror?.(new Event("error"));
      await waitFor(() => expect(view.getByRole("alert")).toBeTruthy());
      expect(view.getByRole("button", { name: "Voice input" })).toBeTruthy();
      view.unmount();
    } finally {
      if (origMediaDevices) {
        Object.defineProperty(navigator, "mediaDevices", origMediaDevices);
      } else {
        Reflect.deleteProperty(navigator, "mediaDevices");
      }
      Object.defineProperty(globalThis, "MediaRecorder", {
        configurable: true,
        value: origMediaRecorder,
      });
      Object.defineProperty(globalThis, "AudioContext", {
        configurable: true,
        value: origAudioContext,
      });
    }
  });
});
