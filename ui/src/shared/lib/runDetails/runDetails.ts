// The reader's opt-in Run details choice. It belongs to this browser and never
// reaches the Space record. A browser that blocks storage still keeps the
// choice for the life of the page.
import { createSignal } from "solid-js";

export const RUN_DETAILS_STORAGE_KEY = "neha.run_details";

function storedEnabled(): boolean {
  try {
    return localStorage.getItem(RUN_DETAILS_STORAGE_KEY) === "true";
  } catch {
    return false;
  }
}

const [enabled, setEnabled] = createSignal(storedEnabled());

export const runDetailsEnabled = enabled;

export function setRunDetailsEnabled(next: boolean): void {
  setEnabled(next);
  try {
    localStorage.setItem(RUN_DETAILS_STORAGE_KEY, String(next));
  } catch {
    // The current page still honors the reader's choice.
  }
}
