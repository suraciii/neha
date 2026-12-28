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
