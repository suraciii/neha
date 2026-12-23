// The Bot details panel's reads.

import type { MemoryList } from "@/shared/api";

// The Bot details panel's pages a Chat surface opens directly.
export type BotPanelEntry = "info" | "memory" | "computer" | "rules" | "standing" | "activity";

// A Bot's memory before a page reads one: no entry, and no room to show. A page
// reads the entries and the limits together, so it never renders this.
export function emptyMemories(): MemoryList {
  return { entries: [], used: { rule: 0, note: 0 }, limits: { rule: 0, note: 0 } };
}
