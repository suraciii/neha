import { cleanup, fireEvent, render, screen, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  appContextFor,
  clearAppContext,
  resetAppContexts,
  setAppContext,
} from "@/pages/chat/model/appContext";
import { DEFAULT_CARD_CSP, MAX_CARD_BYTES } from "@/pages/chat/model/cards";
import { hostStyles } from "@/pages/chat/model/hostStyles";
import AppCard from "@/pages/chat/ui/AppCard";
import { type ChatRow, orderRows } from "@/pages/chat/ui/chat/rows";
import type { Card, Commands, FileSummary, Message, SendOutcome } from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import {
  closeShortcutLayer,
  forgetShortcutLayers,
  modalStackDepth,
  registerModalLayer,
  setTheme,
  THEME_STORAGE_KEY,
} from "@/shared/lib/interaction";
import { stubMatchMedia } from "@/test/browserEnv";
import { appCard, appFile, appHtml, createFakeSpace } from "@/test/fakeSpace";
import MessageCardRenderer from "./MessageCardRenderer";

async function drain() {
  for (let turn = 0; turn < 4; turn += 1) await Promise.resolve();
}

// The URL a Card's proxy frame is loaded from: the Space's route, carrying only
// the Card's first frame-src directive as one encoded query value, or no query
// at all when the Card names no frame source.
function sandboxSrc(frameSrc?: string): string {
  return frameSrc === undefined
    ? "/api/mcp/card/sandbox"
    : `/api/mcp/card/sandbox?csp=${encodeURIComponent(frameSrc)}`;
}

// One message the proxy frame posts to its host. The frame is sandboxed, so its
// origin serializes to "null"; the source window is the identity the host checks.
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

function teardownOf(spy: PostSpy) {
  return postsToApp(spy).find((message) => message.method === "ui/resource-teardown");
}

