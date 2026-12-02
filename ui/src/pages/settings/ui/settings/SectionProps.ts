import type { MessageKey } from "@/shared/i18n";

// The dialog owns each section's state for its whole lifetime, so drafts and
// confirmations survive both a section change and a phone pane's unmount.
export interface SectionProps {
  shown: boolean;
  // The dialog owns the one note above its panes. A section clears it before a
  // write and replaces it with the note that belongs to a successful write.
  onNote: (note: MessageKey | null) => void;
}
