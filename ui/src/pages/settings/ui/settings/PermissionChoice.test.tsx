import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { setLocale } from "@/shared/i18n";
import { closeShortcutLayer, forgetShortcutLayers } from "@/shared/lib/interaction";
import PermissionChoice, { type PermissionChoiceOption } from "./PermissionChoice";

const OPTIONS: readonly PermissionChoiceOption[] = [
  { value: "standard", label: "Standard" },
  { value: "auto", label: "Auto review" },
  { value: "never_ask", label: "Minimal prompts" },
];

function renderChoice(
  overrides: {
    value?: string;
    options?: readonly PermissionChoiceOption[];
    disabled?: boolean;
    name?: string;
    note?: string;
  } = {},
) {
  const onChange = vi.fn();
  const onOpenChange = vi.fn();
  const view = render(() => (
    <PermissionChoice
      label="Approval mode"
      value={overrides.value ?? "auto"}
      options={overrides.options ?? OPTIONS}
      disabled={overrides.disabled}
      name={overrides.name}
      note={overrides.note}
      onChange={onChange}
      onOpenChange={onOpenChange}
    />
  ));
  const current = OPTIONS.find((option) => option.value === (overrides.value ?? "auto"));
  const trigger = view.getByRole("button", {
    name: `Approval mode: ${current?.label ?? ""}`,
  });
  return { view, trigger, onChange, onOpenChange };
}

function optionRows(): HTMLElement[] {
  return [...document.querySelectorAll<HTMLElement>('[role="menuitemradio"]')];
}

// The panel and the dialog both focus after their portal has mounted and the
// shortcut layer has settled; two turns cover that without a wall-clock wait.
async function settle(): Promise<void> {
  await Promise.resolve();
  await Promise.resolve();
  flush();
}

async function withNarrow(run: () => Promise<void>): Promise<void> {
  const original = Object.getOwnPropertyDescriptor(window, "matchMedia");
  Object.defineProperty(window, "matchMedia", {
    configurable: true,
    value: (query: string) => ({
      matches: query.includes("900px"),
      media: query,
      onchange: null,
      addListener: vi.fn(),
      removeListener: vi.fn(),
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      dispatchEvent: vi.fn(),
    }),
  });
  try {
    await run();
  } finally {
    if (original) Object.defineProperty(window, "matchMedia", original);
    else Reflect.deleteProperty(window, "matchMedia");
  }
}

beforeEach(() => {
  setLocale("en-US");
});

afterEach(() => {
  forgetShortcutLayers();
  cleanup();
  document.body.replaceChildren();
  setLocale("en-US");
});

