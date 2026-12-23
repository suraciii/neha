import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import { resetTooltipModality } from "@/shared/ui/Tooltip";
import Button from "./Button";

afterEach(() => {
  vi.useRealTimers();
  resetTooltipModality();
  cleanup();
  document.body.replaceChildren();
});

describe("Button", () => {
  it("switches between a button and a link as href and appearance change", () => {
    const [href, setHref] = createSignal<string | undefined>(undefined);
    const [variant, setVariant] = createSignal<"quiet" | "primary">("quiet");
    const onClick = vi.fn();
    const view = render(() => (
      <Button
        variant={variant()}
        href={href()}
        ariaLabel="Open settings"
        title="Settings"
        onClick={onClick}
      >
        Settings
      </Button>
    ));
    const root = () => view.container.firstElementChild as HTMLElement;

    expect(root().tagName).toBe("BUTTON");
    expect(root().getAttribute("type")).toBe("button");
    expect(root().getAttribute("aria-label")).toBe("Open settings");
    expect(root().getAttribute("title")).toBeNull();
    expect(root().className).toContain("btn--quiet");
    fireEvent.click(root());
    expect(onClick).toHaveBeenCalledTimes(1);

    setHref("/settings");
    flush();
    expect(root().tagName).toBe("A");
    expect(root().getAttribute("href")).toBe("/settings");
    expect(root().getAttribute("aria-label")).toBe("Open settings");
    expect(root().getAttribute("title")).toBeNull();

    setVariant("primary");
    flush();
    expect(root().className).toContain("btn--primary");
    expect(root().className).not.toContain("btn--quiet");

    setHref(undefined);
    flush();
    expect(root().tagName).toBe("BUTTON");
    expect(root().className).toContain("btn--primary");
  });

  it("renders the link and ghost-danger variants with the shared icon slots", () => {
    const link = render(() => (
      <Button variant="link" icon="chevron-left" iconEnd="arrow-right">
        Back
      </Button>
    ));
    const linkButton = link.container.firstElementChild as HTMLElement;
    expect(linkButton.className).toContain("btn--link");
    expect(linkButton.querySelectorAll(".icon")).toHaveLength(2);
    expect(linkButton.textContent).toContain("Back");

    const ghost = render(() => (
      <Button variant="ghost-danger" icon="trash">
        Delete
      </Button>
    ));
    const danger = ghost.container.firstElementChild as HTMLElement;
    expect(danger.className).toContain("btn--ghost");
    expect(danger.className).toContain("btn--ghost-danger");
  });

  it("shows a spinner while loading, blocks the press, and keeps its name", () => {
    const onClick = vi.fn();
    const view = render(() => (
      <Button loading icon="check" onClick={onClick}>
        Save
      </Button>
    ));
    const button = view.container.querySelector<HTMLButtonElement>("button");
    if (!button) throw new Error("no button");
    expect(button.getAttribute("aria-busy")).toBe("true");
    expect(button.disabled).toBe(true);
    expect(button.querySelector(".spinner")).toBeTruthy();
    // The leading mark becomes the spinner, while the text keeps the name.
    expect(button.querySelector(".icon")).toBeNull();
    expect(button.textContent).toContain("Save");
    fireEvent.click(button);
    expect(onClick).not.toHaveBeenCalled();
  });

  it("passes ARIA, data attributes, click, and ref through the href branch", () => {
    const onClick = vi.fn();
    let anchor: HTMLAnchorElement | undefined;
    const view = render(() => (
      <Button
        href="/settings"
        ariaLabel="Settings"
        ariaPressed={true}
        ariaExpanded={false}
        ariaControls="settings-panel"
        ariaDescribedBy="settings-hint"
        ariaBusy={true}
        anchorRef={(element) => {
          anchor = element;
        }}
        data-surface="nav"
        onClick={onClick}
      >
        Settings
      </Button>
    ));
    const link = view.container.firstElementChild as HTMLAnchorElement;
    expect(link.tagName).toBe("A");
    expect(anchor).toBe(link);
    expect(link.getAttribute("aria-pressed")).toBe("true");
    expect(link.getAttribute("aria-expanded")).toBe("false");
    expect(link.getAttribute("aria-controls")).toBe("settings-panel");
    expect(link.getAttribute("aria-describedby")).toBe("settings-hint");
    expect(link.getAttribute("aria-busy")).toBe("true");
    expect(link.getAttribute("data-surface")).toBe("nav");
    fireEvent.click(link);
    expect(onClick).toHaveBeenCalledTimes(1);
  });

  it("blocks a disabled or loading link and marks it aria-disabled", () => {
    const onClick = vi.fn();
    const link = render(() => (
      <Button href="/settings" loading onClick={onClick}>
        Settings
      </Button>
    ));
    const anchor = link.container.firstElementChild as HTMLAnchorElement;
    expect(anchor.getAttribute("aria-disabled")).toBe("true");
    expect(anchor.getAttribute("aria-busy")).toBe("true");
    expect(anchor.querySelector(".spinner")).toBeTruthy();
    const event = new MouseEvent("click", { bubbles: true, cancelable: true });
    anchor.dispatchEvent(event);
    expect(event.defaultPrevented).toBe(true);
    expect(onClick).not.toHaveBeenCalled();
  });

  it("opens a design-system tooltip on hover and keyboard focus when title is set", () => {
    vi.useFakeTimers();
    const view = render(() => <Button title="Open workspace settings">Settings</Button>);
    const button = view.container.firstElementChild as HTMLButtonElement;
    expect(button.getAttribute("title")).toBeNull();
    expect(document.querySelector('[role="tooltip"]')).toBeNull();

    fireEvent.mouseEnter(button);
    vi.advanceTimersByTime(350);
    flush();
    expect(document.querySelector('[role="tooltip"]')?.textContent).toBe("Open workspace settings");

    fireEvent.mouseLeave(button);
    flush();
    expect(document.querySelector('[role="tooltip"]')).toBeNull();

    fireEvent.keyDown(document, { key: "Tab" });
    button.focus();
    flush();
    expect(document.querySelector('[role="tooltip"]')?.textContent).toBe("Open workspace settings");

    button.blur();
    flush();
    expect(document.querySelector('[role="tooltip"]')).toBeNull();
  });
});
