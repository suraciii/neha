import { createRoot, createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";
import {
  CHAT_MIN_WIDTH,
  createPaneWidths,
  PANEL_CLOSE_BELOW,
  type PaneSide,
  type PaneStorage,
  type PaneWidths,
  ROSTER_COLLAPSE_BELOW,
  ROSTER_EXPAND_AT,
  ROSTER_FOLDED_WIDTH,
  ROSTER_PANE,
} from "./paneWidths";

const disposers: Array<() => void> = [];

afterEach(() => {
  while (disposers.length > 0) disposers.pop()?.();
});

function memoryStorage(): PaneStorage & { contents(): string | null } {
  let contents: string | null = null;
  return {
    getItem: () => contents,
    setItem: (_key, value) => {
      contents = value;
    },
    removeItem: () => {
      contents = null;
    },
    contents: () => contents,
  };
}

function setup(initialViewport = 1440, storage: PaneStorage = memoryStorage()) {
  const [viewport, setViewport] = createSignal(initialViewport);
  let layout!: PaneWidths;
  const dispose = createRoot((end) => {
    layout = createPaneWidths({ viewport, storage });
    return end;
  });
  disposers.push(dispose);
  return { layout, setViewport, storage };
}

function setWidth(layout: PaneWidths, side: PaneSide, width: number): void {
  flush(() => layout.commit(side, width));
}

describe("the shell's pane widths", () => {
  it("remembers each column's width independently", () => {
    const storage = memoryStorage();
    const first = setup(1600, storage);
    expect(first.layout.width("roster")).toBe(316);
    expect(first.layout.width("panel")).toBe(320);

    setWidth(first.layout, "roster", 380);
    setWidth(first.layout, "panel", 500);
    expect(storage.contents()).toBe(JSON.stringify({ roster: 380, panel: 500 }));

    flush(() => first.layout.reset("panel"));
    expect(first.layout.width("panel")).toBe(320);
    expect(storage.contents()).toBe(JSON.stringify({ roster: 380 }));

    const second = setup(1600, storage);
    expect(second.layout.width("roster")).toBe(380);
    expect(second.layout.width("panel")).toBe(320);
  });

  it("keeps a docked detail narrower than the Chat and within the reading floor", () => {
    const { layout } = setup(1280);
    flush(() => layout.setPanelVisible(true));
    expect(layout.layout().panelPlacement).toBe("dock");
    expect(layout.limit("panel")).toBe(482);

    setWidth(layout, "panel", 9999);
    expect(layout.width("panel")).toBe(482);
    expect(layout.width("roster")).toBe(316);
    expect(layout.layout().chat).toBe(482);
    expect(layout.layout().chat).toBeGreaterThanOrEqual(CHAT_MIN_WIDTH);
    expect(layout.limit("roster")).toBe(316);

    setWidth(layout, "roster", 300);
    expect(layout.width("roster")).toBe(300);
    expect(layout.limit("panel")).toBe(490);
  });

  it("lets the Chat grow without pushing the docked detail off its remembered width", () => {
    const { layout } = setup(1440);
    flush(() => layout.setPanelVisible(true));
    setWidth(layout, "panel", 560);
    expect(layout.limit("roster")).toBe(320);

    setWidth(layout, "roster", 9999);
    expect(layout.width("roster")).toBe(320);
    expect(layout.width("panel")).toBe(560);
    expect(layout.layout().chat).toBe(560);
  });

  it("uses an overlay at 1047 and docks the minimum detail at 1048", () => {
    const { layout, setViewport } = setup(1047);
    flush(() => layout.setPanelVisible(true));
    expect(layout.layout().roster).toBe(288);
    expect(layout.layout().panelPlacement).toBe("overlay");
    expect(layout.layout().panel).toBe(320);
    expect(layout.layout().chat).toBe(759);

    flush(() => setViewport(1048));
    expect(layout.layout().panelPlacement).toBe("dock");
    expect(layout.layout().panel).toBe(280);
    expect(layout.layout().chat).toBe(480);
  });

  it("turns a 1024 overlay into a dock after the Roster folds", () => {
    const { layout } = setup(1024);
    flush(() => layout.setPanelVisible(true));
    expect(layout.layout().panelPlacement).toBe("overlay");
    expect(layout.layout().roster).toBe(288);

    flush(() => layout.setRosterCollapsed(true));
    expect(layout.layout().roster).toBe(88);
    expect(layout.layout().panelPlacement).toBe("dock");
    expect(layout.layout().chat).toBe(616);
    expect(layout.layout().panel).toBe(320);

    flush(() => layout.setRosterCollapsed(false));
    expect(layout.layout().panelPlacement).toBe("overlay");
    expect(layout.layout().roster).toBe(288);
  });

  it("uses the compact Roster default below the shell's compact width", () => {
    const { layout, setViewport } = setup(1000);
    expect(layout.width("roster")).toBe(288);
    expect(layout.limit("roster")).toBe(ROSTER_PANE.max);
    flush(() => setViewport(1440));
    expect(layout.width("roster")).toBe(316);
  });

  it("uses fixed phone and tablet detail widths and the 900px boundary", () => {
    const { layout, setViewport } = setup(390);
    flush(() => layout.setPanelVisible(true));
    expect(layout.layout().panelPlacement).toBe("full");
    expect(layout.layout().panel).toBe(320);

    for (const width of [560, 767]) {
      flush(() => setViewport(width));
      expect(layout.layout().panelPlacement).toBe("overlay");
      expect(layout.layout().panel).toBe(320);
      expect(layout.layout().chat).toBe(width);
      expect(layout.width("roster")).toBe(0);
    }
    for (const [width, chat] of [
      [768, 448],
      [820, 500],
      [900, 580],
    ] as const) {
      flush(() => setViewport(width));
      expect(layout.layout().panelPlacement).toBe("dock");
      expect(layout.layout().panel).toBe(320);
      expect(layout.layout().chat).toBe(chat);
    }
    flush(() => setViewport(901));
    expect(layout.layout().roster).toBe(288);
    expect(layout.layout().panelPlacement).toBe("overlay");
  });

  it("ignores unreadable remembered widths", () => {
    const invalid = setup(1440, {
      getItem: () => "{not json",
      setItem: () => undefined,
      removeItem: () => undefined,
    });
    expect(invalid.layout.width("roster")).toBe(316);

    const wrongTypes = setup(1440, {
      getItem: () => JSON.stringify({ roster: "wide", panel: -4 }),
      setItem: () => undefined,
      removeItem: () => undefined,
    });
    expect(wrongTypes.layout.width("roster")).toBe(316);
    expect(wrongTypes.layout.width("panel")).toBe(320);

    const oversized = setup(1440, {
      getItem: () => JSON.stringify({ roster: 9999 }),
      setItem: () => undefined,
      removeItem: () => undefined,
    });
    expect(oversized.layout.width("roster")).toBe(ROSTER_PANE.max);
  });

  it("shows a drag without storing it until release, and cancels cleanly", () => {
    const storage = memoryStorage();
    const { layout } = setup(1600, storage);
    flush(() => layout.setPanelVisible(true));
    flush(() => layout.preview("roster", 400));
    expect(layout.width("roster")).toBe(400);
    expect(storage.contents()).toBeNull();

    flush(() => layout.preview("roster", null));
    expect(layout.width("roster")).toBe(316);

    setWidth(layout, "roster", 400);
    expect(layout.width("roster")).toBe(400);
    expect(storage.contents()).toBe(JSON.stringify({ roster: 400 }));
  });

  it("folds the Roster below the request threshold and reopens it with hysteresis", () => {
    const storage = memoryStorage();
    const { layout } = setup(1440, storage);
    flush(() => layout.setPanelVisible(true));
    const start = layout.width("roster");

    flush(() => layout.preview("roster", ROSTER_COLLAPSE_BELOW - 1));
    expect(layout.layout().rosterCollapsed).toBe(true);
    expect(layout.width("roster")).toBe(88);
    flush(() => layout.preview("roster", ROSTER_EXPAND_AT - 1));
    expect(layout.layout().rosterCollapsed).toBe(true);
    expect(layout.width("roster")).toBe(88);
    flush(() => layout.preview("roster", ROSTER_EXPAND_AT));
    expect(layout.layout().rosterCollapsed).toBe(false);
    expect(layout.width("roster")).toBe(240);
    // The expanded state stays across the hysteresis band.
    flush(() => layout.preview("roster", ROSTER_COLLAPSE_BELOW + 1));
    expect(layout.layout().rosterCollapsed).toBe(false);
    expect(layout.width("roster")).toBe(240);

    flush(() => layout.preview("roster", ROSTER_COLLAPSE_BELOW - 1));
    flush(() => layout.commit("roster", layout.width("roster")));
    expect(layout.layout().rosterCollapsed).toBe(true);
    expect(JSON.parse(storage.contents() ?? "{}")).toEqual({ rosterCollapsed: true });

    flush(() => layout.setRosterCollapsed(false));
    expect(layout.width("roster")).toBe(start);
    expect(storage.contents()).toBeNull();
  });

  it("keeps the remembered Roster width while folding and restores it on expand", () => {
    const storage = memoryStorage();
    const { layout } = setup(1440, storage);
    setWidth(layout, "roster", 380);
    flush(() => layout.setRosterCollapsed(true));
    expect(layout.width("roster")).toBe(88);
    expect(layout.layout().roster).toBe(88);
    expect(JSON.parse(storage.contents() ?? "{}")).toEqual({
      roster: 380,
      rosterCollapsed: true,
    });

    flush(() => layout.setRosterCollapsed(false));
    expect(layout.width("roster")).toBe(380);
    expect(JSON.parse(storage.contents() ?? "{}")).toEqual({ roster: 380 });
  });

  it("arms a panel close below the request threshold without resizing below its floor", () => {
    const storage = memoryStorage();
    const { layout } = setup(1440, storage);
    flush(() => layout.setPanelVisible(true));
    flush(() => layout.preview("panel", 300));
    expect(layout.width("panel")).toBe(300);
    flush(() => layout.preview("panel", PANEL_CLOSE_BELOW));
    expect(layout.width("panel")).toBe(280);
    expect(layout.willClose("panel")).toBe(false);
    flush(() => layout.preview("panel", PANEL_CLOSE_BELOW - 1));
    expect(layout.width("panel")).toBe(280);
    expect(layout.willClose("panel")).toBe(true);
    // Moving back cancels the close intent until the release.
    flush(() => layout.preview("panel", 300));
    expect(layout.willClose("panel")).toBe(false);

    flush(() => layout.commit("panel", layout.width("panel")));
    expect(JSON.parse(storage.contents() ?? "{}")).toEqual({ panel: 300 });

    flush(() => layout.preview("panel", 100));
    expect(layout.willClose("panel")).toBe(true);
    flush(() => layout.commit("panel", layout.width("panel")));
    expect(JSON.parse(storage.contents() ?? "{}")).toEqual({ panel: 300 });

    flush(() => layout.preview("panel", null));
    expect(layout.willClose("panel")).toBe(false);
    expect(layout.width("panel")).toBe(300);
  });

  it("shows a Roster overlay when the sidebar cannot dock and remembers the panel width", () => {
    const { layout } = setup(1200);
    setWidth(layout, "roster", 9999);
    expect(layout.width("roster")).toBe(460);

    flush(() => layout.setPanelVisible(true));
    expect(layout.layout().roster).toBe(460);
    expect(layout.layout().panelPlacement).toBe("overlay");
    expect(layout.layout().panel).toBe(320);

    flush(() => layout.setPanelVisible(false));
    expect(layout.layout().panelPlacement).toBe("hidden");
    expect(layout.layout().chat).toBe(740);
  });

  it("keeps the Roster at its width when the window narrows and restores its preference", () => {
    const { layout, setViewport } = setup(1600);
    flush(() => layout.setPanelVisible(true));
    setWidth(layout, "roster", 460);
    setWidth(layout, "panel", 560);
    expect(layout.layout().roster).toBe(460);
    expect(layout.layout().panel).toBe(560);

    flush(() => setViewport(1280));
    expect(layout.layout().roster).toBe(460);
    expect(layout.layout().panel).toBe(340);
    expect(layout.layout().chat).toBe(480);

    flush(() => setViewport(1600));
    expect(layout.layout().roster).toBe(460);
    expect(layout.layout().panel).toBe(560);
  });
});
