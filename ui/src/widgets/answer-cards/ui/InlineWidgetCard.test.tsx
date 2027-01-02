import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Card, EntityRefKind, ResolvedEntity, SendOutcome } from "@/shared/api";
import { modalStackDepth } from "@/shared/lib/interaction";
import { EntityRefProvider, type EntityRefResolver } from "@/shared/ui/Markdown";
import { declValue, findRules, mediaQueries, readAllSheets } from "@/test/cssAudit";
import { assembleExportHtml, clearWidgetAssetCache, loadWidgetHtml } from "../model/widgetAssets";
import {
  clampWidgetHeight,
  MAX_WIDGET_COPY_CHARS,
  MAX_WIDGET_DISPLAY_HEIGHT,
  safeWidgetDownloadFilename,
  safeWidgetExternalUrl,
  WIDGET_CARD_KIND,
  widgetCardReference,
} from "../model/widgetCardReference";
import {
  activeWidgetCount,
  claimWidgetSlot,
  clearWidgetPool,
  MAX_ACTIVE_WIDGETS,
} from "../model/widgetPool";
import InlineWidgetCard from "./InlineWidgetCard";

const ENTITY_ID = "0190a5b0-1234-7abc-8def-1234567890ab";

function withUserActivation(active: boolean | undefined): () => void {
  const original = Object.getOwnPropertyDescriptor(navigator, "userActivation");
  if (active === undefined) {
    Reflect.deleteProperty(navigator, "userActivation");
  } else {
    Object.defineProperty(navigator, "userActivation", {
      configurable: true,
      value: { isActive: active },
    });
  }
  return () => {
    if (original) Object.defineProperty(navigator, "userActivation", original);
    else Reflect.deleteProperty(navigator, "userActivation");
  };
}

function entityResolver(
  resolve: (id: string, kind: EntityRefKind) => Promise<ResolvedEntity | null>,
  open: (entity: ResolvedEntity) => void,
): EntityRefResolver {
  return {
    lookup: () => ({ status: "loading" }),
    resolve,
    open,
  };
}

function dispatchOpenLink(frame: HTMLIFrameElement, url: string) {
  window.dispatchEvent(
    new MessageEvent("message", {
      source: frame.contentWindow,
      origin: window.location.origin,
      data: { neha: "widget-message", payload: { type: "open-link", url } },
    }),
  );
}

function widgetCard(overrides: Partial<Card> = {}): Card {
  return {
    kind: WIDGET_CARD_KIND,
    file: "00000000-0000-0000-0000-000000000001",
    input: {
      title: "Compound Interest",
      description: "Compare 10-year and 30-year returns.",
      height: 360,
      libs: ["chart.js"],
      theme: "app",
    },
    ...overrides,
  };
}

