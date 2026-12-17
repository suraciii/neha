import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";

import CodeBlock from "./CodeBlock";

function setClipboard(writeText: ReturnType<typeof vi.fn>) {
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText },
  });
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  Reflect.deleteProperty(navigator, "clipboard");
});

describe("CodeBlock", () => {
  it("renders a focusable pre/code block with its header and copy action", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    setClipboard(writeText);
    const view = render(() => (
      <CodeBlock
        code="neha login --host example.test"
        label="Command"
        language="bash"
        copyLabel="Copy command"
        copiedLabel="Copied"
        failedLabel="Copy failed"
      />
    ));
    const pre = view.container.querySelector("pre");
    const code = pre?.querySelector("code");
    if (!pre || !code) throw new Error("no code block");
    expect(pre.getAttribute("tabindex")).toBe("0");
    expect(pre.getAttribute("aria-label")).toBe("Command");
    expect(code.textContent).toBe("neha login --host example.test");
    expect(view.container.querySelector(".code-block__label")?.textContent).toBe("Command");
    expect(view.container.querySelector(".code-block__language")?.textContent).toBe("bash");
    expect(view.container.className).not.toContain("code-block--wrap");

    fireEvent.click(view.getByRole("button", { name: "Copy command" }));
    await waitFor(() => expect(view.getByRole("button", { name: "Copied" })).toBeTruthy());
    expect(writeText).toHaveBeenCalledWith("neha login --host example.test");
  });

  it("wraps when asked and selects the block when the clipboard refuses", async () => {
    setClipboard(vi.fn().mockRejectedValue(new Error("denied")));
    const view = render(() => (
      <CodeBlock
        code={"line one\nline two"}
        wrap
        copyLabel="Copy output"
        copiedLabel="Copied"
        failedLabel="Copy failed"
      />
    ));
    expect(view.container.querySelector(".code-block")?.className).toContain("code-block--wrap");
    expect(view.container.querySelector(".code-block__label")).toBeNull();
    const button = view.getByRole("button", { name: "Copy output" });
    fireEvent.click(button);
    await waitFor(() => expect(button.getAttribute("aria-label")).toBe("Copy failed"));
    const pre = view.container.querySelector("pre");
    expect(document.activeElement).toBe(pre);
    expect(window.getSelection()?.toString()).toContain("line two");
  });
});
