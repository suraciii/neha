import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";

import { closeShortcutLayer, shortcutLayerCount } from "@/shared/lib/interaction";
import HelpPopover, { type HelpEntry } from "./HelpPopover";

const entries: HelpEntry[] = [
  { term: "API key", detail: "The secret the Provider issued for this Space." },
  { term: "Base URL", detail: "The endpoint every request to the Provider uses." },
];

afterEach(cleanup);

function setup(closeLabel = "关闭") {
  return render(() => (
    <HelpPopover label="帮助" title="Provider 帮助" entries={entries} closeLabel={closeLabel} />
  ));
}

function trigger(view: ReturnType<typeof render>): HTMLButtonElement {
  return view.getByRole("button", { name: "帮助" });
}

function dialog(): HTMLElement | null {
  return document.querySelector<HTMLElement>('[role="dialog"]');
}

describe("HelpPopover", () => {
  it("opens a non-modal dialog with the title and every entry", async () => {
    const view = setup();
    const button = trigger(view);
    expect(button.getAttribute("aria-haspopup")).toBe("dialog");
    expect(button.getAttribute("aria-expanded")).toBe("false");
    expect(button.getAttribute("title")).toBe("帮助");

    flush(() => fireEvent.click(button));

    const panel = dialog();
    expect(panel).not.toBeNull();
    expect(document.querySelectorAll('[role="dialog"]')).toHaveLength(1);
    expect(panel?.getAttribute("id")).toBe(button.getAttribute("aria-controls"));
    expect(panel?.getAttribute("aria-label")).toBe("Provider 帮助");
    expect(panel?.getAttribute("aria-modal")).toBeNull();
    expect(panel?.textContent).toContain("Provider 帮助");
    expect(panel?.textContent).toContain("API key");
    expect(panel?.textContent).toContain("The secret the Provider issued for this Space.");
    expect(panel?.textContent).toContain("Base URL");
    expect(panel?.textContent).toContain("The endpoint every request to the Provider uses.");
    expect(button.getAttribute("aria-expanded")).toBe("true");
    await waitFor(() => expect(panel?.contains(document.activeElement)).toBe(true));
  });

  it("closes on Escape and returns focus to its trigger", async () => {
    const view = setup();
    const button = trigger(view);
    flush(() => fireEvent.click(button));
    expect(dialog()).not.toBeNull();
    // The shell's one Escape dispatcher closes the top layer; the popover must
    // have registered itself as that layer.
    expect(shortcutLayerCount()).toBeGreaterThan(0);

    flush(() => closeShortcutLayer());

    expect(dialog()).toBeNull();
    expect(button.getAttribute("aria-expanded")).toBe("false");
    await waitFor(() => expect(document.activeElement).toBe(button));
  });

  it("leaves by Tab from its close button and returns focus to the trigger", async () => {
    const view = setup();
    const button = trigger(view);
    flush(() => fireEvent.click(button));
    const close = document.querySelector<HTMLButtonElement>(".help-popover__close");
    if (!close) throw new Error("no close button");
    await waitFor(() => expect(document.activeElement).toBe(close));

    const tab = new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true });
    flush(() => {
      close.dispatchEvent(tab);
    });

    expect(tab.defaultPrevented).toBe(true);
    expect(dialog()).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(button));
  });

  it("closes when a pointer goes down outside it without taking the keyboard back", async () => {
    const view = setup();
    const button = trigger(view);
    flush(() => fireEvent.click(button));
    expect(dialog()).not.toBeNull();
    await waitFor(() =>
      expect(document.querySelector(".help-popover")?.contains(document.activeElement)).toBe(true),
    );
    const outside = document.createElement("button");
    document.body.append(outside);
    outside.focus();

    flush(() => fireEvent.pointerDown(outside));

    expect(dialog()).toBeNull();
    expect(button.getAttribute("aria-expanded")).toBe("false");
    expect(document.activeElement).toBe(outside);
    outside.remove();
  });

  it("uses the caller's translated close label", () => {
    const view = setup("Dismiss help");
    flush(() => fireEvent.click(trigger(view)));
    expect(
      document.querySelector<HTMLElement>(".help-popover__close")?.getAttribute("aria-label"),
    ).toBe("Dismiss help");
  });
});
