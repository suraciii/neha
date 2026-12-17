import type { MessageKey } from "@/shared/i18n";

// A note the Settings dialog shows above its panes: one catalog sentence, or
// a sentence with the values its placeholders name.
export type SectionNote = MessageKey | { key: MessageKey; params: Record<string, string | number> };

// The dialog owns each section's state for its whole lifetime, so drafts and
// confirmations survive both a section change and a phone pane's unmount.
export interface SectionProps {
  shown: boolean;
  // The dialog owns the one note above its panes. A section clears it before a
  // write and replaces it with the note that belongs to a successful write.
  onNote: (note: SectionNote | null) => void;
}
