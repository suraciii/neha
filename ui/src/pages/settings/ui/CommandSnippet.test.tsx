import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setLocale } from "@/shared/i18n";
import CommandSnippet from "./CommandSnippet";

const command = `neha login --server ${location.origin} --device-code`;

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  Reflect.deleteProperty(navigator, "clipboard");
  vi.restoreAllMocks();
});

function clipboard(writeText: ReturnType<typeof vi.fn>) {
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText },
  });
}

describe("CommandSnippet", () => {
  it("copies the current Space command and announces success", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    clipboard(writeText);
    const view = render(() => <CommandSnippet command={command} />);
    const code = view.container.querySelector("pre");
    expect(code?.textContent).toBe(command);
    expect(code?.getAttribute("tabindex")).toBe("0");

    fireEvent.click(view.getByRole("button", { name: "Copy command" }));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith(command));
    await waitFor(() => expect(view.getByRole("status").textContent).toBe("Command copied"));
  });

  it("keeps a neutral working label while the clipboard answer is pending", async () => {
    let finish: (() => void) | undefined;
    clipboard(vi.fn(() => new Promise<void>((resolve) => (finish = resolve))));
    const view = render(() => <CommandSnippet command={command} />);
    const button = view.getByRole("button", { name: "Copy command" });

    fireEvent.click(button);
    flush();
    expect(button.textContent).toContain("Working…");
    expect(button.hasAttribute("disabled")).toBe(true);
    finish?.();
    await waitFor(() => expect(view.getByRole("status").textContent).toBe("Command copied"));
  });

  it("selects the command for manual copying when clipboard access fails", async () => {
    clipboard(vi.fn().mockRejectedValue(new Error("clipboard denied")));
    const view = render(() => <CommandSnippet command={command} />);

    fireEvent.click(view.getByRole("button", { name: "Copy command" }));
    await waitFor(() =>
      expect(view.getByRole("status").textContent).toBe(
        "The command could not be copied. Select it and copy it yourself.",
      ),
    );
    expect(document.activeElement).toBe(view.container.querySelector("pre"));
    expect(window.getSelection()?.toString()).toBe(command);
  });
});
