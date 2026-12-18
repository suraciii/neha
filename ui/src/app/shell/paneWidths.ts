// The shell's two resizable columns: the Roster at the start edge and the Bot
// sidebar at the end edge. The Roster is fixed first; the remaining room decides
// whether the Bot sidebar docks beside the Chat or covers only the Chat.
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
export const ROSTER_FOLDED_WIDTH = 88;
export const PANEL_WIDTH = 320;

/** The narrowest the conversation between the columns may become. */
export const CHAT_MIN_WIDTH = 480;

/** The two width values in the pointer request that fold the Roster. */
export const ROSTER_COLLAPSE_BELOW = 210;
export const ROSTER_EXPAND_AT = 220;

/** The pointer request below which releasing the Bot sidebar closes it. */
export const PANEL_CLOSE_BELOW = 244;

/** The room a docked sidebar needs beside the Roster's reading floor. */
const DETAIL_DOCK_MIN_WIDTH = 760;

/** shell.css gives the Roster its compact default below this width. */
export const COMPACT_SHELL_WIDTH = 1080;

/** The phone/tablet layout boundary used by the shell. */
export const MOBILE_SHELL_WIDTH = 900;
const PHONE_DETAIL_WIDTH = 560;
const TABLET_DOCK_WIDTH = 768;
const TABLET_PANEL_WIDTH = 320;

export const PANE_WIDTH_STORAGE_KEY = "neha.pane-widths.v1";

/** The parts of Storage this module reads, so a test can supply its own. */
export type PaneStorage = Pick<Storage, "getItem" | "setItem" | "removeItem">;

export type PanelPlacement = "hidden" | "full" | "overlay" | "dock";

export interface PaneLayout {
  readonly viewport: number;
  readonly roster: number;
  readonly rosterCollapsed: boolean;
  readonly panel: number;
  readonly panelPlacement: PanelPlacement;
  /** The visible Chat column. An overlay leaves the Chat full-size underneath. */
  readonly chat: number;
  readonly rosterMax: number;
  readonly panelMax: number;
}

export interface PaneWidthsOptions {
  /** The shell's content width in CSS pixels. Defaults to the window width. */
  viewport?: Accessor<number>;
  storage?: PaneStorage | null;
  key?: string;
}

export interface PaneWidths {
  width(side: PaneSide): number;
  limit(side: PaneSide): number;
  /** Shows a pointer request; the raw value is kept for the fold thresholds. */
  preview(side: PaneSide, width: number | null): void;
  /** Stores the visible width and ends any preview. */
  commit(side: PaneSide, width: number): void;
  /** Forgets the remembered width, returning the column to its default. */
  reset(side: PaneSide): void;
  /** Whether the Bot sidebar is on screen. */
  setPanelVisible(visible: boolean): void;
  /** Stores the Roster's icon state; `width` is used when an arrow expands it. */
  setRosterCollapsed(collapsed: boolean, width?: number): void;
  toggleRoster(): void;
  /** Whether releasing this drag should close the Bot sidebar. */
  willClose(side: PaneSide): boolean;
  /** The one computed layout App, the page, and the separator all read. */
  layout: Accessor<PaneLayout>;
  /** The two custom properties App puts on the shell element. */
  style: Accessor<string>;
}

interface StoredWidths {
  roster?: number;
  panel?: number;
  rosterCollapsed?: boolean;
}