describe("widgetCardReference & helpers", () => {
  it("parses valid widget cards and rejects missing file or title", () => {
    const parsed = widgetCardReference(widgetCard());
    expect(parsed).toEqual({
      file: "00000000-0000-0000-0000-000000000001",
      input: {
        title: "Compound Interest",
        description: "Compare 10-year and 30-year returns.",
        height: 360,
        libs: ["chart.js"],
        theme: "app",
      },
    });
    expect(widgetCardReference(widgetCard({ file: null }))).toBeNull();
    expect(widgetCardReference(widgetCard({ input: { title: "   " } }))).toBeNull();
    expect(widgetCardReference(widgetCard({ kind: "view" }))).toBeNull();
  });

  it("clamps heights and allowlists safe download extensions", () => {
    expect(clampWidgetHeight(20)).toBe(120);
    expect(clampWidgetHeight(999)).toBe(560);
    expect(clampWidgetHeight(undefined)).toBe(320);
    expect(clampWidgetHeight(Number.NaN)).toBe(320);
    expect(clampWidgetHeight(320.2)).toBe(321);
    expect(clampWidgetHeight(999, MAX_WIDGET_DISPLAY_HEIGHT)).toBe(640);
    expect(clampWidgetHeight(20, MAX_WIDGET_DISPLAY_HEIGHT)).toBe(120);
    expect(clampWidgetHeight(undefined, MAX_WIDGET_DISPLAY_HEIGHT)).toBe(320);
    expect(clampWidgetHeight(Number.NaN, MAX_WIDGET_DISPLAY_HEIGHT)).toBe(320);
    expect(clampWidgetHeight(320.2, MAX_WIDGET_DISPLAY_HEIGHT)).toBe(321);

    expect(safeWidgetDownloadFilename("report.csv")).toBe("report.csv");
    expect(safeWidgetDownloadFilename("../dir/data.JSON")).toBe("data.JSON");
    expect(safeWidgetDownloadFilename("notes.md")).toBe("notes.md");
    expect(safeWidgetDownloadFilename("log.txt")).toBe("log.txt");
    expect(safeWidgetDownloadFilename("../dir/chart.SVG")).toBeNull();
    expect(safeWidgetDownloadFilename("page.html")).toBeNull();
    expect(safeWidgetDownloadFilename("payload.exe")).toBeNull();
    expect(safeWidgetDownloadFilename("script.sh")).toBeNull();
    expect(safeWidgetDownloadFilename("run.js")).toBeNull();
    expect(safeWidgetDownloadFilename(".hidden.txt")).toBeNull();
  });

  it("restricts widget external links to https and loopback http without credentials or controls", () => {
    expect(safeWidgetExternalUrl("https://example.com/docs?q=1")).toBe(
      "https://example.com/docs?q=1",
    );
    expect(safeWidgetExternalUrl("http://localhost:3000/app")).toBe("http://localhost:3000/app");
    expect(safeWidgetExternalUrl("http://127.0.0.1:8080/")).toBe("http://127.0.0.1:8080/");
    expect(safeWidgetExternalUrl("http://[::1]:8080/")).toBe("http://[::1]:8080/");
    expect(safeWidgetExternalUrl("mailto:user@example.com")).toBeNull();
    expect(safeWidgetExternalUrl("http://example.com/insecure")).toBeNull();
    expect(safeWidgetExternalUrl("https://user:pass@example.com/")).toBeNull();
    expect(safeWidgetExternalUrl("https://example.com/a\nb")).toBeNull();
    expect(safeWidgetExternalUrl(`https://example.com/${"a".repeat(4100)}`)).toBeNull();
  });

  it("assembles standalone export HTML without $ replacement corruption or header bypass", () => {
    const out = assembleExportHtml(
      "<!doctype html><!-- <head> --><script>userCode()</script>",
      { title: "Demo", libs: ["chart.js"], theme: "app" },
      { baseCss: ":root{--ink:#0a0a0a}", libStyles: [], libScripts: ["var x = '$& $` $1';"] },
      "window.neha = {};",
    );
    expect(out.startsWith('<!doctype html>\n<meta charset="utf-8">')).toBe(true);
    expect(out).toContain("var x = '$& $` $1';");
    expect(out.indexOf("Content-Security-Policy")).toBeLessThan(out.indexOf("userCode()"));
  });
});

describe("widgetPool", () => {
  afterEach(() => {
    clearWidgetPool();
  });

  it("caps active iframes at 4 and evicts the oldest unpinned widget", () => {
    const evicted: string[] = [];
    for (let i = 1; i <= MAX_ACTIVE_WIDGETS; i++) {
      claimWidgetSlot(`w-${i}`, () => evicted.push(`w-${i}`), i === 1);
    }
    expect(activeWidgetCount()).toBe(4);
    expect(evicted).toEqual([]);

    claimWidgetSlot("w-5", () => evicted.push("w-5"), false);
    expect(activeWidgetCount()).toBe(4);
    // w-1 is pinned, so w-2 is evicted first.
    expect(evicted).toEqual(["w-2"]);
  });
});

