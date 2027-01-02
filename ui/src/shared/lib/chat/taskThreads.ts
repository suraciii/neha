import type { Commands, TaskView, ThreadSummary } from "@/shared/api";

// The server bounds one `group_threads_list` read to this many Thread ids.
export const MAX_THREAD_IDS_PER_READ = 200;

// The Thread ids a Task list names: both its Thread and its root Message.
export function taskThreadIds(tasks: readonly TaskView[]): string[] {
  const ids = new Set<string>();
  for (const task of tasks) {
    if (task.thread) ids.add(task.thread);
    if (task.root_message) ids.add(task.root_message);
  }
  return [...ids];
}

// Reads the Thread summaries a Task list references by id, one bounded chunk
// at a time, so a Board with many Tasks never pulls the container's whole
// Thread directory. Archived Tasks read their archived Threads; a caller that
// mixes active and archived Tasks asks for both.
export async function loadTaskThreadSummaries(
  commands: Pick<Commands, "command">,
  group: string,
  tasks: readonly TaskView[],
  archived: boolean | "include" = false,
): Promise<ThreadSummary[]> {
  const ids = taskThreadIds(tasks);
  const summaries: ThreadSummary[] = [];
  for (let start = 0; start < ids.length; start += MAX_THREAD_IDS_PER_READ) {
    const answer = await commands.command("group_threads_list", {
      group,
      threads: ids.slice(start, start + MAX_THREAD_IDS_PER_READ),
      ...(archived === true
        ? { archived: "only" as const }
        : archived === "include"
          ? { archived: "include" as const }
          : {}),
    });
    if (Array.isArray(answer)) summaries.push(...(answer as ThreadSummary[]));
  }
  return summaries;
}
