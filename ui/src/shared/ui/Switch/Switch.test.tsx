import { cleanup, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";

import Switch from "./Switch";

afterEach(cleanup);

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

  it("passes a description and title to the switch input", () => {
    const view = render(() => (
      <Switch
        checked={false}
        onChange={() => undefined}
        ariaLabel="Enable plugin"
        ariaDescribedBy="plugin-hint"
        title="Enable plugin now"
      />
    ));
    const input = view.container.querySelector<HTMLInputElement>('input[role="switch"]');
    if (!input) throw new Error("no switch input");
    expect(input.getAttribute("aria-describedby")).toBe("plugin-hint");
    expect(input.getAttribute("title")).toBe("Enable plugin now");
  });
});
