import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import { forgetShortcutLayers } from "@/shared/lib/interaction";
import { Field } from "@/shared/ui/Field";
import Combobox, { type ComboboxOption } from "./Combobox";

afterEach(() => {
  forgetShortcutLayers();
  cleanup();
  document.body.replaceChildren();
});

const ITEMS: ComboboxOption[] = [
  { value: "alpha", label: "Alpha" },
  { value: "beta", label: "Beta" },
  { value: "gamma", label: "Gamma" },
  { value: "delta", label: "Delta", disabled: true },
];

function picker(
  options: { groups?: boolean; disabled?: boolean; readonly?: boolean; describedBy?: string } = {},
) {
  const [value, setValue] = createSignal("alpha");
  const onChange = vi.fn((next: string) => setValue(next));
  const view = render(() => (
    <Combobox
      label="Model"
      value={value()}
      onChange={onChange}
      placeholder="Choose a model"
      emptyLabel="No models match"
      searchPlaceholder="Search models"
      clearLabel="Clear search"
      items={options.groups ? undefined : ITEMS}
      groups={
        options.groups
          ? [
              { label: "Local", options: ITEMS.slice(0, 2) },
              { label: "Hosted", options: ITEMS.slice(2) },
            ]
          : undefined
      }
      disabled={options.disabled}
      readonly={options.readonly}
      describedBy={options.describedBy}
    />
  ));
  const trigger = () => view.container.querySelector<HTMLButtonElement>(".combobox__trigger");
  const field = () => document.querySelector<HTMLInputElement>('input[role="combobox"]');
  const listbox = () => document.querySelector<HTMLElement>('[role="listbox"]');
  const optionButtons = () => [
    ...(listbox()?.querySelectorAll<HTMLButtonElement>('[role="option"]') ?? []),
  ];
  async function open(): Promise<HTMLInputElement> {
    const button = trigger();
    if (!button) throw new Error("no trigger");
    fireEvent.click(button);
    await waitFor(() => {
      const input = field();
      if (!input) throw new Error("no filter field");
      expect(document.activeElement).toBe(input);
    });
    return field() as HTMLInputElement;
  }
  return { view, value, onChange, trigger, field, listbox, optionButtons, open };
}

