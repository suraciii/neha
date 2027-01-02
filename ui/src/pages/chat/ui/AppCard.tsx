import { createEffect, createSignal, onCleanup, onSettled, Show } from "solid-js";
import type {
  Card,
  Commands,
  FileSummary,
  McpAppCallResult,
  McpAppResourceResult,
  SendOutcome,
} from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import type { ResolvedTheme } from "@/shared/lib/interaction";
import { openShortcutLayer, useModalLayer } from "@/shared/lib/interaction";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import { clearAppContext, setAppContext } from "../model/appContext";
import {
  CARD_HOST_INFO,
  CARD_PROTOCOL_VERSION,
  cardAllowsClipboardWrite,
  cardCsp,
  cardHostCapabilities,
  cardLink,
  cardMessageText,
  cardModelContext,
  cardSandboxUrl,
  cardTheme,
  cardToolResult,
  clampCardHeight,
  INITIAL_CARD_HEIGHT,
  loadCardHtml,
  plainJson,
} from "../model/cards";
import { hostStyles, type McpUiHostStyles } from "../model/hostStyles";

interface AppCardProps {
  card: Card;
  // The File that holds the Card's HTML, as the Chat lists it.
  file: FileSummary | null;
  // The Message that carries the Card. An app's call names it, so the Space
  // reads the server from the Card's own record instead of trusting the app.
  message: string;
  // The Conversation the next Message is sent in, which is where the app's
  // silent Model context belongs.
  conversation: string;
  // The command transport an app's calls are relayed through.
  commands: Commands;
  // Puts the text a Card asks for in the Chat, through the Chat's own send.
  onSend: (text: string) => Promise<SendOutcome>;
  // Opens the Plugins page, where the Card's server signs in. A Chat that
  // offers no route still shows the hint, without the control.
  onOpenPlugins?: () => void;
  // The Chat retired this Card's row: the row is hidden but stays attached, and
  // the host asks the app to tear its resource down. The app's answer (or the
  // bounded wait) closes the row, and only then may `onClosed` take it away.
  closing?: boolean;
  onClosed?: () => void;
}

// One request or notification a Card sends its host.
interface CardMessage {
  id?: unknown;
  method: string;
  params?: unknown;
}

// One JSON-RPC message the host sends the Card's frame. A notification leaves
// the id out, and a request carries it; JSON drops the undefined ones.
interface CardFrameMessage {
  id?: unknown;
  method?: string;
  params?: unknown;
  result?: unknown;
  error?: { code: number; message: string };
}

// What the proxy says to the host: that its route loaded, one message the Card
// sent, or the one word that the Card's inner document navigated away from what
// the host mounted. The relay stops at that word.
interface ProxyReady {
  neha: "sandbox-ready";
}
interface ProxyMessage {
  neha: "sandbox-message";
  payload: unknown;
}
interface ProxyNavigation {
  neha: "sandbox-navigation";
}
// The reader pressed Escape while the app's own document held the keyboard.
// The relay reports the key without cancelling the app's handling of it, so a
// fullscreen Card can return to the Chat.
interface ProxyEscape {
  neha: "sandbox-escape";
}

// The document the host hands the proxy once it is ready: the Card's exact
// bytes, unparsed, and the policy the proxy prepends as a meta tag. The proxy's
// relay back to the host is bound to the document it mounts by a channel that
// document owns, so the mount carries no secret of its own.
interface ProxyMount {
  neha: "mount";
  html: string;
  csp: string;
  // The app's resource declared that it may write the clipboard, so the proxy
  // mirrors the permission onto the frame it mounts.
  clipboardWrite?: boolean;
}

// One host→Card JSON-RPC message, relayed by the proxy into the Card's frame.
interface ProxyPost {
  neha: "sandbox-post";
  payload: unknown;
}

// The two ways a Card may sit in the Chat: in the Message's own flow, or over
// the whole viewport until the reader leaves.
type CardDisplayMode = "inline" | "fullscreen";

const CARD_DISPLAY_MODES: readonly CardDisplayMode[] = ["inline", "fullscreen"];

// The host context a Card reads, per the MCP Apps schema.
interface CardHostContext {
  theme: ResolvedTheme;
  locale: string;
  displayMode: CardDisplayMode;
  availableDisplayModes: readonly CardDisplayMode[];
  styles: McpUiHostStyles;
  containerDimensions: { width: number; height: number };
}

