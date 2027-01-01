// The one-to-one reading column's desktop width preference and geometry.
//
// The width belongs to this browser profile, not to a Bot, Account, or Space,
// so it lives under its own localStorage key instead of the shell's pane-width
// document (whose writers merge only their own whitelisted fields).
import { createSignal, untrack } from "solid-js";

export const DM_READ_WIDTH_STORAGE_KEY = "neha.dm-read-width.v1";
export const DM_READ_WIDTH_MIN = 640;
export const DM_READ_WIDTH_MAX = 1024;
export const DM_READ_WIDTH_REGULAR = 720;
export const DM_READ_WIDTH_WIDE = 800;
export const DM_READ_WIDTH_WIDE_PANE = 1440;
export const DM_READ_WIDTH_HANDLE_BUDGET = 128;
export const DM_READ_WIDTH_HANDLE_MIN_PANE = DM_READ_WIDTH_REGULAR + DM_READ_WIDTH_HANDLE_BUDGET;
export const DM_READ_WIDTH_KEY_STEP = 8;
export const DM_READ_WIDTH_KEY_LARGE_STEP = 32;
export const DM_READ_WIDTH_DRAG_FACTOR = 2;
export const DM_READ_WIDTH_DRAG_THRESHOLD = 2;
export const DM_READ_WIDTH_TOP_ROOM = 60;
export const DM_READ_WIDTH_METER_OFFSET = 46;
export const DM_READ_WIDTH_METER_FLIP = 68;

// The fine-pointer test: a coarse-only device has no pointer handle, while a
// hybrid device with a mouse keeps it. A keyboard-only desktop (pointer: none)
// also keeps the keyboard separator.
export const DM_FINE_POINTER_QUERY =
  "(any-hover: hover) and (any-pointer: fine), not all and (pointer: coarse)";

export interface DmWidthBounds {
  paneWidth: number;
  flowWidth: number;
  automatic: number;
  max: number;
  adjustable: boolean;
  handles: boolean;
}

export function dmWidthBounds(paneWidth: number, flowWidth: number): DmWidthBounds {
  const pane = Math.max(0, Math.floor(Number.isFinite(paneWidth) ? paneWidth : 0));
  const flow = Math.max(0, Math.floor(Number.isFinite(flowWidth) ? flowWidth : 0));
  const automatic = Math.min(
    flow,
    pane < DM_READ_WIDTH_WIDE_PANE ? DM_READ_WIDTH_REGULAR : DM_READ_WIDTH_WIDE,
  );
  const max = Math.floor(
    Math.min(
      flow,
      DM_READ_WIDTH_MAX,
      Math.max(DM_READ_WIDTH_REGULAR, pane - DM_READ_WIDTH_HANDLE_BUDGET),
    ),
  );
  return {
    paneWidth: pane,
    flowWidth: flow,
    automatic,
    max,
    adjustable: max > DM_READ_WIDTH_MIN,
    handles: pane >= DM_READ_WIDTH_HANDLE_MIN_PANE && max > DM_READ_WIDTH_MIN,
  };
}

export function resolveDmReadWidth(bounds: DmWidthBounds, value: number | null): number {
  if (bounds.max <= DM_READ_WIDTH_MIN) return Math.min(bounds.flowWidth, DM_READ_WIDTH_MIN);
  if (value === null || !Number.isFinite(value)) return bounds.automatic;
  return Math.max(DM_READ_WIDTH_MIN, Math.min(bounds.max, Math.round(value)));
}

export function dmWidthHandlesAvailable(
  bounds: DmWidthBounds,
  narrow: boolean,
  finePointer: boolean,
): boolean {
  return !narrow && finePointer && bounds.handles;
}

export function parseDmReadWidth(raw: string | null): number | null {
  if (raw === null || !/^[1-9]\d*$/.test(raw)) return null;
  const value = Number(raw);
  return Number.isInteger(value) && value >= DM_READ_WIDTH_MIN && value <= DM_READ_WIDTH_MAX
    ? value
    : null;
}

export interface DmReadWidthLayout {
  paneWidth: number;
  flowWidth: number;
}

export interface DmReadWidthCommitResult {
  changed: boolean;
  saved: boolean;
  announcement: "notSaved" | "restored" | null;
}

let storageOk = true;

function readStoredPreference(): number | null {
  try {
    if (typeof localStorage === "undefined") {
      storageOk = false;
      return null;
    }
    const raw = localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY);
    storageOk = true;
    return parseDmReadWidth(raw);
  } catch {
    storageOk = false;
    return null;
  }
}

function readStoredRaw(): string | null {
  try {
    return localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY);
  } catch {
    storageOk = false;
    return null;
  }
}

// This module is the shared store for the width preference: its writers run
// from event handlers, effects, storage listeners, and unmount cleanup, so the
// owned-scope guard is intentionally lifted for these four signals.
const [preferenceSignal, setPreferenceSignal] = createSignal<number | null>(
  readStoredPreference(),
  { ownedWrite: true },
);
const [previewSignal, setPreviewSignal] = createSignal<number | null>(null, { ownedWrite: true });
const [layoutSignal, setLayoutSignal] = createSignal<DmReadWidthLayout>(
  {
    paneWidth: 0,
    flowWidth: 0,
  },
  { ownedWrite: true },
);
const [revisionSignal, setRevisionSignal] = createSignal(0, { ownedWrite: true });