function teardownsTo(spy: PostSpy) {
  return postsToApp(spy).filter((message) => message.method === "ui/resource-teardown");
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

interface MountOptions {
  card?: Card;
  file?: FileSummary | null;
  html?: string | null;
  message?: string;
  conversation?: string;
  onSend?: (text: string) => Promise<SendOutcome>;
  onOpenPlugins?: () => void;
  closing?: () => boolean;
  onClosed?: () => void;
}

function mountCard(options: MountOptions = {}) {
  const fake = createFakeSpace();
  const card = options.card ?? appCard;
  const file = options.file === undefined ? appFile : options.file;
  const html = options.html === undefined ? appHtml : options.html;
  if (file !== null && html !== null) {
    fake.space.files = [file];
    fake.space.fileContents = { [file.id]: html };
  }
  const fetchSpy = fake.serveFiles();
  const commands = fake.createCommands() as unknown as Commands;
  const onSend = options.onSend ?? vi.fn(async () => "sent" as SendOutcome);
  const view = render(() => (
    <AppCard
      card={card}
      file={file}
      message={options.message ?? "m1"}
      conversation={options.conversation ?? "h1"}
      commands={commands}
      onSend={onSend}
      onOpenPlugins={options.onOpenPlugins}
      closing={options.closing?.()}
      onClosed={options.onClosed}
    />
  ));
  return { fake, fetchSpy, onSend, view };
}

async function frameOf(): Promise<HTMLIFrameElement> {
  return (await screen.findByTitle(t("chat.card.title"))) as HTMLIFrameElement;
}

async function mountedCard(options: MountOptions = {}) {
  const ctx = mountCard(options);
  const frame = await frameOf();
  const proxy = frame.contentWindow as MessageEventSource;
  const spy = spyPosts(frame);
  fromProxy(frame, { neha: "sandbox-ready" });
  await waitFor(() => expect(mountNotice(spy)).toBeTruthy());
  return { ...ctx, frame, proxy, spy };
}

beforeEach(() => {
  stubMatchMedia({ width: 1024, theme: "light" });
  resetAppContexts();
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.restoreAllMocks();
  resetAppContexts();
  forgetShortcutLayers();
  flush(() => setLocale("en-US"));
  flush(() => setTheme("system"));
  localStorage.removeItem(THEME_STORAGE_KEY);
  localStorage.clear();
});

describe("AppCard sandbox mount and policy", () => {
  it("mounts the card's raw HTML in the sandbox proxy frame with its default policy", async () => {
    const { frame, spy, view } = await mountedCard();

    expect(frame.getAttribute("src")).toBe(sandboxSrc());
    expect(frame.hasAttribute("srcdoc")).toBe(false);
    expect(frame.getAttribute("sandbox")).toBe("allow-scripts");
    expect(frame.getAttribute("referrerpolicy")).toBe("no-referrer");
    expect(frame.getAttribute("title")).toBe(t("chat.card.title"));
    expect(frame.style.height).toBe("320px");

    const mount = mountNotice(spy);
    expect(mount).toEqual({ neha: "mount", html: appHtml, csp: DEFAULT_CARD_CSP });
    expect(mount?.html).not.toContain("Content-Security-Policy");
    expect(view.container.querySelector("img")).toBeNull();
  });

  it("carries each card's own policy in the proxy's query", async () => {
    const fake = createFakeSpace();
    const framed = `default-src 'none'; frame-src https://embed.example.com; img-src ${Array.from(
      { length: 100 },
      (_, index) => `https://cdn${index}.example.com`,
    ).join(" ")}`;
    const secondFile: FileSummary = { ...appFile, id: "f3" };
    fake.space.files = [appFile, secondFile];
    fake.space.fileContents = {
      [appFile.id]: appHtml,
      f3: "<!doctype html><html><body><p>Second card.</p></body></html>",
    };
    fake.serveFiles();
    const commands = fake.createCommands() as unknown as Commands;
    const onSend = vi.fn(async () => "sent" as SendOutcome);

    render(() => (
      <div>
        <AppCard
          card={appCard}
          file={appFile}
          message="m1"
          conversation="h1"
          commands={commands}
          onSend={onSend}
        />
        <AppCard
          card={{ ...appCard, file: "f3", csp: framed }}
          file={secondFile}
          message="m2"
          conversation="h1"
          commands={commands}
          onSend={onSend}
        />
      </div>
    ));

    const frames = (await screen.findAllByTitle(t("chat.card.title"))) as HTMLIFrameElement[];
    expect(frames).toHaveLength(2);
    const spies = frames.map((frame) => spyPosts(frame));
    for (const frame of frames) fromProxy(frame, { neha: "sandbox-ready" });
    await waitFor(() => {
      for (const spy of spies) expect(mountNotice(spy)).toBeTruthy();
    });

    expect(frames[0]?.getAttribute("src")).toBe(sandboxSrc());
    expect(frames[1]?.getAttribute("src")).toBe(sandboxSrc("frame-src https://embed.example.com"));
    expect(frames[1]?.getAttribute("src")?.length).toBeLessThan(100);
    expect(frames[1]?.getAttribute("src")).not.toContain("img-src");
    expect(mountNotice(spies[0] as PostSpy)?.csp).toBe(DEFAULT_CARD_CSP);
    expect(mountNotice(spies[1] as PostSpy)?.csp).toBe(framed);
    const secondSrc = frames[1]?.getAttribute("src");
    if (!secondSrc) throw new Error("missing second frame src");
    const query = new URL(secondSrc, "http://space.test").searchParams;
    expect(query.get("csp")).toBe("frame-src https://embed.example.com");
  });

  it("mounts with the policy the card names when it has no frame-src", async () => {
    const csp = "default-src 'none'; connect-src https://api.example.com";
    const { frame, spy } = await mountedCard({ card: { ...appCard, csp } });
    expect(mountNotice(spy)?.csp).toBe(csp);
    expect(frame.getAttribute("src")).toBe(sandboxSrc());
  });

  it("passes the clipboard permission to both the frame and the proxy's mount", async () => {
    const { frame, spy } = await mountedCard({
      card: { ...appCard, permissions: ["clipboard-write"] },
    });

    expect(frame.getAttribute("allow")).toBe("clipboard-write");
    expect(mountNotice(spy)?.clipboardWrite).toBe(true);
  });

  it("mounts without the clipboard permission when the card declared none", async () => {
    const { frame, spy } = await mountedCard();
    expect(frame.hasAttribute("allow")).toBe(false);
    expect(mountNotice(spy)).not.toHaveProperty("clipboardWrite");
  });

  it("refuses a File larger than a Card may be without reading it", async () => {
    const { fetchSpy, view } = mountCard({
      file: { ...appFile, size: MAX_CARD_BYTES + 1 },
    });

    await waitFor(() => expect(screen.getByRole("status").textContent).toBe(t("chat.card.failed")));
    expect(fetchSpy).not.toHaveBeenCalled();
    expect(view.container.querySelector("iframe")).toBeNull();
  });

  it("shows one compact line when the card's File cannot be read", async () => {
    const { view } = mountCard({ html: null });

    await waitFor(() => expect(screen.getByRole("status").textContent).toBe(t("chat.card.failed")));
    expect(screen.getByRole("status").textContent).not.toContain("api/files");
    expect(view.container.querySelector("iframe")).toBeNull();
  });

  it("keeps the same frame for the same document props and resets when the document changes", async () => {
    const fake = createFakeSpace();
    const secondFile: FileSummary = { ...appFile, id: "f3" };
    fake.space.files = [appFile, secondFile];
    fake.space.fileContents = {
      [appFile.id]: appHtml,
      f3: "<!doctype html><html><body><p>Replacement.</p></body></html>",
    };
    const fetchSpy = fake.serveFiles();
    const commands = fake.createCommands() as unknown as Commands;
    const [card, setCard] = createSignal<Card>(appCard);
    const [file, setFile] = createSignal<FileSummary>(appFile);

    render(() => (
      <AppCard
        card={card()}
        file={file()}
        message="m1"
        conversation="h1"
        commands={commands}
        onSend={async () => "sent"}
      />
    ));

    const initialFrame = await frameOf();
    expect(fetchSpy).toHaveBeenCalledTimes(1);

    // Re-announcing the same document id/size/csp keeps the mounted iframe intact.
    flush(() => setCard({ ...appCard }));
    await drain();
    expect(screen.getByTitle(t("chat.card.title"))).toBe(initialFrame);
    expect(fetchSpy).toHaveBeenCalledTimes(1);

    // Switching to another document fetches and mounts a fresh frame.
    flush(() => {
      setCard({ ...appCard, file: "f3" });
      setFile(secondFile);
    });
    await waitFor(() => expect(fetchSpy).toHaveBeenCalledTimes(2));
    const replacement = await frameOf();
    expect(replacement).not.toBe(initialFrame);
  });
});

describe("AppCard proxy relay and JSON-RPC handshake", () => {
  it("relays only the proxy's envelope and rejects other windows or malformed payloads", async () => {
    const { frame, proxy, spy } = await mountedCard();

    fromProxySource(window, {
      neha: "sandbox-message",
      payload: { jsonrpc: "2.0", id: 5, method: "ui/initialize", params: {} },
    });
    fromProxySource(proxy, {
      __neha: "not-a-relay",
      data: { jsonrpc: "2.0", id: 9, method: "ui/initialize", params: {} },
    });
    fromProxySource(proxy, { jsonrpc: "2.0", id: 6, method: "ui/initialize", params: {} });
    fromCard(frame, "{not json");
    await drain();
    expect(postsToApp(spy)).toEqual([]);

    fromCard(frame, { jsonrpc: "2.0", id: 10, method: "ui/initialize", params: {} });
    await waitFor(() => expect(postsToApp(spy).some((message) => message.id === 10)).toBe(true));
  });

  it("relays a Card's message only once the proxy mounted the document", async () => {
    mountCard();
    const frame = await frameOf();
    const spy = spyPosts(frame);

    fromCard(frame, { jsonrpc: "2.0", id: 1, method: "ui/initialize", params: {} });
    await drain();
    expect(postsToApp(spy)).toEqual([]);

    fromProxy(frame, { neha: "sandbox-ready" });
    await waitFor(() => expect(mountNotice(spy)).toBeTruthy());
    fromCard(frame, { jsonrpc: "2.0", method: "ui/notifications/initialized", params: {} });
    await drain();
    expect(postsToApp(spy)).toEqual([]);

    await handshake(frame, spy);
    expect(postsToApp(spy).map((message) => message.method ?? "answer")).toEqual([
      "answer",
      "ui/notifications/tool-input",
      "ui/notifications/tool-result",
    ]);
  });

  it("answers initialize, then hands data only after the view's initialized", async () => {
    const { frame, spy } = await mountedCard();

    fromCard(frame, {
      jsonrpc: "2.0",
      id: 1,
      method: "ui/initialize",
      params: { protocolVersion: "2026-01-26", appInfo: { name: "Test card" } },
    });
    await waitFor(() => expect(postsToApp(spy).some((message) => message.id === 1)).toBe(true));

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

  it("sends the proxy plain JSON, which a real postMessage can clone", async () => {
    const { frame, spy } = await mountedCard();
    await handshake(frame, spy);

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
    const { frame, spy } = await mountedCard({ card: { ...appCard, result: recorded } });
    await handshake(frame, spy);

    const result = postsToApp(spy).find(
      (message) => message.method === "ui/notifications/tool-result",
    );
    expect(result?.params).toEqual(recorded);
  });
});

describe("AppCard sizing, messages, links, and host context", () => {
  it("grows the frame on a relayed size-changed, within bounds", async () => {
    const { frame } = await mountedCard();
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

  it("relays a card's user message through onSend and refuses failed sends", async () => {
    const onSend = vi
      .fn<(text: string) => Promise<SendOutcome>>()
      .mockResolvedValueOnce("sent")
      .mockResolvedValueOnce("failed");
    const { frame, spy } = await mountedCard({ onSend });
    await handshake(frame, spy);

    fromCard(frame, {
      jsonrpc: "2.0",
      id: 7,
      method: "ui/message",
      params: {
        message: { role: "user", content: [{ type: "text", text: "Use the answer 42." }] },
      },
    });
    await waitFor(() => expect(onSend).toHaveBeenCalledWith("Use the answer 42."));
    await waitFor(() =>
      expect(postsToApp(spy).some((message) => message.id === 7 && "result" in message)).toBe(true),
    );

    fromCard(frame, {
      jsonrpc: "2.0",
      id: 8,
      method: "ui/message",
      params: {
        message: { role: "user", content: [{ type: "text", text: "Retry." }] },
      },
    });
    await waitFor(() =>
      expect(postsToApp(spy).find((message) => message.id === 8)?.error?.code).toBe(-32603),
    );
  });

  it("opens a safe link and refuses every other scheme", async () => {
    const { frame, spy } = await mountedCard();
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

  it("tells the app the reader's theme, language, and 76 host styles while open", async () => {
    const { frame, spy } = await mountedCard();
    await handshake(frame, spy);

    const init = postsToApp(spy).find((message) => message.id === 1);
    expect(init?.result.hostContext).toMatchObject({ theme: "light", locale: "en" });
    expect(init?.result?.hostContext?.styles?.variables).toEqual(hostStyles("light").variables);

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
      containerDimensions: { width: 0, height: 320 },
    });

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
    const dark = postsToApp(spy)
      .filter(
        (message) =>
          message.method === "ui/notifications/host-context-changed" &&
          message.params?.theme === "dark",
      )
      .at(-1);
    expect(dark?.params).toMatchObject({ theme: "dark", locale: "zh" });
    expect(dark?.params.styles).not.toHaveProperty("css");
    expect(Object.keys(dark?.params.styles.variables)).toHaveLength(76);
    expect(dark?.params.styles.variables).toEqual(hostStyles("dark").variables);
    expect(dark?.params.styles.variables["--color-background-primary"]).not.toBe(
      hostStyles("light").variables["--color-background-primary"],
    );
    expect(dark?.params.styles.variables["--color-text-primary"]).not.toBe(
      hostStyles("light").variables["--color-text-primary"],
    );

    flush(() => setTheme("light"));
    await waitFor(() =>
      expect(
        postsToApp(spy)
          .filter((message) => message.method === "ui/notifications/host-context-changed")
          .at(-1)?.params?.theme,
      ).toBe("light"),
    );
    const light = postsToApp(spy)
      .filter((message) => message.method === "ui/notifications/host-context-changed")
      .at(-1);
    expect(light?.params.styles.variables).toEqual(hostStyles("light").variables);
  });
});

describe("AppCard server capabilities, model context, tools, resources, and navigation", () => {
  it("refuses tool calls and model context from a historical Card without a server", async () => {
    const { frame, spy } = await mountedCard();
    await handshake(frame, spy);

    fromCard(frame, {
      jsonrpc: "2.0",
      id: 21,
      method: "tools/call",
      params: { name: "anything", arguments: {} },
    });
    fromCard(frame, {
      jsonrpc: "2.0",
      id: 22,
      method: "ui/update-model-context",
      params: { content: [{ type: "text", text: "ignored" }] },
    });
    await waitFor(() => {
      expect(postsToApp(spy).find((message) => message.id === 21)?.error.code).toBe(-32601);
      expect(postsToApp(spy).find((message) => message.id === 22)?.error.code).toBe(-32601);
    });
  });

  it("advertises server tools, resources, and model context when the card names its server", async () => {
    const { frame, spy } = await mountedCard({ card: { ...appCard, server: "s1" } });
    fromCard(frame, { jsonrpc: "2.0", id: 1, method: "ui/initialize", params: {} });
    await waitFor(() => expect(postsToApp(spy).some((message) => message.id === 1)).toBe(true));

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

  it("stores, clears, and drops an app's model context without wiping another owner", async () => {
    const { frame, spy } = await mountedCard({
      card: { ...appCard, server: "s1" },
      message: "m1",
      conversation: "h1",
    });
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
    expect(appContextFor("h1")).toEqual([{ message: "m1", text: "first state" }]);

    // Empty update clears the kept state.
    update(12, []);
    await waitFor(() => expect(postsToApp(spy).find((item) => item.id === 12)?.result).toEqual({}));
    expect(appContextFor("h1")).toEqual([]);

    // Navigation drops the kept state.
    update(13, [{ type: "text", text: "state to discard" }]);
    await waitFor(() => expect(postsToApp(spy).find((item) => item.id === 13)?.result).toEqual({}));
    expect(appContextFor("h1")).toEqual([{ message: "m1", text: "state to discard" }]);
    fromProxy(frame, { neha: "sandbox-navigation" });
    expect(appContextFor("h1")).toEqual([]);

    // Closing another copy's owner symbol does not wipe the active owner's state.
    const streamOwner = Symbol("stream-card");
    const paneOwner = Symbol("pane-card");
    setAppContext("g1:t1", "r1", "Still owned by stream", streamOwner);
    clearAppContext("g1:t1", "r1", paneOwner);
    expect(appContextFor("g1:t1")).toEqual([{ message: "r1", text: "Still owned by stream" }]);
    clearAppContext("g1:t1", "r1", streamOwner);
  });

  it("relays a card's tool call to its server and answers with the result", async () => {
    const { fake, frame, spy } = await mountedCard({
      card: { ...appCard, server: "s1" },
      message: "m42",
    });
    await handshake(frame, spy);
    const result = {
      content: [{ type: "text", text: "the notes" }],
      structuredContent: { notes: 3 },
    };
    fake.space.mcpAppCallReply = { status: "ok", result };

    fromCard(frame, {
      jsonrpc: "2.0",
      id: 21,
      method: "tools/call",
      params: { name: "list_notes", arguments: { query: "all" } },
    });
    await waitFor(() =>
      expect(postsToApp(spy).find((item) => item.id === 21 && "result" in item)).toBeTruthy(),
    );

    expect(postsToApp(spy).find((item) => item.id === 21)?.result).toEqual(result);
    expect(fake.space.mcpAppCalls).toEqual([
      { message: "m42", tool: "list_notes", arguments: { query: "all" } },
    ]);
    expect(fake.space.timeouts.mcp_app_call).toBe(90_000);
  });

  it("asks inside the card before a destructive tool runs, then sends it confirmed", async () => {
    const { fake, frame, spy } = await mountedCard({
      card: { ...appCard, server: "s1" },
      message: "m42",
    });
    await handshake(frame, spy);
    fake.space.mcpAppCallReply = {
      status: "confirmation_required",
      tool: "Delete notes",
      description: "Deletes every note.",
    };

    fromCard(frame, {
      jsonrpc: "2.0",
      id: 31,
      method: "tools/call",
      params: { name: "delete_notes", arguments: { all: true } },
    });

    const confirmBtn = await screen.findByRole("button", { name: t("chat.card.confirm.confirm") });
    const cancelBtn = screen.getByRole("button", { name: t("chat.card.confirm.cancel") });
    expect(cancelBtn).toBeTruthy();
    expect(screen.getByText(/Delete notes/)).toBeTruthy();
    expect(screen.getByText("Deletes every note.")).toBeTruthy();
    expect(screen.getByText(new RegExp(t("chat.card.confirm.hint")))).toBeTruthy();
    expect(fake.space.mcpAppCalls).toHaveLength(1);
    expect(postsToApp(spy).some((item) => item.id === 31)).toBe(false);

    fake.space.mcpAppCallReply = {
      status: "ok",
      result: { content: [{ type: "text", text: "deleted" }] },
    };
    fireEvent.click(confirmBtn);
    await waitFor(() => expect(fake.space.mcpAppCalls).toHaveLength(2));

    expect(fake.space.mcpAppCalls[1]).toEqual({
      message: "m42",
      tool: "delete_notes",
      arguments: { all: true },
      confirmed: true,
    });
    await waitFor(() =>
      expect(postsToApp(spy).find((item) => item.id === 31 && "result" in item)?.result).toEqual({
        content: [{ type: "text", text: "deleted" }],
      }),
    );
    await waitFor(() =>
      expect(screen.queryByRole("button", { name: t("chat.card.confirm.confirm") })).toBeNull(),
    );
  });

  it("declines a destructive call and tells the app the reader did not confirm", async () => {
    const { fake, frame, spy } = await mountedCard({ card: { ...appCard, server: "s1" } });
    await handshake(frame, spy);
    fake.space.mcpAppCallReply = {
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
    const cancelBtn = await screen.findByRole("button", { name: t("chat.card.confirm.cancel") });
    fireEvent.click(cancelBtn);

    await waitFor(() =>
      expect(postsToApp(spy).find((item) => item.id === 32)?.error?.code).toBe(-32603),
    );
    expect(fake.space.mcpAppCalls).toHaveLength(1);
    await waitFor(() =>
      expect(screen.queryByRole("button", { name: t("chat.card.confirm.cancel") })).toBeNull(),
    );
  });

  it("shows a sign-in hint and invokes onOpenPlugins when a tool call needs auth", async () => {
    const onOpenPlugins = vi.fn();
    const { fake, frame, spy } = await mountedCard({
      card: { ...appCard, server: "s1" },
      onOpenPlugins,
    });
    await handshake(frame, spy);
    fake.space.mcpAppCallReply = { status: "auth_required", server: "s1" };

    fromCard(frame, {
      jsonrpc: "2.0",
      id: 41,
      method: "tools/call",
      params: { name: "list_notes", arguments: {} },
    });
    const hint = await screen.findByRole("status");
    expect(hint.textContent).toContain(t("chat.card.authRequired"));
    await waitFor(() =>
      expect(postsToApp(spy).find((item) => item.id === 41)?.error?.code).toBe(-32603),
    );

    fireEvent.click(screen.getByRole("button", { name: t("chat.card.authConnect") }));
    expect(onOpenPlugins).toHaveBeenCalledTimes(1);
  });

  it("reads a ui resource through the card's server and answers with its text", async () => {
    const { fake, frame, spy } = await mountedCard({
      card: { ...appCard, server: "s1" },
      message: "m42",
    });
    await handshake(frame, spy);
    const resource = {
      contents: [{ uri: "ui://notes/1", mimeType: "text/html", text: "<p>notes</p>" }],
    };
    fake.space.mcpAppResourceReply = { status: "ok", result: resource };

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
    expect(fake.space.mcpAppResources).toEqual([{ message: "m42", uri: "ui://notes/1" }]);
    expect(fake.space.timeouts.mcp_app_resource).toBe(90_000);
  });

  it("answers a failed resource read without echoing the Space's error", async () => {
    const { fake, frame, spy } = await mountedCard({ card: { ...appCard, server: "s1" } });
    await handshake(frame, spy);
    fake.space.refuse.mcp_app_resource = new ProtocolError(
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
    const { fake, frame, spy } = await mountedCard({ card: { ...appCard, server: "s1" } });
    await handshake(frame, spy);
    fake.space.mcpAppResourceReply = { status: "auth_required", server: "s1" };

    fromCard(frame, {
      jsonrpc: "2.0",
      id: 53,
      method: "resources/read",
      params: { uri: "ui://notes/1" },
    });

    const hint = await screen.findByRole("status");
    expect(hint.textContent).toContain(t("chat.card.authRequired"));
    await waitFor(() =>
      expect(postsToApp(spy).find((item) => item.id === 53)?.error?.code).toBe(-32603),
    );
  });

  it("drops a relayed answer that arrives after its document navigated", async () => {
    const { fake, frame, spy } = await mountedCard({ card: { ...appCard, server: "s1" } });
    await handshake(frame, spy);
    let release!: () => void;
    fake.space.holds.mcp_app_call = [
      new Promise<void>((resolve) => {
        release = resolve;
      }),
    ];
    fake.space.mcpAppCallReply = {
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
    await waitFor(() => expect(fake.space.holds.mcp_app_call).toHaveLength(0));

    fromProxy(frame, { neha: "sandbox-navigation" });
    release();
    await drain();

    expect(screen.queryByRole("button", { name: t("chat.card.confirm.confirm") })).toBeNull();
    expect(postsToApp(spy).some((item) => item.id === 72)).toBe(false);
  });

  it("gives the frame up when the mounted document navigates", async () => {
    const { frame, proxy, spy, view } = await mountedCard();
    await handshake(frame, spy);
    const relayed = postsToApp(spy).length;

    fromProxySource(proxy, { neha: "sandbox-navigation" });

    await waitFor(() => expect(screen.getByRole("status").textContent).toBe(t("chat.card.failed")));
    expect(view.container.querySelector("iframe")).toBeNull();

    fromCard(frame, { jsonrpc: "2.0", id: 2, method: "ui/initialize", params: {} });
    await drain();
    expect(postsToApp(spy)).toHaveLength(relayed);
  });
});

describe("AppCard fullscreen display mode and focus", () => {
  it("moves the same frame fullscreen and back on app request, shortcut Escape, and relay Escape", async () => {
    const { frame, spy } = await mountedCard();
    await handshake(frame, spy);

    fromCard(frame, {
      jsonrpc: "2.0",
      id: 61,
      method: "ui/request-display-mode",
      params: { mode: "fullscreen" },
    });
    const exitBtn = await screen.findByRole("button", { name: t("chat.card.fullscreen.exit") });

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
    expect(changed.params.containerDimensions).toEqual({ width: 0, height: 0 });
    expect(screen.getByTitle(t("chat.card.title"))).toBe(frame);
    expect(frame.isConnected).toBe(true);
    expect(frame.style.height).toBe("");

    fireEvent.click(exitBtn);
    await screen.findByRole("button", { name: t("chat.card.fullscreen.enter") });
    expect(screen.getByTitle(t("chat.card.title"))).toBe(frame);
    expect(frame.style.height).toBe("320px");
    await waitFor(() =>
      expect(
        postsToApp(spy)
          .filter((item) => item.method === "ui/notifications/host-context-changed")
          .at(-1)?.params?.displayMode,
      ).toBe("inline"),
    );

    // Shortcut layer Escape closes fullscreen without remounting.
    fromCard(frame, {
      jsonrpc: "2.0",
      id: 62,
      method: "ui/request-display-mode",
      params: { mode: "fullscreen" },
    });
    await screen.findByRole("button", { name: t("chat.card.fullscreen.exit") });
    expect(closeShortcutLayer()).toBe(true);
    await screen.findByRole("button", { name: t("chat.card.fullscreen.enter") });
    expect(screen.getByTitle(t("chat.card.title"))).toBe(frame);

    // Relay Escape from inside the sandboxed document also returns to inline.
    fromCard(frame, {
      jsonrpc: "2.0",
      id: 63,
      method: "ui/request-display-mode",
      params: { mode: "fullscreen" },
    });
    await screen.findByRole("button", { name: t("chat.card.fullscreen.exit") });
    fromProxy(frame, { neha: "sandbox-escape" });
    await screen.findByRole("button", { name: t("chat.card.fullscreen.enter") });
    expect(screen.getByTitle(t("chat.card.title"))).toBe(frame);
  });

  it("expands the same frame fullscreen from the host control and restores focus on exit", async () => {
    const { frame, spy } = await mountedCard();
    await handshake(frame, spy);

    const expand = screen.getByRole("button", { name: t("chat.card.fullscreen.enter") });
    expect(screen.queryByRole("button", { name: t("chat.card.fullscreen.exit") })).toBeNull();

    expand.focus();
    fireEvent.click(expand);
    const exit = await screen.findByRole("button", { name: t("chat.card.fullscreen.exit") });
    expect(screen.getByTitle(t("chat.card.title"))).toBe(frame);
    expect(frame.isConnected).toBe(true);
    expect(screen.queryByRole("button", { name: t("chat.card.fullscreen.enter") })).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(exit));
    await waitFor(() =>
      expect(
        postsToApp(spy)
          .filter((item) => item.method === "ui/notifications/host-context-changed")
          .at(-1)?.params?.displayMode,
      ).toBe("fullscreen"),
    );

    fireEvent.click(exit);
    const restoredAfterClick = await screen.findByRole("button", {
      name: t("chat.card.fullscreen.enter"),
    });
    expect(screen.getByTitle(t("chat.card.title"))).toBe(frame);
    expect(frame.style.height).toBe("320px");
    await waitFor(() =>
      expect(
        postsToApp(spy)
          .filter((item) => item.method === "ui/notifications/host-context-changed")
          .at(-1)?.params?.displayMode,
      ).toBe("inline"),
    );
    await waitFor(() => expect(document.activeElement).toBe(restoredAfterClick));

    // Escape shortcut layer restores focus to the inline expand control.
    fireEvent.click(restoredAfterClick);
    await screen.findByRole("button", { name: t("chat.card.fullscreen.exit") });
    expect(closeShortcutLayer()).toBe(true);
    const restoredAfterEscape = await screen.findByRole("button", {
      name: t("chat.card.fullscreen.enter"),
    });
    await waitFor(() => expect(document.activeElement).toBe(restoredAfterEscape));

    // App-initiated return to inline also restores focus without remounting.
    fireEvent.click(restoredAfterEscape);
    await screen.findByRole("button", { name: t("chat.card.fullscreen.exit") });
    fromCard(frame, {
      jsonrpc: "2.0",
      id: 64,
      method: "ui/request-display-mode",
      params: { mode: "inline" },
    });
    const restoredAfterApp = await screen.findByRole("button", {
      name: t("chat.card.fullscreen.enter"),
    });
    expect(screen.getByTitle(t("chat.card.title"))).toBe(frame);
    await waitFor(() => expect(document.activeElement).toBe(restoredAfterApp));
  });

  it("registers a modal layer only in fullscreen and releases it on exit, navigation and unmount", async () => {
    const { frame, spy, view } = await mountedCard();
    await handshake(frame, spy);
    expect(modalStackDepth()).toBe(0);

    fireEvent.click(screen.getByRole("button", { name: t("chat.card.fullscreen.enter") }));
    await screen.findByRole("button", { name: t("chat.card.fullscreen.exit") });
    expect(modalStackDepth()).toBe(1);

    // A nested layer stays above the Card's own layer until it releases.
    let releaseOuter!: () => void;
    flush(() => {
      releaseOuter = registerModalLayer();
    });
    expect(modalStackDepth()).toBe(2);
    fireEvent.click(screen.getByRole("button", { name: t("chat.card.fullscreen.exit") }));
    await screen.findByRole("button", { name: t("chat.card.fullscreen.enter") });
    expect(modalStackDepth()).toBe(1);
    flush(() => releaseOuter());
    expect(modalStackDepth()).toBe(0);

    // An app-requested fullscreen that navigates away returns inline and
    // releases its layer with the failed document.
    fromCard(frame, {
      jsonrpc: "2.0",
      id: 61,
      method: "ui/request-display-mode",
      params: { mode: "fullscreen" },
    });
    await screen.findByRole("button", { name: t("chat.card.fullscreen.exit") });
    expect(modalStackDepth()).toBe(1);
    fromProxy(frame, { neha: "sandbox-navigation" });
    await waitFor(() => expect(screen.getByRole("status").textContent).toBe(t("chat.card.failed")));
    expect(modalStackDepth()).toBe(0);
    expect(view.container.querySelector("iframe")).toBeNull();
  });

  it("releases the fullscreen modal layer when the Card unmounts", async () => {
    const { frame, spy, view } = await mountedCard();
    await handshake(frame, spy);
    fireEvent.click(screen.getByRole("button", { name: t("chat.card.fullscreen.enter") }));
    await screen.findByRole("button", { name: t("chat.card.fullscreen.exit") });
    expect(modalStackDepth()).toBe(1);
    view.unmount();
    await waitFor(() => expect(modalStackDepth()).toBe(0));
  });
});

describe("AppCard teardown lifecycle", () => {
  it("holds a closing Card open until the app answers teardown, sending one request", async () => {
    const [closing, setClosing] = createSignal(false);
    const onClosed = vi.fn();
    const { frame, spy } = await mountedCard({ closing, onClosed });
    await handshake(frame, spy);

    vi.useFakeTimers();
    flush(() => setClosing(true));

    const teardown = teardownOf(spy);
    if (!teardown) throw new Error("expected teardown request");
    expect(teardown.jsonrpc).toBe("2.0");
    expect(typeof teardown.id).toBe("number");
    expect(teardown.params).toEqual({});

    await vi.advanceTimersByTimeAsync(25);
    expect(onClosed).not.toHaveBeenCalled();

    fromCard(frame, { jsonrpc: "2.0", id: teardown.id, result: {} });
    await vi.advanceTimersByTimeAsync(0);
    flush();
    expect(onClosed).toHaveBeenCalledTimes(1);
    expect(teardownsTo(spy)).toHaveLength(1);
  });

  it("closes a retired Card after the bounded wait when the app never answers", async () => {
    const [closing, setClosing] = createSignal(false);
    const onClosed = vi.fn();
    const { frame, spy } = await mountedCard({ closing, onClosed });
    await handshake(frame, spy);

    vi.useFakeTimers();
    flush(() => setClosing(true));
    const teardown = teardownOf(spy);
    if (!teardown) throw new Error("expected teardown request");
    expect(onClosed).not.toHaveBeenCalled();

    await vi.advanceTimersByTimeAsync(550);
    flush();
    expect(onClosed).toHaveBeenCalledTimes(1);
    expect(teardownOf(spy)?.id).toBe(teardown.id);
    expect(teardownsTo(spy)).toHaveLength(1);
  });

  it("closes a retired Card immediately when it never mounted", async () => {
    const [closing, setClosing] = createSignal(false);
    const onClosed = vi.fn();
    mountCard({ closing, onClosed });
    const frame = await frameOf();
    const spy = spyPosts(frame);

    flush(() => setClosing(true));
    expect(onClosed).toHaveBeenCalledTimes(1);
    expect(teardownsTo(spy)).toEqual([]);
  });

  it("asks a Card to tear down once when unmounted", async () => {
    const { frame, spy, view } = await mountedCard();
    await handshake(frame, spy);

    view.unmount();

    const teardowns = teardownsTo(spy);
    expect(teardowns).toHaveLength(1);
    expect(teardowns[0]?.jsonrpc).toBe("2.0");
    expect(teardowns[0]?.id).toBeTruthy();
  });
});

describe("Unknown Card kinds and placeholder retirement", () => {
  it("shows a placeholder for an unknown kind and never turns it into markup", () => {
    const rendered = render(() => (
      <MessageCardRenderer card={{ kind: "chart", file: null }} files={{}} messageId="m1" />
    ));
    expect(rendered.getByText(t("chat.card.placeholder"))).toBeTruthy();
    expect(rendered.getByText("chart")).toBeTruthy();
    expect(rendered.container.querySelector("iframe")).toBeNull();
    cleanup();

    const xssKind = "<img src=x onerror=alert(1)><script>bad()</script>";
    const unsafe = render(() => (
      <MessageCardRenderer card={{ kind: xssKind, file: null }} files={{}} messageId="m2" />
    ));
    expect(unsafe.container.textContent).toBe(t("chat.card.placeholder"));
    expect(unsafe.container.querySelector("img")).toBeNull();
    expect(unsafe.container.querySelector("script")).toBeNull();
  });

  it("drops a placeholder row at once when its Message leaves the snapshot", () => {
    const msg = {
      id: "m1",
      chat: "h1",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      text: "A chart arrived.",
      at: "2026-01-01T00:00:01.000Z",
      seq: "2",
      run: null,
      file: null,
      card: { kind: "chart", file: null },
    } as Message;
    const placeholderRow: ChatRow = { message: msg, id: msg.id, app: false };
    expect(orderRows([placeholderRow], [])).toEqual([]);
  });
});
