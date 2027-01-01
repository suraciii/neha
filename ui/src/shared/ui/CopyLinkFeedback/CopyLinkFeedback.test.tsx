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
});
