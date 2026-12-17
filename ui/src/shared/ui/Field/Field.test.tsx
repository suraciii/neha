// The textarea is a controlled field: its DOM value follows the bound signal
// even after the User has typed into it, which an uncontrolled child text would
// ignore once the value was dirty.
import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";

import { Field, Input, Select, Textarea } from "./Field";

afterEach(cleanup);

describe("the textarea field", () => {
  it("replaces typed text when the bound value changes", () => {
    const [value, setValue] = createSignal("first");
    const view = render(() => (
      <Textarea
        ariaLabel="Instructions"
        value={value()}
        onInput={(event) => setValue(event.currentTarget.value)}
      />
    ));
    const area = view.container.querySelector("textarea");
    if (!area) throw new Error("no textarea");
    expect(area.value).toBe("first");

    flush(() => fireEvent.input(area, { target: { value: "typed by hand" } }));
    expect(value()).toBe("typed by hand");
    expect(area.value).toBe("typed by hand");

    // The signal is the authority: a later value replaces the dirty DOM text
    // instead of leaving what the User typed as the field's only content.
    flush(() => setValue("from the signal"));
    expect(area.value).toBe("from the signal");
  });

  it("renders an absent value as empty text with no child text", () => {
    const view = render(() => <Textarea ariaLabel="Notes" />);
    const area = view.container.querySelector("textarea");
    if (!area) throw new Error("no textarea");
    expect(area.value).toBe("");
    expect(area.childNodes).toHaveLength(0);
  });
});

describe("the field family", () => {
  it("generates an id and associates the label when none is passed", () => {
    const view = render(() => (
      <Field label="Display name">
        <Input />
      </Field>
    ));
    const input = view.container.querySelector<HTMLInputElement>("input");
    const label = view.container.querySelector<HTMLLabelElement>(".field__label");
    if (!input || !label) throw new Error("no field control or label");
    expect(input.id).not.toBe("");
    expect(label.tagName).toBe("LABEL");
    expect(label.getAttribute("for")).toBe(input.id);

    // A caller-chosen forId still wins and the control adopts it.
    const explicit = render(() => (
      <Field label="Email" forId="invite-email">
        <Input type="email" />
      </Field>
    ));
    const email = explicit.container.querySelector<HTMLInputElement>("input");
    if (!email) throw new Error("no email input");
    expect(email.id).toBe("invite-email");
    expect(explicit.container.querySelector('label[for="invite-email"]')?.textContent).toBe(
      "Email",
    );
  });

  it("links the hint above the error and marks the control invalid", () => {
    const view = render(() => (
      <Field label="Name" hint="Use your own name." error="Enter a name.">
        <Input required ariaDescribedBy="external-note" />
      </Field>
    ));
    const input = view.container.querySelector<HTMLInputElement>("input");
    const hint = view.container.querySelector<HTMLElement>(".field__hint");
    const error = view.container.querySelector<HTMLElement>(".field__error");
    if (!input || !hint || !error) throw new Error("no field message");
    expect(hint.id).not.toBe("");
    expect(error.id).not.toBe("");
    // The DOM reads label, control, hint, error; the description follows it.
    const children = Array.from(view.container.querySelector(".field")?.children ?? []);
    expect(children.indexOf(hint)).toBeLessThan(children.indexOf(error));
    expect(input.getAttribute("aria-describedby")).toBe(`${hint.id} ${error.id} external-note`);
    expect(input.getAttribute("aria-invalid")).toBe("true");
    expect(input.getAttribute("aria-required")).toBe("true");
    expect(input.required).toBe(true);
    expect(error.getAttribute("role")).toBe("alert");
  });

  it("keeps explicit hint and error ids, deduplicates them, and honors ariaInvalid", () => {
    const view = render(() => (
      <Field
        label="Alias"
        hint="Only this browser shows it."
        hintId="alias-hint"
        error="Could not save."
        errorId="alias-error"
      >
        <Input ariaInvalid={true} ariaDescribedBy="alias-hint alias-error extra" />
      </Field>
    ));
    const input = view.container.querySelector<HTMLInputElement>("input");
    if (!input) throw new Error("no input");
    expect(input.getAttribute("aria-describedby")).toBe("alias-hint alias-error extra");
    expect(input.getAttribute("aria-invalid")).toBe("true");
  });

  it("passes disabled and readonly through and reads the Select inline and required states", () => {
    const view = render(() => (
      <div>
        <Input ariaLabel="Locked" disabled />
        <Textarea ariaLabel="Read only" readonly />
        <Select ariaLabel="Filter" inline required>
          <option value="all">All</option>
        </Select>
      </div>
    ));
    const locked = view.container.querySelector<HTMLInputElement>('input[aria-label="Locked"]');
    const readOnly = view.container.querySelector<HTMLTextAreaElement>(
      'textarea[aria-label="Read only"]',
    );
    const select = view.container.querySelector<HTMLSelectElement>('select[aria-label="Filter"]');
    if (!locked || !readOnly || !select) throw new Error("no controls");
    expect(locked.disabled).toBe(true);
    expect(readOnly.readOnly).toBe(true);
    expect(select.className).toContain("select--inline");
    expect(select.required).toBe(true);
    expect(select.getAttribute("aria-required")).toBe("true");
    expect(select.id).not.toBe("");
  });

  it("lets a standalone Input generate its own id without field messages", () => {
    const view = render(() => <Input ariaLabel="Standalone" />);
    const input = view.container.querySelector<HTMLInputElement>("input");
    if (!input) throw new Error("no input");
    expect(input.id).not.toBe("");
    expect(input.hasAttribute("aria-describedby")).toBe(false);
    expect(input.hasAttribute("aria-invalid")).toBe(false);
  });
});
