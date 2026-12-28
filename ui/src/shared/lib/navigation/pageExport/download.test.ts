import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { stubDesktopBridge, stubObjectUrl } from "@/test/browserEnv";
import { ClientDownloadTooLarge, downloadClientFile } from "../download";
import { downloadPageHtml } from "./download";

const androidWebView =
  "Mozilla/5.0 (Linux; Android 14; Pixel 8; wv) AppleWebKit/537.36 Version/4.0 Chrome/140 Mobile Safari/537.36";
const browser =
  "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 Chrome/140 Safari/537.36";

function anchorClicks(): HTMLAnchorElement[] {
  const saved: HTMLAnchorElement[] = [];
  vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (
    this: HTMLAnchorElement,
  ) {
    saved.push(this);
  });
  return saved;
}

beforeEach(() => {
  stubObjectUrl({ url: "blob:page-html" });
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("downloadClientFile", () => {
  it("hands a full 2 MiB export to the Android channel without navigating", async () => {
    const postMessage = vi.fn();
    vi.stubGlobal("nehaExportDownload", { postMessage });
    const saved = anchorClicks();
    const bytes = new Uint8Array(2 * 1024 * 1024);
    bytes[bytes.length - 1] = 255;
    const file = new Blob([bytes], { type: "text/csv;charset=utf-8" });
    await downloadClientFile(file, "表格.csv");
    const payload = JSON.parse(postMessage.mock.calls[0]?.[0]);
    expect(payload.filename).toBe("表格.csv");
    expect(payload.mimeType).toBe("text/csv");
    const decoded = atob(payload.base64);
    expect(decoded.length).toBe(bytes.length);
    expect(decoded.charCodeAt(decoded.length - 1)).toBe(255);
    await expect(downloadClientFile(new Blob([file, "x"]), "large.csv")).rejects.toBeInstanceOf(
      ClientDownloadTooLarge,
    );
    expect(postMessage).toHaveBeenCalledTimes(1);
    expect(saved).toHaveLength(0);
  });

  it("uses only bounded data URLs when WebView lacks the export channel", async () => {
    vi.spyOn(navigator, "userAgent", "get").mockReturnValue(androidWebView);
    const saved = anchorClicks();
    await downloadClientFile(new Blob(["{}"]), "Cart.neha-bot", "application/octet-stream");
    expect(saved[0]?.href).toBe("data:application/octet-stream;name=Cart.neha-bot;base64,e30=");
    const large = new Blob([new Uint8Array(1_400_001)]);
    await expect(downloadClientFile(large, "big.txt")).rejects.toBeInstanceOf(
      ClientDownloadTooLarge,
    );
    expect(saved).toHaveLength(1);
    expect(URL.createObjectURL).not.toHaveBeenCalled();
  });
});

describe("downloadPageHtml", () => {
  it("uses an absolute same-origin HTTP download in the Android WebView", async () => {
    vi.spyOn(navigator, "userAgent", "get").mockReturnValue(androidWebView);
    const fetcher = vi.fn();
    const saved = anchorClicks();

    await downloadPageHtml("pg/1", 2, "Q3 report", fetcher);

    expect(fetcher).not.toHaveBeenCalled();
    expect(URL.createObjectURL).not.toHaveBeenCalled();
    expect(saved).toHaveLength(1);
    const anchor = saved[0];
    if (!anchor) throw new Error("the Android download did not follow a link");
    const url = new URL(anchor.href);
    expect(url.origin).toBe(window.location.origin);
    expect(["http:", "https:"]).toContain(url.protocol);
    expect(url.pathname).toBe("/api/pages/pg%2F1/download");
    // The current Space's Content-Disposition supplies the name. A direct
    // navigation cannot inspect an older Space's 404 to try the content route.
    expect(anchor.hasAttribute("download")).toBe(false);
  });

  it("keeps the fetch-to-Blob path in a normal browser", async () => {
    vi.spyOn(navigator, "userAgent", "get").mockReturnValue(browser);
    const fetcher = vi.fn(async () => new Response("<html>offline</html>", { status: 200 }));
    const saved = anchorClicks();

    await downloadPageHtml("pg1", 2, "Q3 report: results/partial?", fetcher);

    expect(fetcher).toHaveBeenCalledWith("/api/pages/pg1/download", { credentials: "same-origin" });
    expect(URL.createObjectURL).toHaveBeenCalledTimes(1);
    expect(URL.createObjectURL).toHaveBeenCalledWith(expect.objectContaining({ size: 20 }));
    expect(saved[0]?.href).toBe("blob:page-html");
    expect(saved[0]?.download).toBe("Q3 report results partial.html");
    await vi.waitFor(() => expect(URL.revokeObjectURL).toHaveBeenCalledWith("blob:page-html"));
  });

  it("keeps the Blob path in Electron even with an Android-shaped user agent", async () => {
    vi.spyOn(navigator, "userAgent", "get").mockReturnValue(androidWebView);
    stubDesktopBridge({});
    const fetcher = vi.fn(async () => new Response("<html>offline</html>", { status: 200 }));
    const saved = anchorClicks();

    await downloadPageHtml("pg1", 2, "Q3 report", fetcher);

    expect(fetcher).toHaveBeenCalledTimes(1);
    expect(URL.createObjectURL).toHaveBeenCalledTimes(1);
    expect(saved[0]?.href).toBe("blob:page-html");
  });

  it("retains the older-Space content fallback where the response can be inspected", async () => {
    vi.spyOn(navigator, "userAgent", "get").mockReturnValue(browser);
    const fetcher = vi
      .fn()
      .mockResolvedValueOnce(new Response("not found", { status: 404 }))
      .mockResolvedValueOnce(new Response("<html>offline</html>", { status: 200 }));
    const saved = anchorClicks();

    await downloadPageHtml("pg1", 2, "Q3 report", fetcher);

    expect(fetcher.mock.calls.map(([url]) => url)).toEqual([
      "/api/pages/pg1/download",
      "/api/pages/pg1/content?v=2",
    ]);
    expect(saved[0]?.download).toBe("Q3 report.html");
  });
});
