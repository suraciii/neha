import { createRoot, createSignal, flush } from "solid-js";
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

  it("cancels the pending close timer when another page opens before 300ms elapses", async () => {
    history.replaceState(null, "");
    vi.spyOn(window.history, "back").mockImplementation(() => {});
    const { overlay, dispose } = mountOverlay();
    try {
      vi.useFakeTimers();
      overlay.open("pg1");
      flush();

      let settled = false;
      const closed = overlay.close();
      flush();
      expect(closed).toBeInstanceOf(Promise);
      (closed as Promise<void>).then(() => {
        settled = true;
      });

      await vi.advanceTimersByTimeAsync(100);
      expect(settled).toBe(false);

      overlay.open("pg2");
      flush();
      await vi.advanceTimersByTimeAsync(0);
      expect(settled).toBe(true);
      expect(vi.getTimerCount()).toBe(0);
      expect(overlay.openPage()).toBe("pg2");
      expect(recordedBoardPage()).toEqual({ board, page: "pg2" });

      await vi.advanceTimersByTimeAsync(300);
      flush();
      expect(overlay.openPage()).toBe("pg2");
      expect(recordedBoardPage()).toEqual({ board, page: "pg2" });
    } finally {
      vi.useRealTimers();
      dispose();
    }
  });

  it("cancels the pending close timer when switching boards or disposing before 300ms elapses", async () => {
    history.replaceState(null, "");
    vi.spyOn(window.history, "back").mockImplementation(() => {});
    const [activeBoard, setActiveBoard] = createSignal("b1");
    let dispose!: () => void;
    const overlay = createRoot((stop) => {
      dispose = stop;
      return createBoardPageOverlay(activeBoard);
    });
    flush();
    try {
      vi.useFakeTimers();
      overlay.open("pg1");
      flush();

      let switchSettled = false;
      const closingForSwitch = overlay.close();
      flush();
      (closingForSwitch as Promise<void>).then(() => {
        switchSettled = true;
      });

      // Switch boards while openPage is already null and the 300ms timer is pending.
      flush(() => setActiveBoard("b2"));
      await vi.advanceTimersByTimeAsync(0);
      expect(switchSettled).toBe(true);
      expect(vi.getTimerCount()).toBe(0);

      // Now verify cleanup cancels a pending close timer cleanly too.
      overlay.open("pg2");
      flush();
      let disposeSettled = false;
      const closingForDispose = overlay.close();
      flush();
      (closingForDispose as Promise<void>).then(() => {
        disposeSettled = true;
      });

      dispose();
      await vi.advanceTimersByTimeAsync(0);
      expect(disposeSettled).toBe(true);
      expect(vi.getTimerCount()).toBe(0);
    } finally {
      vi.useRealTimers();
      dispose();
    }
  });
});