describe("Combobox", () => {
  it("filters as the reader types and shows the empty state when nothing matches", async () => {
    const { trigger, field, listbox, optionButtons, open } = picker();
    expect(trigger()?.getAttribute("aria-expanded")).toBe("false");
    expect(trigger()?.getAttribute("aria-label")).toBe("Model");
    expect(trigger()?.textContent).toContain("Alpha");

    const input = await open();
    expect(trigger()?.getAttribute("aria-expanded")).toBe("true");
    expect(input.getAttribute("role")).toBe("combobox");
    expect(input.getAttribute("aria-label")).toBe("Search models");
    expect(input.getAttribute("aria-expanded")).toBe("true");
    expect(input.getAttribute("aria-autocomplete")).toBe("list");
    expect(input.getAttribute("aria-controls")).toBe(listbox()?.id);

    fireEvent.input(input, { target: { value: "be" } });
    flush();
    expect(optionButtons().map((one) => one.textContent)).toEqual(["Beta"]);

    fireEvent.input(input, { target: { value: "zzz" } });
    flush();
    expect(listbox()).toBeNull();
    expect(document.querySelector(".empty-state__title")?.textContent).toBe("No models match");
    expect(input.hasAttribute("aria-controls")).toBe(false);
    expect(input.hasAttribute("aria-activedescendant")).toBe(false);
    // Escape closes even from the empty state and gives the keyboard back.
    fireEvent.keyDown(input, { key: "Escape" });
    await waitFor(() => expect(trigger()?.getAttribute("aria-expanded")).toBe("false"));
    expect(document.querySelector('[role="dialog"]')).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(trigger()));
    expect(field()).toBeNull();
  });

  it("moves a virtual highlight with the keyboard and chooses with Enter", async () => {
    const { trigger, field, optionButtons, onChange, open } = picker();
    const input = await open();
    const options = optionButtons();
    // The chosen option is highlighted when the picker opens.
    expect(input.getAttribute("aria-activedescendant")).toBe(options[0]?.id);
    expect(options[0]?.getAttribute("aria-selected")).toBe("true");

    fireEvent.keyDown(input, { key: "ArrowDown" });
    flush();
    expect(input.getAttribute("aria-activedescendant")).toBe(options[1]?.id);
    expect(options[1]?.dataset.active).toBe("true");
    fireEvent.keyDown(input, { key: "ArrowDown" });
    flush();
    // Delta is refused, so the highlight walks past it to Gamma.
    expect(input.getAttribute("aria-activedescendant")).toBe(options[2]?.id);
    fireEvent.keyDown(input, { key: "End" });
    flush();
    expect(input.getAttribute("aria-activedescendant")).toBe(options[2]?.id);
    fireEvent.keyDown(input, { key: "Home" });
    flush();
    expect(input.getAttribute("aria-activedescendant")).toBe(options[0]?.id);

    fireEvent.keyDown(input, { key: "ArrowDown" });
    flush();
    fireEvent.keyDown(input, { key: "Enter" });
    flush();
    expect(onChange).toHaveBeenCalledWith("beta");
    await waitFor(() => expect(trigger()?.textContent).toContain("Beta"));
    expect(field()).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(trigger()));
  });

  it("passes the caller's description to the filter field", async () => {
    const { field, open } = picker({ describedBy: "model-help" });
    await open();
    expect(field()?.getAttribute("aria-describedby")).toBe("model-help");
  });

  it("groups options, skips a disabled option, and supports the readonly display", async () => {
    const { trigger, field, optionButtons, onChange, open } = picker({ groups: true });
    const input = await open();
    const groups = [...document.querySelectorAll<HTMLElement>('[role="group"]')];
    expect(
      groups.map((group) => group.querySelector(".combobox__group-label")?.textContent),
    ).toEqual(["Local", "Hosted"]);
    const options = optionButtons();
    const disabled = options.find((option) => option.getAttribute("aria-disabled") === "true");
    expect(disabled?.textContent).toContain("Delta");
    expect(disabled?.disabled).toBe(true);

    fireEvent.keyDown(input, { key: "ArrowUp" });
    flush();
    expect(input.getAttribute("aria-activedescendant")).toBe(options[2]?.id);
    fireEvent.keyDown(input, { key: "Enter" });
    flush();
    expect(onChange).toHaveBeenCalledWith("gamma");
    await waitFor(() => expect(trigger()?.textContent).toContain("Gamma"));
    expect(field()).toBeNull();

    const readOnly = picker({ readonly: true });
    expect(readOnly.trigger()).toBeNull();
    expect(readOnly.view.container.querySelector(".combobox__readonly-value")?.textContent).toBe(
      "Alpha",
    );
  });

  it("does not open while disabled", () => {
    const { trigger, field } = picker({ disabled: true });
    const button = trigger();
    expect(button?.disabled).toBe(true);
    fireEvent.click(button as HTMLButtonElement);
    expect(field()).toBeNull();
  });

  it("drops aria-controls while no matching listbox is in the document", async () => {
    const { trigger, listbox, optionButtons, open } = picker();
    const input = await open();
    expect(input.getAttribute("aria-controls")).toBe(listbox()?.id);
    expect(trigger()?.getAttribute("aria-controls")).toBe(listbox()?.id);

    fireEvent.input(input, { target: { value: "zzz" } });
    flush();
    expect(listbox()).toBeNull();
    expect(input.hasAttribute("aria-controls")).toBe(false);
    expect(trigger()?.hasAttribute("aria-controls")).toBe(false);

    fireEvent.input(input, { target: { value: "" } });
    flush();
    expect(optionButtons()).toHaveLength(4);
    expect(input.getAttribute("aria-controls")).toBe(listbox()?.id);
    expect(trigger()?.getAttribute("aria-controls")).toBe(listbox()?.id);
  });

  it("matches keywords, builds a query-aware empty state, and reports open changes", async () => {
    const opened = vi.fn();
    const onChange = vi.fn();
    const view = render(() => (
      <Combobox
        label="Zone"
        value=""
        onChange={onChange}
        emptyLabel={(query) => `No zone for ${query}`}
        onOpenChange={opened}
        items={[{ value: "sh", label: "Shanghai", keywords: "china standard" }]}
      />
    ));
    const trigger = view.container.querySelector<HTMLButtonElement>(".combobox__trigger");
    fireEvent.click(trigger as HTMLButtonElement);
    const input = await waitFor(() => {
      const field = document.querySelector<HTMLInputElement>('input[role="combobox"]');
      if (!field) throw new Error("no filter field");
      return field;
    });
    expect(opened).toHaveBeenLastCalledWith(true);
    fireEvent.input(input, { target: { value: "china" } });
    flush();
    const options = [...document.querySelectorAll<HTMLButtonElement>('[role="option"]')];
    expect(options.map((option) => option.textContent)).toEqual(["Shanghai"]);
    fireEvent.input(input, { target: { value: "nowhere" } });
    flush();
    expect(document.querySelector(".empty-state__title")?.textContent).toBe("No zone for nowhere");
    fireEvent.keyDown(input, { key: "Escape" });
    flush();
    expect(opened).toHaveBeenLastCalledWith(false);
  });

  it("wires id onto the trigger so a Field label associates with the trigger button", () => {
    const view = render(() => (
      <Field label="Default model" forId="model-picker">
        <Combobox
          id="model-picker"
          label="Default model"
          value="alpha"
          onChange={vi.fn()}
          emptyLabel="No models match"
          items={ITEMS}
        />
      </Field>
    ));
    const label = view.container.querySelector<HTMLLabelElement>("label.field__label");
    const trigger = view.container.querySelector<HTMLButtonElement>(".combobox__trigger");
    expect(label?.htmlFor).toBe("model-picker");
    expect(trigger?.id).toBe("model-picker");
    expect(label?.control).toBe(trigger);
  });
});
