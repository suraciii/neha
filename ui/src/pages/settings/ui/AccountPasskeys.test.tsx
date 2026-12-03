import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError, api } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import AccountPasskeys from "./AccountPasskeys";
import { createAccountSectionState } from "./settings/sectionState";

const key = { id: "pk1", createdAt: 1_700_000_000_000 };
const unreadable = new ApiError(500, "internal", "read failed");

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

function renderPasskeys(onSessionExpired = vi.fn()) {
  return render(() => (
    <AccountPasskeys state={createAccountSectionState()} onSessionExpired={onSessionExpired} />
  ));
}

describe("AccountPasskeys reads", () => {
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
