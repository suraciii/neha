import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";

import IconButton from "./IconButton";

afterEach(cleanup);

describe("IconButton", () => {
  it("renders the primary and soft variants beside the shared danger tone", () => {
    const primary = render(() => <IconButton icon="plus" label="Add" variant="primary" />);
    expect((primary.container.firstElementChild as HTMLElement).className).toContain(
      "icon-btn--primary",
    );
    primary.unmount();

    const soft = render(() => <IconButton icon="plus" label="Add" variant="soft" />);
    expect((soft.container.firstElementChild as HTMLElement).className).toContain("icon-btn--soft");
    soft.unmount();

    const danger = render(() => <IconButton icon="trash" label="Delete" tone="danger" />);
    expect((danger.container.firstElementChild as HTMLElement).className).toContain(
      "icon-btn--danger",
    );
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
    expect(link.getAttribute("title")).toBe("Open docs");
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
