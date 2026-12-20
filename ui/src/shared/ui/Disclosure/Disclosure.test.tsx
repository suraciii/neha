import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import Disclosure from "./Disclosure";

afterEach(cleanup);

describe("Disclosure", () => {
  it("toggles from the pointer and the keyboard and keeps its ARIA linked", () => {
    const onToggle = vi.fn();
    const view = render(() => (
      <Disclosure title="Advanced" onToggle={onToggle}>
        <p>Advanced settings</p>
      </Disclosure>
    ));
    const details = view.container.querySelector("details");
    const trigger = view.container.querySelector("summary");
    const content = view.container.querySelector(".disclosure__content");
    if (!details || !trigger || !content) throw new Error("no disclosure");

    expect(details.open).toBe(false);
    expect(trigger.getAttribute("aria-expanded")).toBe("false");
    expect(trigger.getAttribute("aria-controls")).toBe(content.id);
    expect(content.textContent).toContain("Advanced settings");

    fireEvent.click(trigger);
    flush();
    expect(details.open).toBe(true);
    expect(trigger.getAttribute("aria-expanded")).toBe("true");
    expect(onToggle).toHaveBeenLastCalledWith(true);

    fireEvent.keyDown(trigger, { key: "Enter" });
    flush();
    expect(details.open).toBe(false);
    expect(trigger.getAttribute("aria-expanded")).toBe("false");
    expect(onToggle).toHaveBeenLastCalledWith(false);

    fireEvent.keyDown(trigger, { key: " " });
    flush();
    expect(details.open).toBe(true);
    expect(onToggle).toHaveBeenLastCalledWith(true);
  });

  it("opens initially when defaultOpen is set and follows a controlled open", () => {
    const view = render(() => (
      <Disclosure title="Details" defaultOpen>
        <p>Body</p>
      </Disclosure>
    ));
    const details = view.container.querySelector("details");
    expect(details?.open).toBe(true);
    expect(view.container.querySelector("summary")?.getAttribute("aria-expanded")).toBe("true");

    const [open, setOpen] = createSignal(false);
    const onToggle = vi.fn((next: boolean) => setOpen(next));
    const controlled = render(() => (
      <Disclosure title="Controlled" open={open()} onToggle={onToggle}>
        <p>Body</p>
      </Disclosure>
    ));
    const controlledDetails = controlled.container.querySelector("details");
    const trigger = controlled.container.querySelector("summary");
    if (!controlledDetails || !trigger) throw new Error("no controlled disclosure");
    expect(controlledDetails.open).toBe(false);

    fireEvent.click(trigger);
    flush();
    expect(onToggle).toHaveBeenCalledWith(true);
    expect(controlledDetails.open).toBe(true);

    fireEvent.click(trigger);
    flush();
    expect(onToggle).toHaveBeenLastCalledWith(false);
    expect(controlledDetails.open).toBe(false);

    // The parent can still open the fold from outside the trigger.
    setOpen(true);
    flush();
    expect(controlledDetails.open).toBe(true);
  });

  it("follows a changed defaultOpen until the reader toggles the fold", () => {
    const [defaultOpen, setDefaultOpen] = createSignal(false);
    const view = render(() => (
      <Disclosure title="Details" defaultOpen={defaultOpen()}>
        <p>Body</p>
      </Disclosure>
    ));
    const details = view.container.querySelector("details");
    const trigger = view.container.querySelector("summary");
    if (!details || !trigger) throw new Error("no disclosure");

    setDefaultOpen(true);
    flush();
    expect(details.open).toBe(true);

    // The reader's own toggle wins until the default changes again.
    fireEvent.click(trigger);
    flush();
    expect(details.open).toBe(false);

    setDefaultOpen(false);
    flush();
    expect(details.open).toBe(false);
    setDefaultOpen(true);
    flush();
    expect(details.open).toBe(true);
  });
});
