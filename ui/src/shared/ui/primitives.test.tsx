import { fireEvent, render } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";

import { closeShortcutLayer, shortcutLayerCount } from "@/shared/lib/shortcuts";
import Button from "@/shared/ui/Button";
import DialogShell from "@/shared/ui/DialogShell";
import IconButton from "@/shared/ui/IconButton";
import Popover from "@/shared/ui/Popover";
import { button, element } from "@/test/view";

afterEach(() => {
  document.body.replaceChildren();
});

function rect(width: number, height: number, top: number, left: number): DOMRect {
  return {
    width,
    height,
    top,
    left,
    right: left + width,
    bottom: top + height,
    x: left,
    y: top,
    toJSON: () => ({}),
  } as DOMRect;
}

describe("the button primitives", () => {
  it("renders the variant, size, and a link without an underline", () => {
    const view = render(() => (
      <Button variant="primary" size="sm">
        Save
      </Button>
    ));
    const primary = element(view, "button");
    expect(primary.className).toContain("btn--primary");
    expect(primary.className).toContain("btn--sm");
    expect(primary.textContent).toBe("Save");

    const link = render(() => (
      <Button variant="quiet" href="/settings">
        Settings
      </Button>
    ));
    const anchor = element(link, "a");
    expect(anchor.getAttribute("href")).toBe("/settings");
    expect(anchor.className).toContain("btn--quiet");
  });

  it("labels an icon-only control for a reader", () => {
    const onClick = vi.fn();
    const view = render(() => (
      <IconButton icon="more" label="More actions for Design" onClick={onClick} />
    ));
    const control = element(view, "button");
    expect(control.getAttribute("aria-label")).toBe("More actions for Design");
    expect(control.className).toContain("icon-btn");
    fireEvent.click(control);
    expect(onClick).toHaveBeenCalledTimes(1);
  });
});

describe("the dialog shell", () => {
  it("puts Cancel before the primary action and closes on Escape", () => {
    const onClose = vi.fn();
    const cancel = vi.fn();
    const confirm = vi.fn();
    const before = shortcutLayerCount();
    render(() => (
      <DialogShell
        title="Create a Group"
        closeLabel="Close"
        size="md"
        onClose={onClose}
        footer={{
          cancel: { label: "Cancel", onClick: cancel },
          confirm: { label: "Create Group", onClick: confirm },
        }}
      >
        <p>Body</p>
      </DialogShell>
    ));
    const foot = document.querySelector<HTMLElement>(".dialog__foot");
    if (!foot) throw new Error("no dialog foot");
    const labels = [...foot.querySelectorAll("button")].map((one) => one.textContent);
    expect(labels).toEqual(["Cancel", "Create Group"]);
    expect(document.querySelector(".dialog")?.className).toContain("dialog--md");

    // Escape closes the top shortcut layer, which the dialog registered.
    expect(shortcutLayerCount()).toBe(before + 1);
    closeShortcutLayer();
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});

describe("the popover", () => {
  it("flips above the anchor when the space below is tight", async () => {
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 800 });
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 1440 });
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (
      this: HTMLElement,
    ) {
      return this.className.includes("popover") ? rect(100, 120, 0, 0) : rect(40, 32, 700, 600);
    });
    const anchor = document.createElement("button");
    document.body.append(anchor);
    render(() => (
      <Popover anchor={anchor} open={true} onClose={() => undefined}>
        <p>Menu</p>
      </Popover>
    ));
    await new Promise((resolve) => setTimeout(resolve, 30));
    const panel = document.querySelector<HTMLElement>(".popover");
    if (!panel) throw new Error("no popover");
    // 700 - 6 - 120 = 574: the panel sits above the anchor.
    expect(Number.parseFloat(panel.style.top)).toBe(574);
    vi.restoreAllMocks();
  });

  it("clamps inside the viewport and narrows to the phone width", async () => {
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 800 });
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 390 });
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (
      this: HTMLElement,
    ) {
      return this.className.includes("popover") ? rect(300, 100, 0, 0) : rect(40, 32, 100, 4);
    });
    const anchor = document.createElement("button");
    document.body.append(anchor);
    render(() => (
      <Popover anchor={anchor} open={true} onClose={() => undefined}>
        <p>Menu</p>
      </Popover>
    ));
    await new Promise((resolve) => setTimeout(resolve, 30));
    const panel = document.querySelector<HTMLElement>(".popover");
    if (!panel) throw new Error("no popover");
    expect(panel.style.left).toBe("12px");
    expect(panel.style.maxWidth).toBe("366px");
    vi.restoreAllMocks();
  });
});
