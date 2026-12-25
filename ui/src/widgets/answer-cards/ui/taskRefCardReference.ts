import type { Card, TaskState } from "@/shared/api";
import { TASK_STATES } from "@/shared/lib/domain";

export const TASK_CARD_KIND = "task_ref";

const MAX_TITLE_LENGTH = 120;
// biome-ignore lint/suspicious/noControlCharactersInRegex: finding them is this expression's purpose.
const CONTROL = /[\u0000-\u001F\u007F-\u009F]/;
const BARE_MENTION = /^@[^\s@]+$/;

export interface TaskRefCardReference {
  task: string;
  group: string;
  thread: string;
  title: string;
  state: TaskState;
}

function isBareCard(card: Card): boolean {
  return (
    card.file == null &&
    card.result == null &&
    card.csp == null &&
    card.server == null &&
    card.question == null &&
    (card.permissions == null || card.permissions.length === 0)
  );
}

function isTaskState(value: unknown): value is TaskState {
  return typeof value === "string" && (TASK_STATES as readonly string[]).includes(value);
}

// Reads a `task_ref` Card payload produced when a Bot creates a Task in a
// Group from a 1:1 Chat. Mirrors the Space's strict `TaskCardReference` schema
// (`deny_unknown_fields`, bare Card, 1..=120 code points, no control chars or
// bare `@mention`) so malformed or smuggled payloads degrade to CardPlaceholder.
export function taskRefCardReference(card: Card): TaskRefCardReference | null {
  if (card.kind !== TASK_CARD_KIND) return null;
  if (!isBareCard(card)) return null;
  if (card.input === null || typeof card.input !== "object" || Array.isArray(card.input)) {
    return null;
  }
  const input = card.input as Record<string, unknown>;
  for (const key of Object.keys(input)) {
    if (
      key !== "task" &&
      key !== "group" &&
      key !== "thread" &&
      key !== "title" &&
      key !== "state"
    ) {
      return null;
    }
  }
  const { task, group, thread, title, state } = input;
  if (
    typeof task !== "string" ||
    typeof group !== "string" ||
    typeof thread !== "string" ||
    typeof title !== "string" ||
    !isTaskState(state)
  ) {
    return null;
  }
  if (CONTROL.test(task) || CONTROL.test(group) || CONTROL.test(thread) || CONTROL.test(title)) {
    return null;
  }
  const cleanTask = task.trim();
  const cleanGroup = group.trim();
  const cleanThread = thread.trim();
  const cleanTitle = title.trim();
  if (
    cleanTask === "" ||
    cleanGroup === "" ||
    cleanThread === "" ||
    cleanTitle === "" ||
    Array.from(cleanTitle).length > MAX_TITLE_LENGTH ||
    BARE_MENTION.test(cleanTitle)
  ) {
    return null;
  }
  return {
    task: cleanTask,
    group: cleanGroup,
    thread: cleanThread,
    title: cleanTitle,
    state,
  };
}
