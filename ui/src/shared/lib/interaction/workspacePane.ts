// Reactive width controller for right-hand reading/collaboration workspace
// panes (Group Thread and docked Page viewer). Shares the same localStorage
// key as the shell's Roster and Overview columns without clobbering them.
import { type Accessor, createMemo, createSignal } from "solid-js";
import {
  browserPaneStorage,
  mergeStoredPaneWidths,
  PANE_WIDTH_STORAGE_KEY,
  type PaneStorage,
  readStoredPaneWidths,
} from "./paneStorage";

export const WORKSPACE_PANE_MIN = 340;
export const WORKSPACE_PANE_DEFAULT_MAX = 620;
export const WORKSPACE_PANE_DEFAULT_RATIO = 0.5;
export const WORKSPACE_PANE_CHAT_MIN = 420;
export const WORKSPACE_PANE_CLOSE_BELOW = 260;

export interface WorkspacePaneWidthOptions {
  /** Measured width of the enclosing split container (0 before layout). */
  containerWidth: Accessor<number>;
  /** Upper bound for the default (unresized) width. */
  defaultMax?: number;
  storage?: PaneStorage | null;
  key?: string;
}

export interface WorkspacePaneWidth {
  width: Accessor<number>;
  min: Accessor<number>;
  max: Accessor<number>;
  /** CSS width string to bind on the host, or undefined before measurement. */
  cssWidth: Accessor<string | undefined>;
  willClose: Accessor<boolean>;
  preview(raw: number | null): void;
  commit(value: number): void;
  reset(): void;
}

function clamp(value: number, min: number, max: number): number {
  const rounded = Math.round(value);
  return Math.max(Math.min(min, max), Math.min(rounded, max));
}

export function createWorkspacePaneWidth(options: WorkspacePaneWidthOptions): WorkspacePaneWidth {
  const storage = options.storage === undefined ? browserPaneStorage() : options.storage;
  const key = options.key ?? PANE_WIDTH_STORAGE_KEY;
  const defaultMax = options.defaultMax ?? WORKSPACE_PANE_DEFAULT_MAX;

  const [saved, setSaved] = createSignal<number | undefined>(
    readStoredPaneWidths(storage, key).workspace,
  );
  const [pending, setPending] = createSignal<{ raw: number; close: boolean } | null>(null);

  const min = () => WORKSPACE_PANE_MIN;

  const max = createMemo(() => {
    const container = Math.round(options.containerWidth());
    if (container <= 0) return defaultMax;
    return Math.max(WORKSPACE_PANE_MIN, container - WORKSPACE_PANE_CHAT_MIN);
  });

  const defaultWidth = createMemo(() => {
    const container = Math.round(options.containerWidth());
    if (container <= 0) return Math.min(defaultMax, 520);
    return clamp(
      Math.round(container * WORKSPACE_PANE_DEFAULT_RATIO),
      WORKSPACE_PANE_MIN,
      Math.min(defaultMax, max()),
    );
  });

  const width = createMemo(() => {
    const p = pending();
    const request =
      p !== null ? (p.close ? WORKSPACE_PANE_MIN : p.raw) : (saved() ?? defaultWidth());
    return clamp(request, WORKSPACE_PANE_MIN, max());
  });

  const cssWidth = createMemo<string | undefined>(() => {
    const p = pending();
    if (p !== null) return `${width()}px`;
    if (saved() !== undefined) return `${width()}px`;
    if (Math.round(options.containerWidth()) > 0) return `${width()}px`;
    return undefined;
  });

  const willClose = () => pending()?.close === true;

  return {
    width,
    min,
    max,
    cssWidth,
    willClose,
    preview(raw) {
      if (raw === null || !Number.isFinite(raw)) {
        setPending(null);
        return;
      }
      const rounded = Math.round(raw);
      setPending({ raw: rounded, close: rounded < WORKSPACE_PANE_CLOSE_BELOW });
    },
    commit(value) {
      const p = pending();
      setPending(null);
      if (p?.close) return;
      const next = clamp(value, WORKSPACE_PANE_MIN, max());
      setSaved(next);
      mergeStoredPaneWidths(storage, { workspace: next }, key);
    },
    reset() {
      setPending(null);
      setSaved(undefined);
      mergeStoredPaneWidths(storage, { workspace: undefined }, key);
    },
  };
}
