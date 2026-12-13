// The shell's two resizable columns: the Roster at the start edge and the Bot
// sidebar at the end edge. Each keeps its own remembered width, and the
// conversation keeps a reading floor between them.
import { type Accessor, createMemo, createSignal, onSettled } from "solid-js";

export type PaneSide = "roster" | "panel";

export interface PaneSize {
  readonly min: number;
  readonly max: number;
}

export const ROSTER_PANE: PaneSize = { min: 240, max: 460 };
export const PANEL_PANE: PaneSize = { min: 280, max: 560 };

export const ROSTER_WIDTH = 316;
export const COMPACT_ROSTER_WIDTH = 288;
export const PANEL_WIDTH = 320;

/** The narrowest the conversation between the columns may become. */
export const CHAT_MIN_WIDTH = 480;

/** shell.css gives the Roster its compact default below this width. */
export const COMPACT_SHELL_WIDTH = 1080;

export const PANE_WIDTH_STORAGE_KEY = "neha.pane-widths.v1";

/** The parts of Storage this module reads, so a test can supply its own. */
export type PaneStorage = Pick<Storage, "getItem" | "setItem" | "removeItem">;

export interface PaneWidthsOptions {
  /** The shell's content width in CSS pixels. Defaults to the window width. */
  viewport?: Accessor<number>;
  storage?: PaneStorage | null;
  key?: string;
}

export interface PaneWidths {
  width(side: PaneSide): number;
  limit(side: PaneSide): number;
  /** Shows a width while a pointer drags; null drops the preview. */
  preview(side: PaneSide, width: number | null): void;
  /** Stores the width and ends any preview. */
  commit(side: PaneSide, width: number): void;
  /** Forgets the remembered width, returning the column to its default. */
  reset(side: PaneSide): void;
  /** Whether the Bot sidebar is on screen, so the Roster accounts for it. */
  setPanelVisible(visible: boolean): void;
  /** The two custom properties App puts on the shell element. */
  style: Accessor<string>;
}

type StoredWidths = Partial<Record<PaneSide, number>>;

const SIDES: readonly PaneSide[] = ["roster", "panel"];

function sizeOf(side: PaneSide): PaneSize {
  return side === "roster" ? ROSTER_PANE : PANEL_PANE;
}

function clampWidth(width: number, min: number, max: number): number {
  const rounded = Math.round(width);
  return Math.max(Math.min(min, max), Math.min(rounded, max));
}

function parseStored(raw: string | null): StoredWidths {
  if (raw === null) return {};
  try {
    const parsed: unknown = JSON.parse(raw);
    if (parsed === null || typeof parsed !== "object") return {};
    const widths: StoredWidths = {};
    for (const side of SIDES) {
      const width = (parsed as Record<string, unknown>)[side];
      if (typeof width === "number" && Number.isFinite(width) && width > 0) {
        widths[side] = Math.round(width);
      }
    }
    return widths;
  } catch {
    return {};
  }
}

/** localStorage, or null where a browser forbids reading it. */
export function browserStorage(): PaneStorage | null {
  try {
    return window.localStorage;
  } catch {
    return null;
  }
}

/** The window's width, updated as the reader resizes it. */
export function createWindowWidth(): Accessor<number> {
  const [width, setWidth] = createSignal(typeof window === "undefined" ? 0 : window.innerWidth);
  if (typeof window !== "undefined") {
    onSettled(() => {
      const measure = () => setWidth(window.innerWidth);
      window.addEventListener("resize", measure);
      return () => window.removeEventListener("resize", measure);
    });
  }
  return width;
}

export function createPaneWidths(options: PaneWidthsOptions = {}): PaneWidths {
  const viewport = options.viewport ?? createWindowWidth();
  const storage = options.storage === undefined ? browserStorage() : options.storage;
  const key = options.key ?? PANE_WIDTH_STORAGE_KEY;

  const [saved, setSaved] = createSignal<StoredWidths>(readStored());
  const [pending, setPending] = createSignal<{ side: PaneSide; width: number } | null>(null);
  const [panelVisible, setPanelShown] = createSignal(false);

  function readStored(): StoredWidths {
    if (storage === null) return {};
    try {
      return parseStored(storage.getItem(key));
    } catch {
      return {};
    }
  }

  function write(widths: StoredWidths): void {
    setSaved(widths);
    if (storage === null) return;
    try {
      if (widths.roster === undefined && widths.panel === undefined) storage.removeItem(key);
      else storage.setItem(key, JSON.stringify(widths));
    } catch {
      // A browser that refuses storage keeps the width for this visit.
    }
  }

  const defaultWidth = (side: PaneSide): number =>
    side === "roster"
      ? viewport() <= COMPACT_SHELL_WIDTH
        ? COMPACT_ROSTER_WIDTH
        : ROSTER_WIDTH
      : PANEL_WIDTH;

  const desired = (side: PaneSide): number => {
    const size = sizeOf(side);
    return clampWidth(saved()[side] ?? defaultWidth(side), size.min, size.max);
  };

  // Both columns may take the room the Chat does not need. When they ask for
  // more, each gives up a share of its slack; the remembered widths stay, so a
  // wider window restores them.
  const fitted = createMemo(() => {
    const room = Math.max(0, viewport() - CHAT_MIN_WIDTH);
    let roster = desired("roster");
    let panel = desired("panel");
    if (!panelVisible()) return { roster: Math.min(roster, room), panel };
    const extra = roster + panel - room;
    if (extra > 0) {
      const adjustable = roster - ROSTER_PANE.min + (panel - PANEL_PANE.min);
      if (adjustable > 0) {
        roster -= Math.round((extra * (roster - ROSTER_PANE.min)) / adjustable);
        panel = room - roster;
      } else {
        panel = Math.max(0, room - roster);
      }
    }
    return { roster, panel };
  });

  const width = (side: PaneSide): number => {
    const shown = pending();
    return shown !== null && shown.side === side ? shown.width : fitted()[side];
  };

  const limit = (side: PaneSide): number => {
    const room = Math.max(0, viewport() - CHAT_MIN_WIDTH);
    const other = side === "roster" ? (panelVisible() ? fitted().panel : 0) : fitted().roster;
    return Math.max(0, Math.min(sizeOf(side).max, room - other));
  };

  return {
    width,
    limit,
    preview(side, value) {
      const size = sizeOf(side);
      if (value === null || !Number.isFinite(value)) {
        if (pending()?.side === side) setPending(null);
        return;
      }
      setPending({ side, width: clampWidth(value, size.min, limit(side)) });
    },
    commit(side, value) {
      const size = sizeOf(side);
      setPending(null);
      const next = clampWidth(value, size.min, limit(side));
      if (next === fitted()[side]) return;
      // In a fitted window the other pane may be smaller than its saved size.
      // Commit the layout the reader sees, not a second proportional resize.
      const other = side === "roster" ? "panel" : "roster";
      const widths = { ...saved(), [side]: next };
      if (panelVisible() && desired(other) !== fitted()[other]) widths[other] = fitted()[other];
      write(widths);
    },
    reset(side) {
      setPending(null);
      const next = { ...saved() };
      delete next[side];
      write(next);
    },
    setPanelVisible(visible) {
      setPanelShown(visible);
    },
    style: () =>
      `--roster-width: ${Math.round(width("roster"))}px; --panel-width: ${Math.round(width("panel"))}px;`,
  };
}
