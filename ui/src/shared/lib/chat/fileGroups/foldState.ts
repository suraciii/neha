import { createSignal } from "solid-js";

// A folded group's remembered state, keyed by the group's stable identity
// (conversation + message(s) + first File), never by position or count.
//
// `userOpen` is the reader's own last choice; undefined keeps the default
// (folded when the group has 4 or more Files). `autoOpen` is a temporary
// override recorded when locating a hidden row or keeping an active row
// visible; collapsing it restores the reader's previous choice exactly.
export interface FoldGroupState {
  userOpen?: boolean;
  autoOpen?: boolean;
}

export type FoldSnapshot = Readonly<Record<string, FoldGroupState>>;

export interface FoldController {
  // Whether the group's rows are shown. A group that cannot fold is always open.
  isOpen(key: string, foldable: boolean): boolean;
  isAutoExpanded(key: string): boolean;
  autoExpandedKeys(): string[];
  // A reader's own toggle always clears the automatic marker.
  toggle(key: string, foldable: boolean): void;
  // Opens a hidden group for a locate or an active row; returns whether it changed.
  autoExpand(key: string, foldable?: boolean): boolean;
  // Folds back only a group opened automatically and not touched since.
  collapseAuto(key: string): boolean;
  reset(): void;
  snapshot(): FoldSnapshot;
}

export function foldGroupOpen(state: FoldGroupState | undefined, foldable: boolean): boolean {
  if (!foldable) return true;
  return state?.autoOpen === true || state?.userOpen === true;
}

export function toggleFoldGroup(
  state: FoldGroupState | undefined,
  foldable: boolean,
): FoldGroupState {
  if (!foldable) return { ...state };
  return { userOpen: !foldGroupOpen(state, foldable), autoOpen: false };
}

export function autoExpandFoldGroup(state: FoldGroupState | undefined): FoldGroupState {
  return { ...state, autoOpen: true };
}

export function collapseAutoFoldGroup(state: FoldGroupState | undefined): FoldGroupState {
  if (state?.autoOpen !== true) return { ...state };
  const { autoOpen: _autoOpen, ...rest } = state;
  return rest;
}

// One controller per mounted single-Chat timeline (or per standalone enhanced
// File list). Keys carry the Conversation and File identities, so a refresh,
// re-render, or server update keeps a group's state while another Chat never
// shares it.
export function createFoldController(): FoldController {
  const [states, setStates] = createSignal<FoldSnapshot>({}, { equals: false });

  const put = (key: string, next: FoldGroupState) => {
    setStates((previous) => ({ ...previous, [key]: next }));
  };

  return {
    isOpen(key, foldable) {
      return foldGroupOpen(states()[key], foldable);
    },
    isAutoExpanded(key) {
      return states()[key]?.autoOpen === true;
    },
    autoExpandedKeys() {
      return Object.keys(states()).filter((key) => states()[key]?.autoOpen === true);
    },
    toggle(key, foldable) {
      if (!foldable) return;
      put(key, toggleFoldGroup(states()[key], foldable));
    },
    autoExpand(key, foldable = true) {
      if (!foldable) return false;
      const current = states()[key];
      if (foldGroupOpen(current, true)) return false;
      put(key, autoExpandFoldGroup(current));
      return true;
    },
    collapseAuto(key) {
      const current = states()[key];
      if (current?.autoOpen !== true) return false;
      put(key, collapseAutoFoldGroup(current));
      return true;
    },
    reset() {
      setStates({});
    },
    snapshot() {
      return states();
    },
  };
}

// The return half of the locate contract: every group the locate opened
// automatically and the reader has not toggled since folds back.
export function foldAutoExpandedGroups(controller: FoldController): string[] {
  const folded: string[] = [];
  for (const key of controller.autoExpandedKeys()) {
    if (controller.collapseAuto(key)) folded.push(key);
  }
  return folded;
}