interface Pending {
  side: PaneSide;
  raw: number;
  folded?: boolean;
  close?: boolean;
}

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
    if ((parsed as Record<string, unknown>).rosterCollapsed === true) widths.rosterCollapsed = true;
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
  const [pending, setPending] = createSignal<Pending | null>(null);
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
    const next: StoredWidths = { ...widths };
    if (next.rosterCollapsed !== true) delete next.rosterCollapsed;
    setSaved(next);
    if (storage === null) return;
    try {
      if (next.roster === undefined && next.panel === undefined && next.rosterCollapsed !== true) {
        storage.removeItem(key);
      } else storage.setItem(key, JSON.stringify(next));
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

  const layout = createMemo<PaneLayout>(() => {
    const w = Math.max(0, Math.round(viewport()));
    const p = pending();

    if (w <= MOBILE_SHELL_WIDTH) {
      const visible = panelVisible();
      const placement: PanelPlacement = !visible
        ? "hidden"
        : w < PHONE_DETAIL_WIDTH
          ? "full"
          : w < TABLET_DOCK_WIDTH
            ? "overlay"
            : "dock";
      const panel = TABLET_PANEL_WIDTH;
      return {
        viewport: w,
        roster: 0,
        rosterCollapsed: false,
        panel,
        panelPlacement: placement,
        chat: placement === "dock" ? Math.max(0, w - panel) : w,
        rosterMax: 0,
        panelMax: PANEL_PANE.max,
      };
    }

    const collapsed =
      p?.side === "roster" && p.folded !== undefined ? p.folded : saved().rosterCollapsed === true;
    const spaceMax = Math.min(ROSTER_PANE.max, Math.max(ROSTER_PANE.min, w - CHAT_MIN_WIDTH));
    let roster: number;
    if (collapsed) roster = ROSTER_FOLDED_WIDTH;
    else if (p?.side === "roster" && p.folded === false) {
      roster = clampWidth(p.raw, ROSTER_PANE.min, spaceMax);
    } else roster = clampWidth(desired("roster"), ROSTER_PANE.min, spaceMax);

    let panel = desired("panel");
    let placement: PanelPlacement = "hidden";
    let panelMax = PANEL_PANE.max;
    if (panelVisible()) {
      const room = Math.max(0, w - roster);
      if (room >= DETAIL_DOCK_MIN_WIDTH) {
        placement = "dock";
        panelMax = Math.min(
          PANEL_PANE.max,
          Math.max(PANEL_PANE.min, Math.min(Math.floor(room / 2), room - CHAT_MIN_WIDTH)),
        );
        const request = p?.side === "panel" ? (p.close ? PANEL_PANE.min : p.raw) : desired("panel");
        panel = clampWidth(request, PANEL_PANE.min, panelMax);
      } else {
        placement = "overlay";
        const limit = Math.max(PANEL_PANE.min, Math.min(PANEL_PANE.max, room - 32));
        panelMax = limit;
        const request = p?.side === "panel" ? (p.close ? PANEL_PANE.min : p.raw) : desired("panel");
        panel = clampWidth(request, PANEL_PANE.min, limit);
      }
    }

    let rosterMax = spaceMax;
    if (!collapsed && placement === "dock") {
      rosterMax = Math.max(
        ROSTER_PANE.min,
        Math.min(ROSTER_PANE.max, w - CHAT_MIN_WIDTH - panel, w - 2 * panel),
      );
    }

    return {
      viewport: w,
      roster,
      rosterCollapsed: collapsed,
      panel,
      panelPlacement: placement,
      chat: placement === "dock" ? Math.max(0, w - roster - panel) : Math.max(0, w - roster),
      rosterMax,
      panelMax,
    };
  });

  const width = (side: PaneSide): number => {
    const current = layout();
    return side === "roster" ? current.roster : current.panel;
  };

  const limit = (side: PaneSide): number => {
    const current = layout();
    return side === "roster" ? current.rosterMax : current.panelMax;
  };

  function closePanelIntent(p: Pending | null): boolean {
    return p?.side === "panel" && p.close === true;
  }

  return {
    width,
    limit,
    layout,
    preview(side, value) {
      if (value === null || !Number.isFinite(value)) {
        if (pending()?.side === side) setPending(null);
        return;
      }
      const current = layout();
      if (current.viewport <= MOBILE_SHELL_WIDTH) return;
      const raw = Math.round(value);
      if (side === "roster") {
        let folded = current.rosterCollapsed;
        if (folded) {
          if (raw >= ROSTER_EXPAND_AT) folded = false;
        } else if (raw < ROSTER_COLLAPSE_BELOW) {
          folded = true;
        }
        const bounded = folded ? raw : Math.min(raw, limit("roster"));
        setPending({ side, raw: bounded, folded });
      } else {
        setPending({ side, raw, close: raw < PANEL_CLOSE_BELOW });
      }
    },
    commit(side, value) {
      const p = pending();
      setPending(null);
      if (side === "roster") {
        if (p?.side === "roster" && p.folded === true) {
          if (saved().rosterCollapsed !== true) write({ ...saved(), rosterCollapsed: true });
          return;
        }
        const next = clampWidth(value, ROSTER_PANE.min, limit("roster"));
        write({ ...saved(), roster: next, rosterCollapsed: false });
        return;
      }
      if (closePanelIntent(p)) return;
      const next = clampWidth(value, PANEL_PANE.min, limit("panel"));
      write({ ...saved(), panel: next });
    },
    reset(side) {
      setPending(null);
      const next = { ...saved() };
      delete next[side];
      if (side === "roster") delete next.rosterCollapsed;
      write(next);
    },
    setPanelVisible(visible) {
      setPanelShown(visible);
      if (!visible) setPending((current) => (current?.side === "panel" ? null : current));
    },
    setRosterCollapsed(collapsed, value) {
      setPending(null);
      const next = { ...saved(), rosterCollapsed: collapsed };
      if (!collapsed && value !== undefined) {
        next.roster = clampWidth(value, ROSTER_PANE.min, limit("roster"));
      }
      if (next.rosterCollapsed === true) write(next);
      else write({ ...next, rosterCollapsed: false });
    },
    toggleRoster() {
      setPending(null);
      const collapsed = saved().rosterCollapsed === true;
      write({ ...saved(), rosterCollapsed: !collapsed });
    },
    willClose(side) {
      return side === "panel" && closePanelIntent(pending());
    },
    style: () => {
      const current = layout();
      const roster = current.viewport > MOBILE_SHELL_WIDTH ? current.roster : desired("roster");
      return `--roster-width: ${Math.round(roster)}px; --panel-width: ${Math.round(current.panel)}px;`;
    },
  };
}
