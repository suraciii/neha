// The record cursor the client resumes from. Kept independent of the API
// client so shell-recovery helpers can clear it without pulling the WebSocket
// transport into the entry bundle.

export const CURSOR_KEY = "neha.record.cursor";

export const MAX_CURSOR = "9223372036854775807";

export function isCursor(value: string | null): value is string {
  if (!value || !/^(0|[1-9][0-9]*)$/.test(value)) return false;
  return (
    value.length < MAX_CURSOR.length || (value.length === MAX_CURSOR.length && value <= MAX_CURSOR)
  );
}

export function readCursor(): string | null {
  try {
    const value = localStorage.getItem(CURSOR_KEY);
    return isCursor(value) ? value : null;
  } catch {
    return null;
  }
}

export function saveCursor(cursor: string) {
  if (!isCursor(cursor)) return;
  try {
    localStorage.setItem(CURSOR_KEY, cursor);
  } catch {
    // A browser that blocks storage still follows events for this page.
  }
}

export function clearCursor() {
  try {
    localStorage.removeItem(CURSOR_KEY);
  } catch {
    // A browser that blocks storage still follows events for this page.
  }
}
