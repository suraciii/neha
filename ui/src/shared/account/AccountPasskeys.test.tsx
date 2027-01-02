import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createAccountSectionState } from "@/shared/account";
import { ApiError, api } from "@/shared/http";

import { setLocale } from "@/shared/i18n";
import { createPasskey, passkeySupported } from "@/shared/lib/browser";
import { closeShortcutLayer, shortcutFor } from "@/shared/lib/interaction";
import AccountPasskeys from "./AccountPasskeys";

vi.mock("@/shared/lib/browser", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/shared/lib/browser")>();
  return { ...actual, passkeySupported: vi.fn(() => true), createPasskey: vi.fn() };
});

const key = { id: "pk1", createdAt: 1_700_000_000_000 };
const unreadable = new ApiError(500, "internal", "read failed");

beforeEach(() => {
  setLocale("en-US");
  vi.mocked(createPasskey).mockReset().mockResolvedValue({ id: "credential" });
  vi.mocked(passkeySupported).mockReturnValue(true);
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

function renderPasskeys(onSessionExpired = vi.fn()) {
  return render(() => (
    <AccountPasskeys state={createAccountSectionState()} onSessionExpired={onSessionExpired} />
  ));
}

function passkeyRow(view: ReturnType<typeof render>, name: string): HTMLElement {
  const label = within(view.container).getByText(name, { exact: true });
  const row = label.closest<HTMLElement>(".row");
  if (!row) throw new Error(`no ${name} passkey row in the view`);
  return row;
}

function renameField(view: ReturnType<typeof render>): HTMLInputElement {
  const input = view.container.querySelector<HTMLInputElement>('[name="passkey_rename"]');
  if (!input) throw new Error("no passkey Rename field in the view");
  return input;
}

describe("AccountPasskeys reads", () => {
  it("keeps existing passkeys manageable when this browser cannot add one", async () => {
    vi.mocked(passkeySupported).mockReturnValue(false);
    vi.spyOn(api, "passkeys").mockResolvedValue([{ ...key, name: "Work laptop" }]);
    const view = renderPasskeys();

    await waitFor(() => expect(view.getByText("Work laptop")).toBeTruthy());
    // Creation needs the browser ceremony; removing and renaming do not.
    expect(view.queryByRole("button", { name: "Add a passkey" })).toBeNull();
    expect(view.getByRole("button", { name: "Rename Work laptop" })).toBeTruthy();
    expect(
      within(passkeyRow(view, "Work laptop")).getByRole("button", { name: "Remove" }),
    ).toBeTruthy();
  });

  it("offers Add a passkey with a leading plus icon", async () => {
    vi.spyOn(api, "passkeys").mockResolvedValue([]);
    const view = renderPasskeys();
    const add = view.getByRole("button", { name: "Add a passkey" });
    expect(add.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-plus");
    await waitFor(() => expect(view.getByText("No passkey yet.")).toBeTruthy());
  });

  it("distinguishes loading from a ready-empty answer", async () => {
    let answer: ((keys: (typeof key)[]) => void) | undefined;
    vi.spyOn(api, "passkeys").mockImplementationOnce(
      () => new Promise((resolve) => (answer = resolve)),
    );
    const view = renderPasskeys();
    expect(view.getByText("Loading…")).toBeTruthy();

    answer?.([]);
    await waitFor(() => expect(view.getByText("No passkey yet.")).toBeTruthy());
    expect(view.queryByText("Loading…")).toBeNull();
  });

  it("offers Retry after a failed first read instead of an empty list", async () => {
    vi.spyOn(api, "passkeys").mockRejectedValueOnce(unreadable).mockResolvedValueOnce([key]);
    const view = renderPasskeys();
    await waitFor(() => expect(view.getByText("The passkeys could not be read.")).toBeTruthy());
    expect(view.queryByText("No passkey yet.")).toBeNull();

    fireEvent.click(view.getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(view.getByText("Passkey")).toBeTruthy());
    expect(view.queryByText("The passkeys could not be read.")).toBeNull();
  });

  it("keeps the last rows when a post-write read fails and retries the same load", async () => {
    vi.spyOn(api, "passkeys")
      .mockResolvedValueOnce([key])
      .mockRejectedValueOnce(unreadable)
      .mockResolvedValueOnce([]);
    vi.spyOn(api, "removePasskey").mockResolvedValue(undefined);
    const view = renderPasskeys();
    await waitFor(() => expect(view.getByText("Passkey")).toBeTruthy());

    fireEvent.click(view.getByRole("button", { name: "Remove" }));
    flush();
    fireEvent.click(view.getByRole("button", { name: "Remove passkey?" }));
    await waitFor(() => expect(view.getByText("The passkeys could not be read.")).toBeTruthy());
    expect(view.getByText("Passkey")).toBeTruthy();

    fireEvent.click(view.getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(view.getByText("No passkey yet.")).toBeTruthy());
    expect(view.queryByText("Passkey")).toBeNull();
  });

  it("leaves the signed-in client when the Passkey read is unauthorized", async () => {
    vi.spyOn(api, "passkeys").mockRejectedValue(new ApiError(401, "unauthorized", "signed out"));
    const onSessionExpired = vi.fn();
    renderPasskeys(onSessionExpired);

    await waitFor(() => expect(onSessionExpired).toHaveBeenCalledTimes(1));
  });
});

describe("AccountPasskeys identity", () => {
  it("shows a supplied name and keeps the generic label for an unnamed passkey", async () => {
    vi.spyOn(api, "passkeys").mockResolvedValue([
      { ...key, id: "named", name: "Work laptop" },
      { ...key, id: "unnamed", name: null },
    ]);
    const view = renderPasskeys();

    await waitFor(() => expect(view.getByText("Work laptop")).toBeTruthy());
    expect(view.getByText("Passkey")).toBeTruthy();
    expect(view.queryByText("named")).toBeNull();
    expect(view.queryByText("unnamed")).toBeNull();
  });

  it("marks the current session and states how many active sessions removal ends", async () => {
    vi.spyOn(api, "passkeys").mockResolvedValue([
      { ...key, name: "This device", currentSession: true, sessionCount: 2 },
    ]);
    const view = renderPasskeys();

    await waitFor(() => expect(view.getByText("Current session")).toBeTruthy());
    expect(view.getByText("2 active sessions")).toBeTruthy();
    fireEvent.click(
      within(passkeyRow(view, "This device")).getByRole("button", { name: "Remove" }),
    );
    await waitFor(() => expect(view.getByText(/Active sessions that will end: 2\./)).toBeTruthy());
    expect(view.getByText(/this device signs out immediately/)).toBeTruthy();
  });

  it("uses the singular session count in the row and removal hint", async () => {
    vi.spyOn(api, "passkeys").mockResolvedValue([
      { ...key, name: "Security key", currentSession: false, sessionCount: 1 },
    ]);
    const view = renderPasskeys();

    await waitFor(() => expect(view.getByText("1 active session")).toBeTruthy());
    expect(view.queryByText("Current session")).toBeNull();
    fireEvent.click(
      within(passkeyRow(view, "Security key")).getByRole("button", { name: "Remove" }),
    );
    await waitFor(() =>
      expect(
        view.getByText("Active sessions that will end: 1. Your password still works."),
      ).toBeTruthy(),
    );
    expect(view.queryByText(/signs out immediately/)).toBeNull();
  });

  it("shows an explicit zero session count and uses it in the removal hint", async () => {
    vi.spyOn(api, "passkeys").mockResolvedValue([
      { ...key, name: "Dormant key", currentSession: false, sessionCount: 0 },
    ]);
    const view = renderPasskeys();

    await waitFor(() => expect(view.getByText("0 active sessions")).toBeTruthy());
    fireEvent.click(
      within(passkeyRow(view, "Dormant key")).getByRole("button", { name: "Remove" }),
    );
    await waitFor(() =>
      expect(
        view.getByText("Active sessions that will end: 0. Your password still works."),
      ).toBeTruthy(),
    );
  });

  it("uses the uncounted hint when only the session count is missing", async () => {
    vi.spyOn(api, "passkeys").mockResolvedValue([
      { ...key, name: "Legacy key", currentSession: false },
    ]);
    const view = renderPasskeys();

    await waitFor(() => expect(view.getByText("Legacy key")).toBeTruthy());
    expect(view.queryByText(/active session/)).toBeNull();
    fireEvent.click(within(passkeyRow(view, "Legacy key")).getByRole("button", { name: "Remove" }));
    await waitFor(() =>
      expect(
        view.getByText(
          "This ends the sessions that signed in with this passkey, which may include this device. Your password still works.",
        ),
      ).toBeTruthy(),
    );
  });

  it("falls back to the generic identity and uncounted hint for an older response", async () => {
    vi.spyOn(api, "passkeys").mockResolvedValue([
      { id: "opaque-credential-id", createdAt: key.createdAt },
    ]);
    const view = renderPasskeys();

    await waitFor(() => expect(view.getByText("Passkey")).toBeTruthy());
    expect(view.queryByText("opaque-credential-id")).toBeNull();
    expect(view.queryByText("Current session")).toBeNull();
    expect(view.queryByText(/active session/)).toBeNull();
    fireEvent.click(view.getByRole("button", { name: "Remove" }));
    await waitFor(() =>
      expect(
        view.getByText(
          "This ends the sessions that signed in with this passkey, which may include this device. Your password still works.",
        ),
      ).toBeTruthy(),
    );
  });

  it("renames in place with Enter and returns focus to the row action", async () => {
    vi.spyOn(api, "passkeys").mockResolvedValue([{ ...key, name: "Old name" }]);
    const renamePasskey = vi.spyOn(api, "renamePasskey").mockResolvedValue(undefined);
    const view = renderPasskeys();
    await waitFor(() => expect(view.getByText("Old name")).toBeTruthy());

    const trigger = within(passkeyRow(view, "Old name")).getByRole("button", {
      name: "Rename Old name",
    });
    fireEvent.click(trigger);
    flush();
    const input = renameField(view);
    await waitFor(() => expect(document.activeElement).toBe(input));
    fireEvent.input(input, { target: { value: "  New name  " } });
    flush();
    fireEvent.keyDown(input, { key: "Enter" });

    await waitFor(() => expect(renamePasskey).toHaveBeenCalledWith("pk1", "New name"));
    await waitFor(() => expect(view.getByText("New name")).toBeTruthy());
    expect(view.queryByText("Old name")).toBeNull();
    expect(view.getByText("Passkey renamed")).toBeTruthy();
    await waitFor(() =>
      expect(document.activeElement).toBe(
        within(passkeyRow(view, "New name")).getByRole("button", { name: "Rename New name" }),
      ),
    );
  });

  it("cancels Rename with Escape without writing and restores focus", async () => {
    vi.spyOn(api, "passkeys").mockResolvedValue([{ ...key, name: "Old name" }]);
    const renamePasskey = vi.spyOn(api, "renamePasskey").mockResolvedValue(undefined);
    const view = renderPasskeys();
    await waitFor(() => expect(view.getByText("Old name")).toBeTruthy());

    const trigger = within(passkeyRow(view, "Old name")).getByRole("button", {
      name: "Rename Old name",
    });
    fireEvent.click(trigger);
    flush();
    const input = renameField(view);
    fireEvent.input(input, { target: { value: "Discard me" } });
    flush();
    fireEvent.keyDown(input, { key: "Escape" });

    await waitFor(() => expect(view.queryByText("Discard me")).toBeNull());
    expect(renamePasskey).not.toHaveBeenCalled();
    expect(view.getByText("Old name")).toBeTruthy();
    await waitFor(() =>
      expect(document.activeElement).toBe(
        within(passkeyRow(view, "Old name")).getByRole("button", { name: "Rename Old name" }),
      ),
    );
  });

  it("waits for composition to end before Enter saves a Rename", async () => {
    vi.spyOn(api, "passkeys").mockResolvedValue([{ ...key, name: "Old name" }]);
    const renamePasskey = vi.spyOn(api, "renamePasskey").mockResolvedValue(undefined);
    const view = renderPasskeys();
    await waitFor(() => expect(view.getByText("Old name")).toBeTruthy());

    fireEvent.click(
      within(passkeyRow(view, "Old name")).getByRole("button", { name: "Rename Old name" }),
    );
    flush();
    const input = renameField(view);
    fireEvent.compositionStart(input);
    fireEvent.input(input, { target: { value: "日本語" } });
    flush();
    fireEvent.keyDown(input, { key: "Enter" });
    fireEvent.keyDown(input, { key: "Enter", isComposing: true });
    expect(renamePasskey).not.toHaveBeenCalled();
    expect(renameField(view).value).toBe("日本語");

    fireEvent.compositionEnd(input);
    fireEvent.keyDown(input, { key: "Enter", keyCode: 229 });
    expect(renamePasskey).not.toHaveBeenCalled();
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(renamePasskey).toHaveBeenCalledWith("pk1", "日本語"));
  });

  it("waits for composition to end before Escape cancels a Rename", async () => {
    vi.spyOn(api, "passkeys").mockResolvedValue([{ ...key, name: "Old name" }]);
    const renamePasskey = vi.spyOn(api, "renamePasskey").mockResolvedValue(undefined);
    const outerClose = vi.fn();
    const escapedToDocument = vi.fn();
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") escapedToDocument();
      const press = shortcutFor(event);
      if (press?.id !== "escape" || event.defaultPrevented) return;
      if (!closeShortcutLayer()) outerClose();
      event.preventDefault();
    };
    document.addEventListener("keydown", onKeyDown);
    try {
      const view = renderPasskeys();
      await waitFor(() => expect(view.getByText("Old name")).toBeTruthy());

      fireEvent.click(
        within(passkeyRow(view, "Old name")).getByRole("button", { name: "Rename Old name" }),
      );
      flush();
      const input = renameField(view);
      fireEvent.compositionStart(input);
      fireEvent.input(input, { target: { value: "下書き" } });
      flush();
      fireEvent.keyDown(input, { key: "Escape" });
      fireEvent.keyDown(input, { key: "Escape", isComposing: true });
      expect(renameField(view).value).toBe("下書き");
      expect(renamePasskey).not.toHaveBeenCalled();
      expect(escapedToDocument).not.toHaveBeenCalled();
      expect(outerClose).not.toHaveBeenCalled();

      fireEvent.compositionEnd(input);
      fireEvent.keyDown(input, { key: "Escape", keyCode: 229 });
      expect(renameField(view).value).toBe("下書き");
      expect(escapedToDocument).not.toHaveBeenCalled();
      expect(outerClose).not.toHaveBeenCalled();
      expect(fireEvent.keyDown(input, { key: "Escape" })).toBe(false);
      expect(escapedToDocument).not.toHaveBeenCalled();
      expect(outerClose).not.toHaveBeenCalled();
      await waitFor(() => expect(view.queryByText("下書き")).toBeNull());
      expect(view.getByText("Old name")).toBeTruthy();
    } finally {
      document.removeEventListener("keydown", onKeyDown);
    }
  });

  it("keeps the Rename draft and focus after a refused write", async () => {
    vi.spyOn(api, "passkeys").mockResolvedValue([{ ...key, name: "Old name" }]);
    vi.spyOn(api, "renamePasskey").mockRejectedValue(new ApiError(500, "internal", "write failed"));
    const view = renderPasskeys();
    await waitFor(() => expect(view.getByText("Old name")).toBeTruthy());

    fireEvent.click(
      within(passkeyRow(view, "Old name")).getByRole("button", { name: "Rename Old name" }),
    );
    flush();
    const input = renameField(view);
    fireEvent.input(input, { target: { value: "Draft" } });
    flush();
    fireEvent.keyDown(input, { key: "Enter" });

    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toBe("The passkey could not be renamed."),
    );
    expect(renameField(view).value).toBe("Draft");
    expect(view.getByText("Old name")).toBeTruthy();
    await waitFor(() => expect(document.activeElement).toBe(renameField(view)));
  });

  it("clears a name with an empty Rename and falls back to the generic label", async () => {
    vi.spyOn(api, "passkeys").mockResolvedValue([{ ...key, name: "Old name" }]);
    const renamePasskey = vi.spyOn(api, "renamePasskey").mockResolvedValue(undefined);
    const view = renderPasskeys();
    await waitFor(() => expect(view.getByText("Old name")).toBeTruthy());

    fireEvent.click(
      within(passkeyRow(view, "Old name")).getByRole("button", { name: "Rename Old name" }),
    );
    flush();
    const input = renameField(view);
    fireEvent.input(input, { target: { value: "   " } });
    flush();
    fireEvent.keyDown(input, { key: "Enter" });

    await waitFor(() => expect(renamePasskey).toHaveBeenCalledWith("pk1", ""));
    await waitFor(() => expect(view.getByText("Passkey")).toBeTruthy());
    expect(view.queryByText("Old name")).toBeNull();
  });

  it.each([
    ["a name", "  Work laptop  ", "Work laptop"],
    ["no name", "   ", undefined],
    ["64 Unicode scalars", "🙂".repeat(64), "🙂".repeat(64)],
  ])("registers a passkey with %s", async (_label, draft, name) => {
    const registered = { ...key, id: "new", name: name ?? null };
    vi.spyOn(api, "passkeys").mockResolvedValueOnce([]).mockResolvedValueOnce([registered]);
    vi.spyOn(api, "passkeyRegisterStart").mockResolvedValue({
      challenge: "challenge",
      options: {},
    });
    const finish = vi.spyOn(api, "passkeyRegisterFinish").mockResolvedValue(registered);
    const view = renderPasskeys();
    await waitFor(() => expect(view.getByText("No passkey yet.")).toBeTruthy());

    const input = view.container.querySelector<HTMLInputElement>('[name="passkey_name"]');
    if (!input) throw new Error("no passkey name field in the view");
    fireEvent.input(input, { target: { value: draft } });
    flush();
    fireEvent.click(view.getByRole("button", { name: "Add a passkey" }));

    await waitFor(() =>
      expect(finish).toHaveBeenCalledWith("challenge", { id: "credential" }, name),
    );
    await waitFor(() => expect(input.value).toBe(""));
    expect(view.getByText(name ?? "Passkey")).toBeTruthy();
  });

  it.each([
    ["65 characters", "a".repeat(65)],
    ["65 Unicode scalars", "🙂".repeat(65)],
    ["a control character", "Work\u0007Laptop"],
    ["a bidirectional control", "Work\u202ELaptop"],
  ])("rejects %s before starting registration", async (_label, draft) => {
    vi.spyOn(api, "passkeys").mockResolvedValue([]);
    const start = vi.spyOn(api, "passkeyRegisterStart");
    const finish = vi.spyOn(api, "passkeyRegisterFinish");
    const view = renderPasskeys();
    await waitFor(() => expect(view.getByText("No passkey yet.")).toBeTruthy());

    const input = view.container.querySelector<HTMLInputElement>('[name="passkey_name"]');
    if (!input) throw new Error("no passkey name field in the view");
    fireEvent.input(input, { target: { value: draft } });
    flush();
    fireEvent.click(view.getByRole("button", { name: "Add a passkey" }));

    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toBe(
        "Use 64 characters or fewer, without control characters or bidirectional controls.",
      ),
    );
    expect(start).not.toHaveBeenCalled();
    expect(finish).not.toHaveBeenCalled();
    expect(createPasskey).not.toHaveBeenCalled();
  });
});
