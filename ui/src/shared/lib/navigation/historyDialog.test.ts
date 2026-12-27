import { createRoot, createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createHistoryDialog } from "./historyDialog";

afterEach(() => {
  history.replaceState({}, "");
  vi.restoreAllMocks();
});

describe("createHistoryDialog", () => {
  it("pushes one history step when an open dialog narrows and unwinds via Back", async () => {
    history.replaceState({ chat: "h1" }, "");
    const [mobile, setMobile] = createSignal(false);
    let innerLayer = true;
    const onClose = vi.fn();
    let dialog!: ReturnType<typeof createHistoryDialog>;
    let dispose!: () => void;

    createRoot((stop) => {
      dispose = stop;
      dialog = createHistoryDialog({
        isMobile: mobile,
        key: "Sample",
        onBack: () => {
          if (!innerLayer) return false;
          innerLayer = false;
          return true;
        },
        onClose,
      });
    });

    try {
      // Narrowing while closed never pushes a history entry.
      flush(() => setMobile(true));
      expect(history.state).toEqual({ chat: "h1" });
      flush(() => setMobile(false));

      // Opening wide leaves history untouched until the viewport narrows.
      flush(() => dialog.show());
      expect(dialog.open()).toBe(true);
      expect(history.state).toEqual({ chat: "h1" });

      const push = vi.spyOn(history, "pushState");
      flush(() => setMobile(true));
      expect(push).toHaveBeenCalledTimes(1);
      expect(history.state).toMatchObject({
        chat: "h1",
        nehaDialog: true,
        nehaSample: true,
      });

      // Widening and narrowing again does not push a duplicate step.
      flush(() => setMobile(false));
      flush(() => setMobile(true));
      expect(push).toHaveBeenCalledTimes(1);

      // First Back is consumed by the inner layer; the dialog stays open.
      const firstBack = new Promise<void>((resolve) => {
        window.addEventListener("popstate", () => resolve(), { once: true });
      });
      history.back();
      await firstBack;
      expect(innerLayer).toBe(false);
      expect(dialog.open()).toBe(true);
      expect(onClose).not.toHaveBeenCalled();
      expect(history.state).toMatchObject({
        chat: "h1",
        nehaDialog: true,
        nehaSample: true,
      });

      // Second Back closes the dialog and returns cleanly to the base state.
      const secondBack = new Promise<void>((resolve) => {
        window.addEventListener("popstate", () => resolve(), { once: true });
      });
      history.back();
      await secondBack;
      expect(dialog.open()).toBe(false);
      expect(onClose).toHaveBeenCalledOnce();
      expect(history.state).toEqual({ chat: "h1" });
    } finally {
      dispose();
    }
  });

  it("returns whether leave cleared a recorded history step", () => {
    history.replaceState({ chat: "h1" }, "");
    const [mobile, setMobile] = createSignal(false);
    let dialog!: ReturnType<typeof createHistoryDialog>;
    let dispose!: () => void;

    createRoot((stop) => {
      dispose = stop;
      dialog = createHistoryDialog({ isMobile: mobile, key: "Sample" });
    });

    try {
      flush(() => dialog.show());
      expect(dialog.leave()).toBe(false);
      expect(history.state).toEqual({ chat: "h1" });

      flush(() => setMobile(true));
      flush(() => dialog.show());
      expect(history.state).toMatchObject({
        chat: "h1",
        nehaDialog: true,
        nehaSample: true,
      });
      expect(dialog.leave()).toBe(true);
      expect(history.state).toEqual({ chat: "h1" });
      expect(dialog.leave()).toBe(false);
    } finally {
      dispose();
    }
  });
});
