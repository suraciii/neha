import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import { forgetShortcutLayers, shortcutLayerCount } from "@/shared/lib/interaction";
import Tooltip from "./Tooltip";

afterEach(() => {
  vi.useRealTimers();
  forgetShortcutLayers();
  cleanup();
  document.body.replaceChildren();
});

function tooltipView(delay = 200) {
  const view = render(() => (
    <div>
      <button type="button">Other</button>
      <Tooltip content="Rename this Bot" delay={delay}>
        <button type="button">Rename</button>
      </Tooltip>
    </div>
  ));
  const wrapper = view.container.querySelector<HTMLElement>(".tooltip-anchor");
  const trigger = view.container.querySelector<HTMLButtonElement>(".tooltip-anchor button");
  const other = view.container.querySelector<HTMLButtonElement>("button");
  if (!wrapper || !trigger || !other) throw new Error("no tooltip trigger");
  const tooltip = () => document.querySelector<HTMLElement>('[role="tooltip"]');
  return { view, wrapper, trigger, other, tooltip };
}

describe("Tooltip", () => {
  it("opens after the hover delay, links aria-describedby, and closes on Escape", () => {
    vi.useFakeTimers();
    const { wrapper, trigger, other, tooltip } = tooltipView();
    other.focus();
    expect(tooltip()).toBeNull();
    const layers = shortcutLayerCount();

    fireEvent.mouseEnter(wrapper);
    vi.advanceTimersByTime(199);
    flush();
    expect(tooltip()).toBeNull();
    vi.advanceTimersByTime(1);
    flush();
    const panel = tooltip();
    if (!panel) throw new Error("no tooltip panel");
    expect(panel.textContent).toBe("Rename this Bot");
    expect(trigger.getAttribute("aria-describedby")).toBe(panel.id);
    // A hover note never claims the keyboard from the rest of the client.
    expect(shortcutLayerCount()).toBe(layers);
    // Opening never moves the keyboard away from whatever had it.
    expect(document.activeElement).toBe(other);

    fireEvent.keyDown(trigger, { key: "Escape" });
    flush();
    expect(tooltip()).toBeNull();
    expect(trigger.getAttribute("aria-describedby")).toBeNull();
  });

  it("opens at once on keyboard focus and closes when focus leaves", () => {
    const { trigger, tooltip } = tooltipView();
    trigger.focus();
    flush();
    const panel = tooltip();
    expect(panel).not.toBeNull();
    expect(trigger.getAttribute("aria-describedby")).toBe(panel?.id);

    fireEvent.focusOut(trigger);
    flush();
    expect(tooltip()).toBeNull();
    expect(trigger.getAttribute("aria-describedby")).toBeNull();
  });

  it("keeps a focused tooltip open when the pointer leaves", () => {
    const { wrapper, trigger, tooltip } = tooltipView();
    trigger.focus();
    flush();
    expect(tooltip()).not.toBeNull();

    fireEvent.mouseLeave(wrapper);
    flush();
    expect(tooltip()).not.toBeNull();
    fireEvent.focusOut(trigger);
    flush();
    expect(tooltip()).toBeNull();
  });

  it("does not show while disabled", () => {
    vi.useFakeTimers();
    const view = render(() => (
      <Tooltip content="Hidden" delay={10} disabled>
        <button type="button">Disabled</button>
      </Tooltip>
    ));
    const wrapper = view.container.querySelector<HTMLElement>(".tooltip-anchor");
    if (!wrapper) throw new Error("no tooltip anchor");
    fireEvent.mouseEnter(wrapper);
    vi.advanceTimersByTime(100);
    flush();
    expect(document.querySelector('[role="tooltip"]')).toBeNull();
  });

  it("closes an open tooltip when disabled turns on", () => {
    const [disabled, setDisabled] = createSignal(false);
    const view = render(() => (
      <Tooltip content="Note" disabled={disabled()}>
        <button type="button">Trigger</button>
      </Tooltip>
    ));
    const trigger = view.container.querySelector<HTMLButtonElement>(".tooltip-anchor button");
    if (!trigger) throw new Error("no tooltip trigger");
    trigger.focus();
    flush();
    const panel = document.querySelector<HTMLElement>('[role="tooltip"]');
    if (!panel) throw new Error("no tooltip panel");
    expect(trigger.getAttribute("aria-describedby")).toBe(panel.id);

    setDisabled(true);
    flush();
    expect(document.querySelector('[role="tooltip"]')).toBeNull();
    expect(trigger.getAttribute("aria-describedby")).toBeNull();
  });

  it("keeps the trigger's existing aria-describedby tokens", () => {
    const view = render(() => (
      <div>
        <Tooltip content="Rename this Bot">
          <input aria-describedby="name-hint name-note" />
        </Tooltip>
        <span id="name-hint">Use your own name.</span>
        <span id="name-note">Shown beside your messages.</span>
      </div>
    ));
    const trigger = view.container.querySelector<HTMLInputElement>(".tooltip-anchor input");
    if (!trigger) throw new Error("no tooltip trigger");
    expect(trigger.getAttribute("aria-describedby")).toBe("name-hint name-note");

    trigger.focus();
    flush();
    const panel = document.querySelector<HTMLElement>('[role="tooltip"]');
    if (!panel) throw new Error("no tooltip panel");
    expect(trigger.getAttribute("aria-describedby")).toBe(`name-hint name-note ${panel.id}`);

    fireEvent.focusOut(trigger);
    flush();
    expect(document.querySelector('[role="tooltip"]')).toBeNull();
    expect(trigger.getAttribute("aria-describedby")).toBe("name-hint name-note");
  });

  it("does not reopen on pointer-initiated focus", () => {
    const { wrapper, trigger, tooltip } = tooltipView();
    fireEvent.pointerDown(wrapper);
    trigger.focus();
    flush();
    expect(tooltip()).toBeNull();
  });

  it("still opens on later keyboard focus after a non-focusing pointerdown", () => {
    vi.useFakeTimers();
    const { wrapper, trigger, tooltip } = tooltipView();
    fireEvent.pointerDown(wrapper);
    vi.advanceTimersByTime(0);
    trigger.focus();
    flush();
    expect(tooltip()?.textContent).toBe("Rename this Bot");
  });
});
