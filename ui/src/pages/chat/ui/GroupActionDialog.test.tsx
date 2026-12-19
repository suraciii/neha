import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";
import { forgetShortcutLayers } from "@/shared/lib/interaction";
import GroupActionDialog from "./GroupActionDialog";

afterEach(() => {
  forgetShortcutLayers();
  cleanup();
  document.body.replaceChildren();
});

describe("GroupActionDialog", () => {
  it("announces the action as an alertdialog and keeps a refusal open", async () => {
    let refuse: (message: string) => void = () => {};
    const onConfirm = vi.fn(
      () =>
        new Promise<string | null>((resolve) => {
          refuse = resolve;
        }),
    );
    const onClose = vi.fn();
    render(() => (
      <GroupActionDialog
        action="delete"
        groupName="Launch"
        onConfirm={onConfirm}
        onClose={onClose}
      />
    ));
    const dialog = document.querySelector<HTMLElement>(".group-action");
    if (!dialog) throw new Error("no group action dialog");
    expect(dialog.getAttribute("role")).toBe("alertdialog");
    const description = dialog.querySelector<HTMLElement>(".group-action__text");
    if (!description) throw new Error("no group action description");
    expect(dialog.getAttribute("aria-describedby")).toBe(description.id);
    expect(dialog.querySelector(".dialog__title")?.textContent).toBe("Delete Launch?");
    expect(description.textContent).toContain("This ends the Group for everyone.");
    await waitFor(() => expect(document.activeElement).toBe(dialog.querySelector(".btn--quiet")));

    const confirm = dialog.querySelector<HTMLButtonElement>(".btn--danger");
    if (!confirm) throw new Error("no confirm button");
    fireEvent.click(confirm);
    await waitFor(() => expect(dialog.querySelector(".btn--danger")?.textContent).toBe("Working…"));
    refuse("The Group could not be deleted.");
    await waitFor(() =>
      expect(dialog.querySelector('[role="alert"]')?.textContent).toContain(
        "The Group could not be deleted.",
      ),
    );
    expect(onConfirm).toHaveBeenCalledTimes(1);
    expect(onClose).not.toHaveBeenCalled();
  });
});
