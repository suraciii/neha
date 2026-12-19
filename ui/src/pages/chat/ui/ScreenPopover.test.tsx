import { cleanup, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import { forgetShortcutLayers } from "@/shared/lib/interaction";
import ScreenPopover from "./ScreenPopover";

afterEach(() => {
  cleanup();
  forgetShortcutLayers();
});

describe("the screen popover", () => {
  it("swallows an outside pointer press so the remote screen never sees it", () => {
    let anchor!: HTMLButtonElement;
    const onClose = vi.fn();
    render(() => (
      <>
        <button ref={anchor} type="button">
          Keys
        </button>
        <div data-testid="screen-canvas" />
        <ScreenPopover anchor={anchor} label="Keys" onClose={onClose}>
          <button type="button">Inside</button>
        </ScreenPopover>
      </>
    ));
    flush();
    const canvas = document.querySelector<HTMLDivElement>("[data-testid='screen-canvas']");
    if (!canvas) throw new Error("no canvas");
    let reached = false;
    canvas.addEventListener("pointerdown", () => {
      reached = true;
    });
    const press = new Event("pointerdown", { bubbles: true, cancelable: true });
    flush(() => canvas.dispatchEvent(press));
    expect(press.defaultPrevented).toBe(true);
    expect(reached).toBe(false);
    expect(onClose).toHaveBeenCalledWith("pointer");
  });

  it("leaves presses inside its own panel to the dialog", () => {
    let anchor!: HTMLButtonElement;
    const onClose = vi.fn();
    render(() => (
      <>
        <button ref={anchor} type="button">
          Keys
        </button>
        <ScreenPopover anchor={anchor} label="Keys" onClose={onClose}>
          <button type="button" class="screen__inside">
            Inside
          </button>
        </ScreenPopover>
      </>
    ));
    flush();
    const inside = document.querySelector<HTMLButtonElement>(".screen__inside");
    if (!inside) throw new Error("no inside control");
    const press = new Event("pointerdown", { bubbles: true, cancelable: true });
    flush(() => inside.dispatchEvent(press));
    expect(press.defaultPrevented).toBe(false);
    expect(onClose).not.toHaveBeenCalled();
  });
});
