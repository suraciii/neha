import { cleanup, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";

import Meter from "./Meter";

afterEach(cleanup);

describe("Meter", () => {
  it("reports the used fraction through progressbar ARIA and a left-to-right fill", () => {
    const [value, setValue] = createSignal(25);
    const [max, setMax] = createSignal(100);
    const view = render(() => (
      <Meter
        label="Storage used"
        value={value()}
        max={max()}
        valueText={`${value()} of ${max()} GB used`}
      />
    ));
    const meter = view.container.querySelector<HTMLElement>(".meter");
    const fill = view.container.querySelector<HTMLElement>(".meter__fill");
    if (!meter || !fill) throw new Error("no meter");
    expect(meter.getAttribute("role")).toBe("progressbar");
    expect(meter.getAttribute("aria-label")).toBe("Storage used");
    expect(meter.getAttribute("aria-valuemin")).toBe("0");
    expect(meter.getAttribute("aria-valuemax")).toBe("100");
    expect(meter.getAttribute("aria-valuenow")).toBe("25");
    expect(meter.getAttribute("aria-valuetext")).toBe("25 of 100 GB used");
    expect(fill.style.width).toBe("25%");
    expect(meter.className).not.toContain("meter--");

    // A bigger used amount fills further toward the end, never the reverse.
    setValue(75);
    flush();
    expect(meter.getAttribute("aria-valuenow")).toBe("75");
    expect(fill.style.width).toBe("75%");

    setMax(200);
    flush();
    expect(meter.getAttribute("aria-valuemax")).toBe("200");
    expect(fill.style.width).toBe("37.5%");
  });

  it("clamps out-of-range values and supports a tone modifier", () => {
    const view = render(() => (
      <>
        <Meter label="Over" value={300} max={200} tone="danger" />
        <Meter label="Low" value={86} max={100} tone="warning" />
        <Meter label="Under" value={-20} max={100} tone="success" />
        <Meter label="Empty" value={5} max={0} />
        <Meter label="Zero limit" value={10} max={0} zeroMax="full" />
      </>
    ));
    const meters = [...view.container.querySelectorAll<HTMLElement>(".meter")];
    const fills = [...view.container.querySelectorAll<HTMLElement>(".meter__fill")];
    expect(meters[0]?.className).toContain("meter--danger");
    expect(meters[0]?.getAttribute("aria-valuenow")).toBe("200");
    expect(fills[0]?.style.width).toBe("100%");
    expect(meters[1]?.className).toContain("meter--warning");
    expect(meters[1]?.getAttribute("aria-valuenow")).toBe("86");
    expect(fills[1]?.style.width).toBe("86%");
    expect(meters[2]?.className).toContain("meter--success");
    expect(meters[2]?.getAttribute("aria-valuenow")).toBe("0");
    expect(fills[2]?.style.width).toBe("0%");
    expect(meters[3]?.getAttribute("aria-valuemax")).toBe("100");
    expect(meters[3]?.getAttribute("aria-valuenow")).toBe("0");
    expect(fills[3]?.style.width).toBe("0%");
    expect(meters[4]?.getAttribute("aria-valuemax")).toBe("100");
    expect(meters[4]?.getAttribute("aria-valuenow")).toBe("100");
    expect(fills[4]?.style.width).toBe("100%");
  });
});
