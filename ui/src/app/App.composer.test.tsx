// The composer during a Run: it stays live, a sent Message queues behind it,
// Stop ends the Run that works, and a queue shows its count.
import { fireEvent, type render, screen, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Approval, Message } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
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
  return view.baseElement.querySelector(".chat__stream .activity--stopped")?.textContent ?? "";
}

function title(view: ReturnType<typeof render>): string {
  return element(view, ".chat__live .activity__title").textContent ?? "";
}

function stopControl(view: ReturnType<typeof render>): HTMLButtonElement | null {
  return view.baseElement.querySelector<HTMLButtonElement>(".chat__job-stop");
}

describe("App live composer", () => {
  // The existing scenarios record Queue as the Sending preference; the
  // composer carries no one-shot mode of its own.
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

    // The composer stays live; no per-Message mode or caption sits above it.
    expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false);
    expect(view.baseElement.querySelector(".composer__mode")).toBeNull();
    expect(view.baseElement.querySelector(".composer__pending")).toBeNull();

    type(view, "use the other file instead");
    submit(view);
    await waitFor(() =>
      expect(space.sent).toContainEqual({ chat: "h1", text: "use the other file instead" }),
    );
    // The page follows the new queued target while the old Run keeps working.
    await waitFor(() =>
      expect(view.getByRole("button", { name: "Queued · 1 ahead" })).toBeTruthy(),
    );
    expect(space.runs.r7.status).toBe("running");
    expect(element(view, ".activity").textContent).not.toContain(t("chat.activity.stopped.title"));
    expect(stoppedRow(view)).toBe("");
    expect(space.asked.filter((name) => name === "message_send")).toHaveLength(1);

    // Stop still ends the working predecessor, never the queued target.
    flush(() => fireEvent.click(stopControl(view) as HTMLButtonElement));
    await waitFor(() => expect(space.stoppedRuns).toEqual(["r7"]));
    await waitFor(() => expect(stoppedRow(view)).toContain(t("chat.activity.stopped.title")));
    expect(space.runs.r1?.status).toBe("queued");
    // With no working predecessor left, the queue row stays the way into the
    // shared worklist; L0 carries no management actions.
    await waitFor(() =>
      expect(element(view, ".composer__queue").textContent).toBe("Queued · 1 ahead"),
    );
    expect(stopControl(view)).toBeNull();
    expect(view.queryByRole("button", { name: "Cancel queued" })).toBeNull();
  });

  it("keeps the working predecessor through a queue rollover", async () => {
    space.messages.push(request("m1", "r7"));
    space.runs.r7 = { status: "running" };
    space.statuses.h1 = "working";
    space.activeRuns.h1 = "r7";
    const view = await openChat();
    record("neha.action.started", { run: "r7", step: 1, action: "a0", tool: "read_file" });
    await waitFor(() => expect(title(view)).toBe("Read file…"));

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
    expect(title(view)).toBe("Read file…");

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
    await waitFor(() => expect(title(view)).not.toBe("Read file…"));
    expect(stopControl(view)).toBeTruthy();
    await waitFor(() =>
      expect(element(view, ".composer__queue").textContent).toBe("Queued · 1 ahead"),
    );
    expect(space.runs.r1?.status).toBe("running");
    expect(space.runs.r2?.status).toBe("queued");

    // The Run that works does identifiable work before Stop.
    record("neha.action.started", { run: "r1", step: 1, action: "a1", tool: "write_file" });
    await waitFor(() => expect(title(view)).toBe("Write file…"));

    // Stop ends the Run that works, not the queued one that took the focus.
    flush(() => fireEvent.click(stopControl(view) as HTMLButtonElement));
    await waitFor(() => expect(space.stoppedRuns).toEqual(["r1"]));
    // The record's end reaches the page before the answer here, and the stopped
    // row expands to the work the Run did.
    await waitFor(() => expect(stoppedRow(view)).toContain(t("chat.activity.stopped.title")));
    flush(() => fireEvent.click(element(view, ".activity--stopped .activity__head")));
    await waitFor(() =>
      expect(element(view, ".activity--stopped .activity__flow").textContent).toContain(
        "Write file",
      ),
    );
    expect(
      element(view, '.activity--stopped [data-action="a1"] .activity__mark').getAttribute(
        "aria-label",
      ),
    ).toBe("Unknown");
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
    await waitFor(() => expect(title(view)).toBe("Read file…"));

    // A Message queues behind the working Run; the page follows the queue while
    // the Run it waits behind keeps working.
    type(view, "queue this instead");
    submit(view);
    await waitFor(() =>
      expect(element(view, ".composer__queue").textContent).toBe("Queued · 1 ahead"),
    );
    expect(title(view)).toBe("Read file…");

    // The Space answers Stop before its end event for r7 reaches the page. The
    // stopped row must keep the work the Run did, and the queued Run must stay
    // the one the page follows.
    space.holdStopEvents();
    flush(() => fireEvent.click(stopControl(view) as HTMLButtonElement));
    const stopped = () => view.baseElement.querySelector(".activity--stopped");
    await waitFor(() => expect(stoppedRow(view)).toContain(t("chat.activity.stopped.title")));
    flush(() => fireEvent.click(element(view, ".activity--stopped .activity__head")));
    // The Stop answer lands before the transaction's action end, so the row
    // still holds the status the action had when Stop was answered.
    expect(
      element(view, '.activity--stopped [data-action="a1"] .activity__mark').getAttribute(
        "aria-label",
      ),
    ).toBe("Running");
    expect(stopped()?.textContent).toContain("Read file");
    await waitFor(() =>
      expect(element(view, ".activity--stopped .file-card").textContent).toContain("report.txt"),
    );
    expect(element(view, ".composer__queue").textContent).toBe("Queued · 1 ahead");
    expect(space.runs.r1?.status).toBe("queued");
    // Once r7 is the stopped predecessor, the work jobline disappears with
    // the running predecessor while the queue row remains.
    expect(stopControl(view)).toBeNull();
    expect(view.queryByRole("button", { name: "Cancel queued" })).toBeNull();

    // The action's end and the Run's end land later: the interrupted tool reads
    // unknown, and the File and the queued follow stay.
    space.releaseStopEvents();
    await waitFor(() =>
      expect(
        element(view, '.activity--stopped [data-action="a1"] .activity__mark').getAttribute(
          "aria-label",
        ),
      ).toBe("Unknown"),
    );
    expect(stopped()?.textContent).toContain("Read file");
    expect(view.baseElement.querySelector(".activity--stopped .file-card")?.textContent).toContain(
      "report.txt",
    );
    expect(element(view, ".composer__queue").textContent).toBe("Queued · 1 ahead");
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
    await waitFor(() => expect(element(view, ".composer__queue").textContent).toContain("Queued"));

    // The predecessor's actions belong to the card the stream keeps, though
    // the page follows the queued Run.
    record("neha.action.started", { run: "r7", step: 1, action: "a1", tool: "shell" });
    await waitFor(() => expect(title(view)).toBe("Shell command…"));
    record("neha.action.finished", {
      run: "r7",
      step: 1,
      action: "a1",
      status: "succeeded",
      error: null,
      image: null,
    });
    // The finished tool is history: the line says it is thinking next, and the
    // call itself is inside the opened list.
    await waitFor(() => expect(title(view)).toBe("Shell command · Thinking next…"));
    flush(() => fireEvent.click(element(view, ".activity__head")));
    await waitFor(() =>
      expect(element(view, ".activity__mark").getAttribute("aria-label")).toBe("Succeeded"),
    );

    // A File the same Run produced joins its card too.
    space.files.push(fileOf({ id: "f9", name: "report.txt" }));
    record("neha.message.added", {
      chat: "h1",
      message: "m9",
      text: "here it is",
      file: "f9",
      run: "r7",
    });
    await waitFor(() =>
      expect(view.baseElement.querySelector(".activity .file-card")).toBeTruthy(),
    );
  });

  it("keeps Stop on a waiting predecessor while a newer Run queues", async () => {
    space.messages.push(request("m1", "r7", "write it"));
    space.runs.r7 = { status: "waiting", approval: "a1" };
    space.statuses.h1 = "waiting";
    space.activeRuns.h1 = "r7";
    space.approvals.push({ ...firstUse, run: "r7" });
    const view = await openChat();
    await waitFor(() => expect(view.baseElement.querySelector(".approval")).toBeTruthy());

    // A new Message queues behind the Run waiting for an approval; the page
    // follows the queue while the waiting Run still owns Stop.
    type(view, "queue this instead");
    submit(view);
    await waitFor(() => expect(element(view, ".composer__queue").textContent).toBe("Queued"));
    expect(view.baseElement.querySelector(".approval")).toBeTruthy();
    expect(stopControl(view)).toBeTruthy();

    flush(() => fireEvent.click(stopControl(view) as HTMLButtonElement));
    await waitFor(() => expect(space.stoppedRuns).toEqual(["r7"]));
    // The queued Run is not the one stopped, and a stop answers no approval.
    expect(space.runs.r1?.status).toBe("queued");
    expect(space.decisions).toEqual([]);
  });

  it("explains when a Run at place 1 waits on a Bot busy in other conversations", async () => {
    space.messages.push(request("m1", "r7", "summarize this"));
    space.runs.r7 = { status: "queued", position: 1, busy_elsewhere: true };
    space.statuses.h1 = "working";
    space.activeRuns.h1 = "r7";
    const view = await openChat();

    await waitFor(() => expect(element(view, ".composer__queue").textContent).toBe("Queued"));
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
    expect(stop?.getAttribute("aria-label")).toContain("Stop");
    flush(() => fireEvent.click(stop as HTMLButtonElement));

    await waitFor(() => expect(space.stoppedRuns).toEqual(["r7"]));
    await waitFor(() => expect(stoppedRow(view)).toContain(t("chat.activity.stopped.title")));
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
    await waitFor(() => expect(view.baseElement.querySelector(".approval")).toBeTruthy());

    const stop = stopControl(view);
    expect(stop).toBeTruthy();
    flush(() => fireEvent.click(stop as HTMLButtonElement));
    await waitFor(() => expect(space.stoppedRuns).toEqual(["r7"]));

    // A stop is not an approval answer, and the Card it leaves takes none.
    expect(space.decisions).toEqual([]);
    await waitFor(() => expect(view.baseElement.querySelector(".approval")).toBeNull());
    expect(stoppedRow(view)).toContain(t("chat.activity.stopped.title"));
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
    expect(view.baseElement.querySelector(".composer__queue")).toBeNull();
    expect(view.baseElement.querySelector(".roster__state--working")).toBeNull();
  });

  it("opens the shared worklist from the queue row and cancels a Run that only waits", async () => {
    // With no running predecessor, the composer's queue row names the wait and
    // opens the shared worklist; no work jobline pretends it is working.
    space.inFlightMode = "steer";
    space.messages.push(request("m1", "r9"));
    space.runs.r9 = { status: "queued", position: 3 };
    space.statuses.h1 = "working";
    space.activeRuns.h1 = "r9";
    space.botActiveRuns.b1 = {
      bot: "b1",
      executing_main: 0,
      max_concurrent_runs_per_bot: 3,
      queued_main: 1,
      waiting_main: 0,
      opaque_busy_count: 0,
      runs: [
        {
          run: "r9",
          chat: "h1",
          bot: "b1",
          message: "m1",
          title: "Summarize this",
          origin: "user",
          status: "queued",
          queue_reason: "slot",
          position: 3,
          can_stop: true,
          can_view_process: true,
          action_count: 0,
          has_reasoning: false,
          has_details: false,
          total_tokens: 0,
        },
      ],
    };
    const view = await openChat();

    await waitFor(() =>
      expect(element(view, ".composer__queue").textContent).toBe("Queued · 2 ahead"),
    );
    expect(view.baseElement.querySelector(".chat__live")).toBeNull();
    expect(view.getAllByText("Queued · 2 ahead")).toHaveLength(1);
    expect(stopControl(view)).toBeNull();
    expect(view.queryByRole("button", { name: "Cancel queued" })).toBeNull();
    expect(view.baseElement.querySelector(".composer__pending")).toBeNull();
    const send = element<HTMLButtonElement>(view, ".composer__send");
    expect(send.textContent).toBe("Queue");
    expect(send.getAttribute("aria-label")).toBe("Queue");
    expect(element<HTMLTextAreaElement>(view, "textarea").placeholder).toBe("Queue for later…");

    flush(() => fireEvent.click(view.getByRole("button", { name: "Queued · 2 ahead" })));
    const drawer = await waitFor(() => screen.getByRole("dialog", { name: "Scout · Active" }));
    await waitFor(() => expect(drawer.textContent).toContain("Summarize this"));
    flush(() =>
      fireEvent.click(screen.getByRole("button", { name: "More actions · Summarize this" })),
    );
    const cancel = await waitFor(() => screen.getByRole("menuitem", { name: "Cancel" }));
    flush(() => fireEvent.click(cancel));
    await waitFor(() => expect(space.stoppedRuns).toEqual(["r9"]));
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

  it("applies the Sending setting to the next Message", async () => {
    space.inFlightMode = "steer";
    space.messages.push(request("m1", "r7"));
    space.runs.r7 = { status: "running" };
    space.statuses.h1 = "working";
    space.activeRuns.h1 = "r7";
    const view = await openChat();
    await waitFor(() => expect(element(view, ".activity")).toBeTruthy());
    expect(view.baseElement.querySelector(".composer__mode")).toBeNull();
    const send = () => element<HTMLButtonElement>(view, ".composer__send");
    const input = () => element<HTMLTextAreaElement>(view, "textarea");
    // While the Run works under the steering preference, the empty composer
    // carries Stop and the neutral prompt, never the old Join word.
    expect(send().classList.contains("composer__stop")).toBe(true);
    expect(send().textContent).toBe("");
    expect(send().getAttribute("aria-label")).toBe(t("chat.stop.aria", { name: "Scout" }));
    expect(input().placeholder).toBe("Message…");
    expect(view.baseElement.querySelector(".chat__job-stop")).toBeNull();
    flush(() => setLocale("zh-CN"));
    expect(send().classList.contains("composer__stop")).toBe(true);
    expect(send().getAttribute("aria-label")).toBe(t("chat.stop.aria", { name: "Scout" }));
    expect(input().placeholder).toBe("发消息…");
    flush(() => setLocale("en-US"));

    // A draft turns the same control into the wordless send arrow.
    type(view, "follow the setting");
    expect(send().classList.contains("composer__stop")).toBe(false);
    expect(send().classList.contains("composer__send--word")).toBe(false);
    expect(send().textContent).toBe("");
    expect(send().getAttribute("aria-label")).toBe(t("chat.send"));

    await openSettingsSurface(view);
    flush(() => fireEvent.click(settingsSection(view, "Preferences")));
    const fold = Array.from(view.baseElement.querySelectorAll<HTMLElement>("summary")).find((el) =>
      /While a Bot is working/.test(el.textContent ?? ""),
    );
    if (!fold) throw new Error("no While a Bot is working fold");
    flush(() => fireEvent.click(fold));
    const queue = await waitFor(() => {
      const radio = view.baseElement.querySelector<HTMLInputElement>(
        'input[name="in_flight_mode"][value="queue"]',
      );
      expect(radio).toBeTruthy();
      return radio as HTMLInputElement;
    });
    flush(() => fireEvent.click(queue));
    await waitFor(() => expect(space.inFlightMode).toBe("queue"));
    flush(() => fireEvent.click(element(view, ".dialog__close")));

    // The next Message carries the saved preference; the composer adds no
    // one-shot mode of its own.
    expect(view.baseElement.querySelector(".composer__mode")).toBeNull();
    expect(view.baseElement.querySelector(".composer__pending")).toBeNull();
    expect(send().textContent).toBe("Queue");
    expect(send().getAttribute("aria-label")).toBe("Queue");
    expect(input().placeholder).toBe("Queue for later…");
    // Queueing keeps its worded send and its own Stop on the jobline.
    expect(view.baseElement.querySelector(".chat__job-stop")).toBeTruthy();
    submit(view);
    await waitFor(() => expect(space.sent).toHaveLength(1));
    expect(space.sent[0]).not.toHaveProperty("in_flight_mode");
  });
});
