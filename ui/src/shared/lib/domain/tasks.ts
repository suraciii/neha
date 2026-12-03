import type { BoardView, Bot, Group, TaskState, TaskView } from "@/shared/api";

export const TASK_STATES: TaskState[] = [
  "waiting",
  "ready",
  "claimed",
  "blocked",
  "completed",
  "failed",
  "canceled",
];

export function taskTitle(task: TaskView, titles: Record<string, string> = {}): string {
  return titles[task.root_message] ?? titles[task.thread] ?? task.task;
}

export function taskTags(input: string): string[] {
  return [
    ...new Set(
      input
        .split(",")
        .map((tag) => tag.trim())
        .filter((tag) => tag !== ""),
    ),
  ];
}

export function assignableBots(group: Group, bots: Bot[]): Bot[] {
  const available = new Set(bots.map((bot) => bot.id));
  return group.members.flatMap((member) =>
    member.member.kind === "bot" && member.role === "post" && available.has(member.member.id)
      ? bots.filter((bot) => bot.id === member.member.id)
      : [],
  );
}

export function boardMatchesTags(board: Pick<BoardView, "tags">, task: TaskView): boolean {
  return board.tags.length === 0 || task.tags.some((tag) => board.tags.includes(tag));
}

export function taskResultId(result: unknown, field: "task" | "message"): string | null {
  if (typeof result === "string") return field === "task" ? result : null;
  if (result === null || typeof result !== "object") return null;
  const value = (result as Record<string, unknown>)[field];
  return typeof value === "string" ? value : null;
}
