// The shell's on-demand waiting sheet entry. The implementation lives in the
// triage module so the deck, its conversation slice, and the read-only tail
// loader stay one cohesive app-layer surface.
export type { BoardRequestsSheetProps } from "./triage/TriageDeck";
export { default } from "./triage/TriageDeck";
export type { TriageConversationTarget } from "./triage/triageQueue";
