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

    // SVG scrim renders an evenodd cutout path around the highlighted target.
    const scrimPath = view.container.querySelector<SVGPathElement>("svg path[fill-rule='evenodd']");
    expect(scrimPath).toBeTruthy();
    expect(scrimPath?.getAttribute("d")).toContain("M 200 140 H 680 V 360 H 200 Z");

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

    // Holding Shift keeps the picker open for multi-block selection.
    fireEvent.pointerDown(root, { button: 0, clientX: 310, clientY: 220 });
    fireEvent.pointerUp(root, { button: 0, clientX: 312, clientY: 221, shiftKey: true });
    expect(actions).toContainEqual({ type: "pickerSelect", x: 312, y: 221, keepOpen: true });

    // Drag >= 8px crops a custom rectangle and notifies bar-dodge state.
    fireEvent.pointerDown(root, { button: 0, clientX: 100, clientY: 80 });
    fireEvent.pointerMove(root, { clientX: 260, clientY: 200 });
    await waitFor(() =>
      expect(view.container.querySelector(".companion-picker__drag")).toBeTruthy(),
    );
    expect(actions).toContainEqual({ type: "setPickerDragging", active: true });
    fireEvent.pointerUp(root, { button: 0, clientX: 260, clientY: 200 });
    expect(actions).toContainEqual({ type: "setPickerDragging", active: false });
    expect(actions).toContainEqual({
      type: "pickerSelectRect",
      bounds: { x: 100, y: 80, width: 160, height: 120 },
    });

    // Right click cancels picking without destroying a Pinned bar.
    fireEvent.contextMenu(root);
    expect(actions).toContainEqual({ type: "pickerCancel", closeIfEmpty: true });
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

  it("displays selected chip counts (n/4 and full cap) and live drag dimensions", async () => {
    const listeners = new Set<(state: CompanionState) => void>();
    const makeChip = (id: string) => ({
      id,
      appName: "Chrome",
      windowTitle: "Exam",
      role: "region",
      label: id,
      url: null,
      textPreview: "",
      bounds: { x: 0, y: 0, width: 100, height: 80 },
      image: null,
    });
    const baseState = (): CompanionState => ({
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
        permissions: { supported: true, accessibility: true, screenRecording: true, checked: true },
        target: null,
        capturing: false,
        error: null,
      },
      contexts: [makeChip("c1"), makeChip("c2")],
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
    });

    window.nehaCompanion = {
      getState: vi.fn(async () => baseState()),
      onState: (cb) => {
        listeners.add(cb);
        return () => listeners.delete(cb);
      },
      act: vi.fn(async () => ({ ok: true })),
      getPreferences: async () => null,
      onPreferencesChanged: () => () => {},
      platform: "darwin",
    };

    const view = render(() => <CompanionPicker />);
    expect(await view.findByText("2/4 selected")).toBeTruthy();

    for (const fn of listeners) {
      fn({
        ...baseState(),
        contexts: [makeChip("c1"), makeChip("c2"), makeChip("c3"), makeChip("c4")],
      });
    }
    expect(await view.findByText("4/4 selected (next replaces oldest)")).toBeTruthy();

    // Dragging renders live pixel dimensions readout.
    const picker = view.getByRole("application");
    fireEvent.pointerDown(picker, { button: 0, clientX: 20, clientY: 10, pointerId: 1 });
    fireEvent.pointerMove(picker, { clientX: 220, clientY: 30, pointerId: 1 });
    expect(await view.findByText("200 × 20")).toBeTruthy();
  });

  it("suppresses coarse fallback clicks, supports thin drags and aborted drags without click fallthrough, and handles Alt/Escape", async () => {
    const actions: CompanionAction[] = [];
    const compact = pickerState({ platform: "win32" });
    const coarseState = pickerState({
      platform: "win32",
      picker: {
        active: true,
        permissions: { supported: true, accessibility: true, screenRecording: true, checked: true },
        target: {
          pid: 42,
          appName: "Microsoft Edge",
          windowTitle: "Exam.pdf",
          role: "document",
          label: "Exam.pdf",
          url: null,
          textPreview: "",
          bounds: { x: 0, y: 60, width: 1200, height: 780 },
          isPassword: false,
          coarse: true,
          level: 0,
          maxLevel: 0,
        },
        capturing: false,
        error: null,
      },
    });
    const listeners = new Set<(state: CompanionState) => void>();
    window.nehaCompanion = {
      getState: vi.fn(async () => compact),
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
      platform: "win32",
    };

    const view = render(() => <CompanionPicker />);
    const picker = view.getByRole("application");
    // Prove state is hydrated with a visible compact target before transitioning to coarse.
    expect(await view.findByText("Visual Studio Code")).toBeTruthy();

    flush(() => {
      for (const fn of listeners) fn(coarseState);
    });

    // Coarse fallback stays quiet: previous pill clears, coarse app pill stays hidden,
    // and single click does not capture.
    expect(view.queryByText("Visual Studio Code")).toBeNull();
    expect(view.queryByText("Microsoft Edge")).toBeNull();
    fireEvent.pointerDown(picker, { button: 0, clientX: 300, clientY: 300, pointerId: 1 });
    fireEvent.pointerUp(picker, { button: 0, clientX: 301, clientY: 301, pointerId: 1 });
    expect(actions.filter((a) => a.type === "pickerSelect")).toHaveLength(0);

    // Thin 6px-tall drag right over the coarse fallback commits pickerSelectRect.
    fireEvent.pointerDown(picker, { button: 0, clientX: 100, clientY: 200, pointerId: 2 });
    fireEvent.pointerMove(picker, { clientX: 340, clientY: 206, pointerId: 2 });
    expect(await view.findByText("240 × 6")).toBeTruthy();
    fireEvent.pointerUp(picker, { button: 0, clientX: 340, clientY: 206, pointerId: 2 });
    expect(actions).toContainEqual({
      type: "pickerSelectRect",
      bounds: { x: 100, y: 200, width: 240, height: 6 },
    });

    // Switch back to the compact non-coarse target to verify aborted thin drag & Alt suppression.
    flush(() => {
      for (const fn of listeners) fn(compact);
    });
    expect(view.getByText("Visual Studio Code")).toBeTruthy();

    // Dragging horizontally 40px with only 3px height enters drag mode and aborts cleanly
    // without falling through to pickerSelect on the background block.
    actions.length = 0;
    fireEvent.pointerDown(picker, { button: 0, clientX: 240, clientY: 180, pointerId: 3 });
    fireEvent.pointerMove(picker, { clientX: 280, clientY: 183, pointerId: 3 });
    fireEvent.pointerUp(picker, { button: 0, clientX: 280, clientY: 183, pointerId: 3 });
    expect(actions.filter((a) => a.type === "pickerSelect")).toHaveLength(0);
    expect(actions.filter((a) => a.type === "pickerSelectRect")).toHaveLength(0);

    // Holding Alt hides the highlight and suppresses hover; releasing Alt refreshes hover.
    actions.length = 0;
    fireEvent.pointerMove(picker, { clientX: 250, clientY: 190 });
    actions.length = 0;
    flush(() => fireEvent.keyDown(window, { key: "Alt" }));
    expect(view.queryByText("Visual Studio Code")).toBeNull();
    fireEvent.pointerMove(picker, { clientX: 260, clientY: 195, altKey: true });
    expect(actions.filter((a) => a.type === "pickerHover")).toHaveLength(0);
    flush(() => fireEvent.keyUp(window, { key: "Alt" }));
    expect(actions).toContainEqual({ type: "pickerHover", x: 260, y: 195 });

    // Pressing Escape cancels picking without closing the Quick Ask bar.
    actions.length = 0;
    fireEvent.keyDown(window, { key: "Escape" });
    expect(actions).toContainEqual({ type: "pickerCancel", closeIfEmpty: false });
  });
});
