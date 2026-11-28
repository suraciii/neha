// What the Settings surface says about the Vault: the entries the signed-in
// User holds, and the one way to take one away. A value is never shown.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";

import { space } from "./test/fakeSpace";
import { button, element, panelText, renderApp, useView, type View } from "./test/view";
import type { VaultEntry } from "./types";

vi.mock("./lib/ws", async (importOriginal) => ({
  ...(await importOriginal<typeof import("./lib/ws")>()),
  Commands: (await import("./test/fakeSpace")).FakeCommands,
}));

useView();

const siteKey: VaultEntry = {
  entry: "e1",
  kind: "secret",
  name: "site-api-key",
  label: "Site API key",
  hint: "Sign in to the site.",
  bots: "all",
  owner: "u1",
};

// Opens the Settings surface on the Vault section.
async function openVault(): Promise<View> {
  const view = renderApp();
  await waitFor(() => expect(element(view, ".rail__item:nth-of-type(4)")).toBeTruthy());
  flush(() => fireEvent.click(element(view, ".rail__item:nth-of-type(4)")));
  // The sidebar lists every section the Settings surface opens.
  await waitFor(() => expect(button(view, "Vault")).toBeTruthy());
  flush(() => fireEvent.click(button(view, "Vault")));
  await waitFor(() => expect(panelText(view, "Vault")).toBeTruthy());
  return view;
}

describe("App Vault settings", () => {
  it("lists the User's entries and who may use each", async () => {
    space.vaultEntries = [
      siteKey,
      { ...siteKey, entry: "e2", label: "Deploy key", bots: { chosen: ["b1"] } },
    ];
    const view = await openVault();

    const rows = view.container.querySelectorAll(".rows .row");
    expect(rows).toHaveLength(2);
    // The row names the entry in the User's words, then how it is used.
    expect(rows[0]?.querySelector(".row__name")?.textContent).toBe("Site API key");
    expect(rows[0]?.textContent).toContain("Secret");
    expect(rows[0]?.textContent).toContain("Sign in to the site.");
    expect(rows[0]?.textContent).toContain("Bots: all");
    // A chosen Bot is named; the entry's own name is machine data and stays off.
    expect(rows[1]?.textContent).toContain("Bots: Scout");
    expect(rows[1]?.textContent).not.toContain("Deploy key ·");
    // The section reads no value: it has no field to type or show one in.
    expect(element(view, ".panel__body").querySelector("input")).toBeNull();
    expect(element(view, ".panel__note").textContent).toBe("A Vault entry's value is never shown.");
  });

  it("says where a first entry comes from", async () => {
    const view = await openVault();

    expect(panelText(view, "Vault")).toContain("No Vault entries");
    expect(panelText(view, "Vault")).toContain(
      "A Bot asks you for a credential in a Chat, and the entry appears here.",
    );
    expect(element(view, ".panel__head .badge").textContent).toBe("0");
  });

  it("removes an entry after a second press", async () => {
    space.vaultEntries = [siteKey];
    const view = await openVault();

    // The first press only arms the removal. The page reads the Vault as the
    // surface opens, and its controls wait for that read.
    await waitFor(() => expect(button(view, "Remove").disabled).toBe(false));
    flush(() => fireEvent.click(button(view, "Remove")));
    expect(space.vaultRemoves).toEqual([]);
    await waitFor(() => expect(button(view, "Press again to remove")).toBeTruthy());
    expect(button(view, "Press again to remove").className).toContain("btn--danger");

    flush(() => fireEvent.click(button(view, "Press again to remove")));
    await waitFor(() => expect(space.vaultRemoves).toEqual(["e1"]));
    await waitFor(() => expect(view.container.querySelectorAll(".rows .row")).toHaveLength(0));
    expect(panelText(view, "Vault")).toContain("No Vault entries");
    await waitFor(() => expect(element(view, ".page__note").textContent).toBe("Entry removed"));
    expect(element(view, ".panel__head .badge").textContent).toBe("0");
  });

  it("shows every User their own Vault", async () => {
    // A Member reads the Vault too: it holds the caller's entries, so no Admin
    // stands between a User and an entry a Bot asked them for.
    space.account.is_admin = false;
    space.account.role = "member";
    space.users = [{ id: "u1", display_name: "Ada", role: "member" }];
    space.vaultEntries = [siteKey];

    const view = await openVault();
    expect(view.container.querySelectorAll(".rows .row")).toHaveLength(1);
    expect(panelText(view, "Vault")).toContain("Site API key");
  });
});
