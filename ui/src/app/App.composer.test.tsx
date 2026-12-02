// The composer during a Run: it stays live, a sent Message redirects the Run,
// Stop ends the Run the page follows, and a queue shows its count.
import { fireEvent, type render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { Approval, Message } from "@/shared/api";
import { space } from "@/test/fakeSpace";
import { drain, element, openChat, record, useView } from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

const firstUse: Approval = {
  approval: "a1",
  run: "r1",
  bot: "b1",
  chat: "h1",
  action: "act1",
  step: 1,
  tool: "shell",
  summary: "printf hi > a.txt",
  reason: "first_use_local",
  rule: null,
};

function type(view: ReturnType<typeof render>, text: string) {
  flush(() =>
    fireEvent.input(element<HTMLTextAreaElement>(view, "textarea"), { target: { value: text } }),
  );
}

function submit(view: ReturnType<typeof render>) {
  fireEvent.submit(element(view, "form.composer"));
}

function request(id: string, run: string, text = "please work"): Message {
  return {
    id,
    chat: "h1",
    author: { kind: "user", id: "u1" },
    acting: null,
    text,
    at: "2026-01-01T00:00:00.000Z",
    seq: "1",
    run,
    file: null,
  };
}

// The record starts a Run of the Chat.
function _startRun(run: string) {
  space.runs[run] = { status: "running" };
  record("neha.run.started", {
    chat: "h1",
    run,
    bot: "b1",
    command: "c1",
    message: "m1",
  });
}

function stoppedRow(view: ReturnType<typeof render>): string {
  return view.container.querySelector(".activity--stopped")?.textContent ?? "";
}

function stopControl(view: ReturnType<typeof render>): HTMLButtonElement | null {
  return view.container.querySelector<HTMLButtonElement>(".chat__stop");
}

describe("App live composer", () => {
  it("sends a Message while the Run works, so the Space redirects it", async () => {
    space.messages.push(request("m1", "r7"));
    space.runs.r7 = { status: "running" };
    space.statuses.h1 = "working";
    space.activeRuns.h1 = "r7";
    const view = await openChat();
    await waitFor(() => expect(element(view, ".activity")).toBeTruthy());

    // The composer stays live and says what a Message now does.
    expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false);
    expect(element(view, ".composer__redirect").textContent).toBe(
      "Sending a Message redirects Scout.",
    );

    type(view, "use the other file instead");
    submit(view);
    await waitFor(() =>
      expect(space.sent).toContainEqual({ chat: "h1", text: "use the other file instead" }),
    );
    // The Space records the old Run as stopped, and the page shows that end
    // in the stream rather than silently resetting.
    await waitFor(() => expect(stoppedRow(view)).toContain("Stopped"));
    expect(space.asked.filter((name) => name === "message_send")).toHaveLength(1);
  });

  it("stops the followed Run and shows the stopped end", async () => {
    space.messages.push(request("m1", "r7"));
    space.runs.r7 = { status: "running" };
    space.statuses.h1 = "working";
    space.activeRuns.h1 = "r7";
    const view = await openChat();
    await waitFor(() => expect(element(view, ".activity")).toBeTruthy());

    const stop = stopControl(view);
    expect(stop).toBeTruthy();
    expect(stop?.textContent).toContain("Stop");
    flush(() => fireEvent.click(stop as HTMLButtonElement));

    await waitFor(() => expect(space.stoppedRuns).toEqual(["r7"]));
    await waitFor(() => expect(stoppedRow(view)).toContain("Stopped"));
    expect(space.decisions).toEqual([]);
    // The Run ended, so the Stop control goes and the composer stays live.
    await waitFor(() => expect(stopControl(view)).toBeNull());
    expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false);
  });

  it("stops a waiting Run without answering its approval", async () => {
    space.messages.push(request("m1", "r7", "write it"));
    space.runs.r7 = { status: "waiting", approval: "a1" };
    space.statuses.h1 = "waiting";
    space.activeRuns.h1 = "r7";
    space.approvals.push({ ...firstUse, run: "r7" });
    const view = await openChat();
    await waitFor(() => expect(view.container.querySelector(".approval")).toBeTruthy());

    const stop = stopControl(view);
    expect(stop).toBeTruthy();
    flush(() => fireEvent.click(stop as HTMLButtonElement));
    await waitFor(() => expect(space.stoppedRuns).toEqual(["r7"]));

    // A stop is not an approval answer, and the Card it leaves takes none.
    expect(space.decisions).toEqual([]);
    await waitFor(() => expect(view.container.querySelector(".approval")).toBeNull());
    expect(stoppedRow(view)).toContain("Stopped");
  });

  it("keeps the stopped row when the redirect's answer lands before the end", async () => {
    space.messages.push(request("m1", "r7"));
    space.runs["r7"] = { status: "running" };
    space.statuses["h1"] = "working";
    space.activeRuns["h1"] = "r7";
    space.holdRedirectFinish = true;
    const view = await openChat();
    await waitFor(() => expect(element(view, ".activity")).toBeTruthy());

    type(view, "use the other file instead");
    submit(view);
    await waitFor(() => expect(space.sent).toHaveLength(1));
    // The command answered before the stopped Run's end reached the page: the
    // page already follows the new Run and holds its place in the queue.
    await drain();
    await waitFor(() => expect(view.container.querySelector(".composer__queue")).toBeTruthy());
    expect(view.container.querySelector(".activity--stopped")).toBeNull();

    record("neha.run.finished", {
      run: "r7",
      status: "cancelled",
      reply: null,
      usage: null,
      error: null,
    });
    await waitFor(() => expect(stoppedRow(view)).toContain("Stopped"));
    // The queue place of the Run that replaced it stays.
    expect(element(view, ".composer__queue").textContent).toBe("Waiting in the queue");
  });

  it("drops a receipt for a Run that already finished", async () => {
    const view = await openChat();
    space.holdSendAck();
    type(view, "late acknowledgement");
    submit(view);
    await waitFor(() => expect(space.sends).toBe(1));
    record("neha.run.finished", {
      run: `r${space.sends}`,
      status: "succeeded",
      reply: null,
      usage: null,
      error: null,
    });
    await drain();
    space.releaseSendAck();
    await waitFor(() => expect(space.sendsDone).toBe(1));
    await drain();
    // The Run ended before its receipt landed, so the receipt must not put it
    // back in the queue or the active projection.
    expect(view.container.querySelector(".composer__queue")).toBeNull();
    expect(view.container.querySelector(".roster__state--working")).toBeNull();
  });

  it("shows no Stop for a Run that only waits in the queue, and names the queue", async () => {
    space.messages.push(request("m1", "r9"));
    space.runs.r9 = { status: "queued", position: 3 };
    space.statuses.h1 = "working";
    space.activeRuns.h1 = "r9";
    const view = await openChat();

    await waitFor(() =>
      expect(element(view, ".composer__queue").textContent).toBe("Waiting behind 2 requests"),
    );
    // A queued Run has done nothing to stop, and it says nothing about redirecting.
    expect(stopControl(view)).toBeNull();
    expect(view.container.querySelector(".composer__redirect")).toBeNull();
  });

  it("keeps the queue when a Message finds a Run queued", async () => {
    space.messages.push(request("m1", "r7"));
    space.runs.r7 = { status: "running" };
    space.statuses.h1 = "working";
    space.activeRuns.h1 = "r7";
    const view = await openChat();
    await waitFor(() => expect(element(view, ".activity")).toBeTruthy());

    // A Run that works is redirected by the first Message.
    type(view, "first new ask");
    submit(view);
    await waitFor(() => expect(space.sent).toHaveLength(1));
    await drain();
    // The Space answered with a Run that has not started, so the second
    // Message joins the queue behind it instead of stopping it.
    type(view, "second new ask");
    submit(view);
    await waitFor(() => expect(space.sent).toHaveLength(2));
    // The first send redirected the working Run; the second found one queued
    // and joined it. Neither was stopped by the Stop control.
    expect(space.runs.r7.status).toBe("cancelled");
    expect(space.stoppedRuns).toEqual([]);
  });
});
