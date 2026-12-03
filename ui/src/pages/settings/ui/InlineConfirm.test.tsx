import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush, Show } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import InlineConfirm from "./InlineConfirm";

afterEach(cleanup);

function harness(
  options: { initiallyArmed?: boolean; confirm?: () => Promise<void>; ariaLabel?: string } = {},
) {
  const [armed, setArmed] = createSignal(options.initiallyArmed ?? false);
  const onConfirm = vi.fn(options.confirm ?? (async () => {}));
  const view = render(() => (
    <InlineConfirm
      armed={armed()}
      label="Remove"
      ariaLabel={options.ariaLabel}
      confirmLabel="Confirm remove"
      hint="This cannot be undone."
      onArm={() => setArmed(true)}
      onCancel={() => setArmed(false)}
      onConfirm={onConfirm}
    />
  ));
  return { ...view, armed, setArmed, onConfirm };
}

describe("InlineConfirm", () => {
  it("keeps the visible action in a row-specific accessible name", () => {
    const view = harness({ ariaLabel: "Remove Work" });
    const trigger = view.getByRole("button", { name: "Remove Work" });

    expect(trigger.textContent?.trim()).toBe("Remove");
    expect(trigger.getAttribute("aria-label")).toContain(trigger.textContent?.trim() ?? "");
  });

  it("arms without writing and focuses Cancel instead of Confirm", async () => {
    const view = harness();
    fireEvent.click(view.getByRole("button", { name: "Remove" }));

    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Cancel" })),
    );
    expect(view.onConfirm).not.toHaveBeenCalled();
    expect(view.getByRole("button", { name: "Confirm remove" })).toBeTruthy();
  });

  it("cancels without writing and returns focus to the trigger", async () => {
    const view = harness();
    const trigger = view.getByRole("button", { name: "Remove" });
    fireEvent.click(trigger);
    flush();
    fireEvent.click(view.getByRole("button", { name: "Cancel" }));

    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Remove" })),
    );
    expect(view.onConfirm).not.toHaveBeenCalled();
  });

  it("handles Escape locally without reaching the dialog", async () => {
    const view = harness();
    fireEvent.click(view.getByRole("button", { name: "Remove" }));
    flush();
    const parent = vi.fn();
    view.container.addEventListener("keydown", parent);
    fireEvent.keyDown(view.getByRole("button", { name: "Cancel" }), { key: "Escape" });

    expect(parent).not.toHaveBeenCalled();
    expect(view.onConfirm).not.toHaveBeenCalled();
    await waitFor(() => expect(view.getByRole("button", { name: "Remove" })).toBeTruthy());
  });

  it("confirms once and prevents a repeated submit while working", async () => {
    let release!: () => void;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    const view = harness({ confirm: async () => gate });
    fireEvent.click(view.getByRole("button", { name: "Remove" }));
    flush();
    const confirm = view.getByRole("button", { name: "Confirm remove" });
    fireEvent.click(confirm);
    fireEvent.click(confirm);

    expect(view.onConfirm).toHaveBeenCalledTimes(1);
    release();
    await waitFor(() => expect(view.onConfirm).toHaveBeenCalledTimes(1));
  });

  it("blocks Escape while working and does not reclaim focus moved elsewhere", async () => {
    let release!: () => void;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    const view = harness({ confirm: async () => gate });
    fireEvent.click(view.getByRole("button", { name: "Remove" }));
    flush();
    const confirm = view.getByRole("button", { name: "Confirm remove" });
    const parent = vi.fn();
    view.container.addEventListener("keydown", parent);
    fireEvent.click(confirm);
    fireEvent.keyDown(confirm, { key: "Escape" });
    expect(parent).not.toHaveBeenCalled();
    expect(view.getByRole("button", { name: "Confirm remove" })).toBeTruthy();

    const outside = document.createElement("button");
    document.body.appendChild(outside);
    outside.focus();
    release();
    await waitFor(() => expect(view.onConfirm).toHaveBeenCalledTimes(1));
    expect(document.activeElement).toBe(outside);
    outside.remove();
  });

  it("does not steal focus when a pane reopens already armed", () => {
    harness({ initiallyArmed: true });
    const outside = document.createElement("button");
    document.body.appendChild(outside);
    outside.focus();

    expect(document.activeElement).toBe(outside);
    outside.remove();
  });

  it("returns focus to its own dialog Close when the confirmed row disappears", async () => {
    const [armed, setArmed] = createSignal(false);
    const [shown, setShown] = createSignal(true);
    const view = render(() => (
      <div class="dialog">
        <button class="dialog__close" type="button">
          Close
        </button>
        <Show when={shown()}>
          <InlineConfirm
            armed={armed()}
            label="Remove"
            confirmLabel="Confirm remove"
            hint="This cannot be undone."
            onArm={() => setArmed(true)}
            onCancel={() => setArmed(false)}
            onConfirm={async () => {
              setShown(false);
              setArmed(false);
            }}
          />
        </Show>
      </div>
    ));
    fireEvent.click(view.getByRole("button", { name: "Remove" }));
    flush();
    fireEvent.click(view.getByRole("button", { name: "Confirm remove" }));

    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Close" })),
    );
  });

  it("skips a disconnected fallback and returns focus to the dialog Close", async () => {
    const [armed, setArmed] = createSignal(false);
    const [shown, setShown] = createSignal(true);
    const fallback = document.createElement("button");
    const view = render(() => (
      <div class="dialog">
        <button class="dialog__close" type="button">
          Close
        </button>
        <Show when={shown()}>
          <InlineConfirm
            armed={armed()}
            label="Remove"
            confirmLabel="Confirm remove"
            hint="This cannot be undone."
            fallback={fallback}
            onArm={() => setArmed(true)}
            onCancel={() => {
              setArmed(false);
              setShown(false);
              fallback.remove();
            }}
            onConfirm={async () => {}}
          />
        </Show>
      </div>
    ));
    fireEvent.click(view.getByRole("button", { name: "Remove" }));
    flush();
    fireEvent.click(view.getByRole("button", { name: "Cancel" }));

    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Close" })),
    );
  });
});
