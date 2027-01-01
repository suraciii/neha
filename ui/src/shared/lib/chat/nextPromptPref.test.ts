import { flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";
import { NEXT_PROMPT_PREF_KEY, nextPromptEnabled, setNextPromptEnabled } from "./nextPromptPref";

afterEach(() => {
  flush(() => setNextPromptEnabled(false));
  localStorage.clear();
});

describe("nextPromptPref", () => {
  it("defaults off and persists the choice in browser storage", () => {
    expect(nextPromptEnabled()).toBe(false);

    flush(() => setNextPromptEnabled(true));
    expect(nextPromptEnabled()).toBe(true);
    expect(localStorage.getItem(NEXT_PROMPT_PREF_KEY)).toBe("true");

    flush(() => setNextPromptEnabled(false));
    expect(nextPromptEnabled()).toBe(false);
    expect(localStorage.getItem(NEXT_PROMPT_PREF_KEY)).toBe("false");
  });

  it("mirrors a change another tab made through the storage event", () => {
    expect(nextPromptEnabled()).toBe(false);

    localStorage.setItem(NEXT_PROMPT_PREF_KEY, "true");
    flush(() =>
      window.dispatchEvent(
        new StorageEvent("storage", { key: NEXT_PROMPT_PREF_KEY, newValue: "true" }),
      ),
    );
    expect(nextPromptEnabled()).toBe(true);

    localStorage.removeItem(NEXT_PROMPT_PREF_KEY);
    flush(() => window.dispatchEvent(new StorageEvent("storage", { key: NEXT_PROMPT_PREF_KEY })));
    expect(nextPromptEnabled()).toBe(false);
  });
});
