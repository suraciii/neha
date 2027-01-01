import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";
import CopyLinkFeedback, { createCopyLinkFeedback } from "./CopyLinkFeedback";

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  Reflect.deleteProperty(navigator, "clipboard");
});

function setClipboard(writeText: (text: string) => Promise<void>) {
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText },
  });
}

describe("CopyLinkFeedback", () => {
  it("shows one persistent receipt with a single status announcement and no timer", async () => {
    vi.useFakeTimers();
    const writeText = vi.fn(async () => {});
    setClipboard(writeText);
    let controller!: ReturnType<typeof createCopyLinkFeedback>;
    const view = render(() => {
      controller = createCopyLinkFeedback();
      return <CopyLinkFeedback controller={controller} copiedLabel="Link copied" />;
    });
    expect(view.container.querySelector("[data-chat-receipt]")).toBeNull();

    controller.copy("neha:thread/thread-1");
    await vi.advanceTimersByTimeAsync(0);
    expect(writeText).toHaveBeenCalledWith("neha:thread/thread-1");
    expect(view.container.querySelector("[data-chat-receipt]")).toBeTruthy();
    const receipt = view.container.querySelector("[data-chat-receipt]");
    expect(receipt?.getAttribute("aria-hidden")).toBe("true");
    expect(receipt?.textContent).toBe("Link copied");
    expect(view.getAllByRole("status")).toHaveLength(1);
    expect(view.getByRole("status").textContent).toBe("Link copied");

    await vi.advanceTimersByTimeAsync(60_000);
    expect(view.container.querySelector("[data-chat-receipt]")).toBeTruthy();
    expect(view.getAllByRole("status")).toHaveLength(1);
  });

  it("shows a persistent alert banner that clears on retry success or explicit dismissal", async () => {
    const writeText = vi.fn(async (): Promise<void> => {
      throw new Error("denied");
    });
    setClipboard(writeText);
    let controller!: ReturnType<typeof createCopyLinkFeedback>;
    const view = render(() => {
      controller = createCopyLinkFeedback();
      return <CopyLinkFeedback controller={controller} copiedLabel="Link copied" />;
    });
    controller.copy("https://neha.example/?chat=g1&thread=t1");
    const alert = await waitFor(() => view.getByRole("alert"));
    expect(alert.textContent).toContain("Copy failed");
    expect(view.container.querySelector("[data-chat-receipt]")).toBeNull();

    writeText.mockResolvedValue(undefined);
    fireEvent.click(view.getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(view.queryByRole("alert")).toBeNull());
    expect(view.container.querySelector("[data-chat-receipt]")).toBeTruthy();

    cleanup();
    writeText.mockRejectedValue(new Error("denied"));
    const second = render(() => {
      controller = createCopyLinkFeedback();
      return <CopyLinkFeedback controller={controller} copiedLabel="Link copied" />;
    });
    controller.copy("neha:thread/t1");
    await waitFor(() => expect(second.getByRole("alert")).toBeTruthy());
    fireEvent.click(second.getByRole("button", { name: "Close" }));
    await waitFor(() => expect(second.queryByRole("alert")).toBeNull());
    expect(second.container.querySelector("[data-chat-receipt]")).toBeNull();
  });

  it("keeps at most one host's receipt and one status region across controllers", async () => {
    const writeText = vi.fn(async () => {});
    setClipboard(writeText);
    let first!: ReturnType<typeof createCopyLinkFeedback>;
    let second!: ReturnType<typeof createCopyLinkFeedback>;
    const view = render(() => {
      first = createCopyLinkFeedback();
      second = createCopyLinkFeedback();
      return (
        <>
          <div data-host="first">
            <CopyLinkFeedback controller={first} copiedLabel="Link copied" />
          </div>
          <div data-host="second">
            <CopyLinkFeedback controller={second} copiedLabel="Link copied" />
          </div>
        </>
      );
    });
    first.copy("neha:thread/first");
    await waitFor(() =>
      expect(view.container.querySelector('[data-host="first"] [data-chat-receipt]')).toBeTruthy(),
    );
    expect(view.getAllByRole("status")).toHaveLength(1);

    second.copy("neha:thread/second");
    await waitFor(() =>
      expect(view.container.querySelector('[data-host="second"] [data-chat-receipt]')).toBeTruthy(),
    );
    expect(view.container.querySelector('[data-host="first"] [data-chat-receipt]')).toBeNull();
    expect(view.getAllByRole("status")).toHaveLength(1);
    expect(view.getByRole("status").textContent).toBe("Link copied");

    first.clear();
    expect(view.container.querySelector('[data-host="second"] [data-chat-receipt]')).toBeTruthy();
    second.clear();
    await waitFor(() => expect(view.queryByRole("status")).toBeNull());
  });

  it("does not resurrect a dismissed failure when an in-flight retry settles", async () => {
    let resolveRetry!: () => void;
    const writeText = vi
      .fn()
      .mockRejectedValueOnce(new Error("denied"))
      .mockImplementationOnce(
        () =>
          new Promise<void>((resolve) => {
            resolveRetry = resolve;
          }),
      );
    setClipboard(writeText);
    let controller!: ReturnType<typeof createCopyLinkFeedback>;
    const view = render(() => {
      controller = createCopyLinkFeedback();
      return <CopyLinkFeedback controller={controller} copiedLabel="Link copied" />;
    });
    controller.copy("neha:thread/retry");
    await waitFor(() => expect(view.getByRole("alert")).toBeTruthy());
    fireEvent.click(view.getByRole("button", { name: "Try again" }));
    fireEvent.click(view.getByRole("button", { name: "Close" }));
    await waitFor(() => expect(view.queryByRole("alert")).toBeNull());
    resolveRetry();
    await Promise.resolve();
    await Promise.resolve();
    expect(view.queryByRole("alert")).toBeNull();
    expect(view.container.querySelector("[data-chat-receipt]")).toBeNull();
  });
});
