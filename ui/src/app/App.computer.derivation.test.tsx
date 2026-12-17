// The Chat's plan count has one owner. The roster's Working badge, the Chat's
// activity row, and the Computer panel all show how far a plan has come, so
// this file replaces the counting rule with one a surface that counted done
// lines itself would not produce: only a surface that reads the shared rule
// shows the override.
import { waitFor } from "@solidjs/testing-library";
import { describe, expect, it, vi } from "vitest";
import type { PlanEntry } from "@/shared/api";
import { space } from "@/test/fakeSpace";
import { desktop, element, openChat, openComputerPanel, record, useView } from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

vi.mock("@/pages/chat/model/runs", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/pages/chat/model/runs")>();
  return {
    ...actual,
    // The one rule: every line is done. The plan the test writes holds two
    // lines with only one done, so a surface that counts done lines itself
    // shows 1 / 2 and fails the assertions below.
    planProgress: (plan: readonly PlanEntry[]) => ({ done: plan.length, total: plan.length }),
  };
});

// A Chat that holds a Message, so its Run's activity has a request to follow.
function workingChat() {
  space.messages.push({
    id: "m1",
    chat: "h1",
    author: { kind: "user", id: "u1" },
    acting: null,
    text: "please work",
    at: "2026-01-01T00:00:00.000Z",
    seq: "1",
    run: null,
    file: null,
  });
}

// A plan of two lines where one is done: a naive count says 1 / 2.
function plan(): PlanEntry[] {
  return [
    { title: "Read the report", state: "done" },
    { title: "Write the summary", state: "doing" },
  ];
}

// What each Bot's roster row says about its Chat's state.
function states(view: Awaited<ReturnType<typeof openChat>>): string[] {
  return Array.from(view.container.querySelectorAll(".roster__state")).map(
    (state) => state.textContent ?? "",
  );
}

describe("the Chat's plan count", () => {
  useView();

  it("is one rule read by the roster badge, the activity row, and the panel", async () => {
    workingChat();
    desktop();
    const view = await openChat();
    openComputerPanel(view);
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(view.container.querySelector(".activity")).toBeTruthy());
    record("neha.run.planned", { run: "r1", step: 1, call: "call1", entries: plan() });

    // The panel, the activity row, and the roster badge all show the shared
    // rule's answer, not a count of the plan's done lines.
    await waitFor(() => expect(element(view, ".computer__count").textContent).toBe("2 / 2"));
    expect(element(view, ".activity__title").textContent).toBe("Write the summary · 2/2");
    expect(states(view)).toContain("Working 2/2");
  });
});
