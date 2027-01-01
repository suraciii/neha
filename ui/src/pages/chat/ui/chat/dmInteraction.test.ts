import { createRoot, flush } from "solid-js";
import { expect, it, vi } from "vitest";
import { createDmInteraction, HOLD_LESSON_STORAGE_KEY } from "./dmInteraction";

it("remembers a shown hint for the page when storage can be read but not written", () => {
  const set = vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
    throw new Error("read-only");
  });
  const mount = () => createRoot((dispose) => ({ controller: createDmInteraction(), dispose }));
  const first = mount();
  try {
    flush(() => first.controller.maybeShowHoldHint(true));
    expect(first.controller.hintVisible()).toBe(true);
    flush(() => first.controller.markHintShown());
    expect(set).toHaveBeenCalledWith(HOLD_LESSON_STORAGE_KEY, "1");
    expect(localStorage.getItem(HOLD_LESSON_STORAGE_KEY)).toBeNull();
  } finally {
    first.dispose();
    set.mockRestore();
  }

  const next = mount();
  try {
    flush(() => next.controller.maybeShowHoldHint(true));
    expect(next.controller.hintVisible()).toBe(false);
  } finally {
    next.dispose();
  }
});
