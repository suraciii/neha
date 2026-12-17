import { cleanup, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";

import StatePill, { type PillState } from "./StatePill";

afterEach(cleanup);

describe("StatePill", () => {
  it("renders the caller's label and state, and updates both reactively", () => {
    const [state, setState] = createSignal<PillState>("connected");
    const [label, setLabel] = createSignal("Connected");
    const [className, setClassName] = createSignal("host__status");
    const view = render(() => <StatePill state={state()} label={label()} class={className()} />);
    const pill = view.container.querySelector<HTMLElement>(".state-pill");
    if (!pill) throw new Error("no state pill");
    expect(pill.className).toBe("state-pill state-pill--connected host__status");
    expect(pill.textContent).toBe("Connected");
    expect(pill.querySelector(".state-pill__dot")?.getAttribute("aria-hidden")).toBe("true");

    setState("failed");
    setLabel("Failed");
    setClassName("");
    flush();
    expect(pill.className).toBe("state-pill state-pill--failed");
    expect(pill.textContent).toBe("Failed");
  });
});
