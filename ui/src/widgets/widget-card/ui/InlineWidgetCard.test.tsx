import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Card, SendOutcome } from "@/shared/api";
import { assembleExportHtml, clearWidgetAssetCache } from "../model/widgetAssets";
import {
  clampWidgetHeight,
  safeWidgetDownloadFilename,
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

    expect(safeWidgetDownloadFilename("report.csv")).toBe("report.csv");
    expect(safeWidgetDownloadFilename("../dir/chart.SVG")).toBe("chart.SVG");
    expect(safeWidgetDownloadFilename("payload.exe")).toBeNull();
    expect(safeWidgetDownloadFilename("script.sh")).toBeNull();
    expect(safeWidgetDownloadFilename("run.js")).toBeNull();
    expect(safeWidgetDownloadFilename(".hidden.txt")).toBeNull();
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
    clearWidgetPool();
    clearWidgetAssetCache();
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

    // Simulate widget proposing a message through the sandbox proxy.
    window.dispatchEvent(
      new MessageEvent("message", {
        source: frame.contentWindow,
        data: {
          neha: "widget-message",
          payload: { type: "propose-message", text: "Recalculate at 7.5% rate" },
        },
      }),
    );

    // Must NOT auto-send; must show explicit plaintext confirmation bar.
    await waitFor(() => {
      expect(view.container.textContent).toContain("Recalculate at 7.5% rate");
    });
    expect(onSend).not.toHaveBeenCalled();

    const sendButton = Array.from(view.container.querySelectorAll("button")).find(
      (btn) => btn.textContent?.trim() === "Send",
    );
    expect(sendButton).toBeDefined();
    fireEvent.click(sendButton as HTMLButtonElement);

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
        data: {
          neha: "widget-message",
          payload: { type: "propose-message", text: "Should be ignored" },
        },
      }),
    );
    expect(view.container.textContent).not.toContain("Should be ignored");
  });
});
