import { waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import { hostStyles } from "@/pages/chat/model/hostStyles";
import { setTheme } from "@/shared/lib/theme";
import { appCard, appHtml, serveFiles, space } from "@/test/fakeSpace";
import { element, openChat, useView, type View } from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

// Opens the Chat with one app Card already in its record.
async function openCard(): Promise<View> {
  serveFiles();
  space.showAppCard(appCard, appHtml);
  return openChat();
}

// The Card's outer frame: the Space's sandbox proxy route.
async function frameOf(view: View): Promise<HTMLIFrameElement> {
  await waitFor(() => expect(view.container.querySelector("iframe.app-card__frame")).toBeTruthy());
  return element<HTMLIFrameElement>(view, "iframe.app-card__frame");
}

// One message the proxy frame posts to its host. The frame is sandboxed, so its
// origin serializes to "null"; the source window is the identity the host
// checks.
function fromProxy(frame: HTMLIFrameElement, message: unknown) {
  window.dispatchEvent(
    new MessageEvent("message", {
      data: message,
      origin: window.location.origin,
      source: frame.contentWindow as MessageEventSource,
    }),
  );
}

// One JSON-RPC message the Card sent, as the proxy relays it to the host.
function fromCard(frame: HTMLIFrameElement, payload: unknown) {
  fromProxy(frame, { neha: "sandbox-message", payload });
}

function spyPosts(frame: HTMLIFrameElement) {
  const target = frame.contentWindow;
  if (!target) throw new Error("the card's frame has no window");
  return vi.spyOn(target, "postMessage");
}

type PostSpy = ReturnType<typeof spyPosts>;

// One message the proxy frame posts to its host.
interface ProxyEnvelope {
  neha?: string;
  payload?: unknown;
}

// One host-to-app JSON-RPC frame, as the proxy relayed it.
interface HostStylesMessage {
  variables: Record<string, string>;
  css?: unknown;
}

interface HostContextMessage {
  theme?: string;
  styles?: HostStylesMessage;
}

interface CardFrameMessage {
  jsonrpc?: string;
  id?: unknown;
  method?: string;
  params?: HostContextMessage;
  result?: {
    hostContext?: HostContextMessage;
  };
}

// The JSON-RPC messages the host relayed to the Card.
function postsToApp(spy: PostSpy): CardFrameMessage[] {
  return spy.mock.calls
    .map(([message]) => message as ProxyEnvelope)
    .filter((message) => message.neha === "sandbox-post")
    .map((message) => message.payload as CardFrameMessage);
}

// The host-context-changed notification the host sent for one theme.
function contextChanged(spy: PostSpy, theme: string) {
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
}

// The Card's frame after the proxy said ready and the host handed it the
// document.
async function mountedApp(view: View): Promise<{
  frame: HTMLIFrameElement;
  spy: PostSpy;
}> {
  const frame = await frameOf(view);
  const spy = spyPosts(frame);
  fromProxy(frame, { neha: "sandbox-ready" });
  await waitFor(() =>
    expect(spy.mock.calls.some(([message]) => (message as ProxyEnvelope).neha === "mount")).toBe(
      true,
    ),
  );
  return { frame, spy };
}

// Answers the Card's initialize request and its initialized notification, so
// the app is fully mounted and may receive context updates.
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

describe("App with an app Card's host styles", () => {
  it("sends the 76 paper-ink style variables on initialize, with no font CSS", async () => {
    const view = await openCard();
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

  it("pushes the new styles through host-context-changed when the theme switches", async () => {
    const view = await openCard();
    const { frame, spy } = await mountedApp(view);
    await handshake(frame, spy);

    const init = postsToApp(spy).find((message) => message.id === 1);
    expect(init?.result?.hostContext?.styles?.variables).toEqual(hostStyles("light").variables);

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
    const dark = contextChanged(spy, "dark");
    expect(dark.jsonrpc).toBe("2.0");
    expect(dark.params.styles).not.toHaveProperty("css");
    expect(Object.keys(dark.params.styles.variables)).toHaveLength(76);
    expect(dark.params.styles.variables).toEqual(hostStyles("dark").variables);
    // The app hears the theme change in both the theme and the palette.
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
    const light = contextChanged(spy, "light");
    expect(light.params.styles.variables).toEqual(hostStyles("light").variables);
  });
});
