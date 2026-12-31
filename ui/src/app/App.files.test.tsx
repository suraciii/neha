// Cross-surface `<App />` shell wiring for Roster previews, multi-Chat
// switching during in-flight sends/run_show, Group Roster preview vs roots_only
// refresh, Bot details Computer panel navigation, and URL deep-link history
// gaps. Slice-local Chat File and Run queue behavior lives in
// `pages/chat/ui/ChatFiles.slice.test.tsx` and
// `pages/chat/ui/ChatRunQueue.slice.test.tsx`.
import { fireEvent, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { FileSummary, Message, RecordEvent } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { space } from "@/test/fakeSpace";
import {
  drain,
  openBotPanel,
  openBotTab,
  openChat,
  record,
  renderApp,
  useView,
  type View,
} from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

const notes: FileSummary = {
  id: "f1",
  chat: "h1",
  name: "notes.txt",
  media_type: "text/plain",
  size: 5,
  sha256: "ab".repeat(32),
  author: { kind: "user", id: "u1" },
  at: "2026-01-01T00:00:00.000Z",
  seq: "2",
};

function composerInput(view: View): HTMLTextAreaElement {
  const input = view.container.querySelector<HTMLTextAreaElement>("textarea");
  if (!input) throw new Error("no composer textarea");
  return input;
}

function composerForm(view: View): HTMLFormElement {
  const form = composerInput(view).closest("form");
  if (!form) throw new Error("no composer form");
  return form;
}

function alertText(view: View): string | undefined {
  return view.baseElement.querySelector('[role="alert"]')?.textContent ?? undefined;
}

function queueText(view: View): string | undefined {
  return composerForm(view).querySelector('[role="status"]')?.textContent ?? undefined;
}

function type(view: View, text: string) {
  flush(() => fireEvent.input(composerInput(view), { target: { value: text } }));
}

function submit(view: View) {
  fireEvent.submit(composerForm(view));
}

function request(id: string, chat: string, run: string, text = "earlier"): Message {
  return {
    id,
    chat,
    author: { kind: "user", id: "u1" },
    acting: null,
    text,
    at: "2026-01-01T00:00:00.000Z",
    seq: "1",
    run,
    file: null,
  };
}

function waitingChat() {
  space.chats = [space.chat, space.otherChat];
  space.otherMessages.push(request("m9", "h2", "r2"));
  space.runs.r2 = { status: "queued", position: 3 };
}

async function openWaitingChat(view: View) {
  const quill = view.container.querySelector<HTMLButtonElement>('[data-bot-row="b2"]');
  if (!quill) throw new Error("no Quill row in the roster");
  fireEvent.click(quill);
  await waitFor(() => expect(queueText(view)).toBe("Waiting behind 2 requests"));
}

function doc(id: string, name: string, mediaType = "application/pdf", size = 2048): FileSummary {
  return {
    ...notes,
    id,
    name,
    media_type: mediaType,
    size,
    author: { kind: "bot", id: "b1" },
    acting: "u1",
  };
}

function botDoc(
  id: string,
  seq: string,
  files: string[],
  overrides: Partial<Message> = {},
): Message {
  return {
    id,
    chat: "h1",
    author: { kind: "bot", id: "b1" },
    acting: "u1",
    text: "",
    at: "2026-01-01T00:00:00.000Z",
    seq,
    run: "r1",
    file: files[0] ?? null,
    files,
    ...overrides,
  };
}

useView();

describe("App shell Roster previews, switching, and routing", () => {
  it("keeps a live preview for an inactive Chat while workspace previews load", async () => {
    space.chats = [space.chat, space.otherChat];
    space.otherMessages.push({
      id: "old",
      chat: "h2",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      text: "old preview",
      at: "2026-01-01T00:00:00.000Z",
      seq: "2",
      run: null,
      file: null,
    });
    const release = space.holdCommand("chat_list");

    const view = renderApp();
    await waitFor(() => expect(space.handlers).not.toBeNull());
    await waitFor(() => expect(space.holds.chat_list).toHaveLength(0));
    space.handlers?.onEvent?.({
      seq: "3",
      kind: "neha.message.added",
      version: 1,
      at: "2026-01-01T00:00:01.000Z",
      author: { kind: "user", id: "u1" },
      data: { chat: "h2", text: "new live", file: null, run: null },
    } as unknown as RecordEvent);

    release();
    await waitFor(() => expect(view.baseElement.querySelector("form textarea")).toBeTruthy());
    await waitFor(() => expect(view.baseElement.textContent).toContain("new live"));
    expect(view.baseElement.textContent).not.toContain("old preview");
    expect(
      space.frames.filter(
        (frame) =>
          frame.name === "chat_read" &&
          (frame.args as { chat?: string } | undefined)?.chat === "h2",
      ),
    ).toHaveLength(0);
  });

  it("keeps a live preview when a later workspace list races an existing preview", async () => {
    space.chats = [space.chat, space.otherChat];
    space.otherMessages.push({
      id: "old",
      chat: "h2",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      text: "old preview",
      at: "2026-01-01T00:00:00.000Z",
      seq: "2",
      run: null,
      file: null,
    });
    const view = await openChat();
    await waitFor(() => expect(view.baseElement.textContent).toContain("old preview"));
    expect(
      space.frames.filter(
        (frame) =>
          frame.name === "chat_read" &&
          (frame.args as { chat?: string } | undefined)?.chat === "h2",
      ),
    ).toHaveLength(0);

    const release = space.holdCommand("chat_list");
    space.handlers?.onEvent?.({
      seq: "3",
      kind: "neha.bot.created",
      version: 1,
      at: "2026-01-01T00:00:01.000Z",
      author: { kind: "user", id: "u1" },
      data: { bot: "b1", chat: "h1", owner: "u1", computer: "p1" },
    } as unknown as RecordEvent);
    await waitFor(() => expect(space.holds.chat_list).toHaveLength(0));
    space.handlers?.onEvent?.({
      seq: "4",
      kind: "neha.message.added",
      version: 1,
      at: "2026-01-01T00:00:02.000Z",
      author: { kind: "user", id: "u1" },
      data: { chat: "h2", text: "new live", file: null, run: null },
    } as unknown as RecordEvent);
    release();

    await waitFor(() => expect(view.baseElement.textContent).toContain("new live"));
    expect(view.baseElement.textContent).not.toContain("old preview");
    expect(
      space.frames.filter(
        (frame) =>
          frame.name === "chat_read" &&
          (frame.args as { chat?: string } | undefined)?.chat === "h2",
      ),
    ).toHaveLength(0);
  });

  it("keeps the new Chat's place while an old Message is still being accepted", async () => {
    waitingChat();
    const view = await openChat();

    space.holdSends();
    type(view, "to the first Chat");
    submit(view);
    await waitFor(() => expect(space.asked).toContain("message_send"));

    await openWaitingChat(view);
    const readsBefore = space.runShows.filter((run) => run === "r2").length;

    space.chatDelay = (chatId) =>
      chatId === "h2" ? new Promise<void>(() => undefined) : Promise.resolve();
    space.releaseSends();
    await waitFor(() => expect(space.sendsDone).toBe(1));

    expect(queueText(view)).toBe("Waiting behind 2 requests");

    space.runs.r2 = { status: "queued", position: 1 };
    record("neha.run.finished", { run: "r0", status: "succeeded" });
    await waitFor(() => expect(queueText(view)).toBe("Waiting in the queue"));
    expect(space.runShows.filter((run) => run === "r2").length).toBeGreaterThan(readsBefore);
    expect(alertText(view)).toBeUndefined();
  });

  it("does not let an old Chat's lost run_show answer clear the new Chat", async () => {
    waitingChat();
    space.messages.push(request("m1", "h1", "r9"));
    space.runs.r9 = { status: "queued", position: 2 };
    const view = await openChat();
    await waitFor(() => expect(queueText(view)).toBe("Waiting behind 1 request"));

    space.holdRunShow("r9");
    const showsBefore = space.runShows.filter((run) => run === "r9").length;
    record("neha.chat.compacted", { chat: "h1" });
    await waitFor(() =>
      expect(space.runShows.filter((run) => run === "r9").length).toBeGreaterThan(showsBefore),
    );

    await openWaitingChat(view);
    space.runHolds.r9?.fail();
    await drain();

    expect(queueText(view)).toBe("Waiting behind 2 requests");
    expect(alertText(view)).toBeUndefined();
  });

  it("previews a Message that carries only a File, in the reader's language", async () => {
    space.messages.push({
      id: "m1",
      chat: "h1",
      author: { kind: "user", id: "u1" },
      acting: null,
      text: "",
      at: "2026-01-01T00:00:00.000Z",
      seq: "1",
      run: null,
      file: "f1",
    });
    const view = await openChat();
    const scoutRow = view.container.querySelector<HTMLButtonElement>('[data-bot-row="b1"]');
    if (!scoutRow) throw new Error("no Scout row in the roster");

    await waitFor(() => expect(scoutRow.textContent).toContain("Sent a File"));
    flush(() => setLocale("zh-CN"));
    expect(scoutRow.textContent).toContain("已发送文件");
  });

  it("keeps a newer Group Thread reply preview across a roots_only Group refresh", async () => {
    space.groups = [
      {
        id: "g1",
        owner: "u1",
        name: "Launch",
        created: "2026-01-01T00:00:00.000Z",
        members: [{ member: { kind: "user", id: "u1" }, role: "manage" }],
        status: "idle",
        active_runs: [],
      },
    ];
    space.groupMessages = [
      {
        id: "r1",
        chat: "g1",
        author: { kind: "user", id: "u1" },
        acting: null,
        text: "Older Group root",
        at: "2026-01-01T00:01:00.000Z",
        seq: "10",
        run: null,
        file: null,
      },
      {
        id: "reply1",
        chat: "g1",
        author: { kind: "user", id: "u1" },
        acting: null,
        text: "Newer Thread reply preview",
        at: "2026-01-01T00:05:00.000Z",
        seq: "11",
        thread_id: "r1",
        reply_to: "r1",
        run: null,
        file: null,
      },
    ];

    const view = await openChat();
    // Inactive Group shows its preview from `group_list` with 0 `conversation_read` calls.
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain("Newer Thread reply preview"),
    );
    expect(space.asked.filter((name) => name === "conversation_read")).toHaveLength(0);

    const groupRow = view.baseElement.querySelector<HTMLButtonElement>('[data-group-row="g1"]')!;
    flush(() => fireEvent.click(groupRow));
    await waitFor(() => expect(view.baseElement.textContent).toContain("Older Group root"));

    record("neha.message.added", {
      chat: "g1",
      message: "reply2",
      reply_to: "older-unloaded-root",
      text: "Latest Thread reply preview",
      file: null,
      run: null,
    });
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain("Latest Thread reply preview"),
    );
    await drain();
    expect(view.baseElement.querySelector('article[data-message="reply2"]')).toBeNull();
    expect(view.baseElement.querySelector('[data-group-row="g1"]')?.textContent).toContain(
      "Latest Thread reply preview",
    );
  });

  it("names a Local Computer in the Bot's details panel, in the reader's language", async () => {
    const view = await openChat();
    await openBotPanel(view);
    await openBotTab(view, "computer");
    expect(view.baseElement.textContent).toContain("Local Computer");
    flush(() => setLocale("zh-CN"));
    expect(view.baseElement.textContent).toContain("本地电脑");
  });

  it("names a Hosted Computer in the Bot's details panel", async () => {
    space.computer.kind = "hosted";
    const view = await openChat();
    await openBotPanel(view);
    await openBotTab(view, "computer");
    expect(view.baseElement.textContent).toContain("Hosted Computer");
    expect(view.baseElement.textContent).not.toContain("Local Computer");
  });

  it("breaks a cross-Message group at a history gap a deep link prepends, through partial older loads", async () => {
    space.files.push(
      doc("f1", "a.pdf"),
      doc("f2", "b.pdf"),
      doc("f3", "c.pdf"),
      doc("f4", "d.pdf"),
    );
    space.messages.push(botDoc("m1", "1", ["f1", "f2"]), botDoc("m2", "2", ["f3", "f4"]));
    for (let index = 3; index <= 51; index += 1) {
      space.messages.push(
        botDoc(`m${index}`, String(index), [], { text: `filler ${index}`, run: null }),
      );
    }
    history.replaceState(null, "", `/?chat=${space.chat.id}&message=m1`);
    const view = await openChat();
    const docRows = () =>
      Array.from(
        view.baseElement.querySelectorAll<HTMLElement>("[data-doc-group] [data-source-message]"),
      );
    await waitFor(() => expect(docRows()).toHaveLength(4));
    expect(
      space.frames.some(
        (frame) =>
          frame.name === "chat_read" && (frame.args as { message?: string }).message === "m1",
      ),
    ).toBe(true);
    expect(view.baseElement.querySelector("[data-doc-group] button[aria-expanded]")).toBeNull();
    expect(view.baseElement.querySelectorAll("[data-doc-group]")).toHaveLength(2);
    const rowsBefore = docRows();
    expect(rowsBefore.map((entry) => entry.dataset.file)).toEqual(["f1", "f2", "f3", "f4"]);
    expect(rowsBefore.map((entry) => entry.dataset.sourceMessage)).toEqual([
      "m1",
      "m1",
      "m2",
      "m2",
    ]);
    const focused = within(rowsBefore[2]!).getByRole<HTMLButtonElement>("button", {
      name: /^View PDF /,
    });
    flush(() => focused.focus());
    expect(document.activeElement).toBe(focused);

    const loadEarlier = within(view.baseElement).getByRole<HTMLButtonElement>("button", {
      name: "Load earlier messages",
    });
    flush(() => fireEvent.click(loadEarlier));
    await waitFor(() =>
      expect(
        within(view.baseElement).queryByRole("button", { name: "Load earlier messages" }),
      ).toBeNull(),
    );
    expect(view.baseElement.querySelector("[data-doc-group] button[aria-expanded]")).toBeNull();
    expect(view.baseElement.querySelectorAll("[data-doc-group]")).toHaveLength(2);
    const rowsAfter = docRows();
    expect(rowsAfter.map((entry) => entry.dataset.file)).toEqual(["f1", "f2", "f3", "f4"]);
    expect(rowsAfter.map((entry) => entry.dataset.sourceMessage)).toEqual(["m1", "m1", "m2", "m2"]);
    expect(rowsAfter[2]).toBe(rowsBefore[2]);
    expect(focused.isConnected).toBe(true);
    expect(document.activeElement).toBe(focused);
  });
});
