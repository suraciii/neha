import { createRoot, createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";
import {
  createWorkspacePaneWidth,
  mergeStoredPaneWidths,
  PANE_WIDTH_STORAGE_KEY,
  type PaneStorage,
  readStoredPaneWidths,
  WORKSPACE_PANE_CLOSE_BELOW,
  WORKSPACE_PANE_MIN,
  type WorkspacePaneWidth,
} from "./index";

const disposers: Array<() => void> = [];

afterEach(() => {
  while (disposers.length > 0) disposers.pop()?.();
});

function memoryStorage(initial: Record<string, string> = {}): PaneStorage {
  const data = new Map(Object.entries(initial));
  return {
    getItem: (key) => data.get(key) ?? null,
    setItem: (key, value) => {
      data.set(key, value);
    },
    removeItem: (key) => {
      data.delete(key);
    },
  };
}

function setup(initialContainer: number, storage: PaneStorage = memoryStorage()) {
  const [container, setContainer] = createSignal(initialContainer);
  let pane!: WorkspacePaneWidth;
  const dispose = createRoot((end) => {
    pane = createWorkspacePaneWidth({ containerWidth: container, storage });
    return end;
  });
  disposers.push(dispose);
  return { pane, setContainer, storage };
}

describe("workspacePane width controller and shared pane storage", () => {
  it("keeps CSS fallback before measurement and clamps to conversation floor once measured", () => {
    const { pane, setContainer, storage } = setup(0);

    expect(pane.cssWidth()).toBeUndefined();

    flush(() => setContainer(1100));
    expect(pane.width()).toBe(550);
    expect(pane.max()).toBe(680);
    expect(pane.cssWidth()).toBe("550px");

    flush(() => pane.commit(900));
    expect(pane.width()).toBe(680);
    expect(readStoredPaneWidths(storage).workspace).toBe(680);

    flush(() => pane.reset());
    expect(pane.width()).toBe(550);
    expect(readStoredPaneWidths(storage).workspace).toBeUndefined();
  });

  it("merges workspace width into shared pane storage without clobbering roster or panel", () => {
    const storage = memoryStorage({
      [PANE_WIDTH_STORAGE_KEY]: JSON.stringify({ roster: 290, panel: 360 }),
    });
    const { pane } = setup(1200, storage);

    flush(() => pane.commit(480));
    expect(readStoredPaneWidths(storage)).toEqual({
      roster: 290,
      panel: 360,
      workspace: 480,
    });

    mergeStoredPaneWidths(storage, { roster: 300 });
    expect(readStoredPaneWidths(storage)).toEqual({
      roster: 300,
      panel: 360,
      workspace: 480,
    });

    flush(() => pane.reset());
    expect(readStoredPaneWidths(storage)).toEqual({
      roster: 300,
      panel: 360,
    });
  });

  it("flags close intent when dragged past the dismiss threshold without persisting", () => {
    const { pane, storage } = setup(1100);

    flush(() => pane.preview(WORKSPACE_PANE_CLOSE_BELOW - 10));
    expect(pane.willClose()).toBe(true);
    expect(pane.width()).toBe(WORKSPACE_PANE_MIN);

    flush(() => pane.commit(WORKSPACE_PANE_MIN));
    expect(pane.willClose()).toBe(false);
    expect(readStoredPaneWidths(storage).workspace).toBeUndefined();
  });
});
