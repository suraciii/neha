import { cleanup, render, waitFor } from "@solidjs/testing-library";
import { createSignal } from "solid-js";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { User } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import AccountAuthenticator from "./AccountAuthenticator";

beforeEach(() => setLocale("en-US"));
afterEach(cleanup);

describe("AccountAuthenticator", () => {
  it("keeps its heading and shows loading until the directory resolves", async () => {
    const [users, setUsers] = createSignal<User[]>([]);
    const view = render(() => (
      <AccountAuthenticator
        userId="u1"
        users={users()}
        busy={false}
        error={null}
        onStart={async () => null}
        onConfirm={async () => true}
        onRemove={async () => true}
      />
    ));

    expect(view.getByText("Authenticator")).toBeTruthy();
    expect(view.getByText("Loading…")).toBeTruthy();
    expect(view.queryByRole("button", { name: "Add an Authenticator" })).toBeNull();

    setUsers([{ id: "u1", display_name: "Ada", role: "owner", authenticator: true }]);
    await waitFor(() => expect(view.getByRole("button", { name: "Remove" })).toBeTruthy());
    expect(view.queryByText("Loading…")).toBeNull();
  });
});
