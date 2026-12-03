// The composer during a Run: it stays live, a sent Message queues behind it,
// Stop ends the Run that works, and a queue shows its count.
import { fireEvent, type render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Approval, Message } from "@/shared/api";
import { fileOf, space } from "@/test/fakeSpace";
import {
  drain,
  element,
  openChat,
  openSettingsSurface,
  record,
  settingsSection,
  useView,
} from "@/test/view";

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
function startRun(run: string) {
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
  // The existing scenarios are Queue-mode Users: Settings holds the mode, and
  // the composer follows it until a test names a one-shot choice.
  beforeEach(() => {
    space.inFlightMode = "queue";
  });

  it("sends a Message while the Run works, so the Space queues behind it", async () => {
    space.messages.push(request("m1", "r7"));
    space.runs.r7 = { status: "running" };
    space.statuses.h1 = "working";
    space.activeRuns.h1 = "r7";
    const view = await openChat();
    await waitFor(() => expect(element(view, ".activity")).toBeTruthy());

    // The composer stays live and says what a Message now does.
    expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false);
    expect(element(view, ".composer__pending").textContent).toBe(
      "Sending a Message queues another request for Scout.",
    );

    type(view, "use the other file instead");
    submit(view);
    await waitFor(() =>
      expect(space.sent).toContainEqual({ chat: "h1", text: "use the other file instead" }),
    );
    // The page follows the new queued target while the old Run keeps working.
    await waitFor(() =>
      expect(element(view, ".composer__queue").textContent).toBe("Waiting behind 1 request"),
    );
    expect(space.runs.r7.status).toBe("running");
    expect(element(view, ".activity").textContent).not.toContain("Stopped");
    expect(stoppedRow(view)).toBe("");
    expect(space.asked.filter((name) => name === "message_send")).toHaveLength(1);

    // Stop still ends the working predecessor, never the queued target.
    flush(() => fireEvent.click(stopControl(view) as HTMLButtonElement));
    await waitFor(() => expect(space.stoppedRuns).toEqual(["r7"]));
    await waitFor(() => expect(stoppedRow(view)).toContain("Stopped"));
    expect(space.runs.r1?.status).toBe("queued");
    await waitFor(() => expect(stopControl(view)).toBeNull());
  });

  it("keeps the working predecessor through a queue rollover", async () => {
    space.messages.push(request("m1", "r7"));
    space.runs.r7 = { status: "running" };
    space.statuses.h1 = "working";
    space.activeRuns.h1 = "r7";
    const view = await openChat();
    record("neha.action.started", { run: "r7", step: 1, action: "a0", tool: "read_file" });
    await waitFor(() =>
      expect(element(view, ".activity__tools").textContent).toContain("read_file"),
    );

    // Two Messages queue behind the working Run; the page follows the newest.
    type(view, "first new ask");
    submit(view);
    await waitFor(() => expect(space.sent).toHaveLength(1));
    type(view, "second new ask");
    submit(view);
    await waitFor(() => expect(space.sent).toHaveLength(2));
    expect(space.runs.r1?.status).toBe("queued");
    expect(space.runs.r2?.status).toBe("queued");
    // The working Run's card stays beside the queue.
    expect(element(view, ".activity__tools").textContent).toContain("read_file");

    // The working Run ends and the next one starts; the newest stays queued.
    const queued = space.runs.r2;
    if (!queued) throw new Error("the second Message is not queued");
    queued.position = 2;
    record("neha.run.finished", {
      run: "r7",
      status: "succeeded",
      reply: null,
      usage: null,
      error: null,
    });
    startRun("r1");
    const working = space.runs.r1;
    if (!working) throw new Error("the started Run is not recorded");
    working.actions = [{ id: "a1", step: 1, tool: "write_file", status: "running" }];
    // The Run that now works owns the card and Stop, though the page still
    // follows the queued target.
    await waitFor(() => expect(element(view, ".activity")).toBeTruthy());
    expect(element(view, ".activity__tools").textContent).not.toContain("read_file");
    expect(stopControl(view)).toBeTruthy();
    await waitFor(() =>
      expect(element(view, ".composer__queue").textContent).toBe("Waiting behind 1 request"),
    );
    expect(space.runs.r1?.status).toBe("running");
    expect(space.runs.r2?.status).toBe("queued");

    // The Run that works does identifiable work before Stop.
    record("neha.action.started", { run: "r1", step: 1, action: "a1", tool: "write_file" });
    await waitFor(() =>
      expect(element(view, ".activity__tools").textContent).toContain("write_file"),
    );

    // Stop ends the Run that works, not the queued one that took the focus.
    flush(() => fireEvent.click(stopControl(view) as HTMLButtonElement));
    await waitFor(() => expect(space.stoppedRuns).toEqual(["r1"]));
    // The record's end reaches the page before the answer here, and the stopped
    // row still shows the work the Run did.
    await waitFor(() => expect(stoppedRow(view)).toContain("write_file"));
    flush(() => fireEvent.click(element(view, ".activity--stopped .activity__head")));
    await waitFor(() =>
      expect(element(view, ".activity--stopped .activity__status").textContent).toBe("Unknown"),
    );
    expect(space.runs.r2?.status).toBe("queued");
  });

  it("keeps a stopped predecessor's work when the answer arrives first", async () => {
    space.messages.push(request("m1", "r7"));
    space.runs.r7 = { status: "running" };
    space.statuses.h1 = "working";
    space.activeRuns.h1 = "r7";
    const view = await openChat();
    record("neha.action.started", { run: "r7", step: 1, action: "a1", tool: "read_file" });
    // The record holds the action the Stop will answer as unfinished.
    space.runs.r7.actions = [{ id: "a1", step: 1, tool: "read_file", status: "running" }];
    space.files.push(fileOf({ id: "f9", name: "report.txt" }));
    record("neha.message.added", {
      chat: "h1",
      message: "m9",
      text: "here it is",
      file: "f9",
      run: "r7",
    });
    await waitFor(() =>
      expect(element(view, ".activity__tools").textContent).toContain("read_file"),
    );

    // A Message queues behind the working Run; the page follows the queue while
    // the Run it waits behind keeps working.
    type(view, "queue this instead");
    submit(view);
    await waitFor(() =>
      expect(element(view, ".composer__queue").textContent).toBe("Waiting behind 1 request"),
    );
    expect(element(view, ".activity__tools").textContent).toContain("read_file");

    // The Space answers Stop before its end event for r7 reaches the page. The
    // stopped row must keep the work the Run did, and the queued Run must stay
    // the one the page follows.
    space.holdStopEvents();
    flush(() => fireEvent.click(stopControl(view) as HTMLButtonElement));
    const stopped = () => view.container.querySelector(".activity--stopped");
    await waitFor(() => expect(stopped()?.textContent).toContain("read_file"));
    flush(() => fireEvent.click(element(view, ".activity--stopped .activity__head")));
    // The Stop answer lands before the transaction's action end, so the row
    // still holds the status the action had when Stop was answered.
    expect(element(view, ".activity--stopped .activity__status").textContent).toBe("Running");
    await waitFor(() =>
      expect(element(view, ".activity--stopped .file-card").textContent).toContain("report.txt"),
    );
    expect(element(view, ".composer__queue").textContent).toBe("Waiting behind 1 request");
    expect(space.runs.r1?.status).toBe("queued");
    expect(stopControl(view)).toBeNull();

    // The action's end and the Run's end land later: the interrupted tool reads
    // unknown, and the File and the queued follow stay.
    space.releaseStopEvents();
    await waitFor(() =>
      expect(element(view, ".activity--stopped .activity__status").textContent).toBe("Unknown"),
    );
    expect(stopped()?.textContent).toContain("read_file");
    expect(view.container.querySelector(".activity--stopped .file-card")?.textContent).toContain(
      "report.txt",
    );
    expect(element(view, ".composer__queue").textContent).toBe("Waiting behind 1 request");
  });

  it("keeps the predecessor's card current while a newer Run queues", async () => {
    space.messages.push(request("m1", "r7"));
    space.runs.r7 = { status: "running" };
    space.statuses.h1 = "working";
    space.activeRuns.h1 = "r7";
    const view = await openChat();
    await waitFor(() => expect(element(view, ".activity")).toBeTruthy());

    // A new Message queues behind the working Run; the page follows the queue
    // while the Run it waits behind keeps working.
    type(view, "use the other file instead");
    submit(view);
    await waitFor(() => expect(element(view, ".composer__queue").textContent).toContain("Waiting"));

    // The predecessor's actions belong to the card the stream keeps, though
    // the page follows the queued Run.
    record("neha.action.started", { run: "r7", step: 1, action: "a1", tool: "shell" });
    await waitFor(() => expect(element(view, ".activity__tools").textContent).toContain("shell"));
    record("neha.action.finished", {
      run: "r7",
      step: 1,
      action: "a1",
      status: "succeeded",
      error: null,
      image: null,
    });
    flush(() => fireEvent.click(element(view, ".activity__head")));
    await waitFor(() => expect(element(view, ".activity__status").textContent).toBe("Succeeded"));

    // A File the same Run produced joins its card too.
    space.files.push(fileOf({ id: "f9", name: "report.txt" }));
    record("neha.message.added", {
      chat: "h1",
      message: "m9",
      text: "here it is",
      file: "f9",
      run: "r7",
    });
    await waitFor(() => expect(view.container.querySelector(".activity .file-card")).toBeTruthy());
  });

  it("keeps Stop on a waiting predecessor while a newer Run queues", async () => {
    space.messages.push(request("m1", "r7", "write it"));
    space.runs.r7 = { status: "waiting", approval: "a1" };
    space.statuses.h1 = "waiting";
    space.activeRuns.h1 = "r7";
    space.approvals.push({ ...firstUse, run: "r7" });
    const view = await openChat();
    await waitFor(() => expect(view.container.querySelector(".approval")).toBeTruthy());

    // A new Message queues behind the Run waiting for an approval; the page
    // follows the queue while the waiting Run still owns Stop.
    type(view, "queue this instead");
    submit(view);
    await waitFor(() =>
      expect(element(view, ".composer__queue").textContent).toBe("Waiting in the queue"),
    );
    expect(view.container.querySelector(".approval")).toBeTruthy();
    expect(stopControl(view)).toBeTruthy();

    flush(() => fireEvent.click(stopControl(view) as HTMLButtonElement));
    await waitFor(() => expect(space.stoppedRuns).toEqual(["r7"]));
    // The queued Run is not the one stopped, and a stop answers no approval.
    expect(space.runs.r1?.status).toBe("queued");
    expect(space.decisions).toEqual([]);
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
    // A queued Run has done nothing to stop.
    expect(stopControl(view)).toBeNull();
    expect(view.container.querySelector(".composer__pending")).toBeNull();
  });

  it("queues each Message behind the Runs already active", async () => {
    space.messages.push(request("m1", "r7"));
    space.runs.r7 = { status: "running" };
    space.statuses.h1 = "working";
    space.activeRuns.h1 = "r7";
    const view = await openChat();
    await waitFor(() => expect(element(view, ".activity")).toBeTruthy());

    // The first Message queues behind the working Run.
    type(view, "first new ask");
    submit(view);
    await waitFor(() => expect(space.sent).toHaveLength(1));
    // The Space answered with a Run that has not started, so the second
    // Message joins the queue behind it.
    type(view, "second new ask");
    submit(view);
    await waitFor(() => expect(space.sent).toHaveLength(2));
    expect(space.runs.r7.status).toBe("running");
    expect(space.runs.r1?.status).toBe("queued");
    expect(space.runs.r1?.position).toBe(2);
    expect(space.runs.r2?.position).toBe(3);
    expect(space.stoppedRuns).toEqual([]);
  });

  it("keeps the mode chip beside a followed queue and switches both ways", async () => {
    space.inFlightMode = "steer";
    space.messages.push(request("m1", "r7"));
    space.runs.r7 = { status: "running" };
    space.statuses.h1 = "working";
    space.activeRuns.h1 = "r7";
    const view = await openChat();
    await waitFor(() => expect(element(view, ".activity")).toBeTruthy());
    await waitFor(() => expect(element(view, ".composer__mode").textContent).toBe("Steer"));
    expect(element(view, ".composer__pending").textContent).toBe(
      "Sending a Message joins Scout's current work.",
    );

    // The one-shot control queues one Message behind the working Run.
    flush(() => fireEvent.click(element(view, ".composer__mode")));
    expect(element(view, ".composer__mode").textContent).toBe("Queue");
    expect(element(view, ".composer__pending").textContent).toBe(
      "Sending a Message queues another request for Scout.",
    );
    type(view, "queue this one");
    submit(view);
    await waitFor(() => expect(space.sent).toHaveLength(1));
    expect(space.sent[0]).toMatchObject({
      chat: "h1",
      text: "queue this one",
      in_flight_mode: "queue",
    });
    // The receipt follows the queued Run; the mode must stay usable beside the
    // count, not disappear with the caption it replaced.
    await waitFor(() =>
      expect(element(view, ".composer__queue").textContent).toBe("Waiting behind 1 request"),
    );
    await waitFor(() => expect(element(view, ".composer__mode").textContent).toBe("Steer"));

    // A Message in the recorded mode steers A while B waits.
    type(view, "steer this one");
    submit(view);
    await waitFor(() => expect(space.sent).toHaveLength(2));
    expect(space.sent[1]).not.toHaveProperty("in_flight_mode");
    expect(space.messages.at(-1)?.text).toBe("steer this one");
    expect(space.messages.at(-1)?.run).toBeNull();
    expect(space.runs.r7?.status).toBe("running");
    expect(space.runs.r1).toMatchObject({ status: "queued", position: 2 });
    expect(element(view, ".composer__queue").textContent).toBe("Waiting behind 1 request");
    // The send has settled, so the chip is live again.
    await waitFor(() => expect(space.sendsDone).toBe(2));
    await waitFor(() => expect(element(view, ".composer__mode").textContent).toBe("Steer"));

    // The chip still queues a Message while B is followed.
    flush(() => fireEvent.click(element(view, ".composer__mode")));
    expect(element(view, ".composer__mode").textContent).toBe("Queue");
    type(view, "queue the next one");
    submit(view);
    await waitFor(() => expect(space.sent).toHaveLength(3));
    expect(space.sent[2]).toMatchObject({
      text: "queue the next one",
      in_flight_mode: "queue",
    });
    expect(space.messages.at(-1)?.run).toBe("r3");
    expect(space.runs.r3).toMatchObject({ status: "queued", position: 3 });
    expect(space.runs.r7?.status).toBe("running");
    expect(space.runs.r1?.status).toBe("queued");
  });

  it("keeps a newer streamed mode over delayed startup and Settings answers", async () => {
    space.inFlightMode = "steer";
    let releaseStartup!: () => void;
    space.holds.preference_list = [
      new Promise<void>((resolve) => {
        releaseStartup = resolve;
      }),
    ];
    space.messages.push(request("m1", "r7"));
    space.runs.r7 = { status: "running" };
    space.statuses.h1 = "working";
    space.activeRuns.h1 = "r7";
    const view = await openChat();
    await waitFor(() => expect(element(view, ".activity")).toBeTruthy());
    await waitFor(() => expect(element(view, ".composer__mode").textContent).toBe("Steer"));

    // Another device records Queue while this page's first read is in flight.
    record("neha.user.in_flight_mode", { user: "u1", in_flight_mode: "queue" });
    await waitFor(() => expect(element(view, ".composer__mode").textContent).toBe("Queue"));
    expect(element(view, ".composer__pending").textContent).toBe(
      "Sending a Message queues another request for Scout.",
    );

    // The delayed startup answer still says Steer; the newer event wins.
    releaseStartup();
    await drain();
    expect(element(view, ".composer__mode").textContent).toBe("Queue");
    expect(space.asked.filter((name) => name === "preference_list")).toHaveLength(1);

    // The Sending section's own read uses the same arbitration: its held answer
    // is Queue, a newer Steer event lands, and the held answer must not win.
    space.inFlightMode = "queue";
    let releaseSettings!: () => void;
    space.holds.preference_list = [
      new Promise<void>((resolve) => {
        releaseSettings = resolve;
      }),
    ];
    const radio = (mode: "steer" | "queue") =>
      view.container.querySelector<HTMLInputElement>(
        `input[name="in_flight_mode"][value="${mode}"]`,
      );
    await openSettingsSurface(view);
    flush(() => fireEvent.click(settingsSection(view, "Sending")));
    // The hold is consumed when the section's read starts; the command waits
    // behind it, so `asked` does not name it yet.
    await waitFor(() => expect(space.holds.preference_list ?? []).toHaveLength(0));
    await waitFor(() => expect(radio("queue")?.checked).toBe(true));
    record("neha.user.in_flight_mode", { user: "u1", in_flight_mode: "steer" });
    await waitFor(() => expect(radio("steer")?.checked).toBe(true));
    releaseSettings();
    await drain();
    expect(space.asked.filter((name) => name === "preference_list")).toHaveLength(2);
    expect(radio("steer")?.checked).toBe(true);

    // A write's answer is arbitrated too: the held Queue write is older than a
    // Steer event that lands while it runs, so the answer must not restore it.
    let releaseWrite!: () => void;
    space.holds.preference_set = [
      new Promise<void>((resolve) => {
        releaseWrite = resolve;
      }),
    ];
    flush(() => fireEvent.click(radio("queue")!));
    await waitFor(() => expect(space.holds.preference_set ?? []).toHaveLength(0));
    record("neha.user.in_flight_mode", { user: "u1", in_flight_mode: "steer" });
    releaseWrite();
    await drain();
    expect(space.asked.filter((name) => name === "preference_set")).toHaveLength(1);
    expect(radio("steer")?.checked).toBe(true);

    flush(() => fireEvent.click(element(view, ".dialog__close")));
    await waitFor(() => expect(element(view, ".composer__mode").textContent).toBe("Steer"));
    expect(element(view, ".composer__pending").textContent).toBe(
      "Sending a Message joins Scout's current work.",
    );

    type(view, "follow the newer event");
    submit(view);
    await waitFor(() => expect(space.sent).toHaveLength(1));
    expect(space.sent[0]).not.toHaveProperty("in_flight_mode");
  });

  it("takes a Settings change into the composer's default mode", async () => {
    space.inFlightMode = "steer";
    space.messages.push(request("m1", "r7"));
    space.runs.r7 = { status: "running" };
    space.statuses.h1 = "working";
    space.activeRuns.h1 = "r7";
    const view = await openChat();
    await waitFor(() => expect(element(view, ".activity")).toBeTruthy());
    await waitFor(() => expect(element(view, ".composer__mode").textContent).toBe("Steer"));

    await openSettingsSurface(view);
    flush(() => fireEvent.click(settingsSection(view, "Sending")));
    const queue = await waitFor(() => {
      const radio = view.container.querySelector<HTMLInputElement>(
        'input[name="in_flight_mode"][value="queue"]',
      );
      expect(radio).toBeTruthy();
      return radio as HTMLInputElement;
    });
    flush(() => fireEvent.click(queue));
    await waitFor(() => expect(space.inFlightMode).toBe("queue"));
    flush(() => fireEvent.click(element(view, ".dialog__close")));

    // The composer reads the saved preference without another visit.
    await waitFor(() => expect(element(view, ".composer__mode").textContent).toBe("Queue"));
    expect(element(view, ".composer__pending").textContent).toBe(
      "Sending a Message queues another request for Scout.",
    );
    type(view, "follow the setting");
    submit(view);
    await waitFor(() => expect(space.sent).toHaveLength(1));
    expect(space.sent[0]).not.toHaveProperty("in_flight_mode");
  });
});
