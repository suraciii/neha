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
      ["claimed", "In progress", null],
      ["in_progress", "In progress", null],
      ["blocked", "Needs attention", "badge--danger"],
      ["failed", "Failed", "badge--danger"],
      ["completed", "Completed", "badge--success"],
      ["waiting", "Waiting", null],
    ] as const) {
      const view = render(() => <TaskRefCard card={cardOf(state)} />);
      const badge = view.getByText(label);
      expect(badge.textContent).toBe(label);
      if (toneClass === null) {
        expect(badge.className).not.toContain("badge--danger");
        expect(badge.className).not.toContain("badge--success");
      } else {
        expect(badge.className).toContain(toneClass);
      }
      view.unmount();
    }
  });
});
