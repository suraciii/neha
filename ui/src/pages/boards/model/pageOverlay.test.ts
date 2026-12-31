import { createRoot, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createBoardPageOverlay } from "./pageOverlay";

const board = "b1";
const page = "pg1";

function mountOverlay() {
  let dispose!: () => void;
  const overlay = createRoot((stop) => {
    dispose = stop;
    return createBoardPageOverlay(() => board);
  });
  flush();
  return { overlay, dispose };
}

function recordedBoardPage(): unknown {
  return (history.state as { nehaBoardPage?: unknown } | null)?.nehaBoardPage;
}

afterEach(() => {
  vi.restoreAllMocks();
  history.replaceState(null, "");
});

describe("the Board page overlay's close wait", () => {
  it("resolves when the browser pops the pushed history step", async () => {
    history.replaceState(null, "");
    const back = vi.spyOn(window.history, "back").mockImplementation(() => {});
    const { overlay, dispose } = mountOverlay();
    try {
      vi.useFakeTimers();
      overlay.open(page);
      flush();
      expect(overlay.openPage()).toBe(page);
      expect(recordedBoardPage()).toEqual({ board, page });

      let settled = false;
      const closed = overlay.close();
      flush();
      expect(overlay.openPage()).toBeNull();
      expect(closed).toBeInstanceOf(Promise);
      (closed as Promise<void>).then(() => {
        settled = true;
      });
      expect(back).toHaveBeenCalledTimes(1);

      await vi.advanceTimersByTimeAsync(0);
      expect(settled).toBe(false);

      // The browser steps back to the entry without the Board page record.
      history.replaceState({ ...(history.state ?? {}), nehaBoardPage: null }, "");
      window.dispatchEvent(new PopStateEvent("popstate"));
      flush();
      await vi.advanceTimersByTimeAsync(0);
      expect(settled).toBe(true);
      expect(overlay.openPage()).toBeNull();
      expect(recordedBoardPage()).toBeNull();
      expect(vi.getTimerCount()).toBe(0);
    } finally {
      vi.useRealTimers();
      dispose();
    }
  });

  it("resolves after 300ms and clears the record when popstate never arrives", async () => {
    // A restored tab at the start of its history cannot step back: history.back()
    // fires no popstate, so only the timeout closes the overlay.
    history.replaceState({ nehaBoardPage: { board, page } }, "");
    const back = vi.spyOn(window.history, "back").mockImplementation(() => {});
    const { overlay, dispose } = mountOverlay();
    try {
      vi.useFakeTimers();
      expect(overlay.openPage()).toBe(page);

      let settled = false;
      const closed = overlay.close();
      flush();
      expect(overlay.openPage()).toBeNull();
      expect(closed).toBeInstanceOf(Promise);
      (closed as Promise<void>).then(() => {
        settled = true;
      });
      expect(back).toHaveBeenCalledTimes(1);

      await vi.advanceTimersByTimeAsync(299);
      expect(settled).toBe(false);
      expect(recordedBoardPage()).toEqual({ board, page });

      await vi.advanceTimersByTimeAsync(1);
      flush();
      expect(settled).toBe(true);
      expect(overlay.openPage()).toBeNull();
      expect(recordedBoardPage()).toBeNull();
      expect(vi.getTimerCount()).toBe(0);
    } finally {
      vi.useRealTimers();
      dispose();
    }
  });
});
