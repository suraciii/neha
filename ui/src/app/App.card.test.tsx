import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { DEFAULT_CARD_CSP, liveRetained, MAX_CARD_BYTES } from "@/pages/chat";
import {
  appContextFor,
  appContextKey,
  clearAppContext,
  setAppContext,
} from "@/pages/chat/model/appContext";
import { hostStyles } from "@/pages/chat/model/hostStyles";
import type { Card, FileSummary, Group, Message, ThreadSummary } from "@/shared/api";
import { ProtocolError } from "@/shared/api";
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

// The URL a Card's proxy frame is loaded from: the Space's route, carrying only
// the Card's first frame-src directive as one encoded query value, or no query
// at all when the Card names no frame source.
function sandboxSrc(frameSrc?: string): string {
  return frameSrc === undefined
    ? "/api/mcp/card/sandbox"
    : `/api/mcp/card/sandbox?csp=${encodeURIComponent(frameSrc)}`;
}

// The Card's outer frame: the Space's sandbox proxy route, never the Card's own
// document.
async function frameOf(view: View): Promise<HTMLIFrameElement> {
  await waitFor(() => expect(view.container.querySelector("iframe.app-card__frame")).toBeTruthy());
  return element<HTMLIFrameElement>(view, "iframe.app-card__frame");
}

// One message the proxy frame posts to its host. The frame is sandboxed, so its
// origin serializes to "null"; the source window is the identity the host
// checks.
function fromProxySource(source: MessageEventSource | null, message: unknown) {
  window.dispatchEvent(
    new MessageEvent("message", {
      data: message,
      origin: window.location.origin,
      source,
    }),
  );
}

function fromProxy(frame: HTMLIFrameElement, message: unknown) {
  fromProxySource(frame.contentWindow as MessageEventSource, message);
}

// One JSON-RPC message the Card sent, as the proxy relays it to the host.
function fromCard(frame: HTMLIFrameElement, payload: unknown) {
  fromProxy(frame, { neha: "sandbox-message", payload });
}

// The spy that records what the host sent into the proxy frame.
function spyPosts(frame: HTMLIFrameElement) {
  return vi.spyOn(frame.contentWindow!, "postMessage");
}

type PostSpy = ReturnType<typeof spyPosts>;

// What a spy recorded, in order.
function postsOf(spy: PostSpy) {
  return spy.mock.calls.map(([message]) => message as Record<string, any>);
}

// The JSON-RPC messages the host relayed to the Card.
function postsToApp(spy: PostSpy) {
  return postsOf(spy)
    .filter((message) => message.neha === "sandbox-post")
    .map((message) => message.payload as Record<string, any>);
}

// The one mount notice the host sent the proxy, when it sent it.
function mountNotice(spy: PostSpy) {
  return postsOf(spy).find((message) => message.neha === "mount");
}

// The Card's frame after the proxy said ready and the host handed it the
// document.
async function mountedApp(view: View): Promise<{
  frame: HTMLIFrameElement;
  proxy: MessageEventSource;
  spy: PostSpy;
}> {
  const frame = await frameOf(view);
  const proxy = frame.contentWindow as MessageEventSource;
  const spy = spyPosts(frame);
  fromProxy(frame, { neha: "sandbox-ready" });
  await waitFor(() => expect(mountNotice(spy)).toBeTruthy());
  return { frame, proxy, spy };
}

// Answers the Card's initialize request and its initialized notification, so
// the app is fully mounted and may receive tool data.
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

// How many refresh Files a test's helper has added, so each event names a File
// the record did not hold before.
let refreshedFiles = 0;

