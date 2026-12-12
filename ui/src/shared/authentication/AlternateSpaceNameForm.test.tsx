import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { HostAccount } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { browserLocation } from "@/shared/lib/navigation";
import AlternateSpaceNameForm from "./AlternateSpaceNameForm";

const account: HostAccount = {
  id: "a1",
  email: "ada@example.test",
  username: null,
  email_verified: true,
  display_name: "Ada",
  is_operator: false,
  space_quota: 1,
  status: "active",
  created_at: 0,
};

function answer(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  history.replaceState(null, "", "/");
});

describe("AlternateSpaceNameForm", () => {
  it("returns to the pending approval after the recovered acceptance", async () => {
    history.replaceState(null, "", "/login?join=1&device=ABCD-EFGH#space-secret");
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(answer({ url: "https://space.neha.test/__auth#handoff" }));
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    const view = render(() => <AlternateSpaceNameForm token="space-secret" account={account} />);

    flush(() =>
      fireEvent.input(view.getByLabelText("Name in this Space"), {
        target: { value: "Ada H" },
      }),
    );
    flush(() => fireEvent.submit(view.container.querySelector("form")!));

    await waitFor(() => expect(assign).toHaveBeenCalledWith("/device?code=ABCD-EFGH"));
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/space-invitations/accept",
      expect.objectContaining({
        body: JSON.stringify({ token: "space-secret", display_name: "Ada H" }),
      }),
    );
    expect(assign).not.toHaveBeenCalledWith("https://space.neha.test/__auth#handoff");
  });
});
