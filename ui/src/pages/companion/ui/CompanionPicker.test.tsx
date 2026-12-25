import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { CompanionAction, CompanionBridge, CompanionState } from "@/shared/desktop";
import { setTheme, THEME_MEDIA_QUERY } from "@/shared/lib/interaction";
import { stubMatchMedia } from "@/test/browserEnv";
import CompanionPicker from "./CompanionPicker";

function pickerState(overrides: Partial<CompanionState> = {}): CompanionState {
  return {
    activeSpaceKey: "local",
    spaceLabel: "This computer",
    multiSpace: false,
    spaces: [{ key: "local", label: "This computer", active: true }],
    signedIn: true,
    bots: [],
    activeBotId: null,
    reply: null,
    voice: null,
    picker: {
      active: true,
      permissions: { supported: true, accessibility: true, screenRecording: true },
      target: {
        pid: 42,
        appName: "Visual Studio Code",
        windowTitle: "ProfitTicketOrderMap.cs",
        role: "code",
        label: "Build()",
        url: null,
        textPreview: "public void Build()",
        bounds: { x: 200, y: 140, width: 480, height: 220 },
        isPassword: false,
        level: 1,
        maxLevel: 3,
      },
      capturing: false,
      error: null,
    },
    contexts: [],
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

describe("CompanionPicker", () => {
  afterEach(() => {
    cleanup();
    delete window.nehaCompanion;
    flush(() => setTheme("system"));
  });

  it("renders highlight block with app pill, steps on wheel, clicks to select, and drags to crop", async () => {
    const actions: CompanionAction[] = [];
    const bridge: CompanionBridge = {
      getState: vi.fn(async () => pickerState()),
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

    const view = render(() => <CompanionPicker />);
    const root = view.container.querySelector<HTMLDivElement>(".companion-picker");
    if (!root) throw new Error("missing picker root");

    await waitFor(() =>
      expect(view.container.querySelector(".companion-picker__app")?.textContent).toBe(
        "Visual Studio Code",
      ),
    );
    expect(view.container.querySelector(".companion-picker__title")?.textContent).toBe("Build()");
    expect(view.container.querySelector(".companion-picker__depth")?.textContent).toBe("2/4");

    // Hover forwards pointer coordinates.
    fireEvent.pointerMove(root, { clientX: 310, clientY: 220 });
    expect(actions).toContainEqual({ type: "pickerHover", x: 310, y: 220 });

    // Wheel expands/shrinks semantic hierarchy level.
    fireEvent.wheel(root, { deltaY: 120, clientX: 310, clientY: 220 });
    expect(actions).toContainEqual({ type: "pickerStep", delta: 1, x: 310, y: 220 });

    // Single click selects highlighted block.
    fireEvent.pointerDown(root, { button: 0, clientX: 310, clientY: 220 });
    fireEvent.pointerUp(root, { button: 0, clientX: 312, clientY: 221 });
    expect(actions).toContainEqual({ type: "pickerSelect", x: 312, y: 221 });

    // Drag >= 8px crops a custom rectangle.
    fireEvent.pointerDown(root, { button: 0, clientX: 100, clientY: 80 });
    fireEvent.pointerMove(root, { clientX: 260, clientY: 200 });
    await waitFor(() =>
      expect(view.container.querySelector(".companion-picker__drag")).toBeTruthy(),
    );
    fireEvent.pointerUp(root, { button: 0, clientX: 260, clientY: 200 });
    expect(actions).toContainEqual({
      type: "pickerSelectRect",
      bounds: { x: 100, y: 80, width: 160, height: 120 },
    });

    // Right click closes bar cleanly.
    fireEvent.contextMenu(root);
    expect(actions).toContainEqual({ type: "closeBar" });
  });

  it("follows live OS theme changes while mounted and cleans up on unmount", () => {
    const device = stubMatchMedia({ theme: "light" });
    try {
      flush(() => setTheme("system"));
      const view = render(() => <CompanionPicker />);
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
