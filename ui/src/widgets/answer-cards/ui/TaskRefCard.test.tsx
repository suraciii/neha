import { cleanup, render } from "@solidjs/testing-library";
import { afterEach, describe, expect, it } from "vitest";
import type { Card, TaskState } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import TaskRefCard from "./TaskRefCard";

function cardOf(state: TaskState): Card {
  return {
    kind: "task_ref",
    input: { task: "t1", group: "g1", thread: "m1", title: "Ship login", state },
  } as unknown as Card;
}

afterEach(() => {
  cleanup();
  setLocale("en-US");
});

describe("TaskRefCard state badge", () => {
  it("uses the shared state words and tones", () => {
    for (const [state, label, toneClass] of [
      ["draft", "Draft", "task-status-card__state--neutral"],
      ["ready", "Ready", "task-status-card__state--neutral"],
      ["claimed", "In progress", "task-status-card__state--neutral"],
      ["in_progress", "In progress", "task-status-card__state--neutral"],
      ["blocked", "Needs you", "task-status-card__state--warning"],
      ["failed", "Failed", "task-status-card__state--danger"],
      ["completed", "Completed", "task-status-card__state--success"],
      ["canceled", "Canceled", "task-status-card__state--neutral"],
      ["waiting", "Waiting", "task-status-card__state--neutral"],
    ] as const) {
      const view = render(() => <TaskRefCard card={cardOf(state)} />);
      const badge = view.getByText(label);
      expect(badge.textContent).toBe(label);
      expect(badge.className).toContain(toneClass);
      view.unmount();
    }
  });
});
