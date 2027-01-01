import { describe, expect, it, vi } from "vitest";
import type { Commands, TaskView } from "@/shared/api";
import { loadTaskThreadSummaries, MAX_THREAD_IDS_PER_READ, taskThreadIds } from "./taskThreads";

function task(id: string, thread: string, root = thread): TaskView {
  return { task: id, group: "g1", thread, root_message: root } as unknown as TaskView;
}

describe("taskThreadIds", () => {
  it("dedupes each Task's Thread and root Message ids", () => {
    expect(taskThreadIds([task("a", "t1"), task("b", "t2", "t1"), task("c", "t3", "t3")])).toEqual([
      "t1",
      "t2",
      "t3",
    ]);
  });
});

describe("loadTaskThreadSummaries", () => {
  it("reads the referenced ids in chunks the server accepts", async () => {
    const ids = Array.from({ length: 205 }, (_, index) => `t${index}`);
    const command = vi.fn(async (_name: string, args: { threads?: string[] }) =>
      (args.threads ?? []).map((id) => ({ thread: { id, chat: "g1" }, status: "idle" })),
    );
    const summaries = await loadTaskThreadSummaries(
      { command } as unknown as Pick<Commands, "command">,
      "g1",
      ids.map((id) => task(id, id)),
    );
    expect(summaries).toHaveLength(205);
    expect(command.mock.calls.map(([, args]) => args.threads?.length)).toEqual([
      MAX_THREAD_IDS_PER_READ,
      5,
    ]);
  });

  it("asks for archived Threads when the Tasks are archived", async () => {
    const command = vi.fn(async () => []);
    await loadTaskThreadSummaries(
      { command } as unknown as Pick<Commands, "command">,
      "g1",
      [task("a", "t1")],
      true,
    );
    expect(command).toHaveBeenCalledWith("group_threads_list", {
      group: "g1",
      threads: ["t1"],
      archived: "only",
    });
  });

  it("skips the read when no Task names a Thread", async () => {
    const command = vi.fn(async () => []);
    await expect(
      loadTaskThreadSummaries({ command } as unknown as Pick<Commands, "command">, "g1", []),
    ).resolves.toEqual([]);
    expect(command).not.toHaveBeenCalled();
  });
});
