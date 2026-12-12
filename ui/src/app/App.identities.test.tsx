// What the Account page does when a Provider link comes back to it: the
// SingleOrigin entry keeps the callback's value, opens Settings → Account, and
// finishes the link there, which the cross-site callback cannot do.
import { waitFor, within } from "@solidjs/testing-library";
import { describe, expect, it, vi } from "vitest";
import { ApiError, api, type ExternalProviderView } from "@/shared/api";
import { panelText, renderApp, useView, type View } from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

const google: ExternalProviderView = { id: "google", kind: "google", display_name: "Google" };
const LINK_TOKEN = "a".repeat(43);
const TAKEN =
  "This external account is already linked to another Account. Sign in with that Account, or unlink it there first.";
const EXPIRED = "The link expired. Start again.";

// The External sign-in block inside the Account pane.
function externalBlock(view: View): HTMLElement {
  const heading = Array.from(view.baseElement.querySelectorAll<HTMLElement>("h3")).find(
    (known) => known.textContent === "External sign-in",
  );
  const block = heading?.closest<HTMLElement>(".panel__form");
  if (!block) throw new Error("no External sign-in block in the view");
  return block;
}

// The Account pane reads passkeys and the Host identity when it opens; neither
// is what these tests are about.
function quietAccountReads(): void {
  vi.spyOn(api, "passkeys").mockResolvedValue([]);
  vi.spyOn(api, "hostMe").mockRejectedValue(new Error("no host identity"));
}

// Opens the client at one entry and waits for the Account pane it opens.
async function landOnAccount(entry: string): Promise<View> {
  history.replaceState(null, "", entry);
  const view = renderApp({ deployment: { external_providers: [google] } });
  await waitFor(() => expect(panelText(view, "Account")).toContain("External sign-in"));
  return view;
}

describe("Provider links that return to Account", () => {
  useView();

  it("keeps the callback value through the SingleOrigin entry and finishes the link", async () => {
    const identities = vi.spyOn(api, "identities").mockResolvedValue({ identities: [] });
    quietAccountReads();
    const complete = vi
      .spyOn(api, "completeIdentityLink")
      .mockResolvedValue({ provider_id: "google" });

    const view = await landOnAccount(`/account?oauth_pending=${LINK_TOKEN}&keep=1`);

    await waitFor(() => expect(complete).toHaveBeenCalledWith(LINK_TOKEN));
    const status = await within(externalBlock(view)).findByText("Linked Google.");
    expect(status.getAttribute("role")).toBe("status");
    // The pane reads the Account's links again, so the new one is on screen.
    await waitFor(() => expect(identities).toHaveBeenCalledOnce());
    // The entry kept the rest of the address and the pane cleared what it spent.
    expect(window.location.search).toBe("?keep=1");
  });

  it("names the other Account when the identity is already linked", async () => {
    vi.spyOn(api, "identities").mockResolvedValue({ identities: [] });
    quietAccountReads();
    vi.spyOn(api, "completeIdentityLink").mockRejectedValue(
      new ApiError(409, "identity_taken", "that external account is already linked"),
    );

    const view = await landOnAccount(`/account?oauth_pending=${LINK_TOKEN}`);

    await waitFor(() =>
      expect(within(externalBlock(view)).getByRole("alert").textContent).toBe(TAKEN),
    );
    expect(window.location.search).toBe("");
  });

  it("says a spent link has to start over", async () => {
    vi.spyOn(api, "identities").mockResolvedValue({ identities: [] });
    quietAccountReads();
    vi.spyOn(api, "completeIdentityLink").mockRejectedValue(
      new ApiError(403, "external_sign_in_refused", "the link expired; start again"),
    );

    const view = await landOnAccount(`/account?oauth_pending=${LINK_TOKEN}`);

    await waitFor(() =>
      expect(within(externalBlock(view)).getByRole("alert").textContent).toBe(EXPIRED),
    );
    expect(window.location.search).toBe("");
  });

  it("shows a link failure the callback redirected to Account", async () => {
    vi.spyOn(api, "identities").mockResolvedValue({ identities: [] });
    quietAccountReads();
    const complete = vi.spyOn(api, "completeIdentityLink");

    const view = await landOnAccount("/account?oauth_error=taken");

    await waitFor(() =>
      expect(within(externalBlock(view)).getByRole("alert").textContent).toBe(TAKEN),
    );
    expect(complete).not.toHaveBeenCalled();
    expect(window.location.search).toBe("");
  });
});
