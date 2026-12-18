import { cleanup, fireEvent, render, screen, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setLocale } from "@/shared/i18n";
import { MessageActions } from "./MessageTimeline";

class FakeClipboardItem {
  static calls: Array<Record<string, Blob>> = [];
  constructor(items: Record<string, Blob>) {
    FakeClipboardItem.calls.push(items);
  }
}

function clipboard(write = vi.fn(async () => {}), writeText = vi.fn(async () => {})) {
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { write, writeText },
  });
  return { write, writeText };
}

beforeEach(() => {
  setLocale("en-US");
  FakeClipboardItem.calls = [];
  vi.stubGlobal("ClipboardItem", FakeClipboardItem);
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  Reflect.deleteProperty(navigator, "clipboard");
});

const source = "### Notes\n\n**bold** and `code`";

describe("MessageActions smart copy", () => {
  it("copies rich HTML and clean plain text from the single main button", async () => {
    const { write, writeText } = clipboard();
    const view = render(() => <MessageActions compact={false} text={source} />);
    fireEvent.click(view.container.querySelector<HTMLButtonElement>(".chat__copy")!);

    await waitFor(() => expect(write).toHaveBeenCalledTimes(1));
    expect(writeText).not.toHaveBeenCalled();
    const payload = FakeClipboardItem.calls[0];
    const html = await payload?.["text/html"]?.text();
    const plain = await payload?.["text/plain"]?.text();
    expect(html).toContain("<h3>Notes</h3>");
    expect(html).toContain("<strong>bold</strong>");
    expect(html).toContain("<code>code</code>");
    expect(plain).toContain("Notes");
    expect(plain).toContain("bold and code");
    expect(plain).not.toContain("###");
    expect(plain).not.toContain("**");
    expect(plain).not.toContain("`");
    await waitFor(() =>
      expect(view.container.querySelector(".chat__bot-actions")?.getAttribute("data-state")).toBe(
        "copied",
      ),
    );
  });

  it("keeps the Markdown source in the side menu", async () => {
    const { writeText } = clipboard();
    const view = render(() => <MessageActions compact={false} text={source} />);
    flush(() => fireEvent.click(view.getByRole("button", { name: "Message actions" })));
    const item = await screen.findByRole("menuitem", { name: "Copy Markdown" });
    flush(() => fireEvent.click(item));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith(source));
  });

  it("offers smart copy, Markdown source, and process in the compact menu", async () => {
    const { write, writeText } = clipboard();
    const summary = {
      run: "r1",
      action_count: 2,
    } as Parameters<typeof MessageActions>[0]["summary"];
    const view = render(() => <MessageActions compact={true} text={source} summary={summary} />);
    flush(() => fireEvent.click(view.getByRole("button", { name: "Message actions" })));
    const copy = await screen.findByRole("menuitem", { name: "Copy message" });
    expect(screen.getByRole("menuitem", { name: "Copy Markdown" })).toBeTruthy();
    expect(screen.getByRole("menuitem", { name: /View process/ })).toBeTruthy();
    flush(() => fireEvent.click(copy));
    await waitFor(() => expect(write).toHaveBeenCalledTimes(1));
    expect(writeText).not.toHaveBeenCalled();
  });

  it("shows the failed feedback when the clipboard refuses the copy", async () => {
    clipboard(
      vi.fn(async () => {
        throw new Error("denied");
      }),
      vi.fn(async () => {
        throw new Error("denied");
      }),
    );
    const view = render(() => <MessageActions compact={false} text={source} />);
    fireEvent.click(view.container.querySelector<HTMLButtonElement>(".chat__copy")!);
    await waitFor(() =>
      expect(view.container.querySelector(".chat__bot-actions")?.getAttribute("data-state")).toBe(
        "failed",
      ),
    );
    expect(view.container.textContent).toContain("Copy failed");
  });
});
