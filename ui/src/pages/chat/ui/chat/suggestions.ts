import type { IconName } from "@/shared/ui/Icon";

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

// The icons that lead each starting prompt. The static copy names the kind of
// help the reader can start (a plan, a capability, a weekly follow-up); a
// Model's answer has no kind, so its three positions keep the same quiet
// rhythm with the icons the design reserves for a message, a note, and time.
const STATIC_SUGGESTION_ICONS: readonly IconName[] = ["edit", "sparkles", "calendar"];
const LIVE_SUGGESTION_ICONS: readonly IconName[] = ["message", "book", "clock"];

/** The leading icon for one suggestion row, by kind or by its position. */
export function suggestionIcon(index: number, live: boolean): IconName {
  const icons = live ? LIVE_SUGGESTION_ICONS : STATIC_SUGGESTION_ICONS;
  return icons[((index % icons.length) + icons.length) % icons.length] ?? "message";
}

/**
 * Reads suggestions from one `chat_suggestions` answer.
 *
 * A fallback answer (`from_model` absent or false and `from_template` absent
 * or false), a malformed shape, or an empty item answers `null`, so the caller
 * keeps its static copy untouched. A Model answer (`from_model: true`) always
 * carries three suggestions; an imported Bot's own starter prompts
 * (`from_template: true`) carry one to three and replace the static copy
 * without a Model call.
 */
export function liveSuggestionsFrom(answer: unknown): string[] | null {
  if (typeof answer !== "object" || answer === null) return null;
  const record = answer as {
    suggestions?: unknown;
    from_model?: unknown;
    from_template?: unknown;
  };
  const fromTemplate = record.from_template === true;
  const fromModel = record.from_model === true;
  if (!fromTemplate && !fromModel) return null;
  if (!Array.isArray(record.suggestions)) return null;
  const count = record.suggestions.length;
  if (fromTemplate) {
    if (count < 1 || count > SUGGESTION_COUNT) return null;
  } else if (count !== SUGGESTION_COUNT) {
    return null;
  }
  const suggestions = record.suggestions.map((item) =>
    typeof item === "string" ? item.trim() : "",
  );
  if (suggestions.some((item) => item === "")) return null;
  return suggestions;
}

/**
 * Reads a Bot's own starter prompts for its empty Chat: one to three non-empty
 * prompts in their original order, trimmed. Absent or blank prompts answer
 * `null` so the Chat keeps its static copy and the Model's suggestions path.
 */
export function templateSuggestionsFrom(
  starterPrompts: readonly string[] | null | undefined,
): string[] | null {
  if (!Array.isArray(starterPrompts)) return null;
  const prompts = starterPrompts
    .map((item) => (typeof item === "string" ? item.trim() : ""))
    .filter((item) => item !== "")
    .slice(0, SUGGESTION_COUNT);
  return prompts.length > 0 ? prompts : null;
}