// A tool call the server marks destructive, held until the reader confirms it.
// The request's id waits with it, so the app's answer names the request it made.
interface PendingCall {
  id: unknown;
  // The name the App asked to call, kept for execution.
  tool: string;
  // What the confirmation row shows: the server's scrubbed label.
  label: string;
  arguments: Record<string, unknown>;
  description: string;
}

// How long the host keeps a retired Card's row attached while it waits for the
// app's answer to the teardown request. A document that never answers must not
// hold its row forever, so the wait is bounded; the answer closes it sooner.
const TEARDOWN_ACK_MS = 500;

// How long an app's relayed call or resource read may take. The Space's own
// wait is 90 seconds; one that outlives it is answered with a fixed error.
const MCP_APP_TIMEOUT_MS = 90_000;

// What a failed relay tells the app: that it failed, never what the Space's
// error carried.
const CALL_FAILED = "the tool call did not go through";
const RESOURCE_FAILED = "the resource could not be read";

// The host's teardown requests, numbered so an answer names the one Card it is
// for.
let teardownSeq = 0;

// The language a Card hears: the Space's interface ships two, and the MCP Apps
// schema names a BCP 47 tag.
function cardLocale(): string {
  return locale() === "zh-CN" ? "zh" : "en";
}

// A parsed JSON-RPC frame, before it is known to be a request or a answer.
function parseFrame(data: unknown): Record<string, unknown> | null {
  let frame = data;
  if (typeof frame === "string") {
    try {
      frame = JSON.parse(frame) as unknown;
    } catch {
      return null;
    }
  }
  if (!frame || typeof frame !== "object" || Array.isArray(frame)) return null;
  return frame as Record<string, unknown>;
}

