import { createSignal } from "solid-js";

// Device-level preference for the after-reply next-message suggestion. It
// follows the same `neha.*` localStorage conventions as locale and theme: a
// browser profile keeps it, and the Space never stores or shares it.
export const NEXT_PROMPT_PREF_KEY = "neha.chat.nextPrompt.enabled";

function readNextPromptEnabled(): boolean {
  try {
    return localStorage.getItem(NEXT_PROMPT_PREF_KEY) === "true";
  } catch {
    return false;
  }
}

const [nextPromptEnabledSignal, setNextPromptEnabledSignal] = createSignal(
  typeof localStorage === "undefined" ? false : readNextPromptEnabled(),
);

// Another tab or window of the same app changes the shared browser profile;
// mirror it here without waiting for a reload.
if (typeof window !== "undefined") {
  window.addEventListener("storage", (event) => {
    if (event.key === NEXT_PROMPT_PREF_KEY || event.key === null) {
      setNextPromptEnabledSignal(readNextPromptEnabled());
    }
  });
}

export function nextPromptEnabled(): boolean {
  return nextPromptEnabledSignal();
}

export function setNextPromptEnabled(enabled: boolean): void {
  setNextPromptEnabledSignal(enabled);
  try {
    localStorage.setItem(NEXT_PROMPT_PREF_KEY, enabled ? "true" : "false");
  } catch {
    // A private window or a full storage quota keeps the in-memory value.
  }
}
