import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { setTheme } from "@/shared/lib/interaction";
import {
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
  DEFAULT_CARD_CSP,
  loadCardHtml,
  MAX_CARD_HEIGHT,
  MIN_CARD_HEIGHT,
  plainJson,
  readCard,
} from "./cards";

afterEach(() => {
  vi.restoreAllMocks();
});

describe("cards", () => {
  it("loads card HTML from the File route without a transfer-mode query", async () => {
    const fetchMock = vi.spyOn(globalThis, "fetch").mockResolvedValue(
      new Response("<p>card</p>", {
        status: 200,
        headers: { "content-length": "11" },
      }),
    );

    await expect(loadCardHtml("file/id", null)).resolves.toBe("<p>card</p>");
    expect(fetchMock).toHaveBeenCalledWith("/api/files/file%2Fid", {
      credentials: "same-origin",
    });
  });

  it("gives a card the host's safe policy when it names none of its own", () => {
    expect(cardCsp(null)).toBe(DEFAULT_CARD_CSP);
    expect(cardCsp(undefined)).toBe(DEFAULT_CARD_CSP);
    expect(cardCsp("")).toBe(DEFAULT_CARD_CSP);
    expect(cardCsp("   ")).toBe(DEFAULT_CARD_CSP);
    // The safe policy forbids the network, so a Card cannot reach another
    // origin or the Space under it.
    expect(cardCsp(null)).toContain("default-src 'none'");
    expect(cardCsp(null)).toContain("connect-src 'none'");
    expect(cardCsp(null)).toContain("base-uri 'self'");
  });

  it("gives a card the local capabilities it needs without widening its frame", () => {
    expect(cardCsp(null).split("; ")).toEqual([
      "default-src 'none'",
      "script-src 'self' 'unsafe-inline'",
      "style-src 'self' 'unsafe-inline'",
      "img-src 'self' data: blob:",
      "media-src 'self' data: blob:",
      "font-src 'self' data:",
      "connect-src 'none'",
      "base-uri 'self'",
      "object-src 'none'",
      "worker-src blob:",
    ]);
    expect(cardCsp(null)).not.toContain("'unsafe-eval'");
  });

  it("uses the policy a card names exactly", () => {
    const csp = `default-src 'none'; img-src "https://a.example" data:; report-uri & <x>`;
    expect(cardCsp(csp)).toBe(csp);
    // The client hands the policy to the proxy raw: the proxy escapes it when
    // it prepends the meta, so the client never builds markup of its own.
    expect(cardCsp(csp)).not.toContain("&quot;");
  });

  it("builds the proxy frame's URL from only the card's first frame-src directive", () => {
    // The default policy names no frame-src, so the proxy route carries no
    // query and the app frame may navigate nowhere.
    expect(cardSandboxUrl(DEFAULT_CARD_CSP)).toBe("/api/mcp/card/sandbox");

    // A declared frame-src survives, normalized, while every other directive
    // stays out of the URL: the proxy rebuilds only the frame rule from the
    // query, and the rest of the policy travels on the Card's mount message.
    const policy = "default-src 'none'; frame-src https://embed.example.com; img-src data:";
    const url = cardSandboxUrl(policy);
    expect(url).toBe(
      `/api/mcp/card/sandbox?csp=${encodeURIComponent("frame-src https://embed.example.com")}`,
    );
    expect(new URL(url, "http://space.test").searchParams.get("csp")).toBe(
      "frame-src https://embed.example.com",
    );
    expect(url).not.toContain("default-src");
    expect(url).not.toContain("img-src");

    // The directive name is matched without regard to case, surrounding
    // whitespace is trimmed, and only the first occurrence is used.
    const mixed = "  FRAME-SRC   https://embed.example.com   ; frame-src https://other.example  ";
    expect(cardSandboxUrl(mixed)).toBe(
      `/api/mcp/card/sandbox?csp=${encodeURIComponent("frame-src https://embed.example.com")}`,
    );
    // A frame-src with no source, or only 'none', blocks every navigation the
    // same way a missing directive does; the query is omitted instead of
    // carrying an empty or `'none'` frame rule.
    expect(cardSandboxUrl("default-src 'none'; frame-src")).toBe("/api/mcp/card/sandbox");
    expect(cardSandboxUrl("default-src 'none'; frame-src 'none'")).toBe("/api/mcp/card/sandbox");
    expect(cardSandboxUrl("  FRAME-SRC   'NONE'  ")).toBe("/api/mcp/card/sandbox");
    // Only the first frame-src counts, even when it blocks every frame.
    expect(cardSandboxUrl("frame-src 'none'; frame-src https://later.example")).toBe(
      "/api/mcp/card/sandbox",
    );

    // A policy with no frame-src omits the query cleanly, and a long policy's
    // URL carries only its short frame-src instead of the whole policy.
    expect(cardSandboxUrl("default-src 'none'; img-src https://a.example")).toBe(
      "/api/mcp/card/sandbox",
    );
    const long = `default-src 'none'; frame-src https://embed.example.com; img-src ${Array.from(
      { length: 200 },
      (_, index) => `https://cdn${index}.example.com`,
    ).join(" ")}`;
    const longUrl = cardSandboxUrl(long);
    expect(longUrl).toBe(
      `/api/mcp/card/sandbox?csp=${encodeURIComponent("frame-src https://embed.example.com")}`,
    );
    expect(longUrl.length).toBeLessThan(100);
  });

  it("copies a value to plain JSON, the shape a frame boundary needs", () => {
    // The host's store objects are proxies, which a structured clone refuses.
    const proxied = new Proxy({ answer: 42, nested: { ok: true } }, {});
    expect(() => structuredClone(proxied)).toThrow();
    const plain = plainJson(proxied);
    expect(() => structuredClone(plain)).not.toThrow();
    expect(structuredClone(plain)).toEqual({ answer: 42, nested: { ok: true } });
    // A field whose value is undefined is left out, as JSON does.
    expect(plainJson({ answer: undefined, ok: true })).toEqual({ ok: true });
    expect(plainJson(undefined)).toBeUndefined();
  });

  it("opens only the web over TLS, the loopback Space, and mailto", () => {
    expect(cardLink("https://example.com/a?b=c")).toBe("https://example.com/a?b=c");
    expect(cardLink("http://localhost:7337/healthz")).toBe("http://localhost:7337/healthz");
    expect(cardLink("http://127.0.0.1:7337/healthz")).toBe("http://127.0.0.1:7337/healthz");
    expect(cardLink("http://[::1]:7337/healthz")).toBe("http://[::1]:7337/healthz");
    expect(cardLink("mailto:user@example.com")).toBe("mailto:user@example.com");
    for (const url of [
      "javascript:alert(1)",
      "data:text/html,hi",
      "file:///etc/passwd",
      "http://example.com/a",
      "//example.com/a",
      "ftp://example.com/a",
      "blob:https://example.com/a",
      "vbscript:msgbox(1)",
      "https://user:pass@example.com/a",
      "not a url",
    ]) {
      expect(cardLink(url), String(url)).toBeNull();
    }
    expect(cardLink(null)).toBeNull();
    expect(cardLink(7)).toBeNull();
  });

  it("hands a tool result through and wraps a bare answer", () => {
    // The Space records the MCP call's answer: the Card renders it as it came.
    const sent = {
      content: [{ type: "text", text: "the answer" }],
      structuredContent: { answer: 42 },
    };
    expect(cardToolResult({ kind: "app", result: sent })).toEqual(sent);

    // A result whose blocks carry no text still gets the required fallback.
    const data = { content: [{ type: "image", data: "AA==", mimeType: "image/png" }] };
    expect(cardToolResult({ kind: "app", result: data })).toEqual({
      content: [
        { type: "text", text: "null" },
        { type: "image", data: "AA==", mimeType: "image/png" },
      ],
    });

    // A Card that carries only the tool's value gets the documented shape.
    expect(cardToolResult({ kind: "app", result: { answer: 42 } })).toEqual({
      content: [{ type: "text", text: JSON.stringify({ answer: 42 }) }],
      structuredContent: { answer: 42 },
    });
    expect(cardToolResult({ kind: "app", result: "the answer" })).toEqual({
      content: [{ type: "text", text: "the answer" }],
    });
    expect(cardToolResult({ kind: "app", result: null })).toEqual({
      content: [{ type: "text", text: "null" }],
    });
  });

  it("reads the user text a card asks to put in the Chat", () => {
    expect(
      cardMessageText({
        message: { role: "user", content: [{ type: "text", text: "Use 42." }] },
      }),
    ).toBe("Use 42.");
    expect(cardMessageText({ role: "user", content: [{ type: "text", text: "Direct." }] })).toBe(
      "Direct.",
    );
    expect(
      cardMessageText({
        message: {
          role: "user",
          content: [
            { type: "text", text: "One" },
            { type: "image", data: "AA==", mimeType: "image/png" },
            { type: "text", text: "Two" },
          ],
        },
      }),
    ).toBe("One\nTwo");
    expect(
      cardMessageText({ message: { role: "assistant", content: [{ type: "text", text: "x" }] } }),
    ).toBeNull();
    expect(
      cardMessageText({ message: { role: "user", content: [{ type: "text", text: "  " }] } }),
    ).toBeNull();
    expect(cardMessageText({})).toBeNull();
  });

  it("bounds the frame height the card asks for", () => {
    expect(clampCardHeight(320)).toBe(320);
    expect(clampCardHeight(10)).toBe(MIN_CARD_HEIGHT);
    expect(clampCardHeight(10_000)).toBe(MAX_CARD_HEIGHT);
    expect(clampCardHeight(511.6)).toBe(512);
  });

  it("reads a card out of a record value", () => {
    expect(
      readCard({
        kind: "app",
        file: "f1",
        input: { q: "hi" },
        result: [1],
        csp: "x",
        server: "s1",
        permissions: ["clipboard-write", 7],
      }),
    ).toEqual({
      kind: "app",
      file: "f1",
      input: { q: "hi" },
      result: [1],
      csp: "x",
      server: "s1",
      permissions: ["clipboard-write"],
    });
    expect(readCard({ kind: "future" })).toEqual({
      kind: "future",
    });
    // Absent optional fields are omitted to match Rust's wire CardData keys, so
    // a refresh's equal Message keeps its row and mounted Card state intact.
    expect(readCard({ kind: "app", file: "f1", server: "s1" })).toEqual({
      kind: "app",
      file: "f1",
      server: "s1",
    });
    expect(readCard({ kind: "view", input: { title: "Summary", body: [] } })).toEqual({
      kind: "view",
      input: { title: "Summary", body: [] },
    });
    expect(readCard(null)).toBeNull();
    expect(readCard([])).toBeNull();
    expect(readCard({})).toBeNull();
    expect(readCard({ kind: "  " })).toBeNull();
  });

  it("offers server tools and resources only to a card that names its server", () => {
    // A historical Card that names no server has nothing to relay to: the host
    // still answers its Messages and links, and offers no tools of its own.
    expect(cardHostCapabilities({ kind: "app" })).toEqual({
      message: { text: {} },
      openLinks: {},
    });
    expect(cardHostCapabilities({ kind: "app", server: "s1" })).toEqual({
      message: { text: {} },
      openLinks: {},
      serverTools: {},
      serverResources: {},
      updateModelContext: { text: {}, structuredContent: {} },
    });
    // A Card that names no server is offered no clipboard permission either.
    expect(cardAllowsClipboardWrite({ kind: "app" })).toBe(false);
    expect(cardAllowsClipboardWrite({ kind: "app", permissions: [] })).toBe(false);
    expect(cardAllowsClipboardWrite({ kind: "app", permissions: ["clipboard-write"] })).toBe(true);
  });

  it("reads the context an app asks the host to keep for the next turn", () => {
    // Text blocks are the app's own state; other blocks carry no text the
    // Model can read.
    expect(
      cardModelContext({
        content: [
          { type: "text", text: "Edited the architecture diagram." },
          { type: "image", data: "xx" },
        ],
      }),
    ).toBe("Edited the architecture diagram.");
    // Structured data is the fallback when the app sent no text.
    expect(
      cardModelContext({
        content: [{ type: "image", data: "xx" }],
        structuredContent: { nodes: 3 },
      }),
    ).toBe('{"nodes":3}');
    expect(cardModelContext({ content: [{ type: "text", text: "  " }] })).toBeNull();
    // NUL is not text the Space records; it never reaches a later send.
    expect(cardModelContext({ content: [{ type: "text", text: "a\u0000b" }] })).toBe("ab");
    // JavaScript's trim leaves NEXT LINE in place; the Space trims it, so a
    // text of only that character is empty here too.
    expect(cardModelContext({ content: [{ type: "text", text: "\u0085" }] })).toBeNull();
    // A lone surrogate has no UTF-8 spelling; it becomes the replacement
    // character instead of an unpaired JSON escape.
    expect(cardModelContext({ content: [{ type: "text", text: "a\uD800b" }] })).toBe("a\uFFFDb");
    expect(cardModelContext({})).toBeNull();
  });

  it("tells a card the theme the client shows", () => {
    // A Card paints the client around it, so a pinned theme reaches the app.
    flush(() => setTheme("dark"));
    expect(cardTheme()).toBe("dark");
    flush(() => setTheme("light"));
    expect(cardTheme()).toBe("light");
    // System follows the device, which jsdom reports as light here.
    flush(() => setTheme("system"));
    expect(cardTheme()).toBe("light");
  });
});