let activeLayoutToken: symbol | null = null;

function isLocalStorageArea(area: Storage | null | undefined): boolean {
  if (area === null || area === undefined) return true;
  try {
    return area === window.localStorage;
  } catch {
    return false;
  }
}

if (typeof window !== "undefined") {
  window.addEventListener("storage", (event) => {
    if (event.key !== null && event.key !== DM_READ_WIDTH_STORAGE_KEY) return;
    if (!isLocalStorageArea(event.storageArea)) return;
    let next: number | null;
    if (event.key === null) {
      next = null;
      storageOk = true;
    } else if (event.newValue !== undefined) {
      next = parseDmReadWidth(event.newValue);
      storageOk = true;
    } else {
      next = parseDmReadWidth(readStoredRaw());
    }
    setPreviewSignal(null);
    setPreferenceSignal(next);
    setRevisionSignal((revision) => revision + 1);
  });
}

export function dmReadWidthPreference(): number | null {
  return preferenceSignal();
}

export function dmReadWidthPreview(): number | null {
  return previewSignal();
}

export function dmReadWidthLayout(): DmReadWidthLayout {
  return layoutSignal();
}

// Whether a mounted private chat currently reports a usable pane and flow.
// Without one, Settings edits the device preference against the global range
// instead of inventing a 0px or stale pane.
export function dmReadWidthLayoutActive(): boolean {
  const layout = layoutSignal();
  return layout.paneWidth > 0 && layout.flowWidth > 0;
}

export function dmReadWidthRevision(): number {
  return revisionSignal();
}

export function previewDmReadWidth(value: number | null): void {
  if (value === null) {
    setPreviewSignal(null);
    return;
  }
  if (!Number.isInteger(value) || value < DM_READ_WIDTH_MIN || value > DM_READ_WIDTH_MAX) return;
  setPreviewSignal(value);
}

export function cancelDmReadWidthPreview(): void {
  setPreviewSignal(null);
}

export function commitDmReadWidth(value: number | null): DmReadWidthCommitResult {
  if (
    value !== null &&
    (!Number.isInteger(value) || value < DM_READ_WIDTH_MIN || value > DM_READ_WIDTH_MAX)
  ) {
    return {
      changed: false,
      saved: storageOk,
      announcement: storageOk ? null : "notSaved",
    };
  }
  setPreviewSignal(null);
  const changed = preferenceSignal() !== value;
  if (changed) {
    setPreferenceSignal(value);
    try {
      if (value === null) localStorage.removeItem(DM_READ_WIDTH_STORAGE_KEY);
      else localStorage.setItem(DM_READ_WIDTH_STORAGE_KEY, String(value));
      storageOk = true;
    } catch {
      storageOk = false;
    }
  }
  return {
    changed,
    saved: storageOk,
    announcement: !storageOk ? "notSaved" : changed && value === null ? "restored" : null,
  };
}

// Each mounted private ChatView owns one token. Claiming clears any stale
// measurement from a previous pane, and releasing only clears this owner's
// measurement so a retiring view cannot wipe the active chat's layout.
export function createDmReadWidthLayoutToken(): symbol {
  return Symbol("dm-read-width-layout");
}

export function claimDmReadWidthLayout(token: symbol): void {
  if (activeLayoutToken === token) return;
  activeLayoutToken = token;
  setLayoutSignal({ paneWidth: 0, flowWidth: 0 });
}

export function releaseDmReadWidthLayout(token: symbol): void {
  if (activeLayoutToken !== token) return;
  activeLayoutToken = null;
  setLayoutSignal({ paneWidth: 0, flowWidth: 0 });
}

export function clearDmReadWidthLayout(): void {
  activeLayoutToken = null;
  setLayoutSignal({ paneWidth: 0, flowWidth: 0 });
}

export function reportDmReadWidthLayout(metrics: DmReadWidthLayout, token?: symbol): void {
  if (token !== undefined) {
    if (activeLayoutToken !== token) return;
  } else {
    activeLayoutToken = null;
  }
  const paneWidth = Math.max(
    0,
    Math.floor(Number.isFinite(metrics.paneWidth) ? metrics.paneWidth : 0),
  );
  const flowWidth = Math.max(
    0,
    Math.floor(Number.isFinite(metrics.flowWidth) ? metrics.flowWidth : 0),
  );
  const current = untrack(layoutSignal);
  if (current.paneWidth === paneWidth && current.flowWidth === flowWidth) return;
  setLayoutSignal({ paneWidth, flowWidth });
}

// Re-reads the stored value into memory. The storage listener and tests use it
// to return to the browser's answer after clearing storage or a denied write.
export function refreshDmReadWidthPreference(): void {
  const next = readStoredPreference();
  setPreviewSignal(null);
  setPreferenceSignal(next);
}
