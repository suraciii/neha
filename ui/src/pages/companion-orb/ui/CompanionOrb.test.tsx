import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { CompanionAction, CompanionBridge, CompanionState } from "@/shared/desktop";
import { setTheme, THEME_MEDIA_QUERY } from "@/shared/lib/interaction";
import { stubMatchMedia } from "@/test/browserEnv";
import CompanionOrb from "./CompanionOrb";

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

describe("CompanionOrb", () => {
  afterEach(() => {
    cleanup();
    delete window.nehaCompanion;
    flush(() => setTheme("system"));
  });

  it("renders the active Bot on the desktop-orb surface, opens bar on click, and opens native menu on right-click", async () => {
    const actions: CompanionAction[] = [];
    const bridge: CompanionBridge = {
      getState: vi.fn(async () => sampleState()),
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

    const view = render(() => <CompanionOrb />);
    await waitFor(() => expect(view.container.querySelector(".bav--desktop-orb")).not.toBeNull());

    const btn = view.container.querySelector<HTMLButtonElement>(".companion-orb__btn");
    if (!btn) throw new Error("missing companion orb button");
    expect(btn.getAttribute("aria-label")).toContain("Neha");

    // Left click without drag opens Quick Ask bar.
    fireEvent.pointerDown(btn, { button: 0, screenX: 100, screenY: 100, pointerId: 1 });
    fireEvent.pointerUp(window, { screenX: 100, screenY: 100 });
    expect(actions).toContainEqual({ type: "toggleBarFromOrb" });

    // Right click asks the main process to show the native orb menu.
    fireEvent.contextMenu(btn);
    expect(actions).toContainEqual({ type: "openOrbMenu" });
  });

  it("treats slight pointer jitter as a single click, supports keyboard and fallback click, and drags cleanly past the threshold", () => {
    const actions: CompanionAction[] = [];
    const bridge: CompanionBridge = {
      getState: vi.fn(async () => sampleState()),
      onState: () => () => {},
      act: vi.fn(async (action) => {
        actions.push(action);
        return { ok: true };
      }),
      getPreferences: async () => null,
      onPreferencesChanged: () => () => {},
      platform: "win32",
    };
    window.nehaCompanion = bridge;

    const view = render(() => <CompanionOrb />);
    const btn = view.getByRole("button");
    const captureSpy = vi.fn();
    Object.defineProperty(btn, "setPointerCapture", { value: captureSpy, configurable: true });

    // 6px jitter stays under the 8px drag threshold and deduplicates the trailing synthetic click.
    fireEvent.pointerDown(btn, { button: 0, screenX: 100, screenY: 100, pointerId: 1 });
    fireEvent.pointerMove(window, { screenX: 106, screenY: 100, pointerId: 1 });
    fireEvent.pointerUp(window, { screenX: 106, screenY: 100, pointerId: 1 });
    fireEvent.click(btn, { detail: 1 });
    expect(captureSpy).toHaveBeenCalledWith(1);
    expect(actions).toEqual([{ type: "startOrbDrag" }, { type: "toggleBarFromOrb" }]);

    // Keyboard activation (detail === 0) works even immediately after a pointer click.
    actions.length = 0;
    fireEvent.click(btn, { detail: 0 });
    expect(actions).toEqual([{ type: "toggleBarFromOrb" }]);

    // Dragging past 8px moves from the press anchor and suppresses the trailing pointer click.
    actions.length = 0;
    fireEvent.pointerDown(btn, { button: 0, screenX: 100, screenY: 100, pointerId: 2 });
    fireEvent.pointerMove(window, { screenX: 120, screenY: 105, pointerId: 2 });
    fireEvent.pointerUp(window, { screenX: 120, screenY: 105, pointerId: 2 });
    fireEvent.click(btn, { detail: 1 });
    expect(actions).toEqual([
      { type: "startOrbDrag" },
      { type: "moveOrb", dx: 20, dy: 5 },
      { type: "saveOrbPosition", dx: 0, dy: 0 },
    ]);
  });

  it("finalizes dragging cleanly on blur, pointercancel, and re-entrant pointerdown without sticking", () => {
    const actions: CompanionAction[] = [];
    const bridge: CompanionBridge = {
      getState: vi.fn(async () => sampleState()),
      onState: () => () => {},
      act: vi.fn(async (action) => {
        actions.push(action);
        return { ok: true };
      }),
      getPreferences: async () => null,
      onPreferencesChanged: () => () => {},
      platform: "win32",
    };
    window.nehaCompanion = bridge;

    const view = render(() => <CompanionOrb />);
    const btn = view.getByRole("button");

    // Blur mid-drag saves the orb position and clears the dragging state.
    flush(() => {
      fireEvent.pointerDown(btn, { button: 0, screenX: 100, screenY: 100, pointerId: 1 });
      fireEvent.pointerMove(window, { screenX: 120, screenY: 100, pointerId: 1 });
    });
    expect(btn.classList.contains("is-dragging")).toBe(true);
    flush(() => fireEvent.blur(window));
    expect(btn.classList.contains("is-dragging")).toBe(false);
    expect(actions).toEqual([
      { type: "startOrbDrag" },
      { type: "moveOrb", dx: 20, dy: 0 },
      { type: "saveOrbPosition", dx: 0, dy: 0 },
    ]);

    // A re-entrant pointerdown mid-drag settles the first drag cleanly and clears is-dragging.
    actions.length = 0;
    flush(() => {
      fireEvent.pointerDown(btn, { button: 0, screenX: 100, screenY: 100, pointerId: 2 });
      fireEvent.pointerMove(window, { screenX: 120, screenY: 100, pointerId: 2 });
    });
    expect(btn.classList.contains("is-dragging")).toBe(true);
    flush(() =>
      fireEvent.pointerDown(btn, { button: 0, screenX: 120, screenY: 100, pointerId: 3 }),
    );
    expect(btn.classList.contains("is-dragging")).toBe(false);
    fireEvent.pointerUp(window, { screenX: 120, screenY: 100, pointerId: 3 });
    expect(actions).toEqual([
      { type: "startOrbDrag" },
      { type: "moveOrb", dx: 20, dy: 0 },
      { type: "saveOrbPosition", dx: 0, dy: 0 },
      { type: "startOrbDrag" },
      { type: "toggleBarFromOrb" },
    ]);
  });

  it("defaults to the vermilion brand die when disconnected and disables scale breathing for vermilion", async () => {
    const listeners: Array<(next: CompanionState) => void> = [];
    const bridge: CompanionBridge = {
      getState: vi.fn(async () => sampleState({ bots: [], activeBotId: null })),
      onState: (cb) => {
        listeners.push(cb);
        return () => {};
      },
      act: vi.fn(async () => ({ ok: true })),
      getPreferences: async () => null,
      onPreferencesChanged: () => () => {},
      platform: "darwin",
    };
    window.nehaCompanion = bridge;

    const view = render(() => <CompanionOrb />);
    await waitFor(() =>
      expect(
        view.container.querySelector("[data-avatar-engine]")?.getAttribute("data-avatar-engine"),
      ).toBe("vermilion"),
    );

    // Vermilion working state stays calm without CSS scale breathing.
    for (const listener of listeners) {
      listener(
        sampleState({
          bots: [
            {
              id: "b1",
              name: "Neha",
              picture: { engine: "vermilion" },
              state: "working",
              waiting: 0,
              primary: true,
              chatId: "c1",
            },
          ],
        }),
      );
    }
    await waitFor(() =>
      expect(
        view.container.querySelector("[data-avatar-engine]")?.classList.contains("bav--working"),
      ).toBe(true),
    );
    expect(view.getByRole("button").classList.contains("is-working")).toBe(false);
  });

  it("follows live OS theme changes while mounted and cleans up on unmount", () => {
    const device = stubMatchMedia({ theme: "light" });
    try {
      flush(() => setTheme("system"));
      const view = render(() => <CompanionOrb />);
      expect(document.documentElement.dataset.theme).toBe("light");
      flush(() => device.setTheme("dark"));
      expect(document.documentElement.dataset.theme).toBe("dark");
      view.unmount();
      expect(device.listenerCount(THEME_MEDIA_QUERY)).toBe(0);
    } finally {
      device.restore();
    }
  });
});
