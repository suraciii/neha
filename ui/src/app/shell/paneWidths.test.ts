import { createRoot, createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";
import {
  CHAT_MIN_WIDTH,
  createPaneWidths,
  type PaneSide,
  type PaneStorage,
  type PaneWidths,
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

  it("keeps the conversation's reading width when a column grows", () => {
    const { layout } = setup(1280);
    flush(() => layout.setPanelVisible(true));
    expect(layout.limit("panel")).toBe(1280 - CHAT_MIN_WIDTH - 316);

    setWidth(layout, "panel", 9999);
    expect(layout.width("panel")).toBe(484);
    expect(layout.width("roster") + layout.width("panel")).toBe(1280 - CHAT_MIN_WIDTH);
    expect(layout.limit("roster")).toBe(316);

    setWidth(layout, "roster", 300);
    expect(layout.width("roster")).toBe(300);
    expect(layout.limit("panel")).toBe(500);
  });

  it("shrinks both columns into a narrow window and restores their memory", () => {
    const { layout, setViewport } = setup(1600);
    flush(() => layout.setPanelVisible(true));
    setWidth(layout, "roster", 9999);
    setWidth(layout, "panel", 9999);
    expect(layout.width("roster")).toBe(460);
    expect(layout.width("panel")).toBe(560);

    flush(() => setViewport(1280));
    // 220px over the room, split over the columns' 220px and 280px of slack.
    expect(layout.width("roster")).toBe(363);
    expect(layout.width("panel")).toBe(437);
    expect(layout.width("roster") + layout.width("panel")).toBe(1280 - CHAT_MIN_WIDTH);

    flush(() => setViewport(1600));
    expect(layout.width("roster")).toBe(460);
    expect(layout.width("panel")).toBe(560);
  });

  it("uses the compact Roster default below the shell's compact width", () => {
    const { layout, setViewport } = setup(1000);
    expect(layout.width("roster")).toBe(288);
    expect(layout.limit("roster")).toBe(ROSTER_PANE.max);
    flush(() => setViewport(1440));
    expect(layout.width("roster")).toBe(316);
  });

  it("does not move a fitted separator backwards at its limit or on release", () => {
    const { layout, setViewport } = setup(1600);
    flush(() => layout.setPanelVisible(true));
    setWidth(layout, "roster", 460);
    setWidth(layout, "panel", 560);
    flush(() => setViewport(1280));
    const edge = layout.width("roster"),
      right = layout.width("panel");
    setWidth(layout, "roster", edge + 8);
    expect(layout.width("roster")).toBe(edge);
    setWidth(layout, "roster", edge - 12);
    expect(layout.width("roster")).toBe(edge - 12);
    expect(layout.width("panel")).toBe(right);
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
    flush(() => layout.preview("roster", 400));
    expect(layout.width("roster")).toBe(400);
    expect(storage.contents()).toBeNull();

    flush(() => layout.preview("roster", null));
    expect(layout.width("roster")).toBe(316);

    setWidth(layout, "roster", 400);
    expect(layout.width("roster")).toBe(400);
    expect(storage.contents()).toBe(JSON.stringify({ roster: 400 }));
  });

  it("reserves room for the Bot sidebar only while it is visible", () => {
    const { layout } = setup(1200);
    setWidth(layout, "roster", 9999);
    expect(layout.width("roster")).toBe(460);

    flush(() => layout.setPanelVisible(true));
    // room 720px: the 60px overrun comes out of both columns' slack.
    expect(layout.width("roster")).toBe(409);
    expect(layout.width("panel")).toBe(311);
    expect(layout.width("roster") + layout.width("panel")).toBe(1200 - CHAT_MIN_WIDTH);

    flush(() => layout.setPanelVisible(false));
    expect(layout.width("roster")).toBe(460);
  });
});
