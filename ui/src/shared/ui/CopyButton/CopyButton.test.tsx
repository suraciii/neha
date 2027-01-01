import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import { resetTooltipModality } from "@/shared/ui/Tooltip";
import { stubClipboard } from "@/test/browserEnv";
import { domRect } from "@/test/readingLayout";
import CopyButton from "./CopyButton";

afterEach(() => {
  cleanup();
  resetTooltipModality();
  document.body.replaceChildren();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("CopyButton", () => {
  it("copies through the clipboard API and announces the copied state", async () => {
    const { writeText } = stubClipboard();
    const view = render(() => (
      <CopyButton
        value="neha login"
        label="Copy command"
        copiedLabel="Copied"
        failedLabel="Copy failed"
      />
    ));
    const button = view.getByRole("button", { name: "Copy command" });
    const live = view.container.querySelector('[role="status"]');
    expect(button.getAttribute("title")).toBeNull();
    fireEvent.keyDown(document, { key: "Tab" });
    button.focus();
    flush();
    expect(document.querySelector('[role="tooltip"]')?.textContent).toBe("Copy command");
    expect(live?.textContent).toBe("");

    fireEvent.click(button);
    await waitFor(() => expect(button.getAttribute("aria-label")).toBe("Copied"));
    expect(writeText).toHaveBeenCalledWith("neha login");
    expect(document.querySelector('[role="tooltip"]')?.textContent).toBe("Copied");
    expect(button.getAttribute("data-state")).toBe("copied");
    expect(button.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-check");
    expect(live?.textContent).toBe("Copied");
  });

  it("reports a refused copy and selects the fallback element", async () => {
    stubClipboard({ writeText: () => Promise.reject(new Error("denied")) });
    const fallback = document.createElement("pre");
    fallback.tabIndex = 0;
    fallback.textContent = "neha login";
    document.body.append(fallback);
    const onResult = vi.fn();
    const view = render(() => (
      <CopyButton
        value="neha login"
        label="Copy command"
        copiedLabel="Copied"
        failedLabel="Copy failed"
        fallbackElement={() => fallback}
        onResult={onResult}
      />
    ));
    const button = view.getByRole("button", { name: "Copy command" });

    fireEvent.click(button);
    await waitFor(() => expect(button.getAttribute("aria-label")).toBe("Copy failed"));
    expect(button.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-alert");
    expect(button.getAttribute("data-state")).toBe("failed");
    expect(view.container.querySelector('[role="status"]')?.textContent).toBe("Copy failed");
    expect(onResult).toHaveBeenCalledWith("failed");
    expect(document.activeElement).toBe(fallback);
    expect(window.getSelection()?.toString()).toBe("neha login");
  });

  it("keeps ordinary copy tooltips below the trigger by default", async () => {
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue(domRect(0, 40));
    const view = render(() => (
      <CopyButton
        value="neha login"
        label="Copy command"
        copiedLabel="Copied"
        failedLabel="Copy failed"
      />
    ));
    const button = view.getByRole("button", { name: "Copy command" });
    button.getBoundingClientRect = () => domRect(160, 28);
    fireEvent.keyDown(document, { key: "Tab" });
    button.focus();
    flush();
    await waitFor(() => {
      const panel = document.querySelector('[role="tooltip"]')?.parentElement;
      expect(panel?.style.top).toBe("194px");
    });
  });
});
