import { fireEvent, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { liveRetained } from "@/pages/chat";
import { appContextFor, appContextKey } from "@/pages/chat/model/appContext";
import { hostStyles } from "@/pages/chat/model/hostStyles";
import type { Card, FileSummary, Group, Message, ThreadSummary } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { setTheme } from "@/shared/lib/interaction";
import { appCard, appFile, appHtml, serveFiles, space } from "@/test/fakeSpace";
import {
  drain,
  element,
  openChat,
  record,
  rosterRow,
  setViewWidth,
  useView,
  type View,
} from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

// A Card that a previous test left waiting for a teardown answer must not keep
// its frame: the row is removed with its view. The retention maps start empty.
beforeEach(() => {
  liveRetained.messages = 0;
  liveRetained.chats = 0;
});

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

// A Bot Message that carries one Card.
function messageWith(card: Card | null, text = "Here is the result."): Message {
  return {
    id: `m${space.messages.length + 1}`,
    chat: space.chat.id,
    author: { kind: "bot", id: space.bot.id },
    acting: "u1",
    text,
    at: "2026-01-01T00:00:01.000Z",
    seq: String(space.messages.length + 2),
    run: null,
    file: null,
    card,
  };
}

// Opens the Chat with one app Card already in its record.
async function openCard(card: Card = appCard, html = appHtml): Promise<View> {
  serveFiles();
  space.showAppCard(card, html);
  return openChat();
}

// Opens the Chat with one Card that names the MCP server that made it, so the
// host may relay the app's own tool calls and resource reads to that server.
async function openServerCard(): Promise<{ view: View; message: Message }> {
  serveFiles();
  const message = space.showAppCard({ ...appCard, server: "s1" }, appHtml);
  return { view: await openChat(), message };
}

// The Card's outer frame: the Space's sandbox proxy route, found by its title.
async function frameOf(view: View): Promise<HTMLIFrameElement> {
  return (await view.findByTitle(t("chat.card.title"))) as HTMLIFrameElement;
}

function fromProxy(frame: HTMLIFrameElement, message: unknown) {
  window.dispatchEvent(
    new MessageEvent("message", {
      data: message,
      origin: window.location.origin,
      source: frame.contentWindow as MessageEventSource,
    }),
  );
}

function fromCard(frame: HTMLIFrameElement, payload: unknown) {
  fromProxy(frame, { neha: "sandbox-message", payload });
}

function spyPosts(frame: HTMLIFrameElement) {
  if (!frame.contentWindow) throw new Error("missing iframe contentWindow");
  return vi.spyOn(frame.contentWindow, "postMessage");
}

type PostSpy = ReturnType<typeof spyPosts>;

// biome-ignore lint/suspicious/noExplicitAny: JSON-RPC test payloads are asserted dynamically.
function postsOf(spy: PostSpy): Record<string, any>[] {
  // biome-ignore lint/suspicious/noExplicitAny: JSON-RPC test payloads are asserted dynamically.
  return spy.mock.calls.map(([message]) => message as Record<string, any>);
}

// biome-ignore lint/suspicious/noExplicitAny: JSON-RPC test payloads are asserted dynamically.
function postsToApp(spy: PostSpy): Record<string, any>[] {
  return (
    postsOf(spy)
      .filter((message) => message.neha === "sandbox-post")
      // biome-ignore lint/suspicious/noExplicitAny: JSON-RPC test payloads are asserted dynamically.
      .map((message) => message.payload as Record<string, any>)
  );
}

function mountNotice(spy: PostSpy) {
  return postsOf(spy).find((message) => message.neha === "mount");
}

async function mountedApp(view: View): Promise<{
  frame: HTMLIFrameElement;
  spy: PostSpy;
}> {
  const frame = await frameOf(view);
  const spy = spyPosts(frame);
  fromProxy(frame, { neha: "sandbox-ready" });
  await waitFor(() => expect(mountNotice(spy)).toBeTruthy());
  return { frame, spy };
}

async function handshake(frame: HTMLIFrameElement, spy: PostSpy) {
  fromCard(frame, { jsonrpc: "2.0", id: 1, method: "ui/initialize", params: {} });
  await waitFor(() => expect(postsToApp(spy).some((message) => message.id === 1)).toBe(true));
  fromCard(frame, { jsonrpc: "2.0", method: "ui/notifications/initialized", params: {} });
  await waitFor(() =>
    expect(
      postsToApp(spy).some((message) => message.method === "ui/notifications/tool-input"),
    ).toBe(true),
  );
}

function teardownOf(spy: PostSpy) {
  return postsToApp(spy).find((message) => message.method === "ui/resource-teardown");
}

let refreshedFiles = 0;

// Makes the record add a File to the open Chat, so the page re-reads it.
async function refreshRecord(keepFake = false) {
  const count = (name: string) => space.asked.filter((asked) => asked === name).length;
  const before = { messages: count("chat_read"), files: count("file_list") };
  refreshedFiles += 1;
  const file: FileSummary = {
    id: `f-refresh-${refreshedFiles}`,
    chat: space.chat.id,
    name: "refresh.txt",
    media_type: "text/plain",
    size: 1,
    sha256: "ab".repeat(32),
    author: { kind: "user", id: "u1" },
    at: "2026-01-01T00:00:00.000Z",
    seq: String(space.seq + 1),
  };
  space.files = [...space.files, file];
  vi.useFakeTimers();
  try {
    record("neha.file.added", {
      file: file.id,
      chat: file.chat,
      name: file.name,
      media_type: file.media_type,
      size: file.size,
      sha256: file.sha256,
    });
    await vi.advanceTimersByTimeAsync(60);
    flush();
    await vi.advanceTimersByTimeAsync(0);
    flush();
  } finally {
    if (!keepFake) vi.useRealTimers();
  }
  if (!keepFake) {
    await waitFor(() => {
      expect(count("chat_read")).toBeGreaterThan(before.messages);
      expect(count("file_list")).toBeGreaterThan(before.files);
    });
    await drain();
    flush();
  } else {
    expect(count("chat_read")).toBeGreaterThan(before.messages);
    expect(count("file_list")).toBeGreaterThan(before.files);
  }
}

async function forgetMessage(message: Message, keepFake = false) {
  space.messages = space.messages.filter((known) => known.id !== message.id);
  await refreshRecord(keepFake);
}

// Retiring chat panes are marked both `inert` and `aria-hidden="true"`.
function retiringPane(view: View): HTMLElement | null {
  return view.container.querySelector<HTMLElement>('[inert][aria-hidden="true"]');
}

// Opens the roster's second Chat ("Quill"), the way a reader switches Chats.
function switchToOtherChat(view: View) {
  fireEvent.click(rosterRow(view, "Quill"));
}

describe("App cross-surface Card coordination", () => {
  it("relays a card's message while the Chat works, so it queues behind the Run", async () => {
    serveFiles();
    space.showAppCard(appCard, appHtml);
    space.statuses = { [space.chat.id]: "working" };
    const view = await openChat();
    const { frame, spy } = await mountedApp(view);
    await handshake(frame, spy);

    fromCard(frame, {
      jsonrpc: "2.0",
      id: 7,
      method: "ui/message",
      params: {
        message: { role: "user", content: [{ type: "text", text: "Use the answer 42." }] },
      },
    });
    await waitFor(() =>
      expect(space.sent).toContainEqual({ chat: "h1", text: "Use the answer 42." }),
    );
    await waitFor(() =>
      expect(postsToApp(spy).some((message) => message.id === 7 && "result" in message)).toBe(true),
    );
    expect(space.asked).toContain("message_send");
    expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false);
  });

  it("propagates shell theme and locale changes with updated host styles into an open Card", async () => {
    const view = await openCard();
    const { frame, spy } = await mountedApp(view);
    await handshake(frame, spy);

    const init = postsToApp(spy).find((message) => message.id === 1);
    expect(init?.result?.hostContext?.styles?.variables).toEqual(hostStyles("light").variables);

    flush(() => setLocale("zh-CN"));
    flush(() => setTheme("dark"));
    await waitFor(() =>
      expect(
        postsToApp(spy).some(
          (message) =>
            message.method === "ui/notifications/host-context-changed" &&
            message.params?.theme === "dark" &&
            message.params?.locale === "zh",
        ),
      ).toBe(true),
    );
    const updated = postsToApp(spy)
      .filter((message) => message.method === "ui/notifications/host-context-changed")
      .at(-1);
    expect(updated?.params?.styles?.variables).toEqual(hostStyles("dark").variables);
  });

  it("shows a quiet sign-in hint and opens Plugins when the server needs the account", async () => {
    const { view } = await openServerCard();
    const { frame, spy } = await mountedApp(view);
    await handshake(frame, spy);
    space.mcpAppCallReply = { status: "auth_required", server: "s1" };

    fromCard(frame, {
      jsonrpc: "2.0",
      id: 41,
      method: "tools/call",
      params: { name: "list_notes", arguments: {} },
    });
    const hint = await view.findByText(t("chat.card.authRequired"));
    expect(hint).toBeTruthy();
    await waitFor(() =>
      expect(postsToApp(spy).find((item) => item.id === 41)?.error?.code).toBe(-32603),
    );

    fireEvent.click(view.getByRole("button", { name: t("chat.card.authConnect") }));
    await waitFor(() =>
      expect(
        Array.from(view.baseElement.querySelectorAll("h1")).some(
          (heading) => heading.textContent === "Plugins",
        ),
      ).toBe(true),
    );
    expect(view.baseElement.querySelector('[data-plugins-tab="added"]')).toBeTruthy();
  });

  it("keeps an app's model context out of the Chat and sends it with the next Message", async () => {
    const { view, message } = await openServerCard();
    const { frame, spy } = await mountedApp(view);
    await handshake(frame, spy);

    fromCard(frame, {
      jsonrpc: "2.0",
      id: 9,
      method: "ui/update-model-context",
      params: { content: [{ type: "text", text: "Edited the architecture diagram." }] },
    });
    await waitFor(() => expect(postsToApp(spy).find((item) => item.id === 9)?.result).toEqual({}));
    expect(appContextFor(space.chat.id)).toEqual([
      { message: message.id, text: "Edited the architecture diagram." },
    ]);
    expect(space.sent).toHaveLength(0);
    expect(view.queryByText("Edited the architecture diagram.")).toBeNull();

    const textarea = element<HTMLTextAreaElement>(view, "textarea");
    flush(() => fireEvent.input(textarea, { target: { value: "What changed?" } }));
    const form = textarea.closest("form");
    if (!form) throw new Error("no composer form");
    fireEvent.submit(form);
    await waitFor(() =>
      expect(space.appContextsSent).toContainEqual({
        chat: space.chat.id,
        entries: [{ message: message.id, text: "Edited the architecture diagram." }],
      }),
    );
  });

  it("scopes a Group Thread app's model context to replies in that Thread, never new Group Threads", async () => {
    setViewWidth(1440);
    serveFiles();
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Launch",
      created: "2026-01-01T00:00:00.000Z",
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        {
          member: { kind: "bot", id: "b1" },
          added_by: "u1",
          role: "post",
          subscription: "mentions",
        },
      ],
      status: "idle",
      active_runs: [],
    };
    const root: Message = {
      id: "t1",
      chat: "g1",
      author: { kind: "user", id: "u1" },
      acting: null,
      text: "Kickoff notes",
      at: "2026-01-01T09:00:00.000Z",
      seq: "10",
      run: null,
      runs: [],
      mentions: [],
      all_bots: false,
      file: null,
    };
    const reply: Message = {
      id: "r1",
      chat: "g1",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      text: "Here is the board.",
      at: "2026-01-01T09:01:00.000Z",
      seq: "11",
      run: null,
      runs: [],
      mentions: [],
      all_bots: false,
      file: null,
      thread_id: "t1",
      reply_to: "t1",
      card: { ...appCard, server: "s1" },
    };
    const threadSummary: ThreadSummary = {
      thread: {
        id: "t1",
        chat: "g1",
        author: root.author,
        preview: root.text,
        created: root.at,
        created_seq: root.seq,
        reply_count: 1,
        latest: {
          author: reply.author,
          preview: reply.text,
          at: reply.at,
          seq: reply.seq,
        },
        participants: [root.author, reply.author],
        last_activity: reply.at,
        last_activity_seq: reply.seq,
      },
      status: "idle",
    };
    const rootTwo: Message = {
      id: "t2",
      chat: "g1",
      author: { kind: "user", id: "u1" },
      acting: null,
      text: "Other thread",
      at: "2026-01-01T09:02:00.000Z",
      seq: "12",
      run: null,
      runs: [],
      mentions: [],
      all_bots: false,
      file: null,
    };
    const threadTwoSummary: ThreadSummary = {
      thread: {
        id: "t2",
        chat: "g1",
        author: rootTwo.author,
        preview: rootTwo.text,
        created: rootTwo.at,
        created_seq: rootTwo.seq,
        reply_count: 0,
        latest: null,
        participants: [rootTwo.author],
        last_activity: rootTwo.at,
        last_activity_seq: rootTwo.seq,
      },
      status: "idle",
    };
    space.groups = [group];
    space.groupMessages = [root, reply, rootTwo];
    space.groupThreads = [threadSummary, threadTwoSummary];
    space.files = [{ ...appFile, chat: "g1" }];
    space.fileContents = { [appFile.id]: appHtml };

    const view = await openChat();
    flush(() => fireEvent.click(rosterRow(view, "Launch")));
    await waitFor(() => expect(view.getByText("Kickoff notes")).toBeTruthy());
    await drain();

    // Open Thread t1 alongside the Group Stream on a wide viewport.
    const rootOneArticle = element<HTMLElement>(view, 'article[data-message="t1"]');
    flush(() =>
      fireEvent.click(within(rootOneArticle).getByRole("button", { name: /\b1 reply\b/i })),
    );
    const thread = await waitFor(() => element<HTMLElement>(view, "#thread-pane"));
    const frame = (await within(thread).findByTitle(t("chat.card.title"))) as HTMLIFrameElement;
    const spy = spyPosts(frame);
    fromProxy(frame, { neha: "sandbox-ready" });
    await waitFor(() => expect(mountNotice(spy)).toBeTruthy());
    await handshake(frame, spy);

    fromCard(frame, {
      jsonrpc: "2.0",
      id: 91,
      method: "ui/update-model-context",
      params: { content: [{ type: "text", text: "Edited diagram in thread t1." }] },
    });
    await waitFor(() => expect(postsToApp(spy).find((item) => item.id === 91)?.result).toEqual({}));
    expect(appContextFor(appContextKey("g1", "t1"))).toEqual([
      { message: "r1", text: "Edited diagram in thread t1." },
    ]);
    expect(appContextFor("g1")).toEqual([]);

    // Replying inside Thread t1 carries t1's mounted app state.
    const threadInput = thread.querySelector<HTMLTextAreaElement>("textarea");
    const threadComposer = threadInput?.closest("form");
    if (!threadComposer || !threadInput) throw new Error("no Thread composer");
    flush(() => fireEvent.input(threadInput, { target: { value: "Follow-up in thread t1" } }));
    fireEvent.submit(threadComposer);
    await waitFor(() =>
      expect(space.appContextsSent).toEqual([
        {
          chat: "g1",
          entries: [{ message: "r1", text: "Edited diagram in thread t1." }],
        },
      ]),
    );

    // Sending a new top-level Group Thread in the Stream composer must not inherit Thread t1's state.
    const streamInput = Array.from(
      view.container.querySelectorAll<HTMLTextAreaElement>("textarea"),
    ).find((input) => !input.closest("#thread-pane"));
    const streamComposer = streamInput?.closest("form");
    if (!streamComposer || !streamInput) throw new Error("no Group Stream composer");
    flush(() => fireEvent.input(streamInput, { target: { value: "Unrelated new thread" } }));
    fireEvent.submit(streamComposer);
    await waitFor(() =>
      expect(space.sent).toContainEqual({ chat: "g1", text: "Unrelated new thread" }),
    );
    expect(space.appContextsSent).toHaveLength(1);

    // Replying inside sibling Thread t2 never inherits Thread t1's app state.
    const rootTwoArticle = element<HTMLElement>(view, 'article[data-message="t2"]');
    flush(() =>
      fireEvent.click(
        within(rootTwoArticle).getByRole("button", {
          name: t("group.reply.to", { name: space.account.display_name }),
        }),
      ),
    );
    const threadTwo = await waitFor(() => {
      const found = element<HTMLElement>(view, "#thread-pane");
      expect(found.textContent).toContain("Other thread");
      return found;
    });
    const threadTwoInput = threadTwo.querySelector<HTMLTextAreaElement>("textarea");
    const threadTwoComposer = threadTwoInput?.closest("form");
    if (!threadTwoComposer || !threadTwoInput) throw new Error("no sibling Thread composer");
    flush(() => fireEvent.input(threadTwoInput, { target: { value: "Reply in thread t2" } }));
    fireEvent.submit(threadTwoComposer);
    await waitFor(() =>
      expect(space.sent).toContainEqual({
        chat: "g1",
        text: "Reply in thread t2",
        reply_to: "t2",
      }),
    );
    expect(space.appContextsSent).toHaveLength(1);
  });

  it("shows a Message's text, File attachment, and Card together", async () => {
    serveFiles();
    const message = space.showAppCard(appCard, appHtml);
    space.files = [...space.files, notes];
    space.messages = space.messages.map((known) =>
      known === message ? { ...known, file: notes.id } : known,
    );
    const view = await openChat();

    await frameOf(view);
    const article = element<HTMLElement>(view, "article[data-message]");
    expect(within(article).getByText("Here is the result.")).toBeTruthy();
    const download = element<HTMLAnchorElement>(view, 'a[href="/api/files/f1"]');
    expect(download.getAttribute("href")).toBe("/api/files/f1");
    expect(view.getAllByTitle(t("chat.card.title"))).toHaveLength(1);
  });

  it("keeps the open app's frame across an unchanged refresh and replaces it when the Message changes", async () => {
    const view = await openCard();
    const { frame } = await mountedApp(view);

    await refreshRecord();
    expect(view.getByTitle(t("chat.card.title"))).toBe(frame);
    expect(frame.isConnected).toBe(true);

    space.messages = space.messages.map((message) => ({
      ...message,
      text: "The result was updated.",
    }));
    await refreshRecord();
    await waitFor(() =>
      expect(
        within(element<HTMLElement>(view, "article[data-message]")).getByText(
          "The result was updated.",
        ),
      ).toBeTruthy(),
    );

    const replacement = await frameOf(view);
    expect(replacement).not.toBe(frame);
  });

  it("orders rows by the snapshot's order after a live event showed a later message first", async () => {
    serveFiles();
    space.files = [appFile];
    space.fileContents = { [appFile.id]: appHtml };
    const view = await openChat();

    let release: (() => void) | undefined;
    let held = false;
    space.chatDelay = () => {
      if (held) return Promise.resolve();
      held = true;
      return new Promise<void>((resolve) => (release = resolve));
    };
    record(
      "neha.message.added",
      { chat: "h1", message: "mb", text: "Later.", file: null, run: null, card: appCard },
      { kind: "bot", id: "b1" },
    );
    const later: Message = {
      id: "mb",
      chat: "h1",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      text: "Later.",
      at: "2026-01-01T00:00:00.000Z",
      seq: String(space.seq),
      run: null,
      file: null,
      card: appCard,
    };
    await waitFor(() => expect(release).toBeDefined());
    release?.();
    space.chatDelay = null;
    await waitFor(() => expect(view.getByText("Later.")).toBeTruthy());
    const frame = await frameOf(view);
    const article = frame.closest("article[data-message]");

    const earlier: Message = {
      id: "ma",
      chat: "h1",
      author: { kind: "user", id: "u1" },
      acting: null,
      text: "Earlier.",
      at: "2025-12-31T23:00:00.000Z",
      seq: "90",
      run: null,
      file: null,
    };
    space.messages = [earlier, later];
    await refreshRecord();

    await waitFor(() =>
      expect(
        Array.from(view.container.querySelectorAll("article[data-message]")).map((node) =>
          node.getAttribute("data-message"),
        ),
      ).toEqual(["ma", "mb"]),
    );
    expect(view.getByTitle(t("chat.card.title"))).toBe(frame);
    expect(frame.closest("article[data-message]")).toBe(article);
  });

  it("keeps a retired Card's row attached until teardown while preserving sibling frames", async () => {
    serveFiles();
    const retired = space.showAppCard(appCard, appHtml);
    space.showAppCard({ ...appCard, file: "f3" }, appHtml);
    const view = await openChat();
    const frames = (await view.findAllByTitle(t("chat.card.title"))) as HTMLIFrameElement[];
    expect(frames).toHaveLength(2);
    const spies = frames.map((frame) => spyPosts(frame));
    for (const frame of frames) fromProxy(frame, { neha: "sandbox-ready" });
    await waitFor(() => {
      for (const spy of spies) expect(mountNotice(spy)).toBeTruthy();
    });

    await forgetMessage(retired);

    // The retired row stays attached and hidden in place while its sibling stays intact.
    const firstFrame = frames[0];
    const secondFrame = frames[1];
    const firstSpy = spies[0];
    if (!firstFrame || !secondFrame || !firstSpy) throw new Error("expected two frames");
    const retiredRow = firstFrame.closest("article[data-message]")?.parentElement;
    expect(retiredRow?.getAttribute("aria-hidden")).toBe("true");
    expect(firstFrame.isConnected).toBe(true);
    expect(secondFrame.isConnected).toBe(true);
    expect(view.getAllByTitle(t("chat.card.title"))[1]).toBe(secondFrame);

    const teardown = await waitFor(() => {
      const asked = teardownOf(firstSpy);
      if (!asked) throw new Error("expected teardown request");
      return asked;
    });
    fromCard(firstFrame, { jsonrpc: "2.0", id: teardown.id, result: {} });
    await waitFor(() => expect(firstFrame.isConnected).toBe(false));
    const remaining = view.getAllByTitle(t("chat.card.title"));
    expect(remaining).toHaveLength(1);
    expect(remaining[0]).toBe(secondFrame);
  });

  it("keeps the previous Chat's card frame until teardown on switch, and switches immediately without one", async () => {
    serveFiles();
    space.chats = [space.chat, space.otherChat];
    space.showAppCard(appCard, appHtml);
    const view = await openChat();
    const { frame, spy } = await mountedApp(view);
    await handshake(frame, spy);

    vi.useFakeTimers();
    try {
      switchToOtherChat(view);
      await vi.advanceTimersByTimeAsync(0);
      flush();

      const pane = retiringPane(view);
      expect(pane).toBeTruthy();
      expect(pane?.getAttribute("aria-hidden")).toBe("true");
      expect(pane?.contains(frame)).toBe(true);
      expect(frame.isConnected).toBe(true);

      const teardown = teardownOf(spy);
      if (!teardown) throw new Error("expected teardown request");
      expect(teardown.jsonrpc).toBe("2.0");

      await vi.advanceTimersByTimeAsync(25);
      expect(frame.isConnected).toBe(true);
      fromCard(frame, { jsonrpc: "2.0", id: teardown.id, result: {} });
      await vi.advanceTimersByTimeAsync(0);
      flush();
      expect(frame.isConnected).toBe(false);
      expect(retiringPane(view)).toBeNull();
    } finally {
      vi.useRealTimers();
    }

    // Switching away from a Chat with no mounted card retires no pane.
    fireEvent.click(rosterRow(view, "Scout"));
    await waitFor(() => expect(retiringPane(view)).toBeNull());
  });

  it("keeps a leaving Chat's frame when the reader goes back to the list", async () => {
    serveFiles();
    space.showAppCard(appCard, appHtml);
    const view = await openChat();
    const { frame, spy } = await mountedApp(view);
    await handshake(frame, spy);

    fireEvent.click(view.getByRole("button", { name: t("chat.back") }));
    await waitFor(() => expect(retiringPane(view)).toBeTruthy());

    const pane = retiringPane(view);
    expect(pane?.contains(frame)).toBe(true);
    expect(frame.isConnected).toBe(true);
    const teardown = await waitFor(() => {
      const asked = teardownOf(spy);
      if (!asked) throw new Error("expected teardown request");
      return asked;
    });
    fromCard(frame, { jsonrpc: "2.0", id: teardown.id, result: {} });
    await waitFor(() => expect(frame.isConnected).toBe(false));
    expect(retiringPane(view)).toBeNull();
  });

  it("previews a Card-only Message as an app on the roster", async () => {
    space.messages = [messageWith(null, "first preview")];
    const view = await openChat();
    const scoutRow = rosterRow(view, "Scout");
    await waitFor(() => expect(scoutRow.textContent).toContain("first preview"));

    const cardOnly = messageWith({ kind: "app", file: null }, "");
    space.announceCard(cardOnly);
    await waitFor(() => expect(scoutRow.textContent).toContain(t("roster.app")));
  });

  it("merges a live Message and its Card across a stale read, then retires the live copy once read", async () => {
    serveFiles();
    space.files = [appFile];
    space.fileContents = { [appFile.id]: appHtml };
    const view = await openChat();

    let release: (() => void) | undefined;
    let held = false;
    space.chatDelay = () => {
      if (held) return Promise.resolve();
      held = true;
      return new Promise<void>((resolve) => (release = resolve));
    };
    const live = messageWith(appCard, "A card arrived.");
    space.announceCard(live);
    await waitFor(() => expect(release).toBeDefined());
    release?.();
    space.chatDelay = null;

    await waitFor(() =>
      expect(
        within(element<HTMLElement>(view, "article[data-message]")).getByText("A card arrived."),
      ).toBeTruthy(),
    );
    await frameOf(view);
    expect(space.messages.some((message) => message.id === live.id)).toBe(false);
    expect(liveRetained.messages).toBe(1);

    space.messages = [...space.messages, live];
    await refreshRecord();
    expect(liveRetained.messages).toBe(0);
    expect(
      within(element<HTMLElement>(view, "article[data-message]")).getByText("A card arrived."),
    ).toBeTruthy();
  });

  it("keeps no live Message for a Chat the page is not reading", async () => {
    space.chats = [space.chat, space.otherChat];
    const view = await openChat();

    space.announceCard({
      ...messageWith(appCard, "An other-chat card."),
      id: "m9",
      chat: "h2",
      author: { kind: "bot", id: space.otherBot.id },
    });
    await drain();
    expect(liveRetained.messages).toBe(0);

    switchToOtherChat(view);
    await waitFor(() =>
      expect(within(element<HTMLElement>(view, "main")).getByText("Quill")).toBeTruthy(),
    );
    await drain();
    expect(view.container.querySelector("article[data-message]")).toBeNull();
  });

  it("keeps a Card that only a live message event named", async () => {
    serveFiles();
    space.files = [appFile];
    space.fileContents = { [appFile.id]: appHtml };
    const message = messageWith(null, "A card arrived.");
    space.messages = [message];
    const view = await openChat();
    expect(view.container.querySelector("iframe")).toBeNull();

    space.announceCard({ ...message, card: appCard });
    await frameOf(view);
  });
});
