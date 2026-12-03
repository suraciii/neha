import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Account } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { createAccountSectionState } from "./sectionState";
import TerminalLoginSection from "./TerminalLoginSection";

const account: Account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" };

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("TerminalLoginSection", () => {
  it("shows the current Space command and keeps approval as two steps", async () => {
    const onApproveDevice = vi.fn(async () => true);
    const view = render(() => (
      <TerminalLoginSection
        state={createAccountSectionState()}
        account={account}
        busy={false}
        deviceCode="ABCD-2345"
        onDeviceCode={() => {}}
        onApproveDevice={onApproveDevice}
        onNote={() => {}}
      />
    ));

    expect(view.container.querySelector("pre")?.textContent).toBe(
      `neha login --server ${location.origin} --device-code`,
    );
    const form = view.container.querySelector("form");
    if (!form) throw new Error("no terminal sign-in form");
    fireEvent.submit(form);
    flush();
    expect(view.getByRole("button", { name: "Approve sign-in?" })).toBeTruthy();
    expect(onApproveDevice).not.toHaveBeenCalled();

    fireEvent.click(view.getByRole("button", { name: "Approve sign-in?" }));
    await waitFor(() => expect(onApproveDevice).toHaveBeenCalledWith("ABCD-2345"));
  });

  it("uses the neutral working label while approval is in flight", () => {
    const [busy, setBusy] = createSignal(false);
    const view = render(() => (
      <TerminalLoginSection
        state={createAccountSectionState()}
        account={account}
        busy={busy()}
        deviceCode="ABCD-2345"
        onDeviceCode={() => {}}
        onApproveDevice={async () => true}
        onNote={() => {}}
      />
    ));

    fireEvent.click(view.getByRole("button", { name: "Approve sign-in" }));
    flush(() => setBusy(true));
    const confirm = view.getByRole("button", { name: "Working…" });
    expect(confirm.hasAttribute("disabled")).toBe(true);
  });
});
