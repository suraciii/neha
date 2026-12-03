import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Account, User } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import MembersSection from "./MembersSection";
import { createMembersSectionState } from "./sectionState";

const account: Account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" };
const user: User = { id: "u2", display_name: "Grace", role: "member", authenticator: false };

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

function renderSection(overrides: Partial<Parameters<typeof MembersSection>[0]> = {}) {
  return render(() => (
    <MembersSection
      shown
      state={createMembersSectionState()}
      account={account}
      users={[]}
      status="ready"
      canManage
      busy={false}
      onRefresh={async () => {}}
      onSetRole={async () => true}
      onTransfer={async () => true}
      onAuthenticatorReset={async () => true}
      onNote={() => {}}
      {...overrides}
    />
  ));
}

describe("MembersSection read states", () => {
  it("distinguishes loading from ready-empty", () => {
    const loading = renderSection({ status: "loading" });
    expect(loading.getByText("Loading…")).toBeTruthy();
    expect(loading.queryByText("No members yet.")).toBeNull();
    cleanup();

    const ready = renderSection({ status: "ready" });
    expect(ready.getByText("No members yet.")).toBeTruthy();
    expect(ready.queryByText("Loading…")).toBeNull();
  });

  it("keeps known members on a failed read and offers Retry", async () => {
    const onRefresh = vi.fn(async () => {});
    const view = renderSection({ users: [user], status: "error", onRefresh });

    expect(view.getByText("Grace")).toBeTruthy();
    expect(view.getByText("This could not be read.")).toBeTruthy();
    fireEvent.click(view.getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(onRefresh).toHaveBeenCalledOnce());
  });
});
