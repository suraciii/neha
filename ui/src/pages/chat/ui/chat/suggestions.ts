// The empty-Chat starting prompts: the static fallback copy the client shows
// at once, and the Model's three suggestions when a Space answers them.
//
// The static keys mirror the Rust fallback in
// `crates/neha-space/src/commands/suggestions.rs`; the client shows its own
// copy immediately and keeps it whenever the Model cannot answer, so the
// empty Chat never waits on the network.
export const STATIC_SUGGESTION_KEYS = [
  "chat.suggestion.focus",
  "chat.suggestion.capability",
  "chat.suggestion.followUp",
] as const;

/** How many suggestions one empty Chat offers. */
export const SUGGESTION_COUNT = 3;

/**
 * Reads three Model-generated suggestions from one `chat_suggestions` answer.
 *
 * A fallback answer (`from_model` absent or false), a malformed shape, or an
 * empty item answers `null`, so the caller keeps its static copy untouched.
 */
export function liveSuggestionsFrom(answer: unknown): string[] | null {
  if (typeof answer !== "object" || answer === null) return null;
  const record = answer as { suggestions?: unknown; from_model?: unknown };
  if (record.from_model !== true) return null;
  if (!Array.isArray(record.suggestions) || record.suggestions.length !== SUGGESTION_COUNT) {
    return null;
  }
  const suggestions = record.suggestions.map((item) =>
    typeof item === "string" ? item.trim() : "",
  );
  if (suggestions.some((item) => item === "")) return null;
  return suggestions;
}
