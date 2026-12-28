import { fireEvent, type render, screen, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { FileSummary, Message, RecordEvent } from "@/shared/api";
import { MAX_FILE_BYTES } from "@/shared/api";
import { ApiError, api } from "@/shared/http";
import { setLocale } from "@/shared/i18n";
import { space } from "@/test/fakeSpace";
import {
  drain,
  element,
  openBotPanel,
  openBotTab,
  openChat,
  record,
  renderApp,
  useView,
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

function attach(view: ReturnType<typeof render>, file: File) {
  fireEvent.change(element<HTMLInputElement>(view, 'input[type="file"]'), {
    target: { files: [file] },
  });
}

function alertText(view: ReturnType<typeof render>): string | undefined {
  return view.baseElement.querySelector('[role="alert"]')?.textContent ?? undefined;
}

// What the Chat says about the Run it waits for.
function queueText(view: ReturnType<typeof render>): string | undefined {
  return view.baseElement.querySelector(".composer__queue")?.textContent ?? undefined;
}

function type(view: ReturnType<typeof render>, text: string) {
  flush(() =>
    fireEvent.input(element<HTMLTextAreaElement>(view, "textarea"), { target: { value: text } }),
  );
}

function submit(view: ReturnType<typeof render>) {
  fireEvent.submit(element(view, "form.composer"));
}

// The record starts a queued Run.
function startRun(run: string) {
  space.runs[run] = { status: "running" };
  record("neha.run.started", {
    chat: space.chat.id,
    run,
    bot: space.bot.id,
    command: "c1",
    message: "m1",
  });
}

// The record ends a Run, with the reply Message when it has one.
function finishRun(run: string, reply: Message | null = null) {
  space.runs[run] = { status: "succeeded" };
  if (reply) {
    space.messages.push(reply);
    record("neha.message.added", {
      chat: reply.chat,
      message: reply.id,
      text: reply.text,
      file: null,
      run,
    });
  }
  record("neha.run.finished", {
    run,
    status: "succeeded",
    reply: reply?.id ?? null,
    usage: null,
    error: null,
  });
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

function reply(id: string, chat: string, run: string, text: string): Message {
  return {
    id,
    chat,
    author: { kind: "bot", id: "b1" },
    acting: "u1",
    text,
    at: "2026-01-01T00:00:01.000Z",
    seq: "2",
    run,
    file: null,
  };
}

// A second Chat on the roster whose last Run waits at place 3.
function waitingChat() {
  space.chats = [space.chat, space.otherChat];
  space.otherMessages.push(request("m9", "h2", "r2"));
  space.runs["r2"] = { status: "queued", position: 3 };
}

async function openWaitingChat(view: ReturnType<typeof render>) {
  fireEvent.click(element<HTMLButtonElement>(view, ".roster__item:nth-of-type(2) .roster__row"));
  await waitFor(() => expect(queueText(view)).toBe("Waiting behind 2 requests"));
}

useView();

describe("App with Files", () => {
  it("shows a File the Bot delivered with its name, size, and download", async () => {
    space.files.push({
      ...notes,
      id: "f9",
      name: "report.pdf",
      media_type: "application/pdf",
      size: 2_048_000,
      author: { kind: "bot", id: "b1" },
      acting: "u1",
    });
    space.messages.push({
      id: "m1",
      chat: "h1",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      text: "Here it is.",
      at: "2026-01-01T00:00:00.000Z",
      seq: "3",
      run: null,
      file: "f9",
    });
    const view = await openChat();

    const download = element<HTMLAnchorElement>(view, ".file-card__download");
    expect(download.getAttribute("href")).toBe("/api/files/f9");
    expect(download.getAttribute("aria-label")).toBe("Download report.pdf");
    const card = element<HTMLElement>(view, ".file-card-doc");
    expect(card.textContent).toContain("report.pdf");
    expect(card.textContent).toContain("2.0 MB");
    expect(view.baseElement.querySelector(".chat__text")?.textContent).toBe("Here it is.");
  });

  it("previews a delivered image and opens its original in the Chat", async () => {
    space.files.push({
      ...notes,
      id: "f10",
      name: "diagram.png",
      media_type: "image/png",
      size: 2048,
      author: { kind: "bot", id: "b1" },
      acting: "u1",
    });
    space.messages.push({
      id: "m10",
      chat: "h1",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      text: "Here is the diagram.",
      at: "2026-01-01T00:00:00.000Z",
      seq: "3",
      run: null,
      file: "f10",
    });
    const view = await openChat();

    const preview = element<HTMLImageElement>(view, ".message-image__img");
    expect(preview.getAttribute("src")).toBe("/api/files/f10?inline=1&thumb=md");
    expect(preview.alt).toBe("diagram.png");
    const trigger = element<HTMLButtonElement>(view, ".message-image");
    fireEvent.click(trigger, { detail: 1 });
    await waitFor(() => expect(view.baseElement.querySelector('[role="dialog"]')).toBeTruthy());
    expect(element(view, ".file-lightbox__image").getAttribute("src")).toBe(
      "/api/files/f10?inline=1",
    );

    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(view.baseElement.querySelector('[role="dialog"]')).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(trigger));
  });

  it("uploads the file before sending the Message, which then shows its card", async () => {
    const view = await openChat();
    const upload = vi.spyOn(api, "uploadFile").mockImplementation(async () => {
      space.asked.push("upload");
      space.files.push(notes);
      return notes;
    });
    const file = new File(["hello"], "notes.txt", { type: "text/plain" });
    attach(view, file);
    await waitFor(() =>
      expect(view.baseElement.querySelector(".attachment")?.textContent).toContain("5 B"),
    );

    submit(view);
    await waitFor(() => expect(view.baseElement.querySelector(".file-card-doc")).toBeTruthy());
    // The Message is accepted at once and its Run waits. The composer stays
    // live: a Message sent now queues behind the active Runs.
    await waitFor(() => expect(queueText(view)).toBe("Waiting in the queue"));
    expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false);
    expect(element<HTMLButtonElement>(view, ".composer__attach").disabled).toBe(false);
    finishRun("r1");
    await waitFor(() => expect(queueText(view)).toBeUndefined());
    await waitFor(() =>
      expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false),
    );
    expect(element<HTMLButtonElement>(view, ".composer__attach").disabled).toBe(false);

    expect(upload).toHaveBeenCalledWith(
      "h1",
      file,
      "notes.txt",
      "text/plain",
      expect.objectContaining({ signal: expect.any(AbortSignal) }),
    );
    expect(space.sent).toEqual([{ chat: "h1", text: "", file: "f1", files: ["f1"] }]);
    expect(space.asked.indexOf("upload")).toBeLessThan(space.asked.indexOf("message_send"));
    const card = element<HTMLElement>(view, ".file-card-doc");
    const download = element<HTMLAnchorElement>(view, ".file-card__download");
    expect(download.getAttribute("href")).toBe("/api/files/f1");
    expect(card.textContent).toContain("notes.txt");
    expect(card.textContent).toContain("5 B");
    // A File alone is a Message, without an empty text.
    expect(view.baseElement.querySelectorAll(".chat__text")).toHaveLength(0);
    expect(view.baseElement.querySelector(".attachment")).toBeNull();
  });

  it("uploads several Files in order and sends them together", async () => {
    const view = await openChat();
    const uploaded: FileSummary[] = [];
    const upload = vi
      .spyOn(api, "uploadFile")
      .mockImplementation(async (_chat, _file, name, mediaType) => {
        const summary = { ...notes, id: `f-${uploaded.length + 1}`, name, media_type: mediaType };
        uploaded.push(summary);
        space.files.push(summary);
        return summary;
      });
    const input = element<HTMLInputElement>(view, 'input[type="file"]');
    fireEvent.change(input, {
      target: {
        files: [
          new File(["a"], "a.txt", { type: "text/plain" }),
          new File(["b"], "b.txt", { type: "text/plain" }),
        ],
      },
    });
    await waitFor(() => expect(view.baseElement.querySelectorAll(".attachment")).toHaveLength(2));
    type(view, "both");
    submit(view);

    await waitFor(() => expect(space.sent).toHaveLength(1));
    expect(space.sent[0]).toEqual({
      chat: "h1",
      text: "both",
      file: "f-1",
      files: ["f-1", "f-2"],
    });
    expect(upload).toHaveBeenCalledTimes(2);
    expect(uploaded.map((file) => file.name)).toEqual(["a.txt", "b.txt"]);
    await waitFor(() =>
      expect(view.baseElement.querySelectorAll(".file-card-doc")).toHaveLength(2),
    );
    expect(view.baseElement.querySelector(".attachment")).toBeNull();
  });

  it("does not send when one of several uploads fails and keeps them for retry", async () => {
    const view = await openChat();
    let calls = 0;
    vi.spyOn(api, "uploadFile").mockImplementation(async (_chat, _file, name, mediaType) => {
      calls += 1;
      if (calls === 2) throw new ApiError(413, "invalid_argument", "the File is too large");
      return { ...notes, id: "f-1", name, media_type: mediaType };
    });
    const input = element<HTMLInputElement>(view, 'input[type="file"]');
    fireEvent.change(input, {
      target: {
        files: [
          new File(["a"], "a.txt", { type: "text/plain" }),
          new File(["b"], "b.txt", { type: "text/plain" }),
        ],
      },
    });
    await waitFor(() => expect(view.baseElement.querySelectorAll(".attachment")).toHaveLength(2));
    type(view, "retry");
    submit(view);

    await waitFor(() => expect(alertText(view)).toContain("100 MB"));
    expect(alertText(view)).toContain("b.txt");
    expect(view.baseElement.querySelector("form")?.textContent).toContain("100 MB");
    expect(view.baseElement.querySelectorAll('[role="alert"]')).toHaveLength(1);
    expect(space.sent).toEqual([]);
    await waitFor(() => expect(element<HTMLTextAreaElement>(view, "textarea").value).toBe("retry"));
    expect(view.baseElement.querySelectorAll(".attachment")).toHaveLength(2);
    expect(view.baseElement.textContent).toContain("a.txt");
    expect(view.baseElement.textContent).toContain("b.txt");
  });

  it("keeps several attachments when the Space cannot accept them together", async () => {
    const view = await openChat();
    space.messageFilesSupported = false;
    const upload = vi.spyOn(api, "uploadFile");
    const input = element<HTMLInputElement>(view, 'input[type="file"]');
    fireEvent.change(input, {
      target: {
        files: [
          new File(["a"], "a.txt", { type: "text/plain" }),
          new File(["b"], "b.txt", { type: "text/plain" }),
        ],
      },
    });
    await waitFor(() => expect(view.baseElement.querySelectorAll(".attachment")).toHaveLength(2));
    type(view, "both");
    submit(view);

    await waitFor(() =>
      expect(alertText(view)).toBe(
        "This Space cannot accept several files in one message yet. Update it or send one file at a time.",
      ),
    );
    expect(upload).not.toHaveBeenCalled();
    expect(space.sent).toEqual([]);
    expect(view.baseElement.querySelectorAll(".attachment")).toHaveLength(2);
    expect(element<HTMLTextAreaElement>(view, "textarea").value).toBe("both");
  });

  it("keeps the Message and says why when the Space refuses the upload", async () => {
    const view = await openChat();
    vi.spyOn(api, "uploadFile").mockRejectedValue(
      new ApiError(413, "invalid_argument", "the File is too large"),
    );
    attach(view, new File(["hello"], "notes.txt", { type: "text/plain" }));
    await waitFor(() => expect(view.baseElement.querySelector(".attachment")).toBeTruthy());
    type(view, "please summarize");
    submit(view);

    await waitFor(() => expect(alertText(view)).toContain("100 MB"));
    expect(alertText(view)).toContain("notes.txt");
    expect(view.baseElement.querySelector("form")?.textContent).toContain("100 MB");
    expect(view.baseElement.querySelectorAll('[role="alert"]')).toHaveLength(1);
    // Dismissing the inline 413 keeps it out of the top Banner as well.
    const dismiss = view.baseElement.querySelector<HTMLButtonElement>(
      'button[aria-label="Dismiss notice"]',
    );
    expect(dismiss).toBeTruthy();
    flush(() => fireEvent.click(dismiss as HTMLButtonElement));
    await waitFor(() =>
      expect(view.baseElement.querySelectorAll('[role="alert"]')).toHaveLength(0),
    );
    // Nothing left the composer, so it still holds the Message.
    await waitFor(() =>
      expect(element<HTMLTextAreaElement>(view, "textarea").value).toBe("please summarize"),
    );
    expect(view.baseElement.querySelector(".attachment")?.textContent).toContain("notes.txt");
    expect(space.sent).toEqual([]);
  });

  it("rejects an oversized file inline at attach time without adding it to the draft", async () => {
    const view = await openChat();
    const upload = vi.spyOn(api, "uploadFile");
    const big = new File(["x"], "big.bin");
    Object.defineProperty(big, "size", { value: MAX_FILE_BYTES + 1 });
    attach(view, big);

    await waitFor(() => expect(alertText(view)).toContain("big.bin"));
    expect(alertText(view)).toContain("100 MB");
    expect(view.baseElement.querySelector(".attachment")).toBeNull();
    expect(view.baseElement.querySelector("form")?.textContent).toContain("big.bin");
    expect(view.baseElement.querySelectorAll('[role="alert"]')).toHaveLength(1);
    expect(upload).not.toHaveBeenCalled();
    expect(space.sent).toEqual([]);
  });

  it("names any other upload failure, in the reader's language", async () => {
    const view = await openChat();
    vi.spyOn(api, "uploadFile").mockRejectedValue(new ApiError(500, "internal", "boom"));
    attach(view, new File(["hello"], "notes.txt"));
    await waitFor(() => expect(view.baseElement.querySelector(".attachment")).toBeTruthy());
    submit(view);

    await waitFor(() => expect(alertText(view)).toBe("The file could not be uploaded. Try again."));
    expect(space.sent).toEqual([]);
    await waitFor(() =>
      expect(view.baseElement.querySelector(".attachment")?.textContent).toContain("notes.txt"),
    );

    flush(() => setLocale("zh-CN"));
    expect(alertText(view)).toBe("文件上传失败，请重试。");
  });

  it("retries a known upload failure inline with the edited draft and its File", async () => {
    const view = await openChat();
    let calls = 0;
    vi.spyOn(api, "uploadFile").mockImplementation(async (_chat, _file, name, mediaType) => {
      calls += 1;
      if (calls === 1) throw new ApiError(500, "internal", "boom");
      return { ...notes, id: "f1", name, media_type: mediaType };
    });
    attach(view, new File(["hello"], "notes.txt", { type: "text/plain" }));
    await waitFor(() => expect(view.baseElement.querySelector(".attachment")).toBeTruthy());
    type(view, "first try");
    submit(view);

    // The failure stays beside the draft and its File, not in the Chat's top
    // Banner, and both are still editable.
    await waitFor(() =>
      expect(element(view, ".composer__failure-text").textContent).toBe(
        "The file could not be uploaded. Try again.",
      ),
    );
    expect(view.baseElement.querySelector(".banner--inchat")).toBeNull();
    await waitFor(() =>
      expect(element<HTMLTextAreaElement>(view, "textarea").value).toBe("first try"),
    );
    expect(view.baseElement.querySelector(".attachment")?.textContent).toContain("notes.txt");

    // The reader edits the draft, then retries from the inline action; the
    // edited text and the same File are sent once.
    type(view, "edited try");
    flush(() => fireEvent.click(element<HTMLButtonElement>(view, ".composer__retry")));
    await waitFor(() =>
      expect(space.sent).toContainEqual({
        chat: "h1",
        text: "edited try",
        file: "f1",
        files: ["f1"],
      }),
    );
    expect(calls).toBe(2);
    expect(space.sent).toHaveLength(1);
    await waitFor(() => expect(view.baseElement.querySelector(".composer__failure")).toBeNull());
    expect(element<HTMLTextAreaElement>(view, "textarea").value).toBe("");
    expect(view.baseElement.querySelector(".attachment")).toBeNull();
  });

  it("retries the restored draft and File after a known upload failure", async () => {
    const view = await openChat();
    let calls = 0;
    vi.spyOn(api, "uploadFile").mockImplementation(async (_chat, _file, name, mediaType) => {
      calls += 1;
      if (calls === 1) throw new ApiError(500, "internal", "boom");
      return { ...notes, id: "f1", name, media_type: mediaType };
    });
    attach(view, new File(["hello"], "notes.txt", { type: "text/plain" }));
    await waitFor(() => expect(view.baseElement.querySelector(".attachment")).toBeTruthy());
    type(view, "original");
    submit(view);

    await waitFor(() =>
      expect(element(view, ".composer__failure-text").textContent).toBe(
        "The file could not be uploaded. Try again.",
      ),
    );
    await waitFor(() =>
      expect(element<HTMLTextAreaElement>(view, "textarea").value).toBe("original"),
    );
    expect(view.baseElement.querySelector(".attachment")?.textContent).toContain("notes.txt");
    flush(() => fireEvent.click(element<HTMLButtonElement>(view, ".composer__retry")));

    await waitFor(() =>
      expect(space.sent).toContainEqual({
        chat: "h1",
        text: "original",
        file: "f1",
        files: ["f1"],
      }),
    );
    expect(calls).toBe(2);
    expect(space.sent).toHaveLength(1);
  });

  it("does not offer Retry for a new draft after an old upload failure", async () => {
    const view = await openChat();
    let refuse!: (reason: unknown) => void;
    vi.spyOn(api, "uploadFile").mockImplementation(
      () =>
        new Promise<FileSummary>((_resolve, reject) => {
          refuse = reject;
        }),
    );
    attach(view, new File(["hello"], "notes.txt", { type: "text/plain" }));
    await waitFor(() => expect(view.baseElement.querySelector(".attachment")).toBeTruthy());
    type(view, "first try");
    submit(view);
    await waitFor(() => expect(refuse).toBeTruthy());

    // The reader has already written something else when the old upload fails.
    type(view, "new draft");
    refuse(new ApiError(500, "internal", "boom"));
    await waitFor(() => expect(alertText(view)).toBe("The file could not be uploaded. Try again."));

    // The shared Banner names the failure; the new draft has no Retry and was
    // not sent.
    expect(view.baseElement.querySelector(".composer__failure")).toBeNull();
    expect(view.baseElement.querySelector(".composer__retry")).toBeNull();
    expect(space.sent).toEqual([]);
    await drain();
    expect(element<HTMLTextAreaElement>(view, "textarea").value).toBe("new draft");
    expect(view.baseElement.querySelector(".attachment")).toBeNull();
  });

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
    // Another client's User Message: the row keeps its preview line, because
    // only a Bot reply takes the row's one state line.
    space.handlers?.onEvent?.({
      seq: "3",
      kind: "neha.message.added",
      version: 1,
      at: "2026-01-01T00:00:01.000Z",
      author: { kind: "user", id: "u1" },
      data: { chat: "h2", text: "new live", file: null, run: null },
    } as unknown as RecordEvent);

    release();
    await waitFor(() => expect(view.baseElement.querySelector("form.composer")).toBeTruthy());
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
    // Another client's User Message keeps the row's preview line; a Bot reply
    // would state the unread instead.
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

  it("does not unlock the active Chat when another Run finishes", async () => {
    // The Chat shows the working state only beside recorded Messages.
    space.messages.push({ ...request("m1", "h1", "r1", "please work"), run: null });
    const view = await openChat();
    record("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(element(view, ".activity")).toBeTruthy());

    record("neha.run.finished", { run: "another-run", status: "failed", error: "nope" });
    expect(element(view, ".activity")).toBeTruthy();

    // A failed Run leaves one line behind, and the card opens itself with the
    // reason, and the Chat header marks the failure.
    record("neha.run.finished", { run: "r1", status: "failed", error: "nope" });
    await waitFor(() => expect(element(view, ".activity").textContent).toContain("Failed"));
    expect(element(view, ".chat__state--failed").textContent).toBe("Failed");
    expect(element(view, ".activity__reason").textContent).toContain("nope");
  });

  it("refreshes the Chat from a live record event", async () => {
    const view = await openChat();
    expect(space.handlers).not.toBeNull();
    space.messages.push({
      id: "m-live",
      chat: "h1",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      text: "Live reply",
      at: "2026-01-01T00:00:01.000Z",
      seq: "8",
      run: null,
      file: null,
    });
    space.handlers?.onEvent?.({
      seq: "8",
      kind: "neha.message.added",
      version: 1,
      at: "2026-01-01T00:00:01.000Z",
      author: { kind: "bot", id: "b1" },
      data: { chat: "h1", message: "m-live", text: "Live reply", file: null, run: null },
    } as unknown as RecordEvent);

    await waitFor(() => expect(view.baseElement.textContent).toContain("Live reply"));
  });

  it("shows how many requests are ahead while the Run waits", async () => {
    const view = await openChat();
    // A record read can no longer repair the view, so only record events move it.
    space.chatDelay = () => new Promise<void>(() => undefined);
    type(view, "hello");
    submit(view);

    // The command result names the place the Message holds in its Bot's queue.
    await waitFor(() => expect(queueText(view)).toBe("Waiting in the queue"));

    // The record holds a newer place than the command result did.
    space.runs["r1"] = { status: "queued", position: 4 };
    record("neha.run.queued", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(queueText(view)).toBe("Waiting behind 3 requests"));

    // A Run ahead of it ended, so the page reads the place again from the record.
    space.runs["r1"] = { status: "queued", position: 1 };
    record("neha.run.finished", { run: "r0", status: "succeeded" });
    await waitFor(() => expect(queueText(view)).toBe("Waiting in the queue"));
  });

  it("restores a waiting Run when its Chat opens", async () => {
    space.messages.push(request("m1", "h1", "r9"));
    space.runs["r9"] = { status: "queued", position: 3 };
    const view = await openChat();

    // A waiting Run is unfinished: its place shows, and the composer stays
    // live so a new Message can queue behind it.
    await waitFor(() => expect(queueText(view)).toBe("Waiting behind 2 requests"));
    expect(view.baseElement.querySelector(".activity")).toBeNull();
    expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false);
    expect(element<HTMLButtonElement>(view, ".composer__attach").disabled).toBe(false);
    // The queue place says enough; the composer adds no extra send caption beside it.
    expect(view.baseElement.querySelector(".composer__pending")).toBeNull();

    finishRun("r9");
    await waitFor(() => expect(queueText(view)).toBeUndefined());
    await waitFor(() =>
      expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false),
    );
    expect(element<HTMLButtonElement>(view, ".composer__attach").disabled).toBe(false);
  });

  it("restores the newest request, not a later Bot reply", async () => {
    space.messages.push(
      request("m1", "h1", "r1"),
      request("m2", "h1", "r2"),
      reply("m3", "h1", "r1", "first done"),
    );
    space.runs["r1"] = { status: "succeeded" };
    space.runs["r2"] = { status: "queued", position: 2 };
    const view = await openChat();

    // The reply names r1, but the Chat waits on the newest User request: r2.
    await waitFor(() => expect(queueText(view)).toBe("Waiting behind 1 request"));
    expect(space.runShows).toContain("r2");
    expect(space.runShows).not.toContain("r1");
  });

  it("shows the Bot working once the waiting Run starts", async () => {
    const view = await openChat();
    type(view, "hello");
    submit(view);
    await waitFor(() => expect(queueText(view)).toBe("Waiting in the queue"));
    // A Run waiting in the queue has done nothing yet, so no activity shows.
    expect(view.baseElement.querySelector(".activity")).toBeNull();

    startRun("r1");
    await waitFor(() => expect(element(view, ".activity__title").textContent).toBe("Thinking…"));
    expect(queueText(view)).toBeUndefined();
    // The Chat works, and the composer stays live without a per-Message mode.
    expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false);
    expect(view.baseElement.querySelector(".composer__mode")).toBeNull();
    expect(view.baseElement.querySelector(".composer__pending")).toBeNull();

    finishRun("r1", reply("m2", "h1", "r1", "Here is the answer."));
    await waitFor(() => expect(view.baseElement.querySelector(".activity")).toBeNull());
    await waitFor(() => expect(view.baseElement.textContent).toContain("Here is the answer."));
    // The Run answered, so the composer opens again.
    await waitFor(() =>
      expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false),
    );
  });

  it("keeps the new Chat's place while an old Message is still being accepted", async () => {
    waitingChat();
    const view = await openChat();

    space.holdSends();
    type(view, "to the first Chat");
    submit(view);
    await waitFor(() => expect(space.asked).toContain("message_send"));

    // Switch to the waiting Chat while the first Chat's Message is in flight.
    await openWaitingChat(view);
    const readsBefore = space.runShows.filter((run) => run === "r2").length;

    // A record read can no longer repair the view, so only the record events
    // that belong to this Chat may change it from here on.
    space.chatDelay = (chatId) =>
      chatId === "h2" ? new Promise<void>(() => undefined) : Promise.resolve();
    space.releaseSends();
    await waitFor(() => expect(space.sendsDone).toBe(1));

    // The old Chat's accepted Run must not replace the new Chat's place.
    expect(queueText(view)).toBe("Waiting behind 2 requests");

    // A Run of this Bot ended, so the new Chat's place improved: read it once.
    space.runs["r2"] = { status: "queued", position: 1 };
    record("neha.run.finished", { run: "r0", status: "succeeded" });
    await waitFor(() => expect(queueText(view)).toBe("Waiting in the queue"));
    expect(space.runShows.filter((run) => run === "r2").length).toBeGreaterThan(readsBefore);
    expect(alertText(view)).toBeUndefined();
  });

  it("keeps following its own Run when another Run works in the same Chat", async () => {
    const view = await openChat();
    type(view, "first");
    submit(view);
    await waitFor(() => expect(queueText(view)).toBe("Waiting in the queue"));
    startRun("r1");
    await waitFor(() => expect(element(view, ".activity")).toBeTruthy());

    // Another client put a Run behind ours in this Chat. The page keeps
    // following its own, and the composer stays closed either way.
    space.runs["r9"] = { status: "queued", position: 1 };
    record("neha.run.queued", { chat: "h1", run: "r9", bot: "b1", command: "c9", message: "m9" });
    await drain();
    expect(element(view, ".activity")).toBeTruthy();

    // Our Run ends; its reply names it, and the page reads the record about the
    // Run it followed.
    const showsBefore = space.runShows.length;
    space.runs["r1"] = { status: "succeeded" };
    const firstReply = reply("m3", "h1", "r1", "first done");
    space.messages.push(firstReply);
    record("neha.message.added", {
      chat: "h1",
      message: firstReply.id,
      text: firstReply.text,
      file: null,
      run: "r1",
    });
    await waitFor(() => expect(view.baseElement.textContent).toContain("first done"));
    // The reply's read asks the record about the Run the page follows.
    await waitFor(() => expect(space.runShows.slice(showsBefore)).toContain("r1"));

    // The other Run ends too, and the page follows neither of them.
    record("neha.run.finished", {
      run: "r9",
      status: "succeeded",
      reply: null,
      usage: null,
      error: null,
    });
    await waitFor(() => expect(view.baseElement.querySelector(".activity")).toBeNull());
    expect(queueText(view)).toBeUndefined();
    expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false);
  });

  it("leaves a File another Run produced out of the Run it follows", async () => {
    // Two Files sit in the Chat's records: one our Run made, one another Run of
    // the same Bot made.
    const theirs: FileSummary = {
      id: "f9",
      chat: "h1",
      name: "theirs.txt",
      media_type: "text/plain",
      size: 12,
      sha256: "cd".repeat(32),
      author: { kind: "bot", id: "b1" },
      at: "2026-01-01T00:00:00.000Z",
      seq: "20",
    };
    const mine: FileSummary = {
      id: "f1",
      chat: "h1",
      name: "mine.txt",
      media_type: "text/plain",
      size: 12,
      sha256: "ef".repeat(32),
      author: { kind: "bot", id: "b1" },
      at: "2026-01-01T00:00:00.000Z",
      seq: "21",
    };
    space.files.push(theirs, mine);

    const view = await openChat();
    type(view, "first");
    submit(view);
    await waitFor(() => expect(queueText(view)).toBe("Waiting in the queue"));
    startRun("r1");
    await waitFor(() => expect(element(view, ".activity")).toBeTruthy());

    // Another client queued a second Run behind ours in this Chat. The page
    // keeps following its own.
    space.runs["r9"] = { status: "queued", position: 1 };
    record("neha.run.queued", { chat: "h1", run: "r9", bot: "b1", command: "c9", message: "m9" });
    await drain();
    expect(element(view, ".activity")).toBeTruthy();

    // The other Run's reply carries its File and names that Run, so the page
    // keeps the File out of the work of the Run it follows. Our card still has
    // nothing to open, and it never names the other Run's File.
    record("neha.message.added", {
      chat: "h1",
      message: "m9",
      text: "here is theirs",
      file: "f9",
      run: "r9",
    });
    await drain();
    expect(view.baseElement.querySelector("button.activity__head")).toBeNull();
    expect(view.baseElement.querySelector(".activity .file-card")).toBeNull();
    expect(view.baseElement.querySelector(".activity")?.textContent ?? "").not.toContain(
      "theirs.txt",
    );

    // Our own Run's reply carries its File and names our Run, and the card
    // names that one.
    record("neha.message.added", {
      chat: "h1",
      message: "m3",
      text: "here is mine",
      file: "f1",
      run: "r1",
    });
    const head = await waitFor(() => element<HTMLButtonElement>(view, "button.activity__head"));
    fireEvent.click(head);
    await waitFor(() =>
      expect(view.baseElement.querySelector(".activity .file-card")).toBeTruthy(),
    );
    const card = view.baseElement.querySelector(".activity")?.textContent ?? "";
    expect(card).toContain("mine.txt");
    expect(card).not.toContain("theirs.txt");
  });

  it("sends a second Message while a Run is unfinished so it queues", async () => {
    const view = await openChat();
    type(view, "first");
    submit(view);
    await waitFor(() => expect(queueText(view)).toBe("Waiting in the queue"));
    startRun("r1");
    await waitFor(() => expect(element(view, ".activity")).toBeTruthy());

    // The Chat works, and its composer stays live: the second Message reaches
    // the Space, which queues behind the working Run.
    expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false);
    expect(element<HTMLButtonElement>(view, ".composer__attach").disabled).toBe(false);
    type(view, "second");
    submit(view);
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "message_send")).toHaveLength(2),
    );
    expect(space.sent).toHaveLength(2);

    finishRun("r1", reply("m2", "h1", "r1", "the answer"));
    await waitFor(() => expect(view.baseElement.textContent).toContain("the answer"));
    // The Run answered, so the composer opens again.
    await waitFor(() =>
      expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false),
    );
    expect(element<HTMLButtonElement>(view, ".composer__attach").disabled).toBe(false);
  });

  it("keeps what the reader wrote while a Run of the Chat works", async () => {
    // The Chat holds a Message, so its Run's activity shows beside it.
    space.messages.push({ ...request("m1", "h1", "r7", "please work"), run: null });
    const view = await openChat();
    type(view, "a draft");

    // Another client's Run works in this Chat; the composer stays live.
    record("neha.run.started", { chat: "h1", run: "r7", bot: "b1", command: "c7", message: "m7" });
    await waitFor(() => expect(element(view, ".activity")).toBeTruthy());
    expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false);
    expect(element<HTMLTextAreaElement>(view, "textarea").value).toBe("a draft");

    record("neha.run.finished", {
      run: "r7",
      status: "succeeded",
      reply: null,
      usage: null,
      error: null,
    });
    await waitFor(() => expect(view.baseElement.querySelector(".activity")).toBeNull());
    expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false);
    // The draft waited in the composer.
    expect(element<HTMLTextAreaElement>(view, "textarea").value).toBe("a draft");
  });

  it("does not move back to queued when the Run started before the answer", async () => {
    const view = await openChat();
    space.holdSends();
    type(view, "hello");
    submit(view);
    await waitFor(() => expect(space.asked).toContain("message_send"));

    // The record starts the Run before the command's answer reaches the page.
    startRun("r1");
    await waitFor(() => expect(element(view, ".activity")).toBeTruthy());

    space.releaseSends();
    await waitFor(() => expect(space.sendsDone).toBe(1));
    await drain();
    expect(element(view, ".activity")).toBeTruthy();
    expect(queueText(view)).toBeUndefined();
  });

  it("does not revive a Run that finished before its answer", async () => {
    const view = await openChat();
    space.holdSends();
    type(view, "hello");
    submit(view);
    await waitFor(() => expect(space.asked).toContain("message_send"));

    startRun("r1");
    finishRun("r1", reply("m2", "h1", "r1", "done already"));
    await drain();
    space.releaseSends();
    await waitFor(() => expect(space.sendsDone).toBe(1));
    await drain();

    expect(queueText(view)).toBeUndefined();
    expect(view.baseElement.querySelector(".activity")).toBeNull();
    await waitFor(() => expect(view.baseElement.textContent).toContain("done already"));
  });

  it("does not revive a Run that finished while its answer was in flight", async () => {
    const view = await openChat();
    space.holdRunShow("r1");
    type(view, "hello");
    submit(view);
    await waitFor(() => expect(space.runShows).toContain("r1"));
    startRun("r1");
    await waitFor(() => expect(element(view, ".activity")).toBeTruthy());

    // The Run ends while the record's answer about it is still in flight.
    space.runs["r1"] = { status: "succeeded" };
    record("neha.run.finished", {
      run: "r1",
      status: "succeeded",
      reply: null,
      usage: null,
      error: null,
    });
    await waitFor(() => expect(view.baseElement.querySelector(".activity")).toBeNull());

    space.runHolds["r1"]?.release();
    await drain();
    // The late answer names a Run that already ended, so it revives nothing.
    expect(view.baseElement.querySelector(".activity")).toBeNull();
    expect(queueText(view)).toBeUndefined();
    expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false);
  });

  it("does not let an old Chat's lost run_show answer clear the new Chat", async () => {
    waitingChat();
    space.messages.push(request("m1", "h1", "r9"));
    space.runs["r9"] = { status: "queued", position: 2 };
    const view = await openChat();
    await waitFor(() => expect(queueText(view)).toBe("Waiting behind 1 request"));

    // A refresh of the old Chat asks the record about its Run and the answer hangs.
    space.holdRunShow("r9");
    const showsBefore = space.runShows.filter((run) => run === "r9").length;
    record("neha.message.added", {
      chat: "h1",
      message: "m2",
      text: "hello",
      file: null,
      run: null,
    });
    await waitFor(() =>
      expect(space.runShows.filter((run) => run === "r9").length).toBeGreaterThan(showsBefore),
    );

    // The reader moves to the waiting Chat before the old answer is lost.
    await openWaitingChat(view);
    space.runHolds["r9"]?.fail();
    await drain();

    // The lost answer belongs to the old Chat; the new Chat keeps its place.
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

    await waitFor(() =>
      expect(element<HTMLElement>(view, ".roster__preview").textContent).toBe("Sent a File"),
    );
    flush(() => setLocale("zh-CN"));
    expect(element<HTMLElement>(view, ".roster__preview").textContent).toBe("已发送文件");
  });

  it("undoes a replacement through the live Chat store without changing or sending the question", async () => {
    space.messages.push(
      { ...reply("m1", "h1", "r1", "First **line**."), seq: "1" },
      reply("m2", "h1", "r2", "Second line."),
    );
    const view = await openChat();
    type(view, "What does this mean?");
    const take = async (id: string) => {
      const button = element(view, `[data-message="${id}"] button[aria-label="Message actions"]`);
      flush(() => fireEvent.click(button));
      const item = await screen.findByRole("menuitem", { name: "Quote message" });
      flush(() => fireEvent.click(item));
    };
    await take("m1");
    await take("m2");
    expect(element(view, "[data-quote-open]").textContent).toBe("Second line.");
    expect(view.queryByRole("dialog")).toBeNull();
    flush(() => fireEvent.click(element(view, "[data-quote-undo]")));
    expect(element(view, "[data-quote-open]").textContent).toBe("First line.");
    flush(() => fireEvent.click(element(view, "[data-quote-clear]")));
    expect(view.baseElement.querySelector("[data-composer-quote]")).toBeNull();
    expect(element<HTMLTextAreaElement>(view, "textarea").value).toBe("What does this mean?");
    expect(space.asked).not.toContain("message_send");
  });

  it("reads just the linked passage outside the latest page without consuming the history cursor", async () => {
    const source = {
      ...reply("m1", "h1", "r1", "A bell breaks the silence."),
      seq: "1",
      run: null,
    };
    space.messages.push(source);
    for (let i = 2; i <= 65; i++) {
      space.messages.push({ ...source, id: `m${i}`, seq: String(i), text: `Other message ${i}` });
    }
    const followUp: Message = {
      ...source,
      id: "m66",
      seq: "66",
      author: { kind: "user", id: "u1" },
      acting: null,
      text: "> A bell breaks the silence.\n\nWhat does this mean?",
      reply_to: source.id,
    };
    space.messages.push(followUp, { ...followUp, id: "m67", seq: "67", reply_to: null });
    const view = await openChat();
    const root = view.baseElement;
    const quote = element<HTMLButtonElement>(view, '[data-message="m66"] [data-quote-sent]');
    expect(quote.textContent).toBe(source.text);
    expect(element(view, '[data-message="m66"] .chat__text').textContent).toBe(
      "What does this mean?",
    );
    expect(element(view, '[data-message="m67"] .chat__text').textContent).toBe(followUp.text);
    expect(root.querySelector('[data-message="m1"]')).toBeNull();
    flush(() => fireEvent.click(quote));
    await waitFor(() => expect(root.querySelector('[data-quote-source="m1"]')).not.toBeNull());
    expect(space.frames).toContainEqual({ name: "chat_read", args: { chat: "h1", message: "m1" } });
    expect(root.querySelector('[data-message="m2"]')).toBeNull();
    flush(() => fireEvent.click(element(view, ".chat__load-earlier-btn")));
    await waitFor(() => expect(root.querySelector('[data-message="m2"]')).not.toBeNull());
    expect(space.frames).toContainEqual({
      name: "chat_read",
      args: { chat: "h1", before_seq: "18", limit: 50 },
    });
    expect(root.querySelectorAll('[data-message="m1"]')).toHaveLength(1);
  });

  it("paginates a long Chat with Load earlier and keeps earlier pages across live refreshes", async () => {
    for (let idx = 1; idx <= 65; idx += 1) {
      space.messages.push({
        id: `m${idx}`,
        chat: "h1",
        author: { kind: idx % 2 === 0 ? "bot" : "user", id: idx % 2 === 0 ? "b1" : "u1" },
        acting: idx % 2 === 0 ? "u1" : null,
        text: `History entry #${idx}`,
        at: "2026-01-01T00:00:00.000Z",
        seq: String(idx),
        run: null,
        file: null,
      });
    }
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
        id: "gm1",
        chat: "g1",
        author: { kind: "user", id: "u1" },
        acting: null,
        text: "Group roster preview",
        at: "2026-01-01T00:01:00.000Z",
        seq: "100",
        run: null,
        file: null,
      },
    ];

    const view = await openChat();
    // Initial page renders only the newest 50 messages plus the Load earlier control,
    // while the inactive Group shows its preview from `group_list` with 0 `conversation_read` calls.
    expect(view.baseElement.textContent).toContain("Group roster preview");
    expect(space.asked.filter((name) => name === "conversation_read")).toHaveLength(0);
    expect(view.baseElement.textContent).toContain("History entry #65");
    expect(view.baseElement.textContent).toContain("History entry #16");
    expect(view.baseElement.textContent).not.toContain("History entry #15");
    const loadEarlier = element<HTMLButtonElement>(view, ".chat__load-earlier-btn");
    expect(loadEarlier.textContent).toBe("Load earlier messages");

    // Verify Chinese copy on the Load earlier control too.
    flush(() => setLocale("zh-CN"));
    expect(loadEarlier.textContent).toBe("加载更早消息");
    flush(() => setLocale("en-US"));

    // Clicking Load earlier fetches the remaining 15 older messages and hides the control.
    flush(() => fireEvent.click(loadEarlier));
    await waitFor(() => expect(view.baseElement.querySelector('[data-message="m1"]')).toBeTruthy());
    expect(view.baseElement.textContent).toContain("History entry #15");
    expect(view.baseElement.querySelector(".chat__load-earlier-btn")).toBeNull();
    expect(space.frames).toContainEqual({
      name: "chat_read",
      args: { chat: "h1", before_seq: "16", limit: 50 },
    });

    // A live refresh returning only the newest 50 messages keeps the already-loaded earlier page.
    space.messages.push({
      id: "m66",
      chat: "h1",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      text: "Newest live entry #66",
      at: "2026-01-01T00:02:00.000Z",
      seq: "66",
      run: null,
      file: null,
    });
    record("neha.message.added", {
      chat: "h1",
      message: "m66",
      text: "Newest live entry #66",
      file: null,
      run: null,
    });
    await waitFor(() => expect(view.baseElement.textContent).toContain("Newest live entry #66"));
    expect(view.baseElement.querySelector('[data-message="m1"]')).toBeTruthy();
    expect(view.baseElement.querySelector(".chat__load-earlier-btn")).toBeNull();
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
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain("Newer Thread reply preview"),
    );

    // Open the Group and trigger a live refresh; roots_only read returns only "Older Group root"
    // but must NOT roll the Group's roster preview backwards.
    flush(() =>
      fireEvent.click(
        element<HTMLButtonElement>(
          view,
          '.roster__item [data-group-row="g1"], [data-group-row="g1"]',
        ),
      ),
    );
    await waitFor(() => expect(view.baseElement.textContent).toContain("Older Group root"));
    // Live reply targeting an older unloaded root carries only `reply_to` (no legacy `thread_id`);
    // it must update the Group preview without leaking as a top-level root into `.chat__stream`.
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
    expect(view.baseElement.querySelector('.chat__stream [data-message="reply2"]')).toBeNull();
    expect(
      element<HTMLElement>(view, '[data-group-row="g1"] .roster__preview').textContent,
    ).toContain("Latest Thread reply preview");
  });
});

