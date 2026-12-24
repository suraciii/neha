import { fireEvent, render, waitFor } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { CompanionAction, CompanionBridge, CompanionState } from "@/shared/desktop";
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
        picture: { engine: "gummy", material: "raspberry" },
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
    delete window.nehaCompanion;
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
    expect(actions).toContainEqual({ type: "openBar" });

    // Right click asks the main process to show the native orb menu.
    fireEvent.contextMenu(btn);
    expect(actions).toContainEqual({ type: "openOrbMenu" });
  });
});