describe("InlineWidgetCard", () => {
  beforeEach(() => {
    clearWidgetPool();
    clearWidgetAssetCache();
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    clearWidgetPool();
    clearWidgetAssetCache();
  });

  it("posts the current locale in the sandbox mount message", async () => {
    const { setLocale } = await import("@/shared/i18n");
    setLocale("en-US");
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.includes("/content")) return new Response("<div>ok</div>", { status: 200 });
      if (url.includes("/assets/base.css")) {
        return new Response(":root{--ink:#0a0a0a}", { status: 200 });
      }
      if (url.includes("/assets/chart.js")) {
        return new Response("window.Chart=function(){};", { status: 200 });
      }
      return new Response("", { status: 200 });
    });
    vi.stubGlobal("fetch", fetchMock);
    try {
      const view = render(() => <InlineWidgetCard card={widgetCard()} messageId="msg-locale" />);
      const frame = await waitFor(() => {
        const iframe = view.getByTitle("Compound Interest");
        expect(iframe.tagName).toBe("IFRAME");
        return iframe as HTMLIFrameElement;
      });
      const frameWindow = frame.contentWindow;
      if (!frameWindow) throw new Error("frame contentWindow missing");
      const postMessage = vi.spyOn(frameWindow, "postMessage");
      await waitFor(() => {
        expect(postMessage).toHaveBeenCalledWith(
          expect.objectContaining({ neha: "mount", locale: "en-US" }),
          window.location.origin,
        );
      });

      // A fresh mount after switching locale carries the current locale.
      setLocale("zh-CN");
      flush();
      flush(() => {
        window.dispatchEvent(
          new MessageEvent("message", {
            source: frameWindow,
            origin: window.location.origin,
            data: { neha: "widget-ready" },
          }),
        );
      });
      await waitFor(() => {
        expect(postMessage).toHaveBeenCalledWith(
          expect.objectContaining({ neha: "mount", locale: "zh-CN" }),
          window.location.origin,
        );
      });
    } finally {
      setLocale("en-US");
      flush();
    }
  });

  it("never puts a previous session's pending file in the next session's cache", async () => {
    const fetchFile = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(new Response("previous"))
      .mockResolvedValueOnce(new Response("current"));
    const previous = loadWidgetHtml("same-id");
    clearWidgetAssetCache();
    expect(await previous).toBe("previous");
    expect(await loadWidgetHtml("same-id")).toBe("current");
    expect(await loadWidgetHtml("same-id")).toBe("current");
    expect(fetchFile).toHaveBeenCalledTimes(2);
  });

  it("requires explicit user confirmation before sending proposed messages", async () => {
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.includes("/content")) {
        return new Response("<div>Calculator</div>", { status: 200 });
      }
      if (url.includes("/assets/base.css")) {
        return new Response(":root{--ink:#0a0a0a}", { status: 200 });
      }
      if (url.includes("/assets/chart.js")) {
        return new Response("window.Chart=function(){};", { status: 200 });
      }
      return new Response("", { status: 404 });
    });
    vi.stubGlobal("fetch", fetchMock);

    const onSend = vi.fn(async (): Promise<SendOutcome> => "sent");
    const onPrompt = vi.fn();
    const view = render(() => (
      <InlineWidgetCard card={widgetCard()} messageId="msg-1" onSend={onSend} onPrompt={onPrompt} />
    ));

    const frame = await waitFor(() => {
      const iframe = view.getByTitle("Compound Interest");
      expect(iframe.tagName).toBe("IFRAME");
      return iframe as HTMLIFrameElement;
    });

    const propose = (source: Window | null, origin: string) =>
      window.dispatchEvent(
        new MessageEvent("message", {
          source,
          origin,
          data: {
            neha: "widget-message",
            payload: { type: "propose-message", text: "Recalculate at 7.5% rate" },
          },
        }),
      );
    flush(() => {
      propose(frame.contentWindow, "https://other.example");
      propose(frame.contentWindow, "null");
      propose(window, window.location.origin);
    });
    expect(view.queryByText("Recalculate at 7.5% rate")).toBeNull();
    propose(frame.contentWindow, window.location.origin);

    // Must NOT auto-send; must show explicit plaintext confirmation bar.
    await waitFor(() => {
      expect(view.container.textContent).toContain("Recalculate at 7.5% rate");
    });
    expect(onSend).not.toHaveBeenCalled();

    fireEvent.click(view.getByRole("button", { name: "Send" }));

    await waitFor(() => {
      expect(onSend).toHaveBeenCalledWith("Recalculate at 7.5% rate");
    });
  });

  it("promotes a widget to a Page and shows Open Page receipt without mutating the card", async () => {
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.includes("/promote") && init?.method === "POST") {
        return new Response(
          JSON.stringify({
            page: "page-123",
            title: "Compound Interest",
            version: 1,
            chat: "chat-1",
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      if (url.includes("/content")) return new Response("<div>ok</div>", { status: 200 });
      return new Response("", { status: 200 });
    });
    vi.stubGlobal("fetch", fetchMock);

    const onOpenPage = vi.fn();
    const view = render(() => (
      <InlineWidgetCard card={widgetCard()} messageId="msg-promote" onOpenPage={onOpenPage} />
    ));

    const saveBtn = view.getByRole("button", { name: "Save as Page" });
    fireEvent.click(saveBtn);

    const openBtn = await waitFor(() => view.getByRole("button", { name: "Open Page" }));
    fireEvent.click(openBtn);
    expect(onOpenPage).toHaveBeenCalledWith("page-123");
  });

  it("collapses the expanded view before opening a promoted Page", async () => {
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.includes("/promote") && init?.method === "POST") {
        return new Response(
          JSON.stringify({
            page: "page-123",
            title: "Compound Interest",
            version: 1,
            chat: "chat-1",
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      if (url.includes("/content")) return new Response("<div>ok</div>", { status: 200 });
      return new Response("", { status: 200 });
    });
    vi.stubGlobal("fetch", fetchMock);

    const onOpenPage = vi.fn();
    const view = render(() => (
      <InlineWidgetCard
        card={widgetCard()}
        messageId="msg-promote-expanded"
        onOpenPage={onOpenPage}
      />
    ));
    await waitFor(() => view.getByTitle("Compound Interest"));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Expand" })));
    expect(view.getByRole("dialog", { name: "Compound Interest" })).toBeTruthy();

    fireEvent.click(view.getByRole("button", { name: "Save as Page" }));
    const openBtn = await waitFor(() => view.getByRole("button", { name: "Open Page" }));
    flush(() => fireEvent.click(openBtn));
    expect(view.queryByRole("dialog")).toBeNull();
    expect(onOpenPage).toHaveBeenCalledWith("page-123");
  });

  it("hides Save as Page when canPromote is false and ignores propose-message when read-only", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => new Response("<div>readonly</div>", { status: 200 })),
    );
    const view = render(() => (
      <InlineWidgetCard card={widgetCard()} messageId="msg-ro" canPromote={false} />
    ));

    expect(view.queryByRole("button", { name: "Save as Page" })).toBeNull();
    const frame = (await waitFor(() => view.getByTitle("Compound Interest"))) as HTMLIFrameElement;
    window.dispatchEvent(
      new MessageEvent("message", {
        source: frame.contentWindow,
        origin: window.location.origin,
        data: {
          neha: "widget-message",
          payload: { type: "propose-message", text: "Should be ignored" },
        },
      }),
    );
    expect(view.container.textContent).not.toContain("Should be ignored");
  });

  it("gates open-link behind host confirmation with a real anchor and rejects disallowed schemes", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => new Response("<div>links</div>", { status: 200 })),
    );
    const openSpy = vi.spyOn(window, "open").mockReturnValue(null);
    const view = render(() => <InlineWidgetCard card={widgetCard()} messageId="msg-link" />);
    const frame = (await waitFor(() => view.getByTitle("Compound Interest"))) as HTMLIFrameElement;

    // Disallowed schemes (mailto:, plain http:) never surface a confirmation bar.
    for (const bad of ["mailto:a@example.com", "http://evil.example/phish"]) {
      window.dispatchEvent(
        new MessageEvent("message", {
          source: frame.contentWindow,
          origin: window.location.origin,
          data: { neha: "widget-message", payload: { type: "open-link", url: bad } },
        }),
      );
    }
    expect(view.queryByRole("link", { name: "Open link" })).toBeNull();
    expect(openSpy).not.toHaveBeenCalled();

    // Valid https link shows a confirmation bar with an anchor and never calls window.open.
    window.dispatchEvent(
      new MessageEvent("message", {
        source: frame.contentWindow,
        origin: window.location.origin,
        data: {
          neha: "widget-message",
          payload: { type: "open-link", url: "https://example.com/report" },
        },
      }),
    );
    const link = (await waitFor(() =>
      view.getByRole("link", { name: "Open link" }),
    )) as HTMLAnchorElement;
    expect(openSpy).not.toHaveBeenCalled();
    expect(link.getAttribute("href")).toBe("https://example.com/report");
    expect(link.getAttribute("target")).toBe("_blank");
    expect(link.getAttribute("rel")).toBe("noopener noreferrer");
    expect(view.container.textContent).toContain("https://example.com/report");
    expect(
      view.getByText("https://example.com/report").classList.contains("widget-link-bar__mono"),
    ).toBe(true);

    flush(() => fireEvent.click(link));
    expect(view.queryByRole("link", { name: "Open link" })).toBeNull();
  });

  it("gates download behind host confirmation and rejects active markup formats", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => new Response("<div>download</div>", { status: 200 })),
    );
    const createObjectURL = vi.fn(() => "blob:test-download");
    const revokeObjectURL = vi.fn();
    vi.stubGlobal("URL", {
      ...URL,
      createObjectURL,
      revokeObjectURL,
    });
    const clickSpy = vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(() => {});

    const view = render(() => <InlineWidgetCard card={widgetCard()} messageId="msg-dl" />);
    const frame = (await waitFor(() => view.getByTitle("Compound Interest"))) as HTMLIFrameElement;

    // Active markup extensions (.html, .svg) are rejected.
    for (const filename of ["evil.html", "chart.svg"]) {
      window.dispatchEvent(
        new MessageEvent("message", {
          source: frame.contentWindow,
          origin: window.location.origin,
          data: {
            neha: "widget-message",
            payload: { type: "download", filename, content: "<script>alert(1)</script>" },
          },
        }),
      );
    }
    expect(view.queryByRole("button", { name: "Download" })).toBeNull();

    // Safe CSV download waits for explicit user confirmation.
    window.dispatchEvent(
      new MessageEvent("message", {
        source: frame.contentWindow,
        origin: window.location.origin,
        data: {
          neha: "widget-message",
          payload: { type: "download", filename: "rates.csv", content: "year,rate\n10,7.5\n" },
        },
      }),
    );
    const confirmBtn = await waitFor(() => view.getByRole("button", { name: "Download" }));
    expect(view.container.textContent).toContain("rates.csv");
    expect(view.container.textContent).toContain("17 B");
    expect(createObjectURL).not.toHaveBeenCalled();
    expect(clickSpy).not.toHaveBeenCalled();

    flush(() => fireEvent.click(confirmBtn));
    expect(createObjectURL).toHaveBeenCalledTimes(1);
    expect(clickSpy).toHaveBeenCalledTimes(1);
    expect(view.queryByRole("button", { name: "Download" })).toBeNull();
  });

  it("requires active userActivation and caps copy payloads at 100k chars", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => new Response("<div>copy</div>", { status: 200 })),
    );
    const writeText = vi.fn(async () => {});
    const originalClipboard = navigator.clipboard;
    const originalActivation = (navigator as { userActivation?: unknown }).userActivation;
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    try {
      const view = render(() => <InlineWidgetCard card={widgetCard()} messageId="msg-copy" />);
      const frame = (await waitFor(() =>
        view.getByTitle("Compound Interest"),
      )) as HTMLIFrameElement;

      Object.defineProperty(navigator, "userActivation", {
        configurable: true,
        value: { isActive: false },
      });
      window.dispatchEvent(
        new MessageEvent("message", {
          source: frame.contentWindow,
          origin: window.location.origin,
          data: { neha: "widget-message", payload: { type: "copy", text: "blocked" } },
        }),
      );
      expect(writeText).not.toHaveBeenCalled();

      Object.defineProperty(navigator, "userActivation", {
        configurable: true,
        value: { isActive: true },
      });
      window.dispatchEvent(
        new MessageEvent("message", {
          source: frame.contentWindow,
          origin: window.location.origin,
          data: {
            neha: "widget-message",
            payload: { type: "copy", text: "x".repeat(MAX_WIDGET_COPY_CHARS + 1) },
          },
        }),
      );
      expect(writeText).not.toHaveBeenCalled();

      window.dispatchEvent(
        new MessageEvent("message", {
          source: frame.contentWindow,
          origin: window.location.origin,
          data: { neha: "widget-message", payload: { type: "copy", text: "allowed" } },
        }),
      );
      await waitFor(() => expect(writeText).toHaveBeenCalledWith("allowed"));
    } finally {
      Object.defineProperty(navigator, "clipboard", {
        configurable: true,
        value: originalClipboard,
      });
      if (originalActivation === undefined) {
        Reflect.deleteProperty(navigator, "userActivation");
      } else {
        Object.defineProperty(navigator, "userActivation", {
          configurable: true,
          value: originalActivation,
        });
      }
    }
  });

  it("sets dialog semantics, renders a scrim, moves focus, and ignores resize while expanded", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => new Response("<div>expand</div>", { status: 200 })),
    );
    const view = render(() => <InlineWidgetCard card={widgetCard()} messageId="msg-expand" />);
    const frame = (await waitFor(() => view.getByTitle("Compound Interest"))) as HTMLIFrameElement;

    const expandBtn = view.getByRole("button", { name: "Expand" });
    expect(view.queryByRole("dialog")).toBeNull();
    expect(view.container.querySelector("[data-widget-scrim]")).toBeNull();
    flush();
    expect(modalStackDepth()).toBe(0);

    flush(() => fireEvent.click(expandBtn));
    const dialog = view.getByRole("dialog", { name: "Compound Interest" });
    expect(dialog.getAttribute("aria-modal")).toBe("true");
    expect(modalStackDepth()).toBe(1);
    const scrim = view.container.querySelector("[data-widget-scrim]");
    expect(scrim).not.toBeNull();
    await waitFor(() =>
      expect(document.activeElement).toBe(
        view.getByRole("button", { name: "Close expanded view" }),
      ),
    );

    // Resize messages received while fullscreen must not latch inline height to 640px.
    flush(() =>
      window.dispatchEvent(
        new MessageEvent("message", {
          source: frame.contentWindow,
          origin: window.location.origin,
          data: { neha: "widget-message", payload: { type: "resize", height: 900 } },
        }),
      ),
    );

    flush(() => fireEvent.click(scrim as HTMLElement));
    expect(view.queryByRole("dialog")).toBeNull();
    expect(view.container.querySelector("[data-widget-scrim]")).toBeNull();
    expect(modalStackDepth()).toBe(0);
    expect((frame.parentElement as HTMLElement).style.height).toBe("360px");
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Expand" })),
    );
  });

  it("traps focus and covers siblings while expanded, then releases on collapse", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => new Response("<div>focus</div>", { status: 200 })),
    );
    const view = render(() => (
      <div class="app">
        <aside class="roster">
          <button type="button">Roster</button>
        </aside>
        <main class="main">
          <div class="scenario">
            <button type="button">Outside</button>
            <InlineWidgetCard card={widgetCard()} messageId="msg-focus-trap" />
          </div>
        </main>
      </div>
    ));
    const outside = view.getByRole("button", { name: "Outside" });
    const roster = view.getByRole("button", { name: "Roster" }).parentElement;
    if (!roster) throw new Error("missing roster container");
    const expandBtn = view.getByRole("button", { name: "Expand" });
    const frame = (await waitFor(() => view.getByTitle("Compound Interest"))) as HTMLIFrameElement;

    flush(() => fireEvent.click(expandBtn));
    const dialog = view.getByRole("dialog", { name: "Compound Interest" });
    const closeBtn = view.getByRole("button", { name: "Close expanded view" });
    const saveBtn = view.getByRole("button", { name: "Save as Page" });
    const scrim = view.container.querySelector("[data-widget-scrim]");
    expect(dialog.classList.contains("widget-card")).toBe(true);
    expect(dialog.classList.contains("widget-card--expanded")).toBe(true);
    expect(dialog.classList.contains("card")).toBe(false);
    expect(scrim).not.toBeNull();
    expect(scrim?.hasAttribute("inert")).toBe(false);
    expect(dialog.hasAttribute("inert")).toBe(false);
    expect(outside.hasAttribute("inert")).toBe(true);
    expect(roster.hasAttribute("inert")).toBe(true);

    await waitFor(() => expect(document.activeElement).toBe(closeBtn));

    // Forward Tab from the last header control reaches the iframe instead of
    // wrapping, so keyboard users can enter the interactive view.
    const forward = new KeyboardEvent("keydown", { key: "Tab", cancelable: true, bubbles: true });
    flush(() => document.dispatchEvent(forward));
    expect(forward.defaultPrevented).toBe(false);
    frame.focus();
    expect(document.activeElement).toBe(frame);

    // Tab from the iframe wraps back to the first control in the dialog.
    const wrap = new KeyboardEvent("keydown", { key: "Tab", cancelable: true, bubbles: true });
    flush(() => document.dispatchEvent(wrap));
    expect(wrap.defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(saveBtn);

    // Shift+Tab from the first control wraps back to the iframe.
    const backward = new KeyboardEvent("keydown", {
      key: "Tab",
      shiftKey: true,
      cancelable: true,
      bubbles: true,
    });
    flush(() => document.dispatchEvent(backward));
    expect(backward.defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(frame);

    // A stray focus outside the panel is pulled back to the dialog's control.
    outside.focus();
    expect(dialog.contains(document.activeElement)).toBe(true);

    // Tab from outside the panel is intercepted and lands on the first control.
    (document.activeElement as HTMLElement).blur();
    const tab = new KeyboardEvent("keydown", { key: "Tab", cancelable: true, bubbles: true });
    flush(() => document.dispatchEvent(tab));
    expect(tab.defaultPrevented).toBe(true);
    expect(dialog.contains(document.activeElement)).toBe(true);

    // Collapsing releases both the focus trap and the inert siblings.
    flush(() => fireEvent.click(closeBtn));
    expect(view.queryByRole("dialog")).toBeNull();
    expect(outside.hasAttribute("inert")).toBe(false);
    expect(roster.hasAttribute("inert")).toBe(false);
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Expand" })),
    );
    outside.focus();
    expect(document.activeElement).toBe(outside);
  });

  it("releases the focus trap and inert siblings when unmounted while expanded", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => new Response("<div>unmount</div>", { status: 200 })),
    );
    const docButton = document.createElement("button");
    docButton.textContent = "Document outside";
    document.body.appendChild(docButton);
    try {
      const view = render(() => (
        <div class="app">
          <aside class="roster">
            <button type="button">Roster</button>
          </aside>
          <main class="main">
            <div class="scenario">
              <button type="button">Outside</button>
              <InlineWidgetCard card={widgetCard()} messageId="msg-unmount" />
            </div>
          </main>
        </div>
      ));
      await waitFor(() => view.getByTitle("Compound Interest"));
      flush(() => fireEvent.click(view.getByRole("button", { name: "Expand" })));
      const outside = view.getByRole("button", { name: "Outside" });
      const roster = view.getByRole("button", { name: "Roster" }).parentElement;
      if (!roster) throw new Error("missing roster container");
      expect(outside.hasAttribute("inert")).toBe(true);
      expect(roster.hasAttribute("inert")).toBe(true);
      expect(docButton.hasAttribute("inert")).toBe(true);
      await waitFor(() =>
        expect(document.activeElement).toBe(
          view.getByRole("button", { name: "Close expanded view" }),
        ),
      );

      view.unmount();
      expect(outside.hasAttribute("inert")).toBe(false);
      expect(roster.hasAttribute("inert")).toBe(false);
      expect(docButton.hasAttribute("inert")).toBe(false);
      docButton.focus();
      expect(document.activeElement).toBe(docButton);
      const tab = new KeyboardEvent("keydown", { key: "Tab", cancelable: true, bubbles: true });
      document.dispatchEvent(tab);
      expect(tab.defaultPrevented).toBe(false);
    } finally {
      docButton.remove();
    }
  });

  it("clamps inline resize messages to the 640px display cap", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => new Response("<div>grow</div>", { status: 200 })),
    );
    const view = render(() => <InlineWidgetCard card={widgetCard()} messageId="msg-resize" />);
    const frame = (await waitFor(() => view.getByTitle("Compound Interest"))) as HTMLIFrameElement;

    flush(() =>
      window.dispatchEvent(
        new MessageEvent("message", {
          source: frame.contentWindow,
          origin: window.location.origin,
          data: { neha: "widget-message", payload: { type: "resize", height: 900 } },
        }),
      ),
    );
    expect((frame.parentElement as HTMLElement).style.height).toBe("640px");

    flush(() =>
      window.dispatchEvent(
        new MessageEvent("message", {
          source: frame.contentWindow,
          origin: window.location.origin,
          data: { neha: "widget-message", payload: { type: "resize", height: 200 } },
        }),
      ),
    );
    expect((frame.parentElement as HTMLElement).style.height).toBe("200px");
  });

  it("opens all seven entity kinds directly and closes the expanded view first", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => new Response("<div>links</div>", { status: 200 })),
    );
    const restoreActivation = withUserActivation(true);
    try {
      const opened: ResolvedEntity[] = [];
      const resolver = entityResolver(
        vi.fn(async (id, kind) => ({ id, kind, title: `${kind} title`, navigable: true })),
        (entity) => opened.push(entity),
      );
      const view = render(() => (
        <EntityRefProvider value={resolver}>
          <InlineWidgetCard card={widgetCard()} messageId="msg-neha-direct" />
        </EntityRefProvider>
      ));
      const frame = (await waitFor(() =>
        view.getByTitle("Compound Interest"),
      )) as HTMLIFrameElement;

      flush(() => fireEvent.click(view.getByRole("button", { name: "Expand" })));
      expect(view.getByRole("dialog", { name: "Compound Interest" })).toBeTruthy();
      expect(view.container.querySelector("[data-widget-scrim]")).not.toBeNull();

      const kinds: EntityRefKind[] = ["thread", "task", "group", "board", "page", "file", "bot"];
      for (const [index, kind] of kinds.entries()) {
        flush(() => dispatchOpenLink(frame, `neha:${kind}/${ENTITY_ID}`));
        await waitFor(() => expect(opened).toHaveLength(index + 1));
        expect(opened[index]).toMatchObject({ id: ENTITY_ID, kind, navigable: true });
        if (index === 0) {
          expect(view.queryByRole("dialog")).toBeNull();
          expect(view.container.querySelector("[data-widget-scrim]")).toBeNull();
        }
      }
    } finally {
      restoreActivation();
    }
  });

  it("shows a neutral notice for unavailable links and never posts back to the sandbox", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => new Response("<div>links</div>", { status: 200 })),
    );
    const restoreActivation = withUserActivation(true);
    try {
      const open = vi.fn();
      const resolver = entityResolver(
        vi.fn(async () => null),
        open,
      );
      const view = render(() => (
        <EntityRefProvider value={resolver}>
          <InlineWidgetCard card={widgetCard()} messageId="msg-neha-missing" />
        </EntityRefProvider>
      ));
      const frame = (await waitFor(() =>
        view.getByTitle("Compound Interest"),
      )) as HTMLIFrameElement;
      flush(() => fireEvent.click(view.getByRole("button", { name: "Expand" })));
      expect(view.getByRole("dialog", { name: "Compound Interest" })).toBeTruthy();
      const frameWindow = frame.contentWindow;
      if (!frameWindow) throw new Error("frame contentWindow missing");
      const postMessage = vi.spyOn(frameWindow, "postMessage");

      flush(() => dispatchOpenLink(frame, `neha:page/${ENTITY_ID}`));
      await waitFor(() => expect(view.getByText("This link isn't available")).toBeTruthy());
      expect(view.getByRole("dialog", { name: "Compound Interest" })).toBeTruthy();
      expect(open).not.toHaveBeenCalled();
      expect(postMessage).not.toHaveBeenCalled();
      expect(view.container.textContent).not.toContain("neha:");
    } finally {
      restoreActivation();
    }
  });

  it("downgrades non-gesture entity links to confirmation and rejects unsafe protocols", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => new Response("<div>links</div>", { status: 200 })),
    );
    const restoreActivation = withUserActivation(undefined);
    try {
      const opened: ResolvedEntity[] = [];
      const resolve = vi.fn(async (id: string, kind: EntityRefKind) => ({
        id,
        kind,
        title: "Topic title",
        navigable: true,
      }));
      const resolver = entityResolver(resolve, (entity) => opened.push(entity));
      const view = render(() => (
        <EntityRefProvider value={resolver}>
          <InlineWidgetCard card={widgetCard()} messageId="msg-neha-gesture" />
        </EntityRefProvider>
      ));
      const frame = (await waitFor(() =>
        view.getByTitle("Compound Interest"),
      )) as HTMLIFrameElement;

      for (const bad of [
        `neha://thread/${ENTITY_ID}`,
        "javascript:alert(1)",
        "data:text/html,hi",
        "mailto:user@example.com",
        "http://evil.example/phish",
      ]) {
        flush(() => dispatchOpenLink(frame, bad));
      }
      expect(view.queryByRole("link", { name: "Open link" })).toBeNull();
      expect(view.queryByRole("button", { name: "Open link" })).toBeNull();
      expect(view.queryByText("This link isn't available")).toBeNull();
      expect(resolve).not.toHaveBeenCalled();
      expect(opened).toEqual([]);

      flush(() => dispatchOpenLink(frame, `neha:thread/${ENTITY_ID}`));
      const confirm = await waitFor(() => view.getByRole("button", { name: "Open link" }));
      expect(resolve).not.toHaveBeenCalled();
      expect(view.container.textContent).toContain("Thread");
      expect(view.container.textContent).not.toContain("neha:");
      expect(view.getByText("Thread").classList.contains("widget-link-bar__mono")).toBe(false);
      flush(() => fireEvent.click(confirm));
      await waitFor(() =>
        expect(opened).toEqual([
          { id: ENTITY_ID, kind: "thread", title: "Topic title", navigable: true },
        ]),
      );
    } finally {
      restoreActivation();
    }
  });
});