describe("App with Computers", () => {
  it("names a Local Computer in the Bot's details panel, in the reader's language", async () => {
    const view = await openChat();

    // The Chat header is one quiet identity line now; the Computer facts live
    // in the Bot's details panel and the Computer panel.
    expect(view.baseElement.querySelector(".chat__sub")).toBeNull();
    await openBotPanel(view);
    await openBotTab(view, "computer");
    expect(element(view, ".bot-panel .page__body").textContent).toContain("Local Computer");
    flush(() => setLocale("zh-CN"));
    expect(element(view, ".bot-panel .page__body").textContent).toContain("本地电脑");
  });

  it("names a Hosted Computer in the Bot's details panel", async () => {
    space.computer.kind = "hosted";
    const view = await openChat();

    await openBotPanel(view);
    await openBotTab(view, "computer");
    const sub = element(view, ".bot-panel .page__body .bot-section").textContent ?? "";
    expect(sub).toContain("Hosted Computer");
    expect(sub).not.toContain("Local Computer");
  });
});

describe("App with Files in a single Chat", () => {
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

  it("folds consecutive pure-document Messages from one Run into one continuous sheet in the first Message", async () => {
    const files = [
      doc("f1", "西湖晨读 · 学生版.pdf"),
      doc("f2", "西湖晨读 · 教师版.pdf"),
      doc("f3", "西湖晨读 · 听力练习.pdf"),
      doc("f4", "西湖晨读 · 写作自评表.pdf"),
    ];
    space.files.push(...files);
    space.messages.push(botDoc("m1", "1", ["f1", "f2"]), botDoc("m2", "2", ["f3", "f4"]));
    const view = await openChat();

    await waitFor(() =>
      expect(view.baseElement.querySelectorAll(".message-docs__row")).toHaveLength(4),
    );
    const first = element<HTMLElement>(view, 'article[data-message="m1"]');
    const second = element<HTMLElement>(view, 'article[data-message="m2"]');
    const sheets = view.baseElement.querySelectorAll(".message-docs");
    // One continuous paper sheet for the whole group, owned by the first
    // Message; the second article stays in order with no duplicate sheet.
    expect(sheets).toHaveLength(1);
    expect(first.querySelectorAll(".message-docs")).toHaveLength(1);
    expect(second.querySelector(".message-docs")).toBeNull();
    expect(first.compareDocumentPosition(second) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    const continuationRow = second.closest<HTMLElement>(".chat-row");
    // No row box of its own around the hidden continuation: the CSS
    // continuation rule removes the 12px gap (display: contents).
    expect(continuationRow?.classList.contains("chat-row--doc-continuation")).toBe(true);

    const head = first.querySelector<HTMLButtonElement>(".message-docs__head");
    expect(head?.getAttribute("aria-expanded")).toBe("false");
    expect(head?.textContent).toContain("西湖晨读");
    expect(head?.textContent).toContain("View all 4 files");
    // The header sits after the row's date/time line and before the File rows.
    const row = first.closest<HTMLElement>(".chat-row");
    const time = row?.querySelector(".chat__day, .chat__time");
    expect(time).not.toBeNull();
    expect(time!.compareDocumentPosition(head!) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    const firstRow = first.querySelector<HTMLElement>('[data-file="f1"]');
    expect(
      head!.compareDocumentPosition(firstRow!) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    const rows = Array.from(view.baseElement.querySelectorAll<HTMLElement>(".message-docs__row"));
    expect(rows.map((entry) => entry.dataset.file)).toEqual(["f1", "f2", "f3", "f4"]);
    expect(rows.map((entry) => entry.dataset.sourceMessage)).toEqual(["m1", "m1", "m2", "m2"]);
    expect(rows.every((entry) => entry.closest("article") === first)).toBe(true);
    expect(rows[2]?.hidden).toBe(true);
    expect(rows[3]?.hidden).toBe(true);

    flush(() => fireEvent.click(head!, { detail: 1 }));
    expect(head?.getAttribute("aria-expanded")).toBe("true");
    expect(rows.every((entry) => entry.hidden === false)).toBe(true);
    expect(element(view, 'article[data-message="m1"]')).toBe(first);
    expect(element(view, 'article[data-message="m2"]')).toBe(second);
  });

  it("never truncates a cross-Message group at ten Files", async () => {
    const all = Array.from({ length: 12 }, (_, index) =>
      doc(`f${index + 1}`, `西湖晨读 · 第${index + 1}课.pdf`),
    );
    space.files.push(...all);
    space.messages.push(
      botDoc(
        "m1",
        "1",
        all.slice(0, 6).map((file) => file.id),
      ),
      botDoc(
        "m2",
        "2",
        all.slice(6).map((file) => file.id),
      ),
    );
    const view = await openChat();
    await waitFor(() =>
      expect(view.baseElement.querySelectorAll(".message-docs__row")).toHaveLength(12),
    );
    expect(view.baseElement.querySelectorAll(".message-docs")).toHaveLength(1);
    expect(view.baseElement.querySelector('article[data-message="m2"] .message-docs')).toBeNull();
    const head = element<HTMLButtonElement>(view, ".message-docs__head");
    expect(head.textContent).toContain("西湖晨读");
    expect(head.textContent).toContain("View all 12 files");
    flush(() => fireEvent.click(head, { detail: 1 }));
    const rows = Array.from(view.baseElement.querySelectorAll<HTMLElement>(".message-docs__row"));
    expect(rows).toHaveLength(12);
    expect(rows.every((entry) => entry.hidden === false)).toBe(true);
    expect(rows.map((entry) => entry.dataset.sourceMessage)).toEqual([
      ...Array.from({ length: 6 }, () => "m1"),
      ...Array.from({ length: 6 }, () => "m2"),
    ]);
  });

  it("keeps Messages with text, another Run, or a User author out of a cross-Message group", async () => {
    space.files.push(
      doc("f1", "a.pdf"),
      doc("f2", "b.pdf"),
      doc("f3", "c.pdf"),
      doc("f4", "d.pdf"),
    );
    space.messages.push(
      botDoc("m1", "1", ["f1", "f2"]),
      botDoc("m2", "2", ["f3", "f4"], { text: "说明" }),
    );
    const view = await openChat();
    await waitFor(() =>
      expect(view.baseElement.querySelectorAll(".message-docs__row")).toHaveLength(4),
    );
    expect(view.baseElement.querySelector(".message-docs__head")).toBeNull();
    const first = element<HTMLElement>(view, 'article[data-message="m1"]');
    const second = element<HTMLElement>(view, 'article[data-message="m2"]');
    expect(first.querySelectorAll(".message-docs")).toHaveLength(1);
    expect(second.querySelectorAll(".message-docs")).toHaveLength(1);
    expect(view.baseElement.textContent).toContain("说明");
    expect(view.baseElement.querySelectorAll("article[data-message]")).toHaveLength(2);
  });

  it("breaks a cross-Message group at a history gap a deep link prepends, through partial older loads", async () => {
    space.files.push(
      doc("f1", "a.pdf"),
      doc("f2", "b.pdf"),
      doc("f3", "c.pdf"),
      doc("f4", "d.pdf"),
    );
    space.messages.push(botDoc("m1", "1", ["f1", "f2"]), botDoc("m2", "2", ["f3", "f4"]));
    // 49 filler Messages keep the deep-linked target m1 out of the latest
    // page (last 50 = m2..m51); only chat_read { message: "m1" } can supply it.
    for (let index = 3; index <= 51; index += 1) {
      space.messages.push(
        botDoc(`m${index}`, String(index), [], { text: `filler ${index}`, run: null }),
      );
    }
    history.replaceState(null, "", `/?chat=${space.chat.id}&message=m1`);
    const view = await openChat();
    await waitFor(() =>
      expect(view.baseElement.querySelectorAll(".message-docs__row")).toHaveLength(4),
    );
    expect(
      space.frames.some(
        (frame) =>
          frame.name === "chat_read" && (frame.args as { message?: string }).message === "m1",
      ),
    ).toBe(true);
    // m1 was prepended ahead of the latest page; the history between it and
    // m2 is unloaded, so the two Messages do not share a group.
    expect(view.baseElement.querySelector(".message-docs__head")).toBeNull();
    expect(view.baseElement.querySelectorAll(".message-docs")).toHaveLength(2);
    const rowsBefore = Array.from(
      view.baseElement.querySelectorAll<HTMLElement>(".message-docs__row"),
    );
    expect(rowsBefore.map((entry) => entry.dataset.file)).toEqual(["f1", "f2", "f3", "f4"]);
    expect(rowsBefore.map((entry) => entry.dataset.sourceMessage)).toEqual([
      "m1",
      "m1",
      "m2",
      "m2",
    ]);
    const focused = rowsBefore[2]?.querySelector<HTMLButtonElement>(".file-card-doc__open");
    flush(() => focused!.focus());
    expect(document.activeElement).toBe(focused);

    // Loading the earlier page supplies only the already-present m1 (deduped);
    // the gap is still not proven continuous, so the group stays broken and
    // the row keeps its DOM/focus.
    const loadEarlier = element<HTMLButtonElement>(view, ".chat__load-earlier-btn");
    flush(() => fireEvent.click(loadEarlier));
    await waitFor(() =>
      expect(view.baseElement.querySelector(".chat__load-earlier-btn")).toBeNull(),
    );
    expect(view.baseElement.querySelector(".message-docs__head")).toBeNull();
    expect(view.baseElement.querySelectorAll(".message-docs")).toHaveLength(2);
    const rowsAfter = Array.from(
      view.baseElement.querySelectorAll<HTMLElement>(".message-docs__row"),
    );
    expect(rowsAfter.map((entry) => entry.dataset.file)).toEqual(["f1", "f2", "f3", "f4"]);
    expect(rowsAfter.map((entry) => entry.dataset.sourceMessage)).toEqual(["m1", "m1", "m2", "m2"]);
    expect(rowsAfter[2]).toBe(rowsBefore[2]);
    expect(focused!.isConnected).toBe(true);
    expect(document.activeElement).toBe(focused);
  });

  it("keeps a cross-Message document group's open state, rows, and focus across a live refresh", async () => {
    space.files.push(
      doc("f1", "西湖晨读 · 学生版.pdf"),
      doc("f2", "西湖晨读 · 教师版.pdf"),
      doc("f3", "西湖晨读 · 听力练习.pdf"),
      doc("f4", "西湖晨读 · 写作自评表.pdf"),
      doc("f5", "西湖晨读 · 课堂流程.pdf"),
    );
    space.messages.push(botDoc("m1", "1", ["f1", "f2"]), botDoc("m2", "2", ["f3"]));
    const view = await openChat();
    await waitFor(() =>
      expect(view.baseElement.querySelectorAll(".message-docs__row")).toHaveLength(3),
    );
    expect(view.baseElement.querySelector(".message-docs__head")).toBeNull();
    expect(view.baseElement.querySelectorAll(".message-docs")).toHaveLength(1);

    const appendDoc = async (id: string, seq: string, fileIds: string[]) => {
      space.messages.push(botDoc(id, seq, fileIds));
      space.handlers?.onEvent?.({
        seq,
        kind: "neha.message.added",
        version: 1,
        at: "2026-01-01T00:00:01.000Z",
        author: { kind: "bot", id: "b1" },
        data: { chat: "h1", message: id, text: "", file: fileIds[0] ?? null, run: "r1" },
      } as unknown as RecordEvent);
    };

    await appendDoc("m3", "3", ["f4"]);
    await waitFor(() =>
      expect(view.baseElement.querySelectorAll(".message-docs__row")).toHaveLength(4),
    );
    const head = element<HTMLButtonElement>(view, ".message-docs__head");
    const rows = Array.from(view.baseElement.querySelectorAll<HTMLElement>(".message-docs__row"));
    expect(rows[2]?.hidden).toBe(true);
    expect(rows[3]?.hidden).toBe(true);
    flush(() => fireEvent.click(head, { detail: 1 }));
    head.focus();
    expect(head.getAttribute("aria-expanded")).toBe("true");
    expect(document.activeElement).toBe(head);

    await appendDoc("m4", "4", ["f5"]);
    await waitFor(() =>
      expect(view.baseElement.querySelectorAll(".message-docs__row")).toHaveLength(5),
    );
    const afterHead = element<HTMLButtonElement>(view, ".message-docs__head");
    expect(afterHead).toBe(head);
    expect(afterHead.getAttribute("aria-expanded")).toBe("true");
    expect(document.activeElement).toBe(head);
    const afterRows = Array.from(
      view.baseElement.querySelectorAll<HTMLElement>(".message-docs__row"),
    );
    expect(afterRows.map((entry) => entry.dataset.file)).toEqual(["f1", "f2", "f3", "f4", "f5"]);
    expect(afterRows.map((entry) => entry.dataset.sourceMessage)).toEqual([
      "m1",
      "m1",
      "m2",
      "m3",
      "m4",
    ]);
    expect(afterRows[0]).toBe(rows[0]);
    expect(afterRows[1]).toBe(rows[1]);
    expect(afterRows[2]).toBe(rows[2]);
    expect(afterRows[3]).toBe(rows[3]);
    expect(afterRows.every((entry) => entry.hidden === false)).toBe(true);
    expect(view.baseElement.querySelectorAll(".message-docs")).toHaveLength(1);
    for (const id of ["m2", "m3", "m4"]) {
      const article = element<HTMLElement>(view, `article[data-message="${id}"]`);
      expect(article.querySelector(".message-docs")).toBeNull();
      expect(
        article.closest<HTMLElement>(".chat-row")?.classList.contains("chat-row--doc-continuation"),
      ).toBe(true);
    }
  });

  it("moves a manually expanded group's state when loading an earlier page extends it backward", async () => {
    const docs = Array.from({ length: 8 }, (_, index) =>
      doc(`f${index + 1}`, `西湖晨读 · 第${index + 1}课.pdf`),
    );
    space.files.push(...docs);
    space.messages.push(
      botDoc("m1", "1", ["f1", "f2"]),
      botDoc("m2", "2", ["f3", "f4"]),
      botDoc("m3", "3", ["f5", "f6"]),
      botDoc("m4", "4", ["f7", "f8"]),
    );
    // The latest page is m3..m52; m1 and m2 arrive only through Load earlier.
    for (let index = 5; index <= 52; index += 1) {
      space.messages.push(
        botDoc(`m${index}`, String(index), [], { text: `filler ${index}`, run: null }),
      );
    }
    const view = await openChat();
    await waitFor(() =>
      expect(view.baseElement.querySelectorAll(".message-docs__row")).toHaveLength(4),
    );
    const beforeSheet = element<HTMLElement>(view, ".message-docs");
    expect(beforeSheet.dataset.docGroup).toBe("doc:h1:m3:f5");
    const beforeHead = element<HTMLButtonElement>(view, ".message-docs__head");
    expect(beforeHead.getAttribute("aria-expanded")).toBe("false");
    flush(() => fireEvent.click(beforeHead, { detail: 1 }));
    expect(beforeHead.getAttribute("aria-expanded")).toBe("true");
    const beforeRows = Array.from(
      view.baseElement.querySelectorAll<HTMLElement>(".message-docs__row"),
    );
    expect(beforeRows.every((entry) => entry.hidden === false)).toBe(true);

    const loadEarlier = element<HTMLButtonElement>(view, ".chat__load-earlier-btn");
    flush(() => fireEvent.click(loadEarlier));
    await waitFor(() =>
      expect(view.baseElement.querySelectorAll(".message-docs__row")).toHaveLength(8),
    );
    const sheets = view.baseElement.querySelectorAll(".message-docs");
    expect(sheets).toHaveLength(1);
    const sheet = element<HTMLElement>(view, ".message-docs");
    expect(sheet.dataset.docGroup).toBe("doc:h1:m1:f1");
    expect(sheet.closest("article")?.getAttribute("data-message")).toBe("m1");
    const afterHead = element<HTMLButtonElement>(view, ".message-docs__head");
    // The reader's manual open moved with the group; it was not turned into a
    // temporary automatic open that a return could fold back.
    expect(afterHead.getAttribute("aria-expanded")).toBe("true");
    expect(afterHead.textContent).toContain("Collapse");
    const afterRows = Array.from(
      view.baseElement.querySelectorAll<HTMLElement>(".message-docs__row"),
    );
    expect(afterRows.map((entry) => entry.dataset.file)).toEqual([
      "f1",
      "f2",
      "f3",
      "f4",
      "f5",
      "f6",
      "f7",
      "f8",
    ]);
    expect(afterRows.map((entry) => entry.dataset.sourceMessage)).toEqual([
      "m1",
      "m1",
      "m2",
      "m2",
      "m3",
      "m3",
      "m4",
      "m4",
    ]);
    expect(afterRows.every((entry) => entry.hidden === false)).toBe(true);
    for (const id of ["m2", "m3", "m4"]) {
      const article = element<HTMLElement>(view, `article[data-message="${id}"]`);
      expect(article.querySelector(".message-docs")).toBeNull();
      expect(
        article.closest<HTMLElement>(".chat-row")?.classList.contains("chat-row--doc-continuation"),
      ).toBe(true);
    }
    expect(view.baseElement.querySelectorAll("article[data-message]")).toHaveLength(52);
  });
});
