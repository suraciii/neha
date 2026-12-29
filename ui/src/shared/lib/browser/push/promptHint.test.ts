import { afterEach, describe, expect, it, vi } from "vitest";
import {
  AUTOMATIONS_PUSH_HINT_DISMISS_KEY,
  dismiss,
  dismissed,
  PWA_PUSH_HINT_DISMISS_KEY,
  subscribeDismissSync,
} from "./promptHint";

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
});

describe("push prompt dismissals", () => {
  it("keeps each dismissal under its own origin key", () => {
    expect(dismissed(PWA_PUSH_HINT_DISMISS_KEY)).toBe(false);
    dismiss(PWA_PUSH_HINT_DISMISS_KEY);
    expect(dismissed(PWA_PUSH_HINT_DISMISS_KEY)).toBe(true);
    expect(dismissed(AUTOMATIONS_PUSH_HINT_DISMISS_KEY)).toBe(false);
    expect(localStorage.getItem(PWA_PUSH_HINT_DISMISS_KEY)).toBe("1");
  });

  it("degrades to a quiet failure when storage is blocked", () => {
    vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
      throw new Error("blocked");
    });
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new Error("blocked");
    });
    expect(dismissed(PWA_PUSH_HINT_DISMISS_KEY)).toBe(false);
    expect(() => dismiss(PWA_PUSH_HINT_DISMISS_KEY)).not.toThrow();
  });

  it("follows another tab's storage change and stops on cleanup", () => {
    const seen: boolean[] = [];
    const stop = subscribeDismissSync(PWA_PUSH_HINT_DISMISS_KEY, (value) => seen.push(value));
    window.dispatchEvent(new StorageEvent("storage", { key: "neha.other", newValue: "1" }));
    expect(seen).toEqual([]);
    window.dispatchEvent(
      new StorageEvent("storage", { key: PWA_PUSH_HINT_DISMISS_KEY, newValue: "1" }),
    );
    window.dispatchEvent(
      new StorageEvent("storage", { key: PWA_PUSH_HINT_DISMISS_KEY, newValue: null }),
    );
    expect(seen).toEqual([true, false]);
    stop();
    window.dispatchEvent(
      new StorageEvent("storage", { key: PWA_PUSH_HINT_DISMISS_KEY, newValue: "1" }),
    );
    expect(seen).toEqual([true, false]);
  });
});
