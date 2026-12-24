// The Bot details panel's reads.

import type { MemoryList } from "@/shared/api";

// The Bot details panel's pages a Chat surface opens directly.
export type BotPanelEntry = "info" | "memory" | "computer" | "rules" | "standing" | "activity";

// A profile entry's one-time request when it opens the settings home: expand
// the name and description editor, or open the picture chooser.
export type BotPanelIntent = "identity" | "picture";

// A Bot's memory before a page reads one: no entry, and no room to show. A page
// reads the entries and the limits together, so it never renders this.
export function emptyMemories(): MemoryList {
  return { entries: [], used: { rule: 0, note: 0 }, limits: { rule: 0, note: 0 } };
}
