import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import SegmentedControl, { type SegmentedItem } from "./SegmentedControl";

afterEach(cleanup);

const ITEMS: SegmentedItem<"stream" | "threads" | "canvas">[] = [
  { value: "stream", label: "Stream" },
  { value: "threads", label: "Threads" },
  { value: "canvas", label: "Canvas" },
];

function key(target: Element, name: string) {
  flush(() => fireEvent.keyDown(target, { key: name }));
}

describe("SegmentedControl", () => {
  it("names the group, marks the selected item, and roves its tab stop", () => {
    const view = render(() => (
      <SegmentedControl
        items={ITEMS}
        value="threads"
        label="Group view"
        ariaLabel="Choose Group view"
        onChange={() => undefined}
      />
    ));
    const group = view.container.querySelector<HTMLFieldSetElement>("fieldset");
    if (!group) throw new Error("no group");
    expect(group.getAttribute("aria-label")).toBe("Choose Group view");
    const buttons = Array.from(group.querySelectorAll<HTMLButtonElement>(".segmented__item"));
    expect(buttons.map((button) => button.getAttribute("aria-pressed"))).toEqual([
      "false",
      "true",
      "false",
    ]);
    expect(buttons.map((button) => button.getAttribute("tabindex"))).toEqual(["-1", "0", "-1"]);
  });

  it("moves focus and selection with the arrow keys, Home, and End", () => {
    const [value, setValue] = createSignal<"stream" | "threads" | "canvas">("threads");
    const onChange = vi.fn((next: "stream" | "threads" | "canvas") => setValue(next));
    const view = render(() => (
      <SegmentedControl items={ITEMS} value={value()} label="Group view" onChange={onChange} />
    ));
    const buttons = Array.from(
      view.container.querySelectorAll<HTMLButtonElement>(".segmented__item"),
    );
    const threads = buttons[1];
    if (!threads) throw new Error("no Threads item");
    threads.focus();

    key(threads, "ArrowRight");
    expect(value()).toBe("canvas");
    expect(onChange).toHaveBeenLastCalledWith("canvas");
    expect(document.activeElement).toBe(buttons[2]);

    key(document.activeElement as Element, "ArrowRight");
    expect(value()).toBe("stream");
    expect(document.activeElement).toBe(buttons[0]);

    key(document.activeElement as Element, "ArrowLeft");
    expect(value()).toBe("canvas");

    key(document.activeElement as Element, "Home");
    expect(value()).toBe("stream");
    expect(document.activeElement).toBe(buttons[0]);

    key(document.activeElement as Element, "End");
    expect(value()).toBe("canvas");
    expect(document.activeElement).toBe(buttons[2]);
    expect(buttons.map((button) => button.getAttribute("tabindex"))).toEqual(["-1", "-1", "0"]);
  });

  it("skips disabled items while moving and leaves other keys alone", () => {
    const items: SegmentedItem<"a" | "b" | "c">[] = [
      { value: "a", label: "A" },
      { value: "b", label: "B", disabled: true },
      { value: "c", label: "C" },
    ];
    const [value, setValue] = createSignal<"a" | "b" | "c">("a");
    const view = render(() => (
      <SegmentedControl items={items} value={value()} label="Mode" onChange={setValue} />
    ));
    const buttons = Array.from(
      view.container.querySelectorAll<HTMLButtonElement>(".segmented__item"),
    );
    buttons[0]?.focus();
    key(buttons[0] as Element, "ArrowDown");
    expect(value()).toBe("a");
    key(buttons[0] as Element, "ArrowRight");
    expect(value()).toBe("c");
  });

  it("warns once per set of more than four choices", () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => undefined);
    try {
      const [label, setLabel] = createSignal("A");
      const items = () => [
        { value: "a", label: label() },
        { value: "b", label: "B" },
        { value: "c", label: "C" },
        { value: "d", label: "D" },
        { value: "e", label: "E" },
      ];
      render(() => (
        <SegmentedControl items={items()} value="a" label="Too many" onChange={() => undefined} />
      ));
      expect(warn).toHaveBeenCalledTimes(1);
      // A reactive relabel keeps the same choices and must not spam the log.
      flush(() => setLabel("Alpha"));
      expect(warn).toHaveBeenCalledTimes(1);

      warn.mockClear();
      render(() => (
        <SegmentedControl
          items={[
            { value: "a", label: "A" },
            { value: "b", label: "B" },
          ]}
          value="a"
          label="Two"
          onChange={() => undefined}
        />
      ));
      expect(warn).not.toHaveBeenCalled();
    } finally {
      warn.mockRestore();
    }
  });

  it("falls back to the first item's tab stop when the value matches no option", () => {
    const onChange = vi.fn();
    const items = [
      { value: "a", label: "A" },
      { value: "b", label: "B" },
      { value: "c", label: "C" },
    ];
    const view = render(() => (
      <SegmentedControl items={items} value="stale" label="Mode" onChange={onChange} />
    ));
    const buttons = Array.from(
      view.container.querySelectorAll<HTMLButtonElement>(".segmented__item"),
    );
    // No option claims the stale value, but the group keeps one Tab stop.
    expect(buttons.map((button) => button.getAttribute("aria-pressed"))).toEqual([
      "false",
      "false",
      "false",
    ]);
    expect(buttons.map((button) => button.getAttribute("tabindex"))).toEqual(["0", "-1", "-1"]);
    buttons[0]?.focus();
    key(buttons[0] as Element, "ArrowRight");
    expect(onChange).toHaveBeenCalledWith("b");
    expect(document.activeElement).toBe(buttons[1]);
  });

  it("keeps a usable Tab stop when the selected value is disabled", () => {
    const onChange = vi.fn();
    const items: SegmentedItem<"a" | "b" | "c">[] = [
      { value: "a", label: "A" },
      { value: "b", label: "B", disabled: true },
      { value: "c", label: "C" },
    ];
    const view = render(() => (
      <SegmentedControl items={items} value="b" label="Mode" onChange={onChange} />
    ));
    const buttons = Array.from(
      view.container.querySelectorAll<HTMLButtonElement>(".segmented__item"),
    );
    // The disabled value still reads as selected, but the group's one Tab stop
    // moves to the first usable option instead of disappearing on b.
    expect(buttons.map((button) => button.getAttribute("aria-pressed"))).toEqual([
      "false",
      "true",
      "false",
    ]);
    expect(buttons.map((button) => button.getAttribute("tabindex"))).toEqual(["0", "-1", "-1"]);
    expect(buttons.map((button) => button.disabled)).toEqual([false, true, false]);
    buttons[0]?.focus();
    key(buttons[0] as Element, "ArrowRight");
    expect(onChange).toHaveBeenCalledWith("c");
    expect(document.activeElement).toBe(buttons[2]);
  });

  it("leaves no Tab stop when every option is disabled", () => {
    const items: SegmentedItem<"a" | "b">[] = [
      { value: "a", label: "A", disabled: true },
      { value: "b", label: "B", disabled: true },
    ];
    const view = render(() => (
      <SegmentedControl items={items} value="a" label="Mode" onChange={() => undefined} />
    ));
    const buttons = Array.from(
      view.container.querySelectorAll<HTMLButtonElement>(".segmented__item"),
    );
    expect(buttons.every((button) => button.disabled)).toBe(true);
    expect(buttons.map((button) => button.getAttribute("tabindex"))).toEqual(["-1", "-1"]);
    expect(buttons.map((button) => button.getAttribute("aria-pressed"))).toEqual(["true", "false"]);
  });

  it("clears the current choice through onClear and keeps onChange for the others", () => {
    const onChange = vi.fn();
    const onClear = vi.fn();
    const [value, setValue] = createSignal<"yes" | "no" | "">("yes");
    const view = render(() => (
      <SegmentedControl<"yes" | "no" | "">
        items={[
          { value: "yes", label: "Yes" },
          { value: "no", label: "No" },
        ]}
        value={value()}
        label="Notify"
        onChange={(next) => {
          onChange(next);
          setValue(next);
        }}
        onClear={() => {
          onClear();
          setValue("");
        }}
      />
    ));
    const buttons = Array.from(
      view.container.querySelectorAll<HTMLButtonElement>(".segmented__item"),
    );
    const no = buttons[1] as HTMLButtonElement;

    flush(() => fireEvent.click(no));
    expect(onChange).toHaveBeenLastCalledWith("no");
    expect(onClear).not.toHaveBeenCalled();
    expect(buttons.map((button) => button.getAttribute("aria-pressed"))).toEqual(["false", "true"]);

    // Clicking the chosen item clears it; no item is pressed, and the group
    // keeps one Tab stop on the first usable item.
    flush(() => fireEvent.click(no));
    expect(onClear).toHaveBeenCalledTimes(1);
    expect(onChange).toHaveBeenCalledTimes(1);
    expect(buttons.map((button) => button.getAttribute("aria-pressed"))).toEqual([
      "false",
      "false",
    ]);
    expect(buttons.map((button) => button.getAttribute("tabindex"))).toEqual(["0", "-1"]);

    // Choosing again from the cleared state still reports the new value.
    flush(() => fireEvent.click(buttons[0] as HTMLButtonElement));
    expect(onChange).toHaveBeenLastCalledWith("yes");
    expect(buttons.map((button) => button.getAttribute("aria-pressed"))).toEqual(["true", "false"]);
  });

  it("re-chooses the selected item when no onClear is given", () => {
    const onChange = vi.fn();
    const view = render(() => (
      <SegmentedControl items={ITEMS} value="threads" label="Group view" onChange={onChange} />
    ));
    const buttons = Array.from(
      view.container.querySelectorAll<HTMLButtonElement>(".segmented__item"),
    );
    flush(() => fireEvent.click(buttons[1] as HTMLButtonElement));
    expect(onChange).toHaveBeenCalledWith("threads");
  });

  it("renders optional default and waiting dots with an accessible description", () => {
    const view = render(() => (
      <SegmentedControl
        items={[
          { value: "a", label: "Alpha" },
          { value: "b", label: "Beta", dot: "waiting", dotLabel: "Waiting" },
          { value: "c", label: "Gamma", dot: "default", dotLabel: "New replies" },
        ]}
        value="a"
        label="Views"
        onChange={() => undefined}
      />
    ));
    const plain = view.getByRole("button", { name: "Alpha" });
    expect(plain.querySelector("span[aria-hidden='true']")).toBeNull();

    const waiting = view.getByRole("button", { name: "Beta — Waiting" });
    const waitingDot = waiting.querySelector("span[aria-hidden='true']");
    expect(waitingDot?.getAttribute("class")).toContain("segmented__dot--waiting");

    const unread = view.getByRole("button", { name: "Gamma — New replies" });
    const unreadDot = unread.querySelector("span[aria-hidden='true']");
    expect(unreadDot?.getAttribute("class")).toContain("segmented__dot--default");
  });

  it("forwards the Group fill variant class while keeping the roving tab stop and dot label", () => {
    const view = render(() => (
      <SegmentedControl
        class="segmented--group"
        items={[
          { value: "a", label: "Alpha" },
          { value: "b", label: "Beta", dot: "waiting", dotLabel: "Waiting" },
        ]}
        value="a"
        label="Group view"
        onChange={() => undefined}
      />
    ));
    const group = view.container.querySelector<HTMLFieldSetElement>("fieldset");
    expect(group).toBeTruthy();
    expect(group?.classList.contains("segmented--group")).toBe(true);
    expect(group?.getAttribute("aria-label")).toBe("Group view");
    expect(view.getByRole("button", { name: "Alpha" }).getAttribute("tabindex")).toBe("0");
    expect(view.getByRole("button", { name: "Beta — Waiting" })).toBeTruthy();
  });
});
