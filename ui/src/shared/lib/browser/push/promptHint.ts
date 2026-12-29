// Device-level dismissals for the two Web Push prompts. Both keys are origin
// preferences like the other install hints: no account or Space identifier is
// stored, and restricted storage degrades to a dismissal for this page visit.

export const PWA_PUSH_HINT_DISMISS_KEY = "neha.pwaPushHint.dismissed";
export const AUTOMATIONS_PUSH_HINT_DISMISS_KEY = "neha.automationsPushHint.dismissed";

export type PushPromptHintKey =
  typeof PWA_PUSH_HINT_DISMISS_KEY | typeof AUTOMATIONS_PUSH_HINT_DISMISS_KEY;

export function dismissed(key: PushPromptHintKey): boolean {
  try {
    return localStorage.getItem(key) === "1";
  } catch {
    return false;
  }
}

export function dismiss(key: PushPromptHintKey): void {
  try {
    localStorage.setItem(key, "1");
  } catch {
    // Restricted storage keeps the dismissal for this page visit only.
  }
}

// Keeps another tab's dismissal in step without polling. The callback receives
// the new dismissed state; removing the key clears it again.
export function subscribeDismissSync(
  key: PushPromptHintKey,
  onChange: (dismissed: boolean) => void,
): () => void {
  if (typeof window === "undefined") return () => {};
  const listener = (event: StorageEvent) => {
    if (event.key !== null && event.key !== key) return;
    onChange(event.key === null ? dismissed(key) : event.newValue === "1");
  };
  window.addEventListener("storage", listener);
  return () => window.removeEventListener("storage", listener);
}
