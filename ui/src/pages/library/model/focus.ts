// A one-shot focus request from a Card or deep link. The Library consumes it
// after its lists and busy state settle, so a queued request is never lost to
// a read that was already in flight. The queue lives apart from the rest of
// the Library model so the shell and other pages can statically import the
// request helpers without pulling the page into the entry bundle.
import { createSignal } from "solid-js";

const [pendingPluginFocusSignal, setPendingPluginFocus] = createSignal<string[]>([]);

export function pendingPluginFocus(): readonly string[] {
  return pendingPluginFocusSignal();
}

export function requestPluginFocus(plugin: string): void {
  const value = plugin.trim();
  if (value === "") return;
  setPendingPluginFocus((queue) => [...queue, value]);
}

export function clearPendingPluginFocus(): void {
  setPendingPluginFocus([]);
}

export { pendingPluginFocusSignal, setPendingPluginFocus };