// Makes the record add a File to the open Chat, so the page re-reads it. The
// event is a valid `neha.file.added` for a File the fake Space holds, and the
// File carries no Message: it shows nowhere, so the row under test keeps its
// place rather than gaining a neighbour. Resolves once the refresh's reads
// answered.
async function refreshRecord(keepFake = false) {
  const count = (name: string) => space.asked.filter((asked) => asked === name).length;
  const before = { messages: count("chat_read"), files: count("file_list") };
  // A File the Space records for this Chat. The page re-reads the Chat on any
  // record event about it, so this is the refresh a real File addition starts.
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

// Opens the Chat with one app Card already in its record and names the Message
// that carries it, so a test can retire that Message from the record.
async function openCardMessage(): Promise<{ view: View; message: Message }> {
  serveFiles();
  const message = space.showAppCard(appCard, appHtml);
  const view = await openChat();
  return { view, message };
}

// Makes the Chat answer without one of its Messages, as a re-read after the
// record removed it does.
async function forgetMessage(message: Message, keepFake = false) {
  space.messages = space.messages.filter((known) => known.id !== message.id);
  await refreshRecord(keepFake);
}

// The one teardown request the host sent a Card, and every one it sent.
function teardownOf(spy: PostSpy) {
  return postsToApp(spy).find((message) => message.method === "ui/resource-teardown");
}

function teardownsTo(spy: PostSpy) {
  return postsToApp(spy).filter((message) => message.method === "ui/resource-teardown");
}

// Opens the roster's second Chat, the way a reader switches Chats.
function switchToOtherChat(view: View) {
  fireEvent.click(element(view, ".roster__item:nth-of-type(2) .roster__row"));
}

// The title of the Chat on screen: the pane that is not leaving.
function shownChatTitle(view: View): string {
  return element(view, ".chat-pane:not(.chat-pane--retiring) .chat__name-text").textContent ?? "";
}

describe("App with an app Card", () => {
  it("mounts the card's raw HTML in the sandbox proxy frame with its policy", async () => {
    const view = await openCard();
    const { frame, spy } = await mountedApp(view);

    // The frame is the Space's proxy route, not the Card's document, and it
    // shares no origin with the Space: scripts run, and nothing else. The
    // default policy names no frame-src, so the route carries no query and the
    // proxy blocks every navigation of the app's frame.
    expect(frame.getAttribute("src")).toBe(sandboxSrc());
    expect(frame.hasAttribute("srcdoc")).toBe(false);
    expect(frame.getAttribute("sandbox")).toBe("allow-scripts");
    expect(frame.getAttribute("referrerpolicy")).toBe("no-referrer");
    expect(frame.getAttribute("title")).toBe(t("chat.card.title"));
    expect(frame.style.height).toBe("320px");

    // The proxy is handed the Card's exact bytes, unparsed, and the policy the
    // proxy puts in front of them itself. The mount carries no token: the relay
    // is bound to the document by a channel that document owns.
    const mount = mountNotice(spy);
    expect(mount).toEqual({ neha: "mount", html: appHtml, csp: DEFAULT_CARD_CSP });
    // The client never builds the document: the policy is a separate field.
    expect(mount?.html).not.toContain("Content-Security-Policy");
    expect(element(view, ".chat__stream").querySelector("img")).toBeNull();

    // The Message's own text still reads.
    expect(view.container.querySelector(".chat__text")?.textContent).toBe("Here is the result.");
  });

  it("carries each card's own policy in the proxy's query", async () => {
    serveFiles();
    // A long policy: the proxy's query carries only its first frame-src
    // directive instead of the whole policy.
    const framed = `default-src 'none'; frame-src https://embed.example.com; img-src ${Array.from(
      { length: 100 },
      (_, index) => `https://cdn${index}.example.com`,
    ).join(" ")}`;
    space.showAppCard(appCard, appHtml);
    space.showAppCard(
      { ...appCard, file: "f3", csp: framed },
      "<!doctype html><html><body><p>Second card.</p></body></html>",
    );
    const view = await openChat();
    await waitFor(() =>
      expect(view.container.querySelectorAll("iframe.app-card__frame")).toHaveLength(2),
    );
    const frames = Array.from(
      view.container.querySelectorAll<HTMLIFrameElement>("iframe.app-card__frame"),
    );
    const spies = frames.map((frame) => spyPosts(frame));
    for (const frame of frames) fromProxy(frame, { neha: "sandbox-ready" });
    await waitFor(() => {
      for (const spy of spies) expect(mountNotice(spy)).toBeTruthy();
    });

    // Every proxy frame loads with the frame rule its own Card carries: none
    // when the default policy names no frame-src, and the declared frame-src
    // when it does. The mount message still carries each Card's whole policy.
    expect(frames[0]?.getAttribute("src")).toBe(sandboxSrc());
    expect(frames[1]?.getAttribute("src")).toBe(sandboxSrc("frame-src https://embed.example.com"));
    expect(frames[1]?.getAttribute("src")?.length).toBeLessThan(100);
    expect(frames[1]?.getAttribute("src")).not.toContain("img-src");
    expect(mountNotice(spies[0]!)?.csp).toBe(DEFAULT_CARD_CSP);
    expect(mountNotice(spies[1]!)?.csp).toBe(framed);
    const query = new URL(frames[1]!.getAttribute("src")!, "http://space.test").searchParams;
    expect(query.get("csp")).toBe("frame-src https://embed.example.com");
  });

  it("relays only the proxy's envelope, never a document's own wrapping", async () => {
    const view = await openCard();
    const { frame, proxy, spy } = await mountedApp(view);

    // The host reads only the proxy's protocol: the app's own wrapping is not a
    // relay, and a raw JSON-RPC frame from the proxy's window is not a relayed
    // Card message either.
    fromProxySource(proxy, {
      __neha: "not-a-relay",
      data: { jsonrpc: "2.0", id: 9, method: "ui/initialize", params: {} },
    });
    fromProxySource(proxy, { jsonrpc: "2.0", id: 6, method: "ui/initialize", params: {} });
    // A malformed relayed payload is dropped without an answer.
    fromCard(frame, "{not json");
    await drain();
    expect(postsToApp(spy)).toEqual([]);

    // The proxy's own envelope still round-trips both ways: the app speaks to
    // the host as a message, and the host answers as a post.
    fromCard(frame, { jsonrpc: "2.0", id: 10, method: "ui/initialize", params: {} });
    await waitFor(() => expect(postsToApp(spy).some((message) => message.id === 10)).toBe(true));
  });

  it("answers initialize, then hands data only after the view's initialized", async () => {
    const view = await openCard();
    const { frame, spy } = await mountedApp(view);

    fromCard(frame, {
      jsonrpc: "2.0",
      id: 1,
      method: "ui/initialize",
      params: { protocolVersion: "2026-01-26", appInfo: { name: "Test card" } },
    });
    await waitFor(() => expect(postsToApp(spy).some((message) => message.id === 1)).toBe(true));

    // Only the initialize answer goes out. It names the host, advertises the
    // capabilities this host implements, and offers no server tools/resources.
    const answered = postsToApp(spy);
    expect(answered.map((message) => message.method ?? "answer")).toEqual(["answer"]);
    const init = answered.find((message) => message.id === 1);
    expect(init?.result).toMatchObject({
      protocolVersion: "2026-01-26",
      hostInfo: { name: "Neha", version: "1" },
      hostCapabilities: { message: { text: {} }, openLinks: {} },
      hostContext: { theme: "light", locale: "en" },
    });
    expect(typeof init?.result.hostInfo.version).toBe("string");
    expect(init?.result.hostCapabilities).not.toHaveProperty("serverTools");
    expect(init?.result.hostCapabilities).not.toHaveProperty("serverResources");
    expect(init?.result.hostContext.containerDimensions.height).toBe(320);

    // The view's own initialized notification opens the handshake; the host
    // never sends one, and only now does the tool's call and its answer arrive.
    fromCard(frame, { jsonrpc: "2.0", method: "ui/notifications/initialized", params: {} });
    await waitFor(() =>
      expect(
        postsToApp(spy).some((message) => message.method === "ui/notifications/tool-input"),
      ).toBe(true),
    );

    const posted = postsToApp(spy);
    expect(posted.map((message) => message.method ?? "answer")).toEqual([
      "answer",
      "ui/notifications/tool-input",
      "ui/notifications/tool-result",
    ]);
    expect(posted.some((message) => message.method === "ui/notifications/initialized")).toBe(false);
    expect(posted[1]?.params).toEqual({ arguments: { query: "hello" } });
    expect(posted[2]?.params).toEqual({
      content: [{ type: "text", text: JSON.stringify({ answer: 42 }) }],
      structuredContent: { answer: 42 },
    });
  });

  it("accepts nothing from the Card's own window or any other window", async () => {
    const view = await openCard();
    const { frame, proxy, spy } = await mountedApp(view);

    // A window that is not the proxy cannot speak for the Card, even with the
    // proxy's own protocol.
    fromProxySource(window, {
      neha: "sandbox-message",
      payload: { jsonrpc: "2.0", id: 5, method: "ui/initialize", params: {} },
    });
    // The host reads only the proxy's protocol: a raw JSON-RPC frame from the
    // proxy's window is not a relayed Card message.
    fromProxySource(proxy, { jsonrpc: "2.0", id: 6, method: "ui/initialize", params: {} });
    // A malformed relayed payload is dropped without an answer.
    fromCard(frame, "{not json");
    await drain();
    expect(postsToApp(spy)).toEqual([]);

    // The real relay still works, so the test's silence is the source check.
    fromCard(frame, { jsonrpc: "2.0", id: 7, method: "ui/initialize", params: {} });
    await waitFor(() => expect(postsToApp(spy).some((message) => message.id === 7)).toBe(true));
  });

  it("relays a Card's message only once the proxy mounted the document", async () => {
    const view = await openCard();
    const frame = await frameOf(view);
    const spy = spyPosts(frame);

    // The proxy relayed a message before the host handed it a document: no app
    // is mounted, so no initialize can be answered, and nothing is kept from
    // it for the app that mounts later.
    fromCard(frame, { jsonrpc: "2.0", id: 1, method: "ui/initialize", params: {} });
    await drain();
    expect(postsToApp(spy)).toEqual([]);

    fromProxy(frame, { neha: "sandbox-ready" });
    await waitFor(() => expect(mountNotice(spy)).toBeTruthy());
    fromCard(frame, { jsonrpc: "2.0", method: "ui/notifications/initialized", params: {} });
    await drain();
    expect(postsToApp(spy)).toEqual([]);

    // The mounted app's own handshake still works: data only after its
    // initialize was answered and the view said it is initialized.
    await handshake(frame, spy);
    expect(postsToApp(spy).map((message) => message.method ?? "answer")).toEqual([
      "answer",
      "ui/notifications/tool-input",
      "ui/notifications/tool-result",
    ]);
  });

  it("sends the proxy plain JSON, which a real postMessage can clone", async () => {
    const view = await openCard();
    const { frame, spy } = await mountedApp(view);
    await handshake(frame, spy);

    // Every control message and relayed payload is plain JSON: no proxy or
    // getter from the host's store is left in it, and it structured-clones the
    // way a real window boundary requires.
    const sent = spy.mock.calls.map(([message]) => message);
    expect(sent.length).toBeGreaterThanOrEqual(4);
    for (const payload of sent) {
      expect(() => structuredClone(payload)).not.toThrow();
      expect(structuredClone(payload)).toEqual(payload);
    }
    const init = postsToApp(spy)[0];
    expect(init?.jsonrpc).toBe("2.0");
    expect(init?.result.hostInfo).toEqual({ name: "Neha", version: "1" });
  });

  it("hands the app the tool result the Space recorded", async () => {
    const recorded = {
      content: [{ type: "text", text: "the answer" }],
      structuredContent: { answer: 42 },
    };
    const view = await openCard({ ...appCard, result: recorded });
    const { frame, spy } = await mountedApp(view);
    await handshake(frame, spy);

    const result = postsToApp(spy).find(
      (message) => message.method === "ui/notifications/tool-result",
    );
    expect(result?.params).toEqual(recorded);
  });

  it("mounts with the policy the card names", async () => {
    const csp = "default-src 'none'; connect-src https://api.example.com";
    const view = await openCard({ ...appCard, csp });
    const { frame, spy } = await mountedApp(view);
    expect(mountNotice(spy)?.csp).toBe(csp);
    // The policy names no frame-src, so the proxy route carries no query; the
    // mount message still carries the whole policy.
    expect(frame.getAttribute("src")).toBe(sandboxSrc());
  });

  it("passes the clipboard permission to both the frame and the proxy's mount", async () => {
    const view = await openCard({ ...appCard, permissions: ["clipboard-write"] });
    const { frame, spy } = await mountedApp(view);

    // The outer frame carries the permission the resource declared, and the
    // proxy mirrors it onto the inner frame it mounts; the app never gets a
    // permission its resource did not name.
    expect(frame.getAttribute("allow")).toBe("clipboard-write");
    expect(mountNotice(spy)?.clipboardWrite).toBe(true);
  });

  it("mounts without the clipboard permission when the card declared none", async () => {
    const view = await openCard();
    const { frame, spy } = await mountedApp(view);
    expect(frame.hasAttribute("allow")).toBe(false);
    expect(mountNotice(spy)).not.toHaveProperty("clipboardWrite");
  });

  it("refuses a File larger than a Card may be without reading it", async () => {
    const fetchSpy = serveFiles();
    space.showAppCard(appCard, appHtml);
    space.files = space.files.map((file) =>
      file.id === appCard.file ? { ...file, size: MAX_CARD_BYTES + 1 } : file,
    );
    const view = await openChat();

    const state = await waitFor(() => element<HTMLElement>(view, ".app-card__state"));
    expect(state.textContent).toBe(t("chat.card.failed"));
    expect(fetchSpy).not.toHaveBeenCalled();
    expect(view.container.querySelector("iframe")).toBeNull();
  });

  it("grows the frame on a relayed size-changed, within bounds", async () => {
    const view = await openCard();
    const { frame } = await mountedApp(view);
    expect(frame.style.height).toBe("320px");

    fromCard(frame, {
      jsonrpc: "2.0",
      method: "ui/notifications/size-changed",
      params: { width: 480, height: 512 },
    });
    await waitFor(() => expect(frame.style.height).toBe("512px"));

    fromCard(frame, {
      jsonrpc: "2.0",
      method: "ui/notifications/size-changed",
      params: { width: 480, height: 4000 },
    });
    await waitFor(() => expect(frame.style.height).toBe("800px"));

    fromCard(frame, {
      jsonrpc: "2.0",
      method: "ui/notifications/size-changed",
      params: { width: 480, height: 10 },
    });
    await waitFor(() => expect(frame.style.height).toBe("120px"));
  });

  it("relays a card's user message into the Chat", async () => {
    const view = await openCard();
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
  });

  it("relays a card's message while the Chat works, so it queues behind the Run", async () => {
    serveFiles();
    space.showAppCard(appCard, appHtml);
    // The Space reports the Chat working. The composer stays live, so the
    // card's Message takes the same boundary a typed Message takes.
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

  it("tells the app the reader's theme and language while it is open", async () => {
    const view = await openCard();
    const { frame, spy } = await mountedApp(view);
    await handshake(frame, spy);

    // The Card starts on the client's theme, which this browser draws light.
    const init = postsToApp(spy).find((message) => message.id === 1);
    expect(init?.result.hostContext).toMatchObject({ theme: "light", locale: "en" });

    // The reader switches the interface language while the app is open: the
    // Card hears the new host context instead of staying on the old language.
    flush(() => setLocale("zh-CN"));
    await waitFor(() =>
      expect(
        postsToApp(spy).find(
          (message) => message.method === "ui/notifications/host-context-changed",
        ),
      ).toBeTruthy(),
    );

    const changed = postsToApp(spy).find(
      (message) => message.method === "ui/notifications/host-context-changed",
    );
    expect(changed?.jsonrpc).toBe("2.0");
    expect(changed?.params).toMatchObject({
      theme: "light",
      locale: "zh",
      displayMode: "inline",
      availableDisplayModes: ["inline", "fullscreen"],
    });
    expect(changed?.params.containerDimensions).toEqual({ width: 0, height: 320 });

    // The reader switches to Dark while the app is open, so the app is told the
    // theme it must paint with too.
    flush(() => setTheme("dark"));
    await waitFor(() =>
      expect(
        postsToApp(spy)
          .filter((message) => message.method === "ui/notifications/host-context-changed")
          .some((message) => message.params.theme === "dark"),
      ).toBe(true),
    );
    const themed = postsToApp(spy).filter(
      (message) => message.method === "ui/notifications/host-context-changed",
    );
    expect(themed.at(-1)?.params).toMatchObject({ theme: "dark", locale: "zh" });
  });

  it("opens a safe link and refuses every other scheme", async () => {
    const view = await openCard();
    const { frame, spy } = await mountedApp(view);
    await handshake(frame, spy);
    const open = vi.spyOn(window, "open").mockImplementation(() => null);

    fromCard(frame, {
      jsonrpc: "2.0",
      id: 11,
      method: "ui/open-link",
      params: { url: "javascript:alert(1)" },
    });
    await waitFor(() =>
      expect(postsToApp(spy).find((message) => message.id === 11)?.error.code).toBe(-32602),
    );
    expect(open).not.toHaveBeenCalled();

    for (const url of ["data:text/html,hi", "file:///etc/passwd", "http://example.com/a"]) {
      fromCard(frame, { jsonrpc: "2.0", id: 12, method: "ui/open-link", params: { url } });
    }
    await drain();
    expect(open).not.toHaveBeenCalled();

    fromCard(frame, {
      jsonrpc: "2.0",
      id: 13,
      method: "ui/open-link",
      params: { url: "https://example.com/report?q=1" },
    });
    await waitFor(() =>
      expect(postsToApp(spy).some((message) => message.id === 13 && "result" in message)).toBe(
        true,
      ),
    );
    expect(open).toHaveBeenCalledWith("https://example.com/report?q=1", "_blank", "noopener");

    fromCard(frame, {
      jsonrpc: "2.0",
      id: 14,
      method: "ui/open-link",
      params: { url: "http://127.0.0.1:7337/healthz" },
    });
    await waitFor(() =>
      expect(open).toHaveBeenCalledWith("http://127.0.0.1:7337/healthz", "_blank", "noopener"),
    );
  });

  it("refuses a tool call because the host offers no tools", async () => {
    const view = await openCard();
    const { frame, spy } = await mountedApp(view);
    await handshake(frame, spy);

    fromCard(frame, {
      jsonrpc: "2.0",
      id: 21,
      method: "tools/call",
      params: { name: "anything", arguments: {} },
    });
    await waitFor(() =>
      expect(postsToApp(spy).find((message) => message.id === 21)?.error.code).toBe(-32601),
    );
  });

  it("advertises the card's server tools and resources when the card names it", async () => {
    const { view } = await openServerCard();
    const { frame, spy } = await mountedApp(view);
    fromCard(frame, { jsonrpc: "2.0", id: 1, method: "ui/initialize", params: {} });
    await waitFor(() => expect(postsToApp(spy).some((message) => message.id === 1)).toBe(true));

    // The Card may call the server that made it and read that server's
    // resources; the host context also names the two display modes.
    const init = postsToApp(spy).find((message) => message.id === 1);
    expect(init?.result.hostCapabilities).toEqual({
      message: { text: {} },
      openLinks: {},
      serverTools: {},
      serverResources: {},
      updateModelContext: { text: {}, structuredContent: {} },
    });
    expect(init?.result.hostContext).toMatchObject({
      displayMode: "inline",
      availableDisplayModes: ["inline", "fullscreen"],
    });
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
    // The state is added by the next send, not by the notification.
    expect(appContextFor(space.chat.id)).toEqual([
      { message: message.id, text: "Edited the architecture diagram." },
    ]);
    expect(space.sent).toHaveLength(0);
    expect(view.container.querySelector(".chat-row")?.textContent).not.toContain(
      "Edited the architecture diagram.",
    );

    flush(() =>
      fireEvent.input(element<HTMLTextAreaElement>(view, "textarea"), {
        target: { value: "What changed?" },
      }),
    );
    fireEvent.submit(element(view, "form.composer"));
    await waitFor(() =>
      expect(space.appContextsSent).toContainEqual({
        chat: space.chat.id,
        entries: [{ message: message.id, text: "Edited the architecture diagram." }],
      }),
    );
  });

  it("refuses model context from a historical Card without a server", async () => {
    const view = await openCard();
    const { frame, spy } = await mountedApp(view);
    await handshake(frame, spy);

    fromCard(frame, {
      jsonrpc: "2.0",
      id: 10,
      method: "ui/update-model-context",
      params: { content: [{ type: "text", text: "ignored" }] },
    });
    await waitFor(() =>
      expect(postsToApp(spy).find((item) => item.id === 10)?.error?.code).toBe(-32601),
    );
  });

  it("clears the kept model context when the app sends an empty update", async () => {
    const { view, message } = await openServerCard();
    const { frame, spy } = await mountedApp(view);
    await handshake(frame, spy);
    const update = (id: number, content: Array<Record<string, unknown>>) =>
      fromCard(frame, {
        jsonrpc: "2.0",
        id,
        method: "ui/update-model-context",
        params: { content },
      });

    update(11, [{ type: "text", text: "first state" }]);
    await waitFor(() => expect(postsToApp(spy).find((item) => item.id === 11)?.result).toEqual({}));
    expect(appContextFor(space.chat.id)).toEqual([{ message: message.id, text: "first state" }]);

    // The request replaces the previous state; an empty one clears it.
    update(12, []);
    await waitFor(() => expect(postsToApp(spy).find((item) => item.id === 12)?.result).toEqual({}));
    expect(appContextFor(space.chat.id)).toEqual([]);
  });

  it("drops the kept model context when the card's document navigates", async () => {
    const { view, message } = await openServerCard();
    const { frame, spy } = await mountedApp(view);
    await handshake(frame, spy);
    fromCard(frame, {
      jsonrpc: "2.0",
      id: 13,
      method: "ui/update-model-context",
      params: { content: [{ type: "text", text: "state to discard" }] },
    });
    await waitFor(() => expect(postsToApp(spy).find((item) => item.id === 13)?.result).toEqual({}));
    expect(appContextFor(space.chat.id)).toEqual([
      { message: message.id, text: "state to discard" },
    ]);

    fromProxy(frame, { neha: "sandbox-navigation" });
    expect(appContextFor(space.chat.id)).toEqual([]);
  });

  it("relays a card's tool call to its server and answers with the result", async () => {
    const { view, message } = await openServerCard();
    const { frame, spy } = await mountedApp(view);
    await handshake(frame, spy);
    const result = {
      content: [{ type: "text", text: "the notes" }],
      structuredContent: { notes: 3 },
    };
    space.mcpAppCallReply = { status: "ok", result };

    fromCard(frame, {
      jsonrpc: "2.0",
      id: 21,
      method: "tools/call",
      params: { name: "list_notes", arguments: { query: "all" } },
    });
    await waitFor(() =>
      expect(postsToApp(spy).find((item) => item.id === 21 && "result" in item)).toBeTruthy(),
    );

    // The call names the Message, the tool, and its arguments; the server and
    // the credential stay on the Space's side.
    expect(postsToApp(spy).find((item) => item.id === 21)?.result).toEqual(result);
    expect(space.mcpAppCalls).toEqual([
      { message: message.id, tool: "list_notes", arguments: { query: "all" } },
    ]);
    expect(space.timeouts.mcp_app_call).toBe(90_000);
  });

  it("asks inside the card before a destructive tool runs, then sends it confirmed", async () => {
    const { view, message } = await openServerCard();
    const { frame, spy } = await mountedApp(view);
    await handshake(frame, spy);
    space.mcpAppCallReply = {
      status: "confirmation_required",
      // The label names the tool; the App's own request name stays the
      // identifier the confirmed call submits.
      tool: "Delete notes",
      description: "Deletes every note.",
    };

    fromCard(frame, {
      jsonrpc: "2.0",
      id: 31,
      method: "tools/call",
      params: { name: "delete_notes", arguments: { all: true } },
    });
    const row = await waitFor(() => element<HTMLElement>(view, ".app-card__confirm"));
    expect(row.textContent).toContain("Delete notes");
    expect(row.textContent).toContain("Deletes every note.");
    expect(row.textContent).toContain(t("chat.card.confirm.hint"));
    expect(row.querySelector("button.btn--quiet")?.textContent).toBe(t("chat.card.confirm.cancel"));
    expect(row.querySelector("button.btn--danger")?.textContent?.trim()).toBe(
      t("chat.card.confirm.confirm"),
    );
    // Nothing ran: the Space only asked the reader first.
    expect(space.mcpAppCalls).toHaveLength(1);
    expect(postsToApp(spy).some((item) => item.id === 31)).toBe(false);

    space.mcpAppCallReply = {
      status: "ok",
      result: { content: [{ type: "text", text: "deleted" }] },
    };
    fireEvent.click(element<HTMLButtonElement>(view, ".app-card__confirm .btn--danger"));
    await waitFor(() => expect(space.mcpAppCalls).toHaveLength(2));

    // The confirmed call repeats the reader's answer, and the held request is
    // answered with the tool's result.
    expect(space.mcpAppCalls[1]).toEqual({
      message: message.id,
      tool: "delete_notes",
      arguments: { all: true },
      confirmed: true,
    });
    await waitFor(() =>
      expect(postsToApp(spy).find((item) => item.id === 31 && "result" in item)?.result).toEqual({
        content: [{ type: "text", text: "deleted" }],
      }),
    );
    await waitFor(() => expect(view.container.querySelector(".app-card__confirm")).toBeNull());
  });

  it("declines a destructive call and tells the app the reader did not confirm", async () => {
    const { view } = await openServerCard();
    const { frame, spy } = await mountedApp(view);
    await handshake(frame, spy);
    space.mcpAppCallReply = {
      status: "confirmation_required",
      tool: "delete_notes",
      description: "Deletes every note.",
    };

    fromCard(frame, {
      jsonrpc: "2.0",
      id: 32,
      method: "tools/call",
      params: { name: "delete_notes", arguments: {} },
    });
    await waitFor(() => expect(element(view, ".app-card__confirm")).toBeTruthy());
    fireEvent.click(element<HTMLButtonElement>(view, ".app-card__confirm .btn--quiet"));

    await waitFor(() =>
      expect(postsToApp(spy).find((item) => item.id === 32)?.error?.code).toBe(-32603),
    );
    expect(space.mcpAppCalls).toHaveLength(1);
    await waitFor(() => expect(view.container.querySelector(".app-card__confirm")).toBeNull());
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
    const hint = await waitFor(() => element<HTMLElement>(view, ".app-card__auth"));
    expect(hint.textContent).toContain(t("chat.card.authRequired"));
    await waitFor(() =>
      expect(postsToApp(spy).find((item) => item.id === 41)?.error?.code).toBe(-32603),
    );

    // The control lands on Added, where the server's connection is managed.
    fireEvent.click(element(view, ".app-card__auth-action"));
    await waitFor(() => expect(element(view, ".library__head h1").textContent).toBe("Plugins"));
    expect(view.baseElement.querySelector('[data-plugins-tab="added"]')).toBeTruthy();
  });

  it("reads a ui resource through the card's server and answers with its text", async () => {
    const { view, message } = await openServerCard();
    const { frame, spy } = await mountedApp(view);
    await handshake(frame, spy);
    const resource = {
      contents: [{ uri: "ui://notes/1", mimeType: "text/html", text: "<p>notes</p>" }],
    };
    space.mcpAppResourceReply = { status: "ok", result: resource };

    fromCard(frame, {
      jsonrpc: "2.0",
      id: 51,
      method: "resources/read",
      params: { uri: "ui://notes/1" },
    });
    await waitFor(() =>
      expect(postsToApp(spy).find((item) => item.id === 51 && "result" in item)).toBeTruthy(),
    );

    expect(postsToApp(spy).find((item) => item.id === 51)?.result).toEqual(resource);
    expect(space.mcpAppResources).toEqual([{ message: message.id, uri: "ui://notes/1" }]);
    expect(space.timeouts.mcp_app_resource).toBe(90_000);
  });

  it("answers a failed resource read without echoing the Space's error", async () => {
    const { view } = await openServerCard();
    const { frame, spy } = await mountedApp(view);
    await handshake(frame, spy);
    space.refuse.mcp_app_resource = new ProtocolError(
      "unavailable",
      "the MCP server did not answer",
    );

    fromCard(frame, {
      jsonrpc: "2.0",
      id: 52,
      method: "resources/read",
      params: { uri: "ui://notes/1" },
    });
    const answer = await waitFor(() => {
      const found = postsToApp(spy).find((item) => item.id === 52);
      expect(found?.error?.code).toBe(-32603);
      if (!found) throw new Error("no answer to the resource read");
      return found;
    });
    expect(answer.error.message).toBe("the resource could not be read");
  });

  it("shows the sign-in hint when a resource read needs the reader's account", async () => {
    const { view } = await openServerCard();
    const { frame, spy } = await mountedApp(view);
    await handshake(frame, spy);
    space.mcpAppResourceReply = { status: "auth_required", server: "s1" };

    fromCard(frame, {
      jsonrpc: "2.0",
      id: 53,
      method: "resources/read",
      params: { uri: "ui://notes/1" },
    });

    // A resource-only App reaches the same recovery as a tool call: one quiet
    // line with the way to Plugins, and a refused read for the App.
    const hint = await waitFor(() => element<HTMLElement>(view, ".app-card__auth"));
    expect(hint.textContent).toContain(t("chat.card.authRequired"));
    await waitFor(() =>
      expect(postsToApp(spy).find((item) => item.id === 53)?.error?.code).toBe(-32603),
    );
  });

  it("drops a relayed answer that arrives after its document navigated", async () => {
    const { view } = await openServerCard();
    const { frame, spy } = await mountedApp(view);
    await handshake(frame, spy);
    let release!: () => void;
    space.holds.mcp_app_call = [
      new Promise<void>((resolve) => {
        release = resolve;
      }),
    ];
    space.mcpAppCallReply = {
      status: "confirmation_required",
      tool: "delete_notes",
      description: "Deletes every note.",
    };

    fromCard(frame, {
      jsonrpc: "2.0",
      id: 72,
      method: "tools/call",
      params: { name: "delete_notes", arguments: {} },
    });
    // The fake holds the command until the test releases it; an empty hold
    // queue means the page has reached the relayed call.
    await waitFor(() => expect(space.holds.mcp_app_call).toHaveLength(0));

    // The App navigated away while the Space was still deciding. Its answer
    // belongs to the document that is gone: it must neither revive a
    // confirmation row nor answer into the replacement.
    fromProxy(frame, { neha: "sandbox-navigation" });
    release();
    await new Promise((resolve) => setTimeout(resolve, 0));

    expect(view.container.querySelector(".app-card__confirm")).toBeNull();
    expect(postsToApp(spy).some((item) => item.id === 72)).toBe(false);
  });

  it("moves the same frame fullscreen and back when the app asks", async () => {
    const view = await openCard();
    const { frame, spy } = await mountedApp(view);
    await handshake(frame, spy);

    fromCard(frame, {
      jsonrpc: "2.0",
      id: 61,
      method: "ui/request-display-mode",
      params: { mode: "fullscreen" },
    });
    await waitFor(() => expect(view.container.querySelector(".app-card--fullscreen")).toBeTruthy());

    // The host answers the mode it took and tells the app its whole context.
    expect(postsToApp(spy).find((item) => item.id === 61)?.result).toEqual({ mode: "fullscreen" });
    const changed = await waitFor(() => {
      const found = postsToApp(spy)
        .filter((item) => item.method === "ui/notifications/host-context-changed")
        .at(-1);
      expect(found?.params?.displayMode).toBe("fullscreen");
      if (!found) throw new Error("no host context notification");
      return found;
    });
    expect(changed.params.availableDisplayModes).toEqual(["inline", "fullscreen"]);
    expect(changed.params.containerDimensions.width).toEqual(0);
    // The fullscreen room is the frame's measured height, not the 320 the
    // inline Card asked for; jsdom lays out no box, so the measurement is zero.
    expect(changed.params.containerDimensions.height).toEqual(0);

    // The switch moved no node: the very same frame element, with the app's
    // document still running in it, now fills the viewport.
    expect(view.container.querySelector("iframe.app-card__frame")).toBe(frame);
    expect(frame.isConnected).toBe(true);
    expect(frame.style.height).toBe("");

    // The quiet exit control returns it to the Message without a remount.
    fireEvent.click(element(view, ".app-card__exit"));
    await waitFor(() => expect(view.container.querySelector(".app-card--fullscreen")).toBeNull());
    expect(view.container.querySelector("iframe.app-card__frame")).toBe(frame);
    expect(frame.style.height).toBe("320px");
    await waitFor(() =>
      expect(
        postsToApp(spy)
          .filter((item) => item.method === "ui/notifications/host-context-changed")
          .at(-1)?.params?.displayMode,
      ).toBe("inline"),
    );

    // Escape is the same surface control; the frame stays the one it was.
    fromCard(frame, {
      jsonrpc: "2.0",
      id: 62,
      method: "ui/request-display-mode",
      params: { mode: "fullscreen" },
    });
    await waitFor(() => expect(view.container.querySelector(".app-card--fullscreen")).toBeTruthy());
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(view.container.querySelector(".app-card--fullscreen")).toBeNull());
    expect(view.container.querySelector("iframe.app-card__frame")).toBe(frame);
  });

  it("returns from fullscreen when Escape reaches the host through the relay", async () => {
    const view = await openCard();
    const { frame, spy } = await mountedApp(view);
    await handshake(frame, spy);
    fromCard(frame, {
      jsonrpc: "2.0",
      id: 63,
      method: "ui/request-display-mode",
      params: { mode: "fullscreen" },
    });
    await waitFor(() => expect(view.container.querySelector(".app-card--fullscreen")).toBeTruthy());

    // The app's own document held the keyboard; the proxy relayed the key.
    fromProxy(frame, { neha: "sandbox-escape" });
    await waitFor(() => expect(view.container.querySelector(".app-card--fullscreen")).toBeNull());
    expect(view.container.querySelector("iframe.app-card__frame")).toBe(frame);
  });

  it("shows a placeholder for a kind it does not know and keeps the text", async () => {
    space.messages = [messageWith({ kind: "chart", file: null }, "A chart arrived.")];
    const view = await openChat();

    const row = await waitFor(() => element<HTMLElement>(view, ".card-placeholder"));
    expect(row.textContent).toContain(t("chat.card.placeholder"));
    expect(row.textContent).toContain("chart");
    expect(view.container.querySelector("iframe")).toBeNull();
    expect(view.container.querySelector(".chat__text")?.textContent).toBe("A chart arrived.");
  });

  it("never turns an unknown kind into markup", async () => {
    const kind = "<img src=x onerror=alert(1)><script>bad()</script>";
    space.messages = [messageWith({ kind, file: null }, "Something arrived.")];
    const view = await openChat();

    const row = await waitFor(() => element<HTMLElement>(view, ".card-placeholder"));
    expect(row.textContent).toBe(t("chat.card.placeholder"));
    expect(element(view, ".chat__stream").querySelector("img")).toBeNull();
    expect(view.container.querySelector("script")).toBeNull();
  });

  it("shows one compact line when the card's File cannot be read", async () => {
    serveFiles();
    space.showAppCard(appCard, appHtml);
    // The File is listed, but its bytes are gone.
    space.fileContents = {};
    const view = await openChat();

    const state = await waitFor(() => element<HTMLElement>(view, ".app-card__state"));
    expect(state.textContent).toBe(t("chat.card.failed"));
    expect(state.textContent).not.toContain("api/files");
    expect(view.container.querySelector("iframe")).toBeNull();
  });

  it("shows a File and a Card on the same Message", async () => {
    serveFiles();
    const message = space.showAppCard(appCard, appHtml);
    space.files = [...space.files, notes];
    space.messages = space.messages.map((known) =>
      known === message ? { ...known, file: notes.id } : known,
    );
    const view = await openChat();

    await frameOf(view);
    const download = element<HTMLAnchorElement>(view, ".file-card-doc .file-card__download");
    expect(download.getAttribute("href")).toBe("/api/files/f1");
    expect(view.container.querySelectorAll(".app-card")).toHaveLength(1);
  });

  it("keeps the open app's frame when a refresh answers with the same record", async () => {
    const view = await openCard();
    const { frame } = await mountedApp(view);

    await refreshRecord();

    // The row kept its identity, so the frame — and the app running in it — is
    // the very same node, not a remount that lost the app's state.
    expect(view.container.querySelector("iframe.app-card__frame")).toBe(frame);
    expect(frame.isConnected).toBe(true);
    expect(view.container.querySelector(".chat-row--closing")).toBeNull();
  });

  it("orders rows by the snapshot's order after a live event showed a later message first", async () => {
    serveFiles();
    space.files = [appFile];
    space.fileContents = { [appFile.id]: appHtml };
    const view = await openChat();

    // The read the live event starts is held, so it answers without B: the page
    // shows B from the event alone, as a read sent before the record's write
    // does.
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
    // The record's own B is byte for byte the live one, so the snapshot keeps
    // the row's identity when it names B.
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
    await waitFor(() => expect(view.container.textContent).toContain("Later."));
    const frame = await waitFor(() => {
      const found = view.container.querySelector<HTMLIFrameElement>("iframe.app-card__frame");
      expect(found).toBeTruthy();
      return found!;
    });
    const row = frame.closest(".chat-row");

    // The authoritative snapshot arrives naming an earlier Message first. Its
    // order is the stream's, and B's row — with the app's frame inside it — is
    // the very same node, now after the earlier Message.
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
        Array.from(view.container.querySelectorAll(".chat__text")).map((node) => node.textContent),
      ).toEqual(["Earlier.", "Later."]),
    );
    expect(view.container.querySelector("iframe.app-card__frame")).toBe(frame);
    expect(frame.closest(".chat-row")).toBe(row);
  });

  it("replaces the frame when a refresh changes the Message", async () => {
    const view = await openCard();
    const { frame } = await mountedApp(view);

    space.messages = space.messages.map((message) => ({
      ...message,
      text: "The result was updated.",
    }));
    await refreshRecord();
    await waitFor(() =>
      expect(view.container.querySelector(".chat__text")?.textContent).toBe(
        "The result was updated.",
      ),
    );

    const replacement = element<HTMLIFrameElement>(view, "iframe.app-card__frame");
    expect(replacement).not.toBe(frame);
  });

  it("gives the frame up when the mounted document navigates", async () => {
    const view = await openCard();
    const { frame, proxy, spy } = await mountedApp(view);
    await handshake(frame, spy);
    const relayed = postsToApp(spy).length;

    fromProxySource(proxy, { neha: "sandbox-navigation" });

    // The relay is revoked for good, the frame goes, and the Card shows its
    // quiet failure line instead of handing the new document the tool's data.
    await waitFor(() =>
      expect(element<HTMLElement>(view, ".app-card__state").textContent).toBe(
        t("chat.card.failed"),
      ),
    );
    expect(view.container.querySelector("iframe")).toBeNull();

    fromCard(frame, { jsonrpc: "2.0", id: 2, method: "ui/initialize", params: {} });
    await drain();
    expect(postsToApp(spy)).toHaveLength(relayed);
  });

  it("keeps a retired Card's row and frame in place until the app answers teardown", async () => {
    const { view, message } = await openCardMessage();
    const { frame, spy } = await mountedApp(view);
    await handshake(frame, spy);

    try {
      await forgetMessage(message, true);

      // The Chat asks the app to tear its resource down, as a JSON-RPC request
      // with an id that goes through the proxy relay like any other host message.
      const teardown = teardownOf(spy);
      expect(teardown).toBeTruthy();
      if (!teardown) throw new Error("expected teardown request");
      expect(teardown.jsonrpc).toBe("2.0");
      expect(typeof teardown.id).toBe("number");
      expect(teardown.params).toEqual({});

      // The Message left the list, but its row and frame are still attached: the
      // row is hidden and in its place, never moved, because a moved frame could
      // never answer the request.
      const row = frame.closest(".chat-row");
      expect(row).toBeTruthy();
      expect(row?.classList.contains("chat-row--closing")).toBe(true);
      expect(row?.getAttribute("aria-hidden")).toBe("true");
      expect(row?.contains(frame)).toBe(true);
      expect(frame.isConnected).toBe(true);
      expect(row?.parentElement?.classList.contains("chat__stream")).toBe(true);
      // The retired row is the only one, and it is still the stream's row.
      expect(view.container.querySelectorAll(".chat-row")).toHaveLength(1);

      // A delayed acknowledgement takes the row — and only then the frame — away
      // before the bounded wait is over.
      await vi.advanceTimersByTimeAsync(25);
      expect(frame.isConnected).toBe(true);
      fromCard(frame, { jsonrpc: "2.0", id: teardown.id, result: {} });
      await vi.advanceTimersByTimeAsync(0);
      flush();
      expect(frame.isConnected).toBe(false);
      expect(row?.isConnected).toBe(false);
      expect(view.container.querySelector(".chat-row--closing")).toBeNull();
      // One request was sent; the cleanup that followed sent no second one.
      expect(teardownsTo(spy)).toHaveLength(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps a sibling Card's frame when another Card's row is retired", async () => {
    serveFiles();
    const retired = space.showAppCard(appCard, appHtml);
    space.showAppCard({ ...appCard, file: "f3" }, appHtml);
    const view = await openChat();
    await waitFor(() =>
      expect(view.container.querySelectorAll("iframe.app-card__frame")).toHaveLength(2),
    );
    const frames = Array.from(
      view.container.querySelectorAll<HTMLIFrameElement>("iframe.app-card__frame"),
    );
    const spies = frames.map((frame) => spyPosts(frame));
    for (const frame of frames) fromProxy(frame, { neha: "sandbox-ready" });
    await waitFor(() => {
      for (const spy of spies) expect(mountNotice(spy)).toBeTruthy();
    });

    await forgetMessage(retired);

    // The retired row keeps its place in the stream, so the sibling row is
    // never re-inserted and its frame — with the app running in it — is the
    // very same node.
    expect(frames[0]!.isConnected).toBe(true);
    expect(frames[1]!.isConnected).toBe(true);
    expect(view.container.querySelectorAll("iframe.app-card__frame")[1]).toBe(frames[1]);

    // Once the retired app answers, only its row leaves; the sibling stays.
    const teardown = await waitFor(() => {
      const asked = teardownOf(spies[0]!);
      expect(asked).toBeTruthy();
      return asked!;
    });
    fromCard(frames[0]!, { jsonrpc: "2.0", id: teardown.id, result: {} });
    await waitFor(() => expect(frames[0]!.isConnected).toBe(false));
    const remaining = view.container.querySelectorAll("iframe.app-card__frame");
    expect(remaining).toHaveLength(1);
    expect(remaining[0]).toBe(frames[1]);
  });

  it("keeps the previous Chat's card frame until the app answers teardown", async () => {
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
      expect(shownChatTitle(view)).toBe("Quill");

      // The Chat the reader left is still mounted, hidden: its app's document must
      // stay attached to answer the host's teardown request, so the view is not
      // unmounted with the switch.
      const pane = view.container.querySelector<HTMLElement>(".chat-pane--retiring");
      expect(pane).toBeTruthy();
      if (!pane) throw new Error("expected retiring pane");
      expect(pane.getAttribute("aria-hidden")).toBe("true");
      expect(pane.contains(frame)).toBe(true);
      expect(frame.isConnected).toBe(true);

      const teardown = teardownOf(spy);
      expect(teardown).toBeTruthy();
      if (!teardown) throw new Error("expected teardown request");
      expect(teardown.jsonrpc).toBe("2.0");

      // A delayed acknowledgement keeps the frame alive; the answer is what lets
      // the outgoing view — and the frame inside it — go.
      await vi.advanceTimersByTimeAsync(25);
      expect(frame.isConnected).toBe(true);
      fromCard(frame, { jsonrpc: "2.0", id: teardown.id, result: {} });
      await vi.advanceTimersByTimeAsync(0);
      flush();
      expect(frame.isConnected).toBe(false);
      expect(view.container.querySelector(".chat-pane--retiring")).toBeNull();
      expect(shownChatTitle(view)).toBe("Quill");
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps a leaving Chat's frame when the reader goes back to the list", async () => {
    serveFiles();
    space.showAppCard(appCard, appHtml);
    const view = await openChat();
    const { frame, spy } = await mountedApp(view);
    await handshake(frame, spy);

    fireEvent.click(element(view, ".chat__back"));
    await waitFor(() => expect(view.container.querySelector(".select-chat")).toBeTruthy());

    // Leaving to the list is a switch too: the Chat's view stays mounted, hidden,
    // until its app answered the teardown request.
    const pane = view.container.querySelector<HTMLElement>(".chat-pane--retiring");
    expect(pane).toBeTruthy();
    expect(pane?.contains(frame)).toBe(true);
    expect(frame.isConnected).toBe(true);
    const teardown = await waitFor(() => {
      const asked = teardownOf(spy);
      expect(asked).toBeTruthy();
      return asked!;
    });
    fromCard(frame, { jsonrpc: "2.0", id: teardown.id, result: {} });
    await waitFor(() => expect(frame.isConnected).toBe(false));
    expect(view.container.querySelector(".chat-pane--retiring")).toBeNull();
    expect(view.container.querySelector(".select-chat")).toBeTruthy();
  });

  it("switches to a Chat with no card at once", async () => {
    space.chats = [space.chat, space.otherChat];
    const view = await openChat();

    switchToOtherChat(view);
    await waitFor(() => expect(shownChatTitle(view)).toBe("Quill"));

    // Nothing in the Chat the reader left had a document to close, so no view
    // waits behind the switch.
    expect(view.container.querySelector(".chat-pane--retiring")).toBeNull();
    expect(view.container.querySelectorAll(".chat-pane")).toHaveLength(1);
  });

  it("removes a retired row after the bounded wait when the app never answers", async () => {
    const { view, message } = await openCardMessage();
    const { frame, spy } = await mountedApp(view);
    await handshake(frame, spy);
    try {
      await forgetMessage(message, true);
      const teardown = teardownOf(spy);
      expect(teardown).toBeTruthy();
      expect(frame.isConnected).toBe(true);

      // The document never answers: the row leaves once the host's bounded wait
      // is over, so a broken app cannot hold its row forever.
      await vi.advanceTimersByTimeAsync(550);
      flush();
      expect(frame.isConnected).toBe(false);
      expect(teardownOf(spy)?.id).toBe(teardown!.id);
      expect(teardownsTo(spy)).toHaveLength(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("drops a placeholder row at once when its Message leaves", async () => {
    space.messages = [messageWith({ kind: "chart", file: null }, "A chart arrived.")];
    const view = await openChat();
    await waitFor(() => expect(element(view, ".card-placeholder")).toBeTruthy());

    // A kind this client cannot show has no document to tear down: its row may
    // leave with the Message, unlike an app's row.
    space.messages = [];
    await refreshRecord();
    await waitFor(() => expect(view.container.querySelector(".card-placeholder")).toBeNull());
    expect(view.container.querySelectorAll(".chat-row")).toHaveLength(0);
  });

  it("drops a retired row at once when its Card never mounted", async () => {
    const { view, message } = await openCardMessage();
    // The proxy never said ready, so the host never handed it a document: there
    // is nothing to ask to tear down, and the row may leave at once.
    const frame = await frameOf(view);
    const spy = spyPosts(frame);
    await forgetMessage(message);

    await waitFor(() => expect(frame.isConnected).toBe(false));
    expect(teardownsTo(spy)).toEqual([]);
  });

  it("asks a Card to tear down once when the whole Chat closes", async () => {
    const view = await openCard();
    const { frame, spy } = await mountedApp(view);
    await handshake(frame, spy);

    view.unmount();

    // The frame is leaving with its page, so the host tells the app once and
    // does not wait: nothing could answer a request after the frame is gone.
    const teardowns = teardownsTo(spy);
    expect(teardowns).toHaveLength(1);
    expect(teardowns[0]?.jsonrpc).toBe("2.0");
    expect(teardowns[0]?.id).toBeTruthy();
  });

  it("previews a Card-only Message as an app on the roster", async () => {
    // A finished Message is already the Chat's preview.
    space.messages = [messageWith(null, "first preview")];
    const view = await openChat();
    await waitFor(() =>
      expect(element<HTMLElement>(view, ".roster__preview").textContent).toBe("first preview"),
    );

    // A Card-only Message has no text: the preview keeps the card flag, so the
    // sidebar says the app arrived instead of drawing a blank line.
    const cardOnly = messageWith({ kind: "app", file: null }, "");
    space.announceCard(cardOnly);
    await waitFor(() =>
      expect(element<HTMLElement>(view, ".roster__preview").textContent).toBe(t("roster.app")),
    );
  });

  it("merges a live Message and its Card that a stale read predates", async () => {
    serveFiles();
    space.files = [appFile];
    space.fileContents = { [appFile.id]: appHtml };
    const view = await openChat();

    // The record never lists this Message: the event is the only word of it, as
    // an answer to a read sent before the record's write can be. The read is
    // held open so the event lands first and the answer still lacks the Message.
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

    // The read answers without the Message, but the live event named it first:
    // the Chat keeps the Message and its Card rather than hiding both.
    await waitFor(() => expect(view.container.textContent).toContain("A card arrived."));
    await waitFor(() =>
      expect(view.container.querySelector("iframe.app-card__frame")).toBeTruthy(),
    );
    expect(space.messages.some((message) => message.id === live.id)).toBe(false);
    // The copy is held for the read that may still be missing it.
    expect(liveRetained.messages).toBe(1);
  });

  it("retires a live copy once a read answers with the Message", async () => {
    serveFiles();
    space.files = [appFile];
    space.fileContents = { [appFile.id]: appHtml };
    const view = await openChat();

    // The record added the Message while a read was on its way.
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
    await waitFor(() => expect(liveRetained.messages).toBe(1));

    // The next read answers with the Message: the live copy is no longer
    // needed, so the page retires it instead of holding it forever.
    space.messages = [...space.messages, live];
    await refreshRecord();
    expect(liveRetained.messages).toBe(0);
    expect(view.container.textContent).toContain("A card arrived.");
  });

  it("keeps no live Message for a Chat the page is not reading", async () => {
    space.chats = [space.chat, space.otherChat];
    const view = await openChat();

    // Another Chat's Message arrives live. The page is not reading that Chat,
    // so nothing about it may be kept — it could never be retired by an answer.
    space.announceCard({
      ...messageWith(appCard, "An other-chat card."),
      id: "m9",
      chat: "h2",
      author: { kind: "bot", id: space.otherBot.id },
    });
    await drain();
    expect(liveRetained.messages).toBe(0);

    // Opening that Chat reads an empty record: the live Message must not
    // surface in its stream. (The sidebar preview does name it, as it names any
    // new Message, but the Chat itself never received it.)
    fireEvent.click(element(view, ".roster__item:nth-of-type(2) .roster__row"));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Quill"));
    await drain();
    expect(element<HTMLElement>(view, ".chat__stream").textContent).not.toContain(
      "An other-chat card.",
    );
    expect(view.container.querySelector(".chat__text")).toBeNull();
  });

  it("keeps a Card that only a live message event named", async () => {
    serveFiles();
    space.files = [appFile];
    space.fileContents = { [appFile.id]: appHtml };
    // The read answers with the Message, not yet its Card, as a read sent
    // before the record wrote the Card can.
    const message = messageWith(null, "A card arrived.");
    space.messages = [message];
    const view = await openChat();
    expect(view.container.querySelector("iframe")).toBeNull();

    space.announceCard({ ...message, card: appCard });
    await waitFor(() =>
      expect(view.container.querySelector("iframe.app-card__frame")).toBeTruthy(),
    );
  });

  it("expands the same frame fullscreen from the host control and restores focus on exit", async () => {
    const view = await openCard();
    const { frame, spy } = await mountedApp(view);
    await handshake(frame, spy);

    // Every mounted Card offers a quiet host-side expand control inline, even
    // when the app itself draws no fullscreen button.
    const expand = element<HTMLButtonElement>(view, ".app-card__expand");
    expect(expand.getAttribute("aria-label")).toBe(t("chat.card.fullscreen.enter"));
    expect(view.container.querySelector(".app-card__exit")).toBeNull();

    expand.focus();
    fireEvent.click(expand);
    await waitFor(() => expect(view.container.querySelector(".app-card--fullscreen")).toBeTruthy());
    expect(view.container.querySelector("iframe.app-card__frame")).toBe(frame);
    expect(frame.isConnected).toBe(true);
    expect(view.container.querySelector(".app-card__expand")).toBeNull();
    const exit = element<HTMLButtonElement>(view, ".app-card__exit");
    await waitFor(() => expect(document.activeElement).toBe(exit));
    await waitFor(() =>
      expect(
        postsToApp(spy)
          .filter((item) => item.method === "ui/notifications/host-context-changed")
          .at(-1)?.params?.displayMode,
      ).toBe("fullscreen"),
    );

    fireEvent.click(exit);
    await waitFor(() => expect(view.container.querySelector(".app-card--fullscreen")).toBeNull());
    expect(view.container.querySelector("iframe.app-card__frame")).toBe(frame);
    expect(frame.style.height).toBe("320px");
    await waitFor(() =>
      expect(
        postsToApp(spy)
          .filter((item) => item.method === "ui/notifications/host-context-changed")
          .at(-1)?.params?.displayMode,
      ).toBe("inline"),
    );
    await waitFor(() =>
      expect(document.activeElement).toBe(element<HTMLButtonElement>(view, ".app-card__expand")),
    );

    // Escape and an app-initiated return to inline both restore focus to the
    // inline expand control without remounting the frame.
    fireEvent.click(element<HTMLButtonElement>(view, ".app-card__expand"));
    await waitFor(() => expect(view.container.querySelector(".app-card--fullscreen")).toBeTruthy());
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(view.container.querySelector(".app-card--fullscreen")).toBeNull());
    await waitFor(() =>
      expect(document.activeElement).toBe(element<HTMLButtonElement>(view, ".app-card__expand")),
    );

    fireEvent.click(element<HTMLButtonElement>(view, ".app-card__expand"));
    await waitFor(() => expect(view.container.querySelector(".app-card--fullscreen")).toBeTruthy());
    fromCard(frame, {
      jsonrpc: "2.0",
      id: 64,
      method: "ui/request-display-mode",
      params: { mode: "inline" },
    });
    await waitFor(() => expect(view.container.querySelector(".app-card--fullscreen")).toBeNull());
    expect(view.container.querySelector("iframe.app-card__frame")).toBe(frame);
    await waitFor(() =>
      expect(document.activeElement).toBe(element<HTMLButtonElement>(view, ".app-card__expand")),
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
    await waitFor(() =>
      expect(element(view, ".chat__name--group").textContent).toContain("Launch"),
    );
    await waitFor(() => expect(view.container.querySelector(".chat__loading")).toBeNull());
    await drain();

    // Open Thread t1 alongside the Group Stream on a wide viewport.
    flush(() => fireEvent.click(element(view, '[data-message="t1"] .group-thread-root')));
    const thread = await waitFor(() => element<HTMLElement>(view, ".thread-view"));
    const frame = await waitFor(() => {
      const found = thread.querySelector<HTMLIFrameElement>("iframe.app-card__frame");
      if (!found) throw new Error("no thread card frame");
      return found;
    });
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
    const threadComposer = thread.querySelector<HTMLFormElement>(".composer");
    const threadInput = thread.querySelector<HTMLTextAreaElement>(".composer__input");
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

    // Sending a new top-level Group Thread in the Stream composer while Thread
    // t1 is still open side by side must not inherit Thread t1's app state.
    const streamComposer = Array.from(
      view.container.querySelectorAll<HTMLFormElement>("form.composer"),
    ).find((form) => !form.closest(".thread-view"));
    if (!streamComposer) throw new Error("no Group Stream composer");
    const streamInput = streamComposer.querySelector<HTMLTextAreaElement>(".composer__input");
    if (!streamInput) throw new Error("no Group Stream composer input");
    flush(() => fireEvent.input(streamInput, { target: { value: "Unrelated new thread" } }));
    fireEvent.submit(streamComposer);
    await waitFor(() =>
      expect(space.sent).toContainEqual({ chat: "g1", text: "Unrelated new thread" }),
    );
    expect(space.appContextsSent).toHaveLength(1);

    // Replying inside sibling Thread t2 never inherits Thread t1's app state.
    const streamOwner = Symbol("stream-card");
    const paneOwner = Symbol("pane-card");
    setAppContext(appContextKey("g1", "t1"), "r1", "Still owned by stream", streamOwner);
    // Closing another mounted copy of the same Card does not wipe the owner's state.
    clearAppContext(appContextKey("g1", "t1"), "r1", paneOwner);
    expect(appContextFor(appContextKey("g1", "t1"))).toEqual([
      { message: "r1", text: "Still owned by stream" },
    ]);
    flush(() => fireEvent.click(element(view, '[data-message="t2"] .chat__reply')));
    const threadTwo = await waitFor(() => {
      const found = element<HTMLElement>(view, ".thread-view");
      expect(found.textContent).toContain("Other thread");
      return found;
    });
    const threadTwoComposer = threadTwo.querySelector<HTMLFormElement>(".composer");
    const threadTwoInput = threadTwo.querySelector<HTMLTextAreaElement>(".composer__input");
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
    clearAppContext(appContextKey("g1", "t1"), "r1", streamOwner);
  });

  it("sends the 76 paper-ink style variables on initialize, with no font CSS", async () => {
    const { view } = await openCardMessage();
    const { frame, spy } = await mountedApp(view);

    fromCard(frame, { jsonrpc: "2.0", id: 1, method: "ui/initialize", params: {} });
    await waitFor(() => expect(postsToApp(spy).some((message) => message.id === 1)).toBe(true));

    const init = postsToApp(spy).find((message) => message.id === 1);
    const context = init?.result?.hostContext;
    expect(context?.theme).toBe("light");
    const styles = context?.styles;
    expect(styles).toBeTruthy();
    if (!styles) throw new Error("initialize carried no host styles");
    expect(styles).not.toHaveProperty("css");
    expect(Object.keys(styles.variables ?? {})).toHaveLength(76);
    expect(styles.variables).toEqual(hostStyles("light").variables);

    // The context names no bundled font or font bytes.
    const serialized = JSON.stringify(context);
    expect(serialized).not.toMatch(/\/fonts\//);
    expect(serialized).not.toMatch(/woff2|@font-face|base64|data:/i);
    expect(serialized).not.toMatch(/light-dark\(/);
  });

  it("pushes the new host styles through host-context-changed when the theme switches", async () => {
    const { view } = await openCardMessage();
    const { frame, spy } = await mountedApp(view);
    await handshake(frame, spy);

    const init = postsToApp(spy).find((message) => message.id === 1);
    expect(init?.result?.hostContext?.styles?.variables).toEqual(hostStyles("light").variables);

    const contextChanged = (theme: string) => {
      const found = postsToApp(spy)
        .filter(
          (message) =>
            message.method === "ui/notifications/host-context-changed" &&
            message.params?.theme === theme,
        )
        .at(-1);
      if (!found?.params?.styles?.variables) {
        throw new Error(`no host-context-changed notification for ${theme}`);
      }
      return {
        jsonrpc: found.jsonrpc,
        params: { theme: found.params.theme, styles: found.params.styles },
      };
    };

    flush(() => setTheme("dark"));
    await waitFor(() =>
      expect(
        postsToApp(spy).some(
          (message) =>
            message.method === "ui/notifications/host-context-changed" &&
            message.params?.theme === "dark",
        ),
      ).toBe(true),
    );
    const dark = contextChanged("dark");
    expect(dark.jsonrpc).toBe("2.0");
    expect(dark.params.styles).not.toHaveProperty("css");
    expect(Object.keys(dark.params.styles.variables)).toHaveLength(76);
    expect(dark.params.styles.variables).toEqual(hostStyles("dark").variables);
    expect(dark.params.theme).toBe("dark");
    expect(dark.params.styles.variables["--color-background-primary"]).not.toBe(
      hostStyles("light").variables["--color-background-primary"],
    );
    expect(dark.params.styles.variables["--color-text-primary"]).not.toBe(
      hostStyles("light").variables["--color-text-primary"],
    );

    flush(() => setTheme("light"));
    await waitFor(() =>
      expect(
        postsToApp(spy).some(
          (message) =>
            message.method === "ui/notifications/host-context-changed" &&
            message.params?.theme === "light",
        ),
      ).toBe(true),
    );
    const light = contextChanged("light");
    expect(light.params.styles.variables).toEqual(hostStyles("light").variables);
  });
});
