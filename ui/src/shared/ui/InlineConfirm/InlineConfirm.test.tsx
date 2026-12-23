import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush, Show } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  closeShortcutLayer,
  forgetShortcutLayers,
  openShortcutLayer,
} from "@/shared/lib/interaction";
import InlineConfirm from "./InlineConfirm";

afterEach(() => {
  cleanup();
  forgetShortcutLayers();
});

function harness(
  options: {
    initiallyArmed?: boolean;
    confirm?: () => Promise<void>;
    ariaLabel?: string;
    detail?: string;
  } = {},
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
      detail={options.detail}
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
    const confirm = view.getByRole("button", { name: "Confirm remove" });
    expect(confirm).toBeTruthy();
    expect(confirm.querySelector(".icon")).toBeNull();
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

  it("describes both buttons with the hint and the impact detail", () => {
    const view = harness({ detail: "2 Tasks will be canceled.\n\nThis cannot be undone." });
    fireEvent.click(view.getByRole("button", { name: "Remove" }));
    flush();
    const detail = view.getByText(/2 Tasks will be canceled/);

    for (const name of ["Cancel", "Confirm remove"]) {
      const describedBy = view.getByRole("button", { name }).getAttribute("aria-describedby");
      expect(describedBy?.split(" ")).toHaveLength(2);
      const hint = document.getElementById(describedBy?.split(" ")[0] ?? "");
      const description = document.getElementById(describedBy?.split(" ")[1] ?? "");
      expect(hint?.textContent).toBe("This cannot be undone.");
      expect(description).toBe(detail);
    }
  });

  it("cancels from the top Escape layer without reaching the surface underneath", async () => {
    const underneath = vi.fn();
    const release = openShortcutLayer({ id: "settings", close: underneath });
    const view = harness();
    fireEvent.click(view.getByRole("button", { name: "Remove" }));
    flush();
    const outside = document.createElement("button");
    document.body.appendChild(outside);
    outside.focus();

    expect(closeShortcutLayer()).toBe(true);
    expect(view.onConfirm).not.toHaveBeenCalled();
    expect(underneath).not.toHaveBeenCalled();
    await waitFor(() => expect(view.getByRole("button", { name: "Remove" })).toBeTruthy());
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Remove" })),
    );

    expect(closeShortcutLayer()).toBe(true);
    expect(underneath).toHaveBeenCalledOnce();
    release();
    outside.remove();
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
    fireEvent.click(confirm);
    expect(closeShortcutLayer()).toBe(true);
    expect(view.getByRole("button", { name: "Confirm remove" })).toBeTruthy();

    const outside = document.createElement("button");
    document.body.appendChild(outside);
    outside.focus();
    release();
    await waitFor(() => expect(view.onConfirm).toHaveBeenCalledTimes(1));
    expect(document.activeElement).toBe(outside);
    outside.remove();
  });

  it("removes its Escape layer as soon as the confirmation disarms", () => {
    const underneath = vi.fn();
    const release = openShortcutLayer({ id: "settings", close: underneath });
    const view = harness();
    fireEvent.click(view.getByRole("button", { name: "Remove" }));
    flush();

    view.setArmed(false);
    flush();
    expect(closeShortcutLayer()).toBe(true);
    expect(underneath).toHaveBeenCalledOnce();
    release();
  });

  it("removes its Escape layer when the confirmation unmounts", () => {
    const underneath = vi.fn();
    const release = openShortcutLayer({ id: "settings", close: underneath });
    const view = harness();
    fireEvent.click(view.getByRole("button", { name: "Remove" }));
    flush();

    view.unmount();
    expect(closeShortcutLayer()).toBe(true);
    expect(underneath).toHaveBeenCalledOnce();
    release();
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

  it("uses an explicit fallback when the dialog trap focuses Close after the row disappears", async () => {
    let release!: () => void;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    const [armed, setArmed] = createSignal(false);
    const [shown, setShown] = createSignal(true);
    const view = render(() => (
      <div class="dialog">
        <button class="dialog__close" type="button">
          Close
        </button>
        <button id="stable-fallback" type="button">
          Invite member
        </button>
        <Show when={shown()}>
          <InlineConfirm
            armed={armed()}
            label="Remove"
            confirmLabel="Confirm remove"
            hint="This cannot be undone."
            fallback={() => document.getElementById("stable-fallback")}
            onArm={() => setArmed(true)}
            onCancel={() => setArmed(false)}
            onConfirm={async () => {
              await gate;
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
    view.getByRole("button", { name: "Close" }).focus();
    release();

    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Invite member" })),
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
