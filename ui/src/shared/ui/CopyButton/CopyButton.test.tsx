import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import { resetTooltipModality } from "@/shared/ui/Tooltip";
import CopyButton from "./CopyButton";

function setClipboard(writeText: ReturnType<typeof vi.fn>) {
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText },
  });
}

afterEach(() => {
  cleanup();
  resetTooltipModality();
  document.body.replaceChildren();
  vi.useRealTimers();
  vi.restoreAllMocks();
  Reflect.deleteProperty(navigator, "clipboard");
});

describe("CopyButton", () => {
  it("copies through the clipboard API and announces the copied state", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    setClipboard(writeText);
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
    setClipboard(vi.fn().mockRejectedValue(new Error("denied")));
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
});
