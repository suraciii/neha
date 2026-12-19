import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Bot } from "@/shared/api";
import { forgetShortcutLayers } from "@/shared/lib/interaction";
import { botUsageOf } from "@/test/fakeSpace";
import DeleteBotDialog from "./DeleteBotDialog";

const bot: Bot = {
  id: "b1",
  owner: "u1",
  name: "Scout",
  computer: "p1",
  chat: "h1",
  created: "2026-01-01T00:00:00.000Z",
  access: { kind: "owner_only" },
  manage_bots: false,
  full_access: false,
  grants: [],
  read_grants: [],
  computer_access: {},
  thinking: null,
  model: null,
  response_mode: "mentions",
  usage: botUsageOf(),
  skills: [],
  mcps: [],
};

afterEach(() => {
  forgetShortcutLayers();
  cleanup();
  document.body.replaceChildren();
});

describe("DeleteBotDialog", () => {
  it("announces the consequences as an alertdialog and keeps a refusal beside the controls", async () => {
    let refuse: (message: string) => void = () => {};
    const onConfirm = vi.fn(
      () =>
        new Promise<string | null>((resolve) => {
          refuse = resolve;
        }),
    );
    const onClose = vi.fn();
    render(() => (
      <DeleteBotDialog
        bot={bot}
        status="idle"
        computerName={null}
        nextPrimary={null}
        onConfirm={onConfirm}
        onClose={onClose}
      />
    ));
    const dialog = document.querySelector<HTMLElement>(".delete-bot-dialog");
    if (!dialog) throw new Error("no delete Bot dialog");
    expect(dialog.getAttribute("role")).toBe("alertdialog");
    const consequences = dialog
      .querySelector<HTMLElement>("[data-delete-consequence]")
      ?.closest("ul");
    if (!consequences) throw new Error("no consequences list");
    expect(dialog.getAttribute("aria-describedby")).toBe(consequences.id);
    expect(consequences.textContent).toContain(
      "Its private Chats, Pages, memory, and Automations are removed.",
    );
    await waitFor(() => expect(document.activeElement).toBe(dialog.querySelector(".btn--quiet")));

    const confirm = dialog.querySelector<HTMLButtonElement>(".btn--danger");
    if (!confirm) throw new Error("no confirm button");
    fireEvent.click(confirm);
    await waitFor(() =>
      expect(dialog.querySelector(".btn--danger")?.textContent).toBe("Deleting…"),
    );
    refuse("The Space refused the deletion.");
    await waitFor(() =>
      expect(dialog.querySelector('[role="alert"]')?.textContent).toContain(
        "The Space refused the deletion.",
      ),
    );
    expect(onConfirm).toHaveBeenCalledTimes(1);
    expect(onClose).not.toHaveBeenCalled();
  });
});
