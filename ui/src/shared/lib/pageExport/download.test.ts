import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { downloadPageHtml } from "./download";

const androidWebView =
  "Mozilla/5.0 (Linux; Android 14; Pixel 8; wv) AppleWebKit/537.36 Version/4.0 Chrome/140 Mobile Safari/537.36";
const browser =
  "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 Chrome/140 Safari/537.36";

const originalCreate = Object.getOwnPropertyDescriptor(URL, "createObjectURL");
const originalRevoke = Object.getOwnPropertyDescriptor(URL, "revokeObjectURL");

function restoreUrlMethod(
  name: "createObjectURL" | "revokeObjectURL",
  original: PropertyDescriptor | undefined,
) {
  if (original) Object.defineProperty(URL, name, original);
  else Reflect.deleteProperty(URL, name);
}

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
  Object.defineProperty(URL, "createObjectURL", {
    configurable: true,
    value: vi.fn(() => "blob:page-html"),
  });
  Object.defineProperty(URL, "revokeObjectURL", { configurable: true, value: vi.fn() });
});

afterEach(() => {
  vi.restoreAllMocks();
  restoreUrlMethod("createObjectURL", originalCreate);
  restoreUrlMethod("revokeObjectURL", originalRevoke);
  Reflect.deleteProperty(window, "nehaDesktop");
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
    Object.defineProperty(window, "nehaDesktop", { configurable: true, value: {} });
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