describe("PermissionChoice on a wide window", () => {
  it("opens a one-line menu on its trigger and marks the current choice once", async () => {
    const { trigger, onOpenChange } = renderChoice();
    expect(trigger.getAttribute("aria-haspopup")).toBe("menu");
    expect(trigger.getAttribute("aria-expanded")).toBe("false");

    fireEvent.click(trigger);
    flush();
    await settle();

    const menu = document.querySelector<HTMLElement>('[role="menu"]');
    expect(menu?.getAttribute("aria-label")).toBe("Approval mode");
    expect(menu?.className).toContain("permission-choice__menu");
    const rows = optionRows();
    expect(rows.map((row) => row.textContent?.trim())).toEqual([
      "Standard",
      "Auto review",
      "Minimal prompts",
    ]);
    expect(rows.map((row) => row.getAttribute("aria-checked"))).toEqual(["false", "true", "false"]);
    expect(
      rows.map((row) => row.querySelector(".permission-choice__option-label")?.textContent),
    ).toEqual(["Standard", "Auto review", "Minimal prompts"]);
    expect(rows[1]?.querySelector("svg use")?.getAttribute("href")).toBe("/sprite.svg#i-check");
    expect(rows[0]?.querySelector("svg use")).toBeNull();
    expect(document.activeElement?.textContent?.trim()).toBe("Standard");
    expect(trigger.getAttribute("aria-expanded")).toBe("true");
    expect(onOpenChange.mock.calls).toEqual([[true]]);
  });

  it("closes before reporting a different choice and returns the keyboard", async () => {
    const { trigger, onChange, onOpenChange } = renderChoice();
    fireEvent.click(trigger);
    flush();
    await settle();

    fireEvent.click(optionRows()[2] as HTMLElement);
    flush();
    await settle();

    expect(onChange).toHaveBeenCalledWith("never_ask");
    expect(document.querySelector('[role="menu"]')).toBeNull();
    expect(document.activeElement).toBe(trigger);
    expect(onOpenChange.mock.calls).toEqual([[true], [false]]);
  });

  it("closes on the choice already set without reporting a change", async () => {
    const { trigger, onChange } = renderChoice();
    fireEvent.click(trigger);
    flush();
    await settle();

    fireEvent.click(optionRows()[1] as HTMLElement);
    flush();
    await settle();

    expect(onChange).not.toHaveBeenCalled();
    expect(document.querySelector('[role="menu"]')).toBeNull();
    expect(document.activeElement).toBe(trigger);
  });

  it("closes on Escape and reports the layer gone", async () => {
    const { trigger, onOpenChange } = renderChoice();
    fireEvent.click(trigger);
    flush();
    await settle();

    expect(closeShortcutLayer()).toBe(true);
    flush();
    await settle();

    expect(document.querySelector('[role="menu"]')).toBeNull();
    expect(trigger.getAttribute("aria-expanded")).toBe("false");
    expect(document.activeElement).toBe(trigger);
    expect(onOpenChange.mock.calls).toEqual([[true], [false]]);
  });

  it("keeps the first-row focus quiet after a pointer press until a key walks", async () => {
    const { trigger } = renderChoice();
    fireEvent.pointerDown(trigger);
    fireEvent.click(trigger);
    flush();
    await settle();

    const menu = document.querySelector<HTMLElement>('[role="menu"]');
    expect(menu?.className).toContain("permission-choice__menu--pointer");

    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowDown" });
    flush();
    expect(menu?.className).not.toContain("permission-choice__menu--pointer");
  });

  it("refuses to open while unavailable and skips unavailable options", async () => {
    const disabled = renderChoice({ disabled: true });
    fireEvent.click(disabled.trigger);
    flush();
    expect(document.querySelector('[role="menu"]')).toBeNull();
    expect(disabled.onOpenChange).not.toHaveBeenCalled();
    cleanup();
    document.body.replaceChildren();

    const { trigger, onChange } = renderChoice({
      options: [
        OPTIONS[0] as PermissionChoiceOption,
        { value: "auto", label: "Auto review", disabled: true },
        OPTIONS[2] as PermissionChoiceOption,
      ],
    });
    fireEvent.click(trigger);
    flush();
    await settle();

    const rows = optionRows();
    expect(rows[1]?.hasAttribute("disabled")).toBe(true);
    fireEvent.click(rows[1] as HTMLElement);
    flush();
    expect(onChange).not.toHaveBeenCalled();
    expect(document.querySelector('[role="menu"]')).toBeTruthy();
    // The walk skips the refused row, exactly as the shared menu does.
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowDown" });
    expect(document.activeElement?.textContent?.trim()).toBe("Minimal prompts");
  });

  it("publishes the form name and leaves the note to the phone sheet", async () => {
    const { view, trigger } = renderChoice({
      name: "approval_mode",
      note: "Applies to this Space.",
    });
    expect(trigger.id).toBe("permission-choice-approval_mode");
    const hidden = view.container.querySelector<HTMLInputElement>('input[type="hidden"]');
    expect(hidden?.name).toBe("approval_mode");
    expect(hidden?.value).toBe("auto");

    fireEvent.click(trigger);
    flush();
    await settle();
    expect(view.queryByText("Applies to this Space.")).toBeNull();
  });
});

