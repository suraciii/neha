// A one-shot focus request from a Card or deep link. The Library consumes it
// after its lists and busy state settle, so a queued request is never lost to
// a read that was already in flight. The queue lives apart from the rest of
// the Library model so the shell and other pages can statically import the
// request helpers without pulling the page into the entry bundle.
import { createSignal } from "solid-js";

const [pendingPluginFocusSignal, setPendingPluginFocus] = createSignal<string[]>([]);

export interface PluginAddUrlRequest {
  url: string;
  name?: string;
}

const [pendingPluginAddUrlSignal, setPendingPluginAddUrl] =
  createSignal<PluginAddUrlRequest | null>(null);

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

// A one-shot request to preview one MCP URL in Plugins. Unlike focus, only the
// latest request matters: the reader asked to open one address, not a queue.
export function pendingPluginAddUrl(): PluginAddUrlRequest | null {
  return pendingPluginAddUrlSignal();
}

export function requestPluginAddUrl(request: PluginAddUrlRequest): void {
  if (request.url === "") return;
  setPendingPluginAddUrl({
    url: request.url,
    ...(request.name === undefined ? {} : { name: request.name }),
  });
}

export function clearPendingPluginAddUrl(): void {
  setPendingPluginAddUrl(null);
}

export {
  pendingPluginAddUrlSignal,
  pendingPluginFocusSignal,
  setPendingPluginAddUrl,
  setPendingPluginFocus,
};
