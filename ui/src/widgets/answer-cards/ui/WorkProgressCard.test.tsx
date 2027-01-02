import { cleanup, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type {
  Card,
  TaskStatusEntryHydration,
  TaskStatusHydration,
  WorkPlanSummary,
} from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import MessageCardRenderer from "./MessageCardRenderer";
import TaskListCard from "./TaskListCard";
import TaskRefCard from "./TaskRefCard";

const TASK = "0190a5b0-0000-7000-8000-000000000001";
const THREAD = "0190a5b0-0000-7000-8000-00000000000a";
const GROUP = "0190a5b0-0000-7000-8000-000000000008";
const THREAD2 = "0190a5b0-0000-7000-8000-00000000000b";
const GROUP2 = "0190a5b0-0000-7000-8000-000000000009";

function summary(overrides: Partial<WorkPlanSummary> = {}): WorkPlanSummary {
  return {
    done: 2,
    total: 4,
    doing_count: 1,
    current_title: "Write report",
    next_title: "Send report",
    updated_at: "2026-01-01T10:00:00.000Z",
    ...overrides,
  };
}

function refCard(state = "in_progress"): Card {
  return {
    kind: "task_ref",
    input: { task: TASK, group: GROUP, thread: THREAD, title: "Ship login", state },
  } as unknown as Card;
}

function listCard(): Card {
  return {
    kind: "task_list",
    input: {
      title: "Release train",
      items: [
        {
          kind: "task",
          task: TASK,
          group: GROUP,
          thread: THREAD,
          title: "Ship login",
          state: "in_progress",
        },
        {
          kind: "thread",
          group: GROUP2,
          thread: THREAD2,
          title: "Check the docs",
        },
      ],
      preserve_order: false,
    },
  } as unknown as Card;
}

function entry(overrides: Partial<TaskStatusEntryHydration> = {}): TaskStatusEntryHydration {
  return {
    kind: "task",
    task: TASK,
    group: GROUP,
    thread: THREAD,
    title: "Ship login",
    group_name: "Launch",
    group_bot_count: 2,
    state: "in_progress",
    activity: "running",
    ...overrides,
  };
}

function hydration(items: TaskStatusEntryHydration[]): TaskStatusHydration {
  return { items, hidden: false } as TaskStatusHydration;
}

beforeEach(() => {
  flush(() => setLocale("en-US"));
});

afterEach(() => {
  cleanup();
  flush(() => setLocale("en-US"));
});

describe("TaskRefCard work progress", () => {
  it("shows the compact progress line and passes the Task identity", () => {
    const calls: Array<[string, string, string | undefined]> = [];
    const view = render(() => (
      <TaskRefCard
        card={refCard()}
        workPlanOf={(group, thread, task) => {
          calls.push([group, thread, task]);
          return summary();
        }}
      />
    ));
    expect(calls).toContainEqual([GROUP, THREAD, TASK]);
    const progress = view.container.querySelector("[data-work-progress-inline]");
    expect(progress?.textContent).toContain("2/4");
    expect(progress?.textContent).toContain("2 steps left");
    expect(progress?.textContent).toContain("Write report");
  });

  it("hides one-step and terminal progress", () => {
    const oneStep = render(() => (
      <TaskRefCard
        card={refCard()}
        workPlanOf={() => summary({ done: 0, total: 1, doing_count: 1 })}
      />
    ));
    expect(oneStep.container.querySelector("[data-work-progress-inline]")).toBeNull();
    cleanup();

    const completed = render(() => (
      <TaskRefCard card={refCard("completed")} workPlanOf={() => summary()} />
    ));
    expect(completed.container.querySelector("[data-work-progress-inline]")).toBeNull();
  });
});

describe("TaskListCard work progress", () => {
  it("shows progress only on rows whose lookup returns a visible plan", () => {
    const view = render(() => (
      <TaskListCard
        card={listCard()}
        hydration={hydration([
          entry(),
          entry({
            kind: "thread",
            task: undefined,
            group: GROUP2,
            thread: THREAD2,
            title: "Check the docs",
            state: undefined,
            activity: "idle",
          }),
        ])}
        workPlanOf={(group, thread) => (group === GROUP && thread === THREAD ? summary() : null)}
      />
    ));
    const rows = [...view.container.querySelectorAll("button[data-task-status]")];
    expect(rows).toHaveLength(2);
    expect(rows[0]?.querySelector("[data-work-progress-inline]")?.textContent).toContain("2/4");
    expect(rows[0]?.querySelector("[data-work-progress-inline]")?.textContent).toContain(
      "Write report",
    );
    expect(rows[1]?.querySelector("[data-work-progress-inline]")).toBeNull();
  });

  it("does not revive a cleared plan from the hydrated fallback summary", () => {
    const row = entry() as TaskStatusEntryHydration & { work_plan_summary?: WorkPlanSummary };
    row.work_plan_summary = summary();
    const view = render(() => (
      <TaskListCard card={listCard()} hydration={hydration([row])} workPlanOf={() => null} />
    ));
    expect(view.container.querySelector("[data-work-progress-inline]")).toBeNull();
  });

  it("looks up progress by the hydrated authoritative identity", () => {
    const calls: Array<[string, string, string | undefined]> = [];
    const row = entry({
      task: TASK,
      group: GROUP2,
      thread: THREAD2,
      title: "Hydrated task",
    });
    render(() => (
      <TaskListCard
        card={listCard()}
        hydration={hydration([row])}
        workPlanOf={(group, thread, task) => {
          calls.push([group, thread, task]);
          return null;
        }}
      />
    ));
    expect(calls).toContainEqual([GROUP2, THREAD2, TASK]);
  });
});

describe("MessageCardRenderer work progress", () => {
  it("forwards the lookup to Task Cards", () => {
    const view = render(() => (
      <MessageCardRenderer
        card={refCard()}
        messageId="m1"
        files={{}}
        workPlanOf={() => summary()}
      />
    ));
    expect(view.container.querySelector("[data-work-progress-inline]")?.textContent).toContain(
      "2/4",
    );
  });
});