describe("PermissionChoice on a phone", () => {
  it("opens the shared sheet with its title, close control, and current choice focused", async () => {
    await withNarrow(async () => {
      const { trigger, onOpenChange } = renderChoice({ note: "Applies to this Space." });
      expect(trigger.getAttribute("aria-haspopup")).toBe("dialog");

      fireEvent.click(trigger);
      flush();
      await settle();

      const dialog = document.querySelector<HTMLElement>('[role="dialog"]');
      expect(dialog?.getAttribute("aria-modal")).toBe("true");
      expect(dialog?.textContent).toContain("Approval mode");
      expect(document.querySelector(".dialog__close")?.getAttribute("aria-label")).toBe("Close");
      const rows = optionRows();
      expect(rows.map((row) => row.textContent?.trim())).toEqual([
        "Standard",
        "Auto review",
        "Minimal prompts",
      ]);
      expect(rows.map((row) => row.getAttribute("aria-checked"))).toEqual([
        "false",
        "true",
        "false",
      ]);
      expect(rows[1]?.querySelector("svg use")?.getAttribute("href")).toBe("/sprite.svg#i-check");
      await waitFor(() => expect(document.activeElement).toBe(rows[1]));
      expect(document.body.textContent).toContain("Applies to this Space.");
      const note = document.querySelector<HTMLElement>(".permission-choice__note");
      expect(dialog?.getAttribute("aria-describedby")).toBe(note?.id);
      expect(onOpenChange.mock.calls).toEqual([[true]]);
    });
  });

  it("walks the choices with the menu keys and chooses with a press", async () => {
    await withNarrow(async () => {
      const { trigger, onChange, onOpenChange } = renderChoice();
      fireEvent.click(trigger);
      flush();
      await settle();
      const rows = optionRows();
      await waitFor(() => expect(document.activeElement).toBe(rows[1]));

      fireEvent.keyDown(document.activeElement as Element, { key: "ArrowDown" });
      expect(document.activeElement).toBe(rows[2]);
      fireEvent.keyDown(document.activeElement as Element, { key: "ArrowDown" });
      expect(document.activeElement).toBe(rows[0]);
      fireEvent.keyDown(document.activeElement as Element, { key: "End" });
      expect(document.activeElement).toBe(rows[2]);
      fireEvent.keyDown(document.activeElement as Element, { key: "Home" });
      expect(document.activeElement).toBe(rows[0]);

      fireEvent.click(rows[2] as HTMLElement);
      flush();
      await settle();

      expect(onChange).toHaveBeenCalledWith("never_ask");
      expect(document.querySelector('[role="dialog"]')).toBeNull();
      expect(document.activeElement).toBe(trigger);
      expect(onOpenChange.mock.calls).toEqual([[true], [false]]);
    });
  });

  it("closes through the sheet close control and Escape without choosing", async () => {
    await withNarrow(async () => {
      const first = renderChoice();
      fireEvent.click(first.trigger);
      flush();
      await settle();
      fireEvent.click(document.querySelector(".dialog__close") as HTMLElement);
      flush();
      await settle();
      expect(first.onChange).not.toHaveBeenCalled();
      expect(document.querySelector('[role="dialog"]')).toBeNull();
      expect(document.activeElement).toBe(first.trigger);
      expect(first.onOpenChange.mock.calls).toEqual([[true], [false]]);

      fireEvent.click(first.trigger);
      flush();
      await settle();
      expect(closeShortcutLayer()).toBe(true);
      flush();
      await settle();
      expect(document.querySelector('[role="dialog"]')).toBeNull();
      expect(document.activeElement).toBe(first.trigger);
      expect(first.onOpenChange.mock.calls).toEqual([[true], [false], [true], [false]]);
    });
  });

  it("refuses a delayed press while a write is settling", async () => {
    await withNarrow(async () => {
      const [busy, setBusy] = createSignal(false);
      const onChange = vi.fn();
      const view = render(() => (
        <PermissionChoice
          label="Approval mode"
          value="auto"
          options={OPTIONS}
          disabled={busy()}
          onChange={onChange}
        />
      ));
      const trigger = view.getByRole("button", { name: "Approval mode: Auto review" });
      fireEvent.click(trigger);
      flush();
      await settle();

      flush(() => setBusy(true));
      const rows = optionRows();
      expect(rows[0]?.getAttribute("aria-disabled")).toBe("true");
      fireEvent.click(rows[0] as HTMLElement);
      flush();
      expect(onChange).not.toHaveBeenCalled();
      expect(document.querySelector('[role="dialog"]')).toBeTruthy();
      expect(document.querySelector('[role="dialog"]')?.getAttribute("aria-busy")).toBe("true");
    });
  });

  it("reports its layer gone when the page unmounts while the sheet is open", async () => {
    await withNarrow(async () => {
      const onOpenChange = vi.fn();
      const view = render(() => (
        <PermissionChoice
          label="Approval mode"
          value="auto"
          options={OPTIONS}
          onChange={() => undefined}
          onOpenChange={onOpenChange}
        />
      ));
      fireEvent.click(view.getByRole("button", { name: "Approval mode: Auto review" }));
      flush();
      await settle();
      expect(onOpenChange.mock.calls).toEqual([[true]]);

      view.unmount();
      await Promise.resolve();
      expect(onOpenChange.mock.calls).toEqual([[true], [false]]);
    });
  });
});
