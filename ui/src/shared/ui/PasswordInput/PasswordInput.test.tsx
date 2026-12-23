import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import { Field } from "@/shared/ui/Field";
import { resetTooltipModality } from "@/shared/ui/Tooltip";
import PasswordInput from "./PasswordInput";

afterEach(() => {
  vi.useRealTimers();
  resetTooltipModality();
  cleanup();
  document.body.replaceChildren();
});

describe("PasswordInput", () => {
  it("switches between password and text with an accessible toggle", () => {
    vi.useFakeTimers();
    const view = render(() => (
      <PasswordInput showLabel="Show password" hideLabel="Hide password" placeholder="Password" />
    ));
    const field = view.container.querySelector<HTMLInputElement>(".input");
    const toggle = view.container.querySelector<HTMLButtonElement>(".password-input__toggle");
    if (!field || !toggle) throw new Error("no password input");
    expect(field.type).toBe("password");
    expect(field.id).not.toBe("");
    expect(toggle.getAttribute("aria-controls")).toBe(field.id);
    expect(toggle.getAttribute("aria-label")).toBe("Show password");
    expect(toggle.getAttribute("title")).toBeNull();
    expect(toggle.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-eye");

    fireEvent.mouseEnter(toggle);
    vi.advanceTimersByTime(350);
    flush();
    expect(document.querySelector('[role="tooltip"]')?.textContent).toBe("Show password");
    fireEvent.mouseLeave(toggle);
    flush();
    expect(document.querySelector('[role="tooltip"]')).toBeNull();

    fireEvent.click(toggle);
    flush();
    expect(field.type).toBe("text");
    expect(toggle.getAttribute("aria-label")).toBe("Hide password");
    expect(toggle.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-eye-off");

    fireEvent.click(toggle);
    flush();
    expect(field.type).toBe("password");
    expect(toggle.getAttribute("aria-label")).toBe("Show password");
  });

  it("passes the field's value, events, and ARIA props through to the input", () => {
    const [value, setValue] = createSignal("initial");
    const onKeyDown = vi.fn();
    const view = render(() => (
      <PasswordInput
        id="secret"
        name="secret"
        value={value()}
        required
        ariaLabel="Space secret"
        ariaDescribedBy="secret-hint"
        ariaInvalid
        autocomplete="new-password"
        onInput={(event) => setValue(event.currentTarget.value)}
        onKeyDown={onKeyDown}
        showLabel="Show secret"
        hideLabel="Hide secret"
      />
    ));
    const field = view.container.querySelector<HTMLInputElement>("#secret");
    const toggle = view.container.querySelector<HTMLButtonElement>(".password-input__toggle");
    if (!field || !toggle) throw new Error("no password input");
    expect(field.name).toBe("secret");
    expect(field.required).toBe(true);
    expect(field.getAttribute("aria-label")).toBe("Space secret");
    expect(field.getAttribute("aria-describedby")).toBe("secret-hint");
    expect(field.getAttribute("aria-invalid")).toBe("true");
    expect(field.getAttribute("autocomplete")).toBe("new-password");
    expect(field.value).toBe("initial");
    expect(toggle.getAttribute("aria-controls")).toBe("secret");

    fireEvent.input(field, { target: { value: "changed" } });
    flush();
    expect(value()).toBe("changed");
    fireEvent.keyDown(field, { key: "Enter" });
    expect(onKeyDown).toHaveBeenCalledTimes(1);
  });

  it("disables the toggle with the field", () => {
    const view = render(() => (
      <PasswordInput showLabel="Show password" hideLabel="Hide password" disabled />
    ));
    expect(view.container.querySelector<HTMLInputElement>(".input")?.disabled).toBe(true);
    expect(
      view.container.querySelector<HTMLButtonElement>(".password-input__toggle")?.disabled,
    ).toBe(true);
  });

  it("keeps the typed value and focus across the visibility toggle", () => {
    const [value, setValue] = createSignal("");
    const view = render(() => (
      <PasswordInput
        showLabel="Show secret"
        hideLabel="Hide secret"
        value={value()}
        onInput={(event) => setValue(event.currentTarget.value)}
      />
    ));
    const field = view.container.querySelector<HTMLInputElement>(".input");
    const toggle = view.container.querySelector<HTMLButtonElement>(".password-input__toggle");
    if (!field || !toggle) throw new Error("no password input");

    fireEvent.input(field, { target: { value: "s3cret" } });
    toggle.focus();
    fireEvent.click(toggle);
    flush();

    expect(field.type).toBe("text");
    expect(field.value).toBe("s3cret");
    expect(value()).toBe("s3cret");
    expect(document.activeElement).toBe(toggle);

    flush(() => fireEvent.input(field, { target: { value: "s3cret!" } }));
    fireEvent.click(toggle);
    flush();
    expect(field.type).toBe("password");
    expect(field.value).toBe("s3cret!");
    expect(value()).toBe("s3cret!");
  });

  it("coordinates its generated id with a wrapping Field label", () => {
    const view = render(() => (
      <Field label="Space secret" hint="At least eight characters.">
        <PasswordInput showLabel="Show password" hideLabel="Hide password" />
      </Field>
    ));
    const field = view.container.querySelector<HTMLInputElement>(".password-input .input");
    const label = view.container.querySelector<HTMLLabelElement>(".field__label");
    const toggle = view.container.querySelector<HTMLButtonElement>(".password-input__toggle");
    const hint = view.container.querySelector<HTMLElement>(".field__hint");
    if (!field || !label || !toggle || !hint) throw new Error("no password field");
    expect(field.id).not.toBe("");
    expect(label.getAttribute("for")).toBe(field.id);
    expect(toggle.getAttribute("aria-controls")).toBe(field.id);
    expect(field.getAttribute("aria-describedby")).toBe(hint.id);
  });

  it("adopts a Field's explicit forId so the label, input, and toggle agree", () => {
    const view = render(() => (
      <Field forId="space-secret" label="Space secret">
        <PasswordInput showLabel="Show password" hideLabel="Hide password" />
      </Field>
    ));
    const field = view.container.querySelector<HTMLInputElement>(".password-input .input");
    const label = view.container.querySelector<HTMLLabelElement>(".field__label");
    const toggle = view.container.querySelector<HTMLButtonElement>(".password-input__toggle");
    if (!field || !label || !toggle) throw new Error("no password field");
    expect(field.id).toBe("space-secret");
    expect(label.getAttribute("for")).toBe("space-secret");
    expect(toggle.getAttribute("aria-controls")).toBe("space-secret");
  });
});