describe("InlineWidgetCard styles", () => {
  it("caps the inline viewport by viewport height without the old 420px breakpoint", () => {
    const sheets = readAllSheets();
    const path = "widgets/answer-cards/ui/InlineWidgetCard.css";
    const allRules = findRules(/./, { path }, sheets);
    expect(allRules.some((rule) => declValue(rule, "max-height") === "420px")).toBe(false);

    const viewportRules = findRules(
      ".widget-card:not(.widget-card--expanded) .widget-card__viewport",
      { path },
      sheets,
    );
    expect(viewportRules.map((rule) => declValue(rule, "max-height"))).toEqual([
      "min(640px, 72dvh)",
    ]);
    expect(viewportRules.map((rule) => mediaQueries(rule))).toEqual([[]]);
  });

  it("gives the inline shell its card radius, elevation, and forced-colors outline", () => {
    const sheets = readAllSheets();
    const path = "widgets/answer-cards/ui/InlineWidgetCard.css";
    const shell = findRules(
      ".widget-card:not(.widget-card--expanded)",
      { path, layer: "primitives" },
      sheets,
    );
    const base = shell.find((rule) => mediaQueries(rule).length === 0);
    if (!base) throw new Error("missing base inline widget shell rule");
    expect(declValue(base, "border-radius")).toBe("var(--r-xl)");
    expect(declValue(base, "box-shadow")).toBe("var(--elev-card)");
    const phone = shell.find((rule) =>
      mediaQueries(rule).some((query) => /max-width:\s*560px/.test(query)),
    );
    if (!phone) throw new Error("missing phone inline widget shell rule");
    expect(declValue(phone, "border-radius")).toBe("var(--r-card-phone)");
    const forcedCard = findRules(
      ".widget-card",
      { path, layer: "pages", media: /forced-colors:\s*active/ },
      sheets,
    );
    expect(forcedCard.map((rule) => declValue(rule, "outline"))).toEqual(["1px solid CanvasText"]);
    expect(forcedCard.map((rule) => declValue(rule, "box-shadow"))).toEqual(["none"]);
    expect(forcedCard.map((rule) => declValue(rule, "border"))).toEqual([undefined]);
  });
});
