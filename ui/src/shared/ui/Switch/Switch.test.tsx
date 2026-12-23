import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import { resetTooltipModality } from "@/shared/ui/Tooltip";
import Switch from "./Switch";

afterEach(() => {
  vi.useRealTimers();
  resetTooltipModality();
  cleanup();
  document.body.replaceChildren();
});

describe("Switch", () => {
  it("switches its wrapper between label and span as embedded and checked change", () => {
    const [embedded, setEmbedded] = createSignal(false);
    const [checked, setChecked] = createSignal(false);
    const [className, setClassName] = createSignal("extra");
    const view = render(() => (
      <Switch
        checked={checked()}
        onChange={() => undefined}
        embedded={embedded()}
        class={className()}
        ariaLabel="Enable plugin"
        id="toggle"
        name="plugin"
      >
        Enable
      </Switch>
    ));
    const root = () => view.container.firstElementChild as HTMLElement;

    expect(root().tagName).toBe("LABEL");
    expect(root().className).toBe("switch extra");
    const input = view.container.querySelector<HTMLInputElement>('input[role="switch"]');
    if (!input) throw new Error("no switch input");
    expect(input.getAttribute("aria-checked")).toBe("false");
    expect(input.getAttribute("aria-label")).toBe("Enable plugin");
    expect(input.id).toBe("toggle");

    setEmbedded(true);
    setChecked(true);
    setClassName("next");
    flush();
    expect(root().tagName).toBe("SPAN");
    expect(root().className).toBe("switch next");
    const next = view.container.querySelector<HTMLInputElement>('input[role="switch"]');
    if (!next) throw new Error("no switch input");
    expect(next.getAttribute("aria-checked")).toBe("true");
    expect(next.checked).toBe(true);
    expect(root().contains(next)).toBe(true);

    setEmbedded(false);
    flush();
    expect(root().tagName).toBe("LABEL");
  });

  it("passes a description to the switch input and shows title via design-system tooltip", () => {
    vi.useFakeTimers();
    const view = render(() => (
      <Switch
        checked={false}
        onChange={() => undefined}
        ariaLabel="Enable plugin"
        ariaDescribedBy="plugin-hint"
        title="Enable plugin now"
      />
    ));
    const root = view.container.firstElementChild as HTMLElement;
    const input = view.container.querySelector<HTMLInputElement>('input[role="switch"]');
    if (!input) throw new Error("no switch input");
    expect(input.getAttribute("aria-describedby")).toBe("plugin-hint");
    expect(input.getAttribute("title")).toBeNull();
    expect(root.getAttribute("title")).toBeNull();

    fireEvent.mouseEnter(root);
    vi.advanceTimersByTime(350);
    flush();
    expect(document.querySelector('[role="tooltip"]')?.textContent).toBe("Enable plugin now");

    fireEvent.mouseLeave(root);
    flush();
    expect(document.querySelector('[role="tooltip"]')).toBeNull();

    fireEvent.keyDown(document, { key: "Tab" });
    input.focus();
    flush();
    expect(document.querySelector('[role="tooltip"]')?.textContent).toBe("Enable plugin now");
  });
});
