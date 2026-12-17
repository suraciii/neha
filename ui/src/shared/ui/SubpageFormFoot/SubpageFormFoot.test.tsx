import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import SubpageFormFoot from "./SubpageFormFoot";

afterEach(cleanup);

describe("SubpageFormFoot", () => {
  it("puts Cancel on the left and the confirm action on the right", () => {
    const onCancel = vi.fn();
    const onConfirm = vi.fn();
    const view = render(() => (
      <SubpageFormFoot
        cancelLabel="Cancel"
        confirmLabel="Save"
        onCancel={onCancel}
        onConfirm={onConfirm}
      />
    ));
    const labels = [...view.container.querySelectorAll(".subpage-form-foot button")].map(
      (button) => button.textContent,
    );
    expect(labels).toEqual(["Cancel", "Save"]);
    const [cancel, confirm] = view.container.querySelectorAll<HTMLButtonElement>(
      ".subpage-form-foot button",
    );
    fireEvent.click(cancel as HTMLButtonElement);
    expect(onCancel).toHaveBeenCalledTimes(1);
    fireEvent.click(confirm as HTMLButtonElement);
    expect(onConfirm).toHaveBeenCalledTimes(1);
  });

  it("disables the actions while busy or disabled and shows the error", () => {
    const [busy, setBusy] = createSignal(true);
    const onConfirm = vi.fn();
    const view = render(() => (
      <SubpageFormFoot
        cancelLabel="Cancel"
        confirmLabel="Save"
        busy={busy()}
        error="Could not save the connection"
        onCancel={() => undefined}
        onConfirm={onConfirm}
      />
    ));
    const footer = view.container.querySelector(".subpage-form-foot");
    const buttons = () => [...view.container.querySelectorAll<HTMLButtonElement>("button")];
    expect(footer?.getAttribute("aria-busy")).toBe("true");
    expect(buttons().every((button) => button.disabled)).toBe(true);
    expect(buttons()[1]?.getAttribute("aria-busy")).toBe("true");
    fireEvent.click(buttons()[1] as HTMLButtonElement);
    expect(onConfirm).not.toHaveBeenCalled();
    const alert = view.container.querySelector(".subpage-form-foot__error");
    expect(alert?.getAttribute("role")).toBe("alert");
    expect(alert?.textContent).toContain("Could not save the connection");

    setBusy(false);
    flush();
    expect(footer?.getAttribute("aria-busy")).toBeNull();
    expect(buttons().every((button) => !button.disabled)).toBe(true);
    fireEvent.click(buttons()[1] as HTMLButtonElement);
    expect(onConfirm).toHaveBeenCalledTimes(1);

    const disabled = render(() => (
      <SubpageFormFoot
        cancelLabel="Cancel"
        confirmLabel="Save"
        disabled
        onCancel={() => undefined}
        onConfirm={() => undefined}
      />
    ));
    expect(
      [...disabled.container.querySelectorAll<HTMLButtonElement>("button")].every(
        (button) => button.disabled,
      ),
    ).toBe(true);
  });

  it("lets the caller replace the end group with custom actions", () => {
    const onCustom = vi.fn();
    const view = render(() => (
      <SubpageFormFoot cancelLabel="Back" onCancel={() => undefined}>
        <button type="button" onClick={onCustom}>
          Connect
        </button>
      </SubpageFormFoot>
    ));
    const labels = [...view.container.querySelectorAll("button")].map(
      (button) => button.textContent,
    );
    expect(labels).toEqual(["Back", "Connect"]);
    fireEvent.click(view.getByRole("button", { name: "Connect" }));
    expect(onCustom).toHaveBeenCalledTimes(1);
  });

  it("can disable only the confirm action and hide the left action", () => {
    const onConfirm = vi.fn();
    const view = render(() => (
      <SubpageFormFoot
        showCancel={false}
        cancelLabel="Cancel"
        confirmLabel="Save"
        confirmDisabled
        onCancel={() => undefined}
        onConfirm={onConfirm}
      />
    ));
    expect(view.queryByRole("button", { name: "Cancel" })).toBeNull();
    const save = view.getByRole<HTMLButtonElement>("button", { name: "Save" });
    expect(save.disabled).toBe(true);
    fireEvent.click(save);
    expect(onConfirm).not.toHaveBeenCalled();
  });
});
