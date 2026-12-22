import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setLocale } from "@/shared/i18n";
import CopyableValue from "./CopyableValue";

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
  vi.restoreAllMocks();
  Reflect.deleteProperty(navigator, "clipboard");
});

describe("CopyableValue", () => {
  it("renders selectable code, selects on Enter/Space, and copies through CopyButton", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    const view = render(() => (
      <CopyableValue value="https://neha.test/callback" copyLabel="Copy callback URL" />
    ));
    const code = view.container.querySelector("code");
    if (!code) throw new Error("no code element");
    expect(code.textContent).toBe("https://neha.test/callback");
    expect(code.tabIndex).toBe(0);

    fireEvent.keyDown(code, { key: "Enter" });
    expect(window.getSelection()?.toString()).toBe("https://neha.test/callback");

    const button = view.getByRole("button", { name: "Copy callback URL" });
    fireEvent.click(button);
    await waitFor(() => expect(button.getAttribute("data-state")).toBe("copied"));
    expect(writeText).toHaveBeenCalledWith("https://neha.test/callback");
  });

  it("renders an anchor without nested tabindex wrapper when href is set", () => {
    const view = render(() => (
      <CopyableValue
        value="https://t.me/neha_bot?start=abc"
        href="https://t.me/neha_bot?start=abc"
      />
    ));
    expect(view.container.querySelector("code")).toBeNull();
    const link = view.container.querySelector<HTMLAnchorElement>("a");
    expect(link?.getAttribute("href")).toBe("https://t.me/neha_bot?start=abc");
    expect(link?.getAttribute("rel")).toBe("noopener noreferrer");
    expect(view.container.querySelectorAll("[tabindex]")).toHaveLength(0);
  });
});
