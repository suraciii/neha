import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Model } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import ModelCaps from "./ModelCaps";

function model(overrides: Partial<Model> = {}): Model {
  return {
    id: "m1",
    provider: "p1",
    name: "atlas",
    context_limit: 200_000,
    max_output: 8_192,
    reads_images: true,
    thinks: true,
    tools: true,
    thinking: { levels: [] },
    thinking_levels: [],
    is_default: false,
    ...overrides,
  };
}

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  vi.useRealTimers();
  cleanup();
  document.body.replaceChildren();
});

describe("ModelCaps", () => {
  it("keeps capability names and explains the marks and context with tooltips", () => {
    vi.useFakeTimers();
    const view = render(() => <ModelCaps model={model()} />);
    const marks = [...view.container.querySelectorAll<HTMLElement>(".model-caps__mark")];
    expect(marks.map((mark) => mark.getAttribute("aria-label"))).toEqual([
      "Reads images",
      "Calls tools",
      "Supports thinking levels",
    ]);
    for (const mark of marks) expect(mark.getAttribute("title")).toBeNull();

    const mark = view.container.querySelector<HTMLElement>('[aria-label="Reads images"]');
    if (!mark) throw new Error("no image capability mark");
    const markAnchor = mark.closest<HTMLElement>(".tooltip-anchor");
    if (!markAnchor) throw new Error("no capability tooltip anchor");
    fireEvent.mouseEnter(markAnchor);
    vi.advanceTimersByTime(350);
    flush();
    const markTip = document.querySelector<HTMLElement>('[role="tooltip"]');
    expect(markTip?.textContent).toBe("Reads images");
    expect(mark.getAttribute("aria-describedby")).toBeNull();
    fireEvent.mouseLeave(markAnchor);
    flush();
    expect(document.querySelector('[role="tooltip"]')).toBeNull();

    const context = view.container.querySelector<HTMLElement>(".model-caps__text");
    if (!context) throw new Error("no context label");
    expect(context.getAttribute("title")).toBeNull();
    const contextAnchor = context.closest<HTMLElement>(".tooltip-anchor");
    if (!contextAnchor) throw new Error("no context tooltip anchor");
    fireEvent.mouseEnter(contextAnchor);
    vi.advanceTimersByTime(350);
    flush();
    const contextTip = document.querySelector<HTMLElement>('[role="tooltip"]');
    expect(contextTip?.textContent).toBe("Context 200000");
    expect(context.getAttribute("aria-describedby")).toBe(contextTip?.id);
  });

  it("opens capability and context tooltips on keyboard focus", () => {
    const view = render(() => <ModelCaps model={model()} />);
    const context = view.container.querySelector<HTMLElement>(".model-caps__text");
    const mark = view.container.querySelector<HTMLElement>('[aria-label="Calls tools"]');
    if (!context || !mark) throw new Error("missing capability elements");

    expect(context.tabIndex).toBe(0);
    expect(mark.tabIndex).toBe(0);

    fireEvent.focusIn(context);
    flush();
    const contextTip = document.querySelector<HTMLElement>('[role="tooltip"]');
    expect(contextTip?.textContent).toBe("Context 200000");
    expect(context.getAttribute("aria-describedby")).toBe(contextTip?.id);
    fireEvent.focusOut(context);
    flush();
    expect(document.querySelector('[role="tooltip"]')).toBeNull();

    fireEvent.focusIn(mark);
    flush();
    const markTip = document.querySelector<HTMLElement>('[role="tooltip"]');
    expect(markTip?.textContent).toBe("Calls tools");
    expect(mark.getAttribute("aria-describedby")).toBeNull();
    fireEvent.focusOut(mark);
    flush();
    expect(document.querySelector('[role="tooltip"]')).toBeNull();
  });

  it("keeps only capability marks in the compact chooser variant", () => {
    const view = render(() => (
      <ModelCaps compact model={model({ pricing: { input: 3_000_000, output: 15_000_000 } })} />
    ));
    expect(view.container.textContent).not.toContain("200K");
    expect(view.container.textContent).not.toContain("$3.00");
    const marks = [...view.container.querySelectorAll<HTMLElement>(".model-caps__mark")];
    expect(marks.map((mark) => mark.getAttribute("aria-label"))).toEqual([
      "Reads images",
      "Calls tools",
      "Supports thinking levels",
    ]);
    expect(view.container.querySelectorAll("[tabindex]")).toHaveLength(0);
  });
});
