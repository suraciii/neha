import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  closeShortcutLayer,
  forgetShortcutLayers,
  shortcutLayerCount,
} from "@/shared/lib/interaction";
import ConfirmDialog from "./ConfirmDialog";

afterEach(() => {
  forgetShortcutLayers();
  cleanup();
  document.body.replaceChildren();
});

describe("ConfirmDialog", () => {
  it("is an alertdialog with Cancel on the left, Confirm on the right, and focus on Cancel", async () => {
    const onCancel = vi.fn();
    const onConfirm = vi.fn();
    render(() => (
      <ConfirmDialog
        title="Delete Bot"
        message="Delete this Bot and its history?"
        confirmLabel="Delete Bot"
        cancelLabel="Cancel"
        tone="danger"
        onCancel={onCancel}
        onConfirm={onConfirm}
      />
    ));
    const dialog = document.querySelector<HTMLElement>('[role="alertdialog"]');
    if (!dialog) throw new Error("no alertdialog");
    expect(dialog.getAttribute("aria-modal")).toBe("true");
    expect(dialog.textContent).toContain("Delete this Bot and its history?");
    expect(dialog.textContent).toContain("Delete Bot");

    const labels = [...dialog.querySelectorAll<HTMLButtonElement>(".dialog__foot button")].map(
      (button) => button.textContent,
    );
    expect(labels).toEqual(["Cancel", "Delete Bot"]);
    const confirm = dialog.querySelector<HTMLButtonElement>(".dialog__foot .btn--danger");
    expect(confirm?.textContent).toBe("Delete Bot");

    await waitFor(() =>
      expect(document.activeElement).toBe(dialog.querySelector(".dialog__foot .btn--quiet")),
    );
    const cancel = dialog.querySelector<HTMLButtonElement>(".dialog__foot .btn--quiet");
    if (!cancel) throw new Error("no cancel button");
    fireEvent.click(cancel);
    expect(onCancel).toHaveBeenCalledTimes(1);
    fireEvent.click(confirm as HTMLButtonElement);
    expect(onConfirm).toHaveBeenCalledTimes(1);
  });

  it("refuses every close path while busy", async () => {
    const [busy, setBusy] = createSignal(true);
    const onCancel = vi.fn();
    render(() => (
      <ConfirmDialog
        title="Delete Bot"
        confirmLabel="Delete Bot"
        cancelLabel="Cancel"
        busy={busy()}
        onCancel={onCancel}
        onConfirm={() => undefined}
      />
    ));
    const footButtons = () => [
      ...document.querySelectorAll<HTMLButtonElement>(".dialog__foot button"),
    ];
    expect(footButtons().every((button) => button.disabled)).toBe(true);
    expect(document.querySelector<HTMLButtonElement>(".dialog__close")?.disabled).toBe(true);

    const layers = shortcutLayerCount();
    closeShortcutLayer();
    expect(onCancel).not.toHaveBeenCalled();
    // The refusal put the dialog back on top for the next press.
    expect(shortcutLayerCount()).toBe(layers);

    setBusy(false);
    flush();
    expect(footButtons().every((button) => !button.disabled)).toBe(true);
    closeShortcutLayer();
    expect(onCancel).toHaveBeenCalledTimes(1);
  });

  it("shows the failure message as an alert inside the dialog", () => {
    render(() => (
      <ConfirmDialog
        title="Delete Bot"
        confirmLabel="Delete Bot"
        cancelLabel="Cancel"
        error="Could not delete the Bot. Try again."
        onCancel={() => undefined}
        onConfirm={() => undefined}
      />
    ));
    const alert = document.querySelector<HTMLElement>(".confirm-dialog__error");
    expect(alert?.getAttribute("role")).toBe("alert");
    expect(alert?.textContent).toContain("Could not delete the Bot. Try again.");
    expect(document.querySelector('[role="alertdialog"]')?.textContent).toContain(
      "Could not delete the Bot. Try again.",
    );
  });

  it("forwards a caller class and describedBy to the alertdialog", () => {
    render(() => (
      <ConfirmDialog
        title="Delete Bot"
        class="delete-bot-dialog"
        describedBy="delete-consequences"
        confirmLabel="Delete Bot"
        cancelLabel="Cancel"
        onCancel={() => undefined}
        onConfirm={() => undefined}
      >
        <ul id="delete-consequences">
          <li>Its Chats are removed.</li>
        </ul>
      </ConfirmDialog>
    ));
    const dialog = document.querySelector<HTMLElement>('[role="alertdialog"]');
    if (!dialog) throw new Error("no alertdialog");
    expect(dialog.classList.contains("delete-bot-dialog")).toBe(true);
    expect(dialog.getAttribute("aria-describedby")).toBe("delete-consequences");
    expect(dialog.textContent).toContain("Its Chats are removed.");
  });
});