// An object a Card sent, or an empty one.
function objectOf(value: unknown): Record<string, unknown> | null {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

// The proxy's protocol message a window message is, when it is one. A window
// message that is not the proxy's protocol is not part of the relay.
type ProxyNotice = ProxyReady | ProxyMessage | ProxyNavigation | ProxyEscape;

function proxyNoticeOf(value: unknown): ProxyNotice | null {
  const notice = objectOf(value);
  if (!notice) return null;
  switch (notice.neha) {
    case "sandbox-ready":
    case "sandbox-message":
    case "sandbox-navigation":
    case "sandbox-escape":
      return notice as unknown as ProxyNotice;
    default:
      return null;
  }
}

// One interactive Card, rendered in a frame that shares no origin with the
// Space. The host owns the frame: it answers the Card's JSON-RPC messages and
// relays nothing of its own session into it.
export default function AppCard(props: AppCardProps) {
  let container: HTMLDivElement | undefined;
  let frame: HTMLIFrameElement | undefined;
  let expandButton: HTMLButtonElement | undefined;
  let exitButton: HTMLButtonElement | undefined;
  // Identifies this mounted Card instance so closing one pane (e.g. ThreadView)
  // never clears model context written by a sibling mounted copy of the same
  // Group root Message in the Stream.
  const contextOwner = Symbol("app-card");
  // The observer that reports the room the Card's frame really has. It is
  // installed once the container exists, and it also watches the frame, whose
  // height changes when a confirmation or sign-in row is added above it.
  let resizeObserver: ResizeObserver | undefined;
  // The Card's HTML exactly as the Space served it, and the policy it runs
  // under. The host never parses or rewrites the document: the proxy prepends
  // the policy meta itself.
  const [source, setSource] = createSignal<{ html: string; csp: string } | null>(null);
  const [failed, setFailed] = createSignal(false);
  const [height, setHeight] = createSignal(INITIAL_CARD_HEIGHT);
  // The proxy answered ready, so it may be handed the Card's document.
  const [proxyReady, setProxyReady] = createSignal(false);
  // The Card's place: in the Message's flow, or over the viewport. Only the
  // wrapper's class and the frame's style change; the element stays attached.
  const [displayMode, setDisplayMode] = createSignal<CardDisplayMode>("inline");
  // A destructive tool the reader must confirm before the Space runs it.
  const [pendingCall, setPendingCall] = createSignal<PendingCall | null>(null);
  const [confirming, setConfirming] = createSignal(false);
  // The Card's server needs the reader to connect an account before a call.
  const [authRequired, setAuthRequired] = createSignal(false);

  // The view answered initialize and may now receive the tool's data. Only the
  // view's own `ui/notifications/initialized` starts that: the notification is
  // view→host, so the host never sends one.
  let answered = false;
  let ready = false;
  // The document was handed to the proxy, so its JSON-RPC messages may cross.
  let mounted = false;
  // The Card's inner document navigated: the relay is dead for good, and no
  // further app data may reach that frame.
  let revoked = false;
  // The host context the Card last heard, so a change is told once: its theme,
  // its styles, its language, the mode it occupies, and the room it has.
  let toldLocale: string | null = null;
  let toldTheme: ResolvedTheme | null = null;
  let toldStyles: McpUiHostStyles | null = null;
  let toldDisplayMode: CardDisplayMode | null = null;
  let toldDimensions: string | null = null;
  // The teardown request the host sent for this Card's document, if it sent
  // one: the request id an answer must name, and the row-removal wait. The
  // request goes at most once, whether the Chat retired the row (`closing`) or
  // the whole frame is leaving with its page.
  let teardownAsked = false;
  let teardownId = 0;
  let teardownTimer = 0;
  // The app answered (or the bounded wait ended), so its row may leave.
  let closed = false;
  // The document the frame currently shows: its File, size, and policy. The page
  // may re-announce the same one — a refresh answering with the same record, or
  // this Chat's view frozen while it closes — and that must not read the bytes
  // again or reset the app.
  let shownDocument: string | null = null;
  // The document generation a relayed answer belongs to. A reply that arrives
  // after the app navigated away or a new document mounted must not answer for
  // the document that is no longer there.
  let documentGeneration = 0;

  // Sends one control message to the proxy frame. The proxy is sandboxed, so
  // its origin is opaque; the source window is the identity the host checks on
  // the way back, and the target accepts any origin.
  const tellProxy = (message: ProxyMount | ProxyPost) => {
    frame?.contentWindow?.postMessage(message, "*");
  };

  // Relays one JSON-RPC message to the Card through the proxy. Only a mounted
  // document hears it, and never one that navigated away from what was mounted.
  const post = (message: CardFrameMessage) => {
    if (!mounted || revoked) return;
    tellProxy({
      neha: "sandbox-post",
      // A Card's frame receives plain JSON. The host's own state is a Solid
      // store, whose objects are proxies a real browser's postMessage refuses
      // with a DataCloneError, even though a test's spy sees nothing.
      payload: plainJson({ jsonrpc: "2.0", ...message }),
    });
  };
  const answer = (id: unknown, result: unknown) => post({ id, result });
  const refuse = (id: unknown, code: number, message: string) =>
    post({ id, error: { code, message } });

  // Hands the Card's document to the proxy once both the bytes and the route
  // are there. The bytes are the Card's own: the proxy is what puts the policy
  // in front of them.
  createEffect(
    () => ({
      card: source(),
      ready: proxyReady(),
      clipboardWrite: cardAllowsClipboardWrite(props.card),
    }),
    ({ card, ready, clipboardWrite }) => {
      if (!card || !ready || mounted || revoked) return;
      mounted = true;
      tellProxy({
        neha: "mount",
        html: card.html,
        csp: card.csp,
        ...(clipboardWrite ? { clipboardWrite: true } : {}),
      });
    },
  );

  // Reads a Card's HTML once its Message names the File that holds it. A Card
  // whose File never arrives, or whose bytes are gone, shows one quiet line.
  createEffect(
    () => ({
      id: props.card.file ?? null,
      size: props.file?.size ?? null,
      csp: props.card.csp ?? null,
    }),
    ({ id, size, csp }) => {
      const document = JSON.stringify([id, size, csp]);
      if (document === shownDocument) return;
      shownDocument = document;
      documentGeneration += 1;
      // The frame a previous document mounted is leaving; it need not keep
      // reporting a size to the observer.
      if (frame) resizeObserver?.unobserve(frame);
      // A new document starts a new frame, a new relay, and a new handshake. A
      // fullscreen Card returns to its Message rather than covering the new one,
      // and a confirmation or sign-in hint belongs to the document that asked.
      setSource(null);
      setFailed(false);
      setProxyReady(false);
      setDisplayMode("inline");
      setPendingCall(null);
      setConfirming(false);
      setAuthRequired(false);
      mounted = false;
      revoked = false;
      answered = false;
      ready = false;
      toldLocale = null;
      toldTheme = null;
      toldStyles = null;
      toldDisplayMode = null;
      toldDimensions = null;
      if (id === null) {
        setFailed(true);
        return;
      }
      let current = true;
      void loadCardHtml(id, size).then(
        (html) => {
          if (!current) return;
          // The exact bytes, with no tag prepended and nothing parsed: the
          // proxy is what puts the policy meta in front of them.
          setSource({ html, csp: cardCsp(csp) });
        },
        () => {
          if (!current) return;
          setFailed(true);
        },
      );
      return () => {
        current = false;
      };
    },
  );

  function containerWidth(): number {
    const width = container?.getBoundingClientRect().width ?? 0;
    return Math.max(0, Math.round(width));
  }

  // The height the frame really occupies. In fullscreen the inline request no
  // longer decides it, so the app is told the room it has instead.
  function frameHeight(): number {
    const rect = frame?.getBoundingClientRect().height ?? 0;
    return Math.max(0, Math.round(rect));
  }

  // What a Card reads about its host: the client's current theme and its
  // styles, the reader's language, the mode it occupies, and the size the
  // frame really has.
  function hostContext(): CardHostContext {
    const mode = displayMode();
    const theme = cardTheme();
    return {
      theme,
      locale: cardLocale(),
      displayMode: mode,
      availableDisplayModes: [...CARD_DISPLAY_MODES],
      // The paper-ink palette for the theme the reader sees. `cardTheme()` is
      // read here in the compute phase, so a theme switch republishes it.
      styles: hostStyles(theme),
      // An inline Card occupies the height it asked for; a fullscreen one fills
      // the viewport below its bar, whatever the inline request was.
      containerDimensions: {
        width: containerWidth(),
        height: mode === "fullscreen" ? frameHeight() : height(),
      },
    };
  }

  // Posts one host context the Card has not heard yet: the theme, the language,
  // the mode it occupies, and the room it has all travel together, and a
  // context it already heard is not told again.
  function publishHostContext(context: CardHostContext) {
    if (!ready) return;
    const dimensions = `${context.containerDimensions.width}x${context.containerDimensions.height}`;
    if (
      context.locale === toldLocale &&
      context.theme === toldTheme &&
      context.styles === toldStyles &&
      context.displayMode === toldDisplayMode &&
      dimensions === toldDimensions
    ) {
      return;
    }
    toldLocale = context.locale;
    toldTheme = context.theme;
    toldStyles = context.styles;
    toldDisplayMode = context.displayMode;
    toldDimensions = dimensions;
    post({ method: "ui/notifications/host-context-changed", params: context });
  }

  // Every signal the context carries is read in the compute phase, so a change
  // to the theme, the language, the mode, or the frame's height sends the whole
  // context at the next flush. The ResizeObserver covers the one thing that is
  // layout rather than a signal: the container's own size.
  createEffect(
    () => hostContext(),
    (context) => publishHostContext(context),
  );

  // Answers the Card's initialize request. A Card that names the server that
  // made it is offered that server's tools and resources; a historical Card
  // that names none is offered neither. The tool's call and its answer wait for
  // the view's own initialized notification.
  function initialize(id: unknown) {
    const context = hostContext();
    answered = true;
    ready = false;
    toldLocale = context.locale;
    toldTheme = context.theme;
    toldStyles = context.styles;
    toldDisplayMode = context.displayMode;
    toldDimensions = `${context.containerDimensions.width}x${context.containerDimensions.height}`;
    answer(id, {
      protocolVersion: CARD_PROTOCOL_VERSION,
      hostInfo: { ...CARD_HOST_INFO },
      hostCapabilities: cardHostCapabilities(props.card),
      hostContext: context,
    });
  }

  // The view is initialized, so it can read the tool's call and its answer in
  // the order the model made them.
  function handOff() {
    if (!answered || ready) return;
    ready = true;
    post({
      method: "ui/notifications/tool-input",
      params: { arguments: props.card.input },
    });
    post({
      method: "ui/notifications/tool-result",
      params: cardToolResult(props.card),
    });
    // The reader may have changed the theme or the language while the handshake
    // ran.
    publishHostContext(hostContext());
  }

  // The reader asked to expand the Card from its inline host control.
  function enterFullscreen() {
    if (displayMode() === "fullscreen" || failed() || source() === null) return;
    setDisplayMode("fullscreen");
    queueMicrotask(() => exitButton?.focus());
  }

  // The reader left fullscreen: the Card returns to its Message, and the app is
  // told the room it has there. The frame element never moves, so the app's
  // document and state survive the switch.
  function exitFullscreen() {
    if (displayMode() !== "fullscreen") return;
    const active = document.activeElement;
    const shouldRestore =
      active === null || active === document.body || (container?.contains(active) ?? false);
    // The context effect sends the new mode and room once the flush lays the
    // frame out at its inline height again.
    setDisplayMode("inline");
    if (shouldRestore) queueMicrotask(() => expandButton?.focus());
  }

  // Escape leaves fullscreen while fullscreen is the surface that covers the
  // Chat. The registration lives exactly as long as the mode does.
  createEffect(
    () => displayMode() === "fullscreen",
    (fullscreen) => {
      if (!fullscreen) return;
      return openShortcutLayer({ id: "app-card", close: exitFullscreen });
    },
  );

  // A fullscreen Card covers the whole viewport, so it is a modal layer for
  // the surfaces behind it (including the digest's display qualification).
  // Inline Cards, a return to inline, a replaced document, and unmount all
  // release the layer.
  useModalLayer(() => displayMode() === "fullscreen");

  // Relays one `tools/call` to the Space. The app never names the server or a
  // credential: the Message names both, and the Space reads them from the
  // Card's record and the reader's own Vault.
  async function callTool(
    id: unknown,
    tool: string,
    args: Record<string, unknown>,
    confirmed: boolean,
  ) {
    const generation = documentGeneration;
    let result: McpAppCallResult;
    try {
      result = await props.commands.command(
        "mcp_app_call",
        {
          message: props.message,
          tool,
          arguments: args,
          ...(confirmed ? { confirmed: true } : {}),
        },
        MCP_APP_TIMEOUT_MS,
        undefined,
        // The call runs inside the Space that holds the app's session, so a
        // repeated id after a handoff could run the tool twice.
        { idempotent: false },
      );
    } catch {
      if (generation !== documentGeneration) return;
      refuse(id, -32603, CALL_FAILED);
      return;
    }
    if (generation !== documentGeneration || revoked) return;
    if (result?.status === "ok") {
      setAuthRequired(false);
      answer(id, result.result);
      return;
    }
    if (result?.status === "confirmation_required") {
      // A destructive tool waits for the reader. Only one call is held at a
      // time: replacing it would leave the first request unanswered.
      if (!confirmed && pendingCall() === null) {
        setAuthRequired(false);
        setPendingCall({
          id,
          tool,
          label: result.tool || tool,
          arguments: args,
          description: result.description,
        });
        return;
      }
      refuse(id, -32603, CALL_FAILED);
      return;
    }
    if (result?.status === "auth_required") {
      setAuthRequired(true);
      refuse(id, -32603, "connect your account to continue");
      return;
    }
    refuse(id, -32603, CALL_FAILED);
  }

  // Runs the call the reader confirmed, and answers the request it held.
  async function confirmCall() {
    const pending = pendingCall();
    if (!pending || confirming()) return;
    setConfirming(true);
    try {
      await callTool(pending.id, pending.tool, pending.arguments, true);
    } finally {
      setConfirming(false);
      setPendingCall(null);
    }
  }

  // Declines the held call: the app learns the reader said no, and the Card
  // stays in place.
  function cancelCall() {
    const pending = pendingCall();
    if (!pending) return;
    setPendingCall(null);
    refuse(pending.id, -32603, "the user did not confirm the tool call");
  }

  // Relays one `resources/read` to the Space. The app names a `ui://` resource
  // of its own server; the Space checks the URI and returns the text it read.
  async function readResource(id: unknown, uri: string) {
    const generation = documentGeneration;
    let result: McpAppResourceResult;
    try {
      result = await props.commands.command(
        "mcp_app_resource",
        { message: props.message, uri },
        MCP_APP_TIMEOUT_MS,
      );
    } catch {
      if (generation !== documentGeneration) return;
      refuse(id, -32603, RESOURCE_FAILED);
      return;
    }
    if (result?.status === "ok") {
      if (generation !== documentGeneration || revoked) return;
      answer(id, result.result);
      return;
    }
    if (generation !== documentGeneration || revoked) return;
    if (result?.status === "auth_required") {
      setAuthRequired(true);
      refuse(id, -32603, "connect your account to continue");
      return;
    }
    refuse(id, -32603, RESOURCE_FAILED);
  }

  function dispatch(message: CardMessage) {
    const params = objectOf(message.params) ?? {};
    const id = message.id;
    // A notification has no id, so only a request is answered.
    const asked = id !== undefined && id !== null;
    switch (message.method) {
      case "ui/initialize":
        if (asked) initialize(id);
        return;
      case "ui/notifications/initialized":
        // The view finished initializing; only now may it receive the tool's
        // data. The notification is never answered.
        handOff();
        return;
      case "ui/notifications/size-changed": {
        const next = params.height;
        if (typeof next === "number" && Number.isFinite(next)) setHeight(clampCardHeight(next));
        return;
      }
      case "ui/update-model-context": {
        // A Card that names its server may hand the host the state the next
        // turn should read. It stays client-side until a Message is sent, so
        // the Chat shows no bubble and starts no Run.
        if (!asked) return;
        if (!props.card.server) {
          refuse(id, -32601, "the host keeps no app context");
          return;
        }
        const text = cardModelContext(params);
        // The request replaces the previous context: an empty one clears it.
        if (text === null) clearAppContext(props.conversation, props.message, contextOwner);
        else setAppContext(props.conversation, props.message, text, contextOwner);
        answer(id, {});
        return;
      }
      case "tools/call": {
        if (!asked) return;
        // Only a Card that names its server has a tool to call: a historical
        // Card was offered no server capabilities, so it has nothing to relay.
        if (!props.card.server) {
          refuse(id, -32601, "the host offers no tools");
          return;
        }
        const name = params.name;
        const args = params.arguments;
        if (typeof name !== "string" || name.trim() === "") {
          refuse(id, -32602, "the card named no tool");
          return;
        }
        if (
          args !== undefined &&
          args !== null &&
          (typeof args !== "object" || Array.isArray(args))
        ) {
          refuse(id, -32602, "the card's tool arguments must be an object");
          return;
        }
        void callTool(id, name, (args ?? {}) as Record<string, unknown>, false);
        return;
      }
      case "resources/read": {
        if (!asked) return;
        if (!props.card.server) {
          refuse(id, -32601, "the host offers no resources");
          return;
        }
        const uri = params.uri;
        if (typeof uri !== "string" || uri === "") {
          refuse(id, -32602, "the card named no resource");
          return;
        }
        void readResource(id, uri);
        return;
      }
      case "ui/request-display-mode": {
        if (!asked) return;
        const mode = params.mode;
        if (mode !== "inline" && mode !== "fullscreen") {
          refuse(id, -32602, "the host offers inline or fullscreen");
          return;
        }
        // The app hears the mode the host took, then the same change reaches it
        // as host context like any other. Returning to inline routes through
        // `exitFullscreen` so keyboard focus returns to the inline toggle.
        if (mode === "inline") exitFullscreen();
        else setDisplayMode("fullscreen");
        answer(id, { mode });
        return;
      }
      case "ui/open-link": {
        if (!asked) return;
        const link = cardLink(params.url);
        if (link === null) {
          refuse(id, -32602, "the host does not open this link");
          return;
        }
        window.open(link, "_blank", "noopener");
        answer(id, {});
        return;
      }
      case "ui/message": {
        if (!asked) return;
        const text = cardMessageText(params);
        if (text === null) {
          refuse(id, -32602, "the card sent no user text");
          return;
        }
        void props.onSend(text).then(
          (outcome) => {
            // A delivery the client cannot confirm is answered as taken: the
            // Message may be in the Space already, and a Card told otherwise
            // would send its words a second time.
            if (outcome === "failed") refuse(id, -32603, "the Chat did not take the message");
            else answer(id, {});
          },
          () => refuse(id, -32603, "the Chat did not take the message"),
        );
        return;
      }
      default:
        // An unknown notification is ignored; an unknown request is refused.
        if (asked) refuse(id, -32601, "method not found");
    }
  }

  // Takes one JSON-RPC frame the proxy relayed from the Card. The proxy has
  // already checked that the inner document is the one it mounted, so the host
  // only validates the frame itself.
  function receiveFrame(raw: Record<string, unknown>) {
    const id = raw.id;
    const asked = id !== undefined && id !== null;
    if (raw.jsonrpc !== "2.0") {
      if (asked) refuse(id, -32600, "invalid request");
      return;
    }
    if (typeof raw.method !== "string") {
      // A response to a request the host sent needs no answer; anything else
      // that names an id is malformed as a request.
      if (asked && !("result" in raw) && !("error" in raw)) refuse(id, -32600, "invalid request");
      return;
    }
    dispatch({ id, method: raw.method, params: raw.params });
  }

  // The Card's inner document navigated away from what the host mounted: the
  // proxy stops relaying, the host never hands the new document the Card's
  // data, and the frame gives way to the quiet failure line.
  function revoke() {
    if (revoked) return;
    revoked = true;
    documentGeneration += 1;
    // The document that held the state is gone with the relay.
    clearAppContext(props.conversation, props.message, contextOwner);
    setProxyReady(false);
    setFailed(true);
    // A document that left what the host mounted cannot fill the viewport: the
    // failure line takes the Message's place like any other.
    setDisplayMode("inline");
    setPendingCall(null);
    setAuthRequired(false);
  }

  // Lets the retired row leave: the app answered the teardown request, or the
  // bounded wait ended. Only the Chat takes the row out of the stream, and only
  // from here, so the frame stays attached (and the app alive) throughout the
  // handshake.
  function finishClose() {
    if (closed) return;
    closed = true;
    if (teardownTimer !== 0) {
      window.clearTimeout(teardownTimer);
      teardownTimer = 0;
    }
    props.onClosed?.();
  }

  // Asks the mounted app to tear its resource down, at most once. The request is
  // a JSON-RPC request with an id, sent through the proxy relay, and the app's
  // answer comes back through the same relay. A Card that never mounted, or
  // whose document navigated away, has no document to hear it: its row may leave
  // at once.
  function requestTeardown() {
    if (teardownAsked || closed) return;
    teardownAsked = true;
    const proxy = frame;
    if (!proxy || !mounted || revoked || !proxy.contentWindow) {
      finishClose();
      return;
    }
    teardownId = ++teardownSeq;
    teardownTimer = window.setTimeout(finishClose, TEARDOWN_ACK_MS);
    tellProxy({
      neha: "sandbox-post",
      payload: plainJson({
        jsonrpc: "2.0",
        id: teardownId,
        method: "ui/resource-teardown",
        params: {},
      }),
    });
  }

  // The Chat retired this Card's row: keep the frame attached (its row is
  // hidden in place, not moved) until the app answers or the bounded wait ends.
  // The Chat's own removal of a Message is what drives this, never the
  // component's cleanup.
  createEffect(
    () => props.closing === true,
    (closing) => {
      if (closing) requestTeardown();
    },
  );

  // Takes one message from the proxy's window. The relay is the only way a
  // Card's words reach the host: an inner document has no line to it, so a
  // document that navigates cannot keep speaking. The proxy's frame is the one
  // identity the host checks, and the relay only exists once the proxy mounted
  // the document: a word left over from a replaced frame must reach neither the
  // host's handshake nor the Card that replaced it.
  function receive(event: MessageEvent) {
    const proxy = frame?.contentWindow;
    if (!proxy || event.source !== proxy) return;
    const notice = proxyNoticeOf(event.data);
    if (!notice) return;
    switch (notice.neha) {
      case "sandbox-ready":
        // A ready from a frame that is being replaced arrives while no
        // document is mounted here: only the current frame's ready counts.
        if (!revoked && source() !== null) setProxyReady(true);
        return;
      case "sandbox-message": {
        if (!mounted || revoked) return;
        const raw = parseFrame(notice.payload);
        if (raw === null) return;
        // The app's answer to the host's one teardown request names its id and
        // ends the host's wait; it is not part of the app's own protocol.
        if (
          teardownAsked &&
          !closed &&
          raw.id === teardownId &&
          typeof raw.method !== "string" &&
          ("result" in raw || "error" in raw)
        ) {
          finishClose();
          return;
        }
        receiveFrame(raw);
        return;
      }
      case "sandbox-navigation":
        if (!mounted) return;
        revoke();
        return;
      case "sandbox-escape":
        // The app's own document held the keyboard. Escape still returns the
        // Card from fullscreen; the app keeps whatever it did with the key.
        if (!mounted || revoked) return;
        exitFullscreen();
        return;
    }
  }

  onSettled(() => {
    const listener = (event: MessageEvent) => receive(event);
    window.addEventListener("message", listener);
    return () => window.removeEventListener("message", listener);
  });

  // The room a Card has changes with the window, the Message's layout, or the
  // mode it occupies. A ready app hears the new dimensions; an app still
  // handshaking learns them from its initialize answer.
  onSettled(() => {
    if (typeof ResizeObserver === "undefined" || !container) return;
    const observer = new ResizeObserver(() => publishHostContext(hostContext()));
    observer.observe(container);
    resizeObserver = observer;
    if (frame) observer.observe(frame);
    return () => {
      resizeObserver = undefined;
      observer.disconnect();
    };
  });

  // A confirmation or sign-in row takes room above the frame without changing
  // the wrapper's own box. The fullscreen frame's measured height decides the
  // app's containerDimensions, so the app must hear the new room.
  createEffect(
    () => ({ pending: pendingCall(), auth: authRequired() }),
    () => {
      if (!ready) return;
      const scheduled = requestAnimationFrame(() => publishHostContext(hostContext()));
      return () => cancelAnimationFrame(scheduled);
    },
  );

  // The frame is leaving with its page before the Chat retired the row (the
  // reader left the Chat, or the record replaced the Message). Its document
  // cannot answer once the frame is gone, so the host only tells it once, and
  // does not wait. The normal path is `closing`, which keeps the row in place
  // until the app answers.
  onCleanup(() => {
    // A Card that leaves takes its Model context with it: a stale state must
    // not reach a later Message after the app that produced it is gone.
    clearAppContext(props.conversation, props.message, contextOwner);
    if (teardownTimer !== 0) {
      window.clearTimeout(teardownTimer);
      teardownTimer = 0;
    }
    if (teardownAsked || closed) return;
    const proxy = frame;
    if (!proxy || !mounted || revoked || !proxy.contentWindow) return;
    teardownAsked = true;
    tellProxy({
      neha: "sandbox-post",
      payload: plainJson({
        jsonrpc: "2.0",
        id: ++teardownSeq,
        method: "ui/resource-teardown",
        params: {},
      }),
    });
  });

  return (
    <div
      class={`app-card${displayMode() === "fullscreen" ? " app-card--fullscreen" : ""}`}
      ref={container}
    >
      <Show when={!failed() && source() !== null}>
        <div class="app-card__bar">
          <Show
            when={displayMode() === "fullscreen"}
            fallback={
              <IconButton
                ref={(element) => {
                  expandButton = element;
                }}
                icon="expand"
                label={t("chat.card.fullscreen.enter")}
                class="app-card__expand"
                onClick={enterFullscreen}
              />
            }
          >
            <IconButton
              ref={(element) => {
                exitButton = element;
              }}
              icon="collapse"
              label={t("chat.card.fullscreen.exit")}
              class="app-card__exit"
              onClick={exitFullscreen}
            />
          </Show>
        </div>
      </Show>
      <Show when={!failed()}>
        <Show when={pendingCall()}>
          {(pending) => (
            <InlineConfirm
              armed
              hiddenTrigger
              tone="danger"
              class="app-card__confirm"
              label={pending().label}
              hint={`${pending().label} · ${t("chat.card.confirm.hint")}`}
              detail={pending().description || undefined}
              cancelLabel={t("chat.card.confirm.cancel")}
              confirmLabel={t("chat.card.confirm.confirm")}
              working={confirming()}
              disabled={confirming()}
              onArm={() => {}}
              onCancel={cancelCall}
              onConfirm={confirmCall}
            />
          )}
        </Show>
        <Show when={authRequired()}>
          <p class="app-card__auth" role="status">
            <span>{t("chat.card.authRequired")}</span>
            <Show when={props.onOpenPlugins !== undefined}>
              <button
                class="app-card__auth-action"
                type="button"
                onClick={() => props.onOpenPlugins?.()}
              >
                {t("chat.card.authConnect")}
              </button>
            </Show>
          </p>
        </Show>
      </Show>
      <Show
        when={!failed()}
        fallback={
          <p class="app-card__state" role="status">
            {t("chat.card.failed")}
          </p>
        }
      >
        <Show
          when={source()}
          fallback={
            <p class="app-card__state" role="status">
              {t("chat.card.loading")}
            </p>
          }
        >
          {(_source) => (
            <iframe
              ref={(node) => {
                frame = node;
                // The frame changes height when a confirmation row appears
                // above it; its box is the room the app really has.
                resizeObserver?.observe(node);
              }}
              class="app-card__frame"
              title={t("chat.card.title")}
              sandbox="allow-scripts"
              referrerpolicy="no-referrer"
              // The route carries the Card's effective policy, so the proxy can
              // hold the app frame's own navigation to the frame rule the Card
              // declared (or to none at all).
              src={cardSandboxUrl(cardCsp(props.card.csp))}
              // The clipboard is the app's permission, mirrored on both the
              // outer frame and the proxy's inner one; without it neither
              // attribute is set.
              allow={cardAllowsClipboardWrite(props.card) ? "clipboard-write" : undefined}
              // Inline keeps the height the app asked for; fullscreen lets the
              // wrapper's flex layout own the height.
              style={displayMode() === "fullscreen" ? undefined : { height: `${height()}px` }}
            />
          )}
        </Show>
      </Show>
    </div>
  );
}
