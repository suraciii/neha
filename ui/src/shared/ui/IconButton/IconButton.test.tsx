import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import { resetTooltipModality } from "@/shared/ui/Tooltip";
import IconButton from "./IconButton";

afterEach(() => {
  vi.useRealTimers();
  resetTooltipModality();
  cleanup();
  document.body.replaceChildren();
});

describe("IconButton", () => {
  it("renders variants and tones without extra wrapper DOM", () => {
    const primary = render(() => <IconButton icon="plus" label="Add" variant="primary" />);
    expect((primary.container.firstElementChild as HTMLElement).className).toContain(
      "icon-btn--primary",
    );
    primary.unmount();

    const quiet = render(() => <IconButton icon="plus" label="Add" variant="quiet" />);
    expect((quiet.container.firstElementChild as HTMLElement).className).toContain(
      "icon-btn--outline",
    );
    quiet.unmount();

    const soft = render(() => <IconButton icon="plus" label="Add" variant="soft" />);
    expect((soft.container.firstElementChild as HTMLElement).className).toContain("icon-btn--soft");
    soft.unmount();

    const danger = render(() => <IconButton icon="trash" label="Delete" tone="danger" />);
    expect((danger.container.firstElementChild as HTMLElement).className).toContain(
      "icon-btn--danger",
    );
    danger.unmount();

    const dangerHover = render(() => (
      <IconButton icon="trash" label="Remove" tone="danger-hover" />
    ));
    expect((dangerHover.container.firstElementChild as HTMLElement).className).toContain(
      "icon-btn--danger-hover",
    );
  });

  it("shows a custom tooltip on hover/focus without native title or duplicate aria-describedby", () => {
    vi.useFakeTimers();
    const [expanded, setExpanded] = createSignal(false);
    const view = render(() => (
      <IconButton icon="gear" label="Bot settings" ariaExpanded={expanded()} />
    ));
    const button = view.container.firstElementChild as HTMLButtonElement;
    expect(button.tagName).toBe("BUTTON");
    expect(button.getAttribute("aria-label")).toBe("Bot settings");
    expect(button.getAttribute("title")).toBeNull();
    expect(document.querySelector('[role="tooltip"]')).toBeNull();

    fireEvent.mouseEnter(button);
    vi.advanceTimersByTime(350);
    flush();
    const panel = document.querySelector<HTMLElement>('[role="tooltip"]');
    expect(panel?.textContent).toBe("Bot settings");
    expect(button.getAttribute("aria-describedby")).toBeNull();

    // Expanding a menu attached to this trigger dismisses the tooltip.
    setExpanded(true);
    flush();
    expect(document.querySelector('[role="tooltip"]')).toBeNull();

    setExpanded(false);
    flush();
    // Programmatic focus without keyboard navigation stays quiet.
    button.focus();
    flush();
    expect(document.querySelector('[role="tooltip"]')).toBeNull();
    button.blur();
    flush();

    // Tab navigation opens the tooltip immediately on focus.
    fireEvent.keyDown(document, { key: "Tab" });
    button.focus();
    flush();
    expect(document.querySelector('[role="tooltip"]')?.textContent).toBe("Bot settings");

    fireEvent.pointerDown(button);
    flush();
    expect(document.querySelector('[role="tooltip"]')).toBeNull();
  });

  it("shows a spinner while loading, exposes aria-busy, and blocks the press", () => {
    const onClick = vi.fn();
    const view = render(() => (
      <IconButton icon="trash" label="Delete" loading id="delete-item" onClick={onClick} />
    ));
    const button = view.container.querySelector<HTMLButtonElement>("button");
    if (!button) throw new Error("no button");
    expect(button.id).toBe("delete-item");
    expect(button.getAttribute("aria-busy")).toBe("true");
    expect(button.getAttribute("aria-label")).toBe("Delete");
    expect(button.disabled).toBe(true);
    expect(button.querySelector(".spinner")).toBeTruthy();
    expect(button.querySelector(".icon")).toBeNull();
    fireEvent.click(button);
    expect(onClick).not.toHaveBeenCalled();
  });

  it("renders a link when href is set and keeps shape, variant, label, and click", () => {
    const onClick = vi.fn();
    let anchor: HTMLAnchorElement | undefined;
    const view = render(() => (
      <IconButton
        icon="external"
        label="Open docs"
        href="/docs"
        target="_blank"
        rel="noopener noreferrer"
        shape="circle"
        variant="outline"
        tone="danger"
        id="docs-link"
        anchorRef={(element) => {
          anchor = element;
        }}
        onClick={onClick}
        ariaBusy={true}
      />
    ));
    const link = view.container.firstElementChild as HTMLAnchorElement;
    expect(link.tagName).toBe("A");
    expect(anchor).toBe(link);
    expect(link.getAttribute("href")).toBe("/docs");
    expect(link.getAttribute("aria-label")).toBe("Open docs");
    expect(link.getAttribute("title")).toBeNull();
    expect(link.id).toBe("docs-link");
    expect(link.getAttribute("aria-busy")).toBe("true");
    expect(link.className).toContain("icon-btn--circle");
    expect(link.className).toContain("icon-btn--outline");
    expect(link.className).toContain("icon-btn--danger");
    fireEvent.click(link);
    expect(onClick).toHaveBeenCalledTimes(1);
  });

  it("marks a disabled link aria-disabled and refuses the press", () => {
    const onClick = vi.fn();
    const view = render(() => (
      <IconButton icon="external" label="Open docs" href="/docs" disabled onClick={onClick} />
    ));
    const link = view.container.firstElementChild as HTMLAnchorElement;
    expect(link.getAttribute("aria-disabled")).toBe("true");
    const event = new MouseEvent("click", { bubbles: true, cancelable: true });
    link.dispatchEvent(event);
    expect(event.defaultPrevented).toBe(true);
    expect(onClick).not.toHaveBeenCalled();
  });
});
