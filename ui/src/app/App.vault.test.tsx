// What Settings says about the Vault after the workspace took over its rows: a
// summary of the caller's entries and the one action that opens the workspace.
// Managing an entry happens in the Vault page, not here.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { VaultEntry } from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { space } from "@/test/fakeSpace";
import {
  button,
  element,
  mobile,
  openSettingsSection,
  openSettingsSurface,
  record,
  renderApp,
  settingsSection,
  useView,
  type View,
} from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

const siteKey: VaultEntry = {
  entry: "e1",
  kind: "secret",
  name: "site-api-key",
  label: "Site API key",
  hint: "Sign in to the site.",
  bots: "all",
  values: {},
  variables: [],
  readable: true,
  last_used: null,
  owner: "u1",
};

// Opens the Settings surface on the Vault summary.
async function openVaultSummary(): Promise<View> {
  const view = renderApp();
  await openSettingsSection(view, "Vault");
  await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
  return view;
}

function summary(view: View): string {
  return element<HTMLElement>(view, "[data-settings-vault]").textContent ?? "";
}

describe("App Vault settings summary", () => {
  it("counts the entries and needs-attention ones, then opens the workspace", async () => {
    space.vaultEntries = [
      siteKey,
      { ...siteKey, entry: "e2", name: "deploy-key", label: "Deploy key", readable: false },
    ];
    const view = await openVaultSummary();

    expect(summary(view)).toContain("Credentials");
    expect(summary(view)).toContain("2");
    expect(summary(view)).toContain("Need attention");
    // The needs-attention count is its own number, not merely the word.
    const attention = Array.from(
      element(view, "[data-settings-vault]").querySelectorAll<HTMLElement>(".detail-row"),
    ).find((row) => row.textContent?.includes("Need attention"));
    expect(attention?.querySelector(".detail-row__value")?.textContent).toBe("1");
    // The section no longer edits an entry: it has no row and no editor.
    expect(view.container.querySelector(".settings__pane .row--vault")).toBeNull();
    expect(view.container.querySelector('[name="vault_value"]')).toBeNull();

    flush(() => fireEvent.click(button(view, "Open Vault")));
    await waitFor(() => expect(view.container.querySelector(".settings")).toBeNull());
    await waitFor(() => expect(element(view, ".vault__head h1").textContent).toBe("Vault"));
    // The roster marks the workspace the dialog left for.
    expect(element(view, ".roster__work.is-active").textContent).toContain("Vault");
    await waitFor(() =>
      expect(view.container.querySelector('[data-vault-entry="e1"]')).toBeTruthy(),
    );
  });

  it("leaves the phone's Settings sheet for the Vault in one step", async () => {
    mobile();
    const view = renderApp();
    await openSettingsSurface(view);
    flush(() => fireEvent.click(settingsSection(view, "Vault")));
    await waitFor(() => expect(button(view, "Open Vault")).toBeTruthy());
    await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));

    flush(() => fireEvent.click(button(view, "Open Vault")));
    await waitFor(() => expect(view.container.querySelector(".settings")).toBeNull());
    await waitFor(() => expect(element(view, ".vault__head h1").textContent).toBe("Vault"));
    // The Settings step became the Vault's, so the phone's Back leaves the
    // workspace instead of reopening the dialog.
    expect(history.state?.view).toBe("vault");
    expect(history.state?.settings).toBe(false);
  });

  it("says a first entry comes from the workspace", async () => {
    const view = await openVaultSummary();

    expect(summary(view)).toContain("No credentials yet");
    expect(summary(view)).toContain("Open Vault");
    expect(summary(view)).not.toContain("This could not be read.");
  });

  it("keeps a failed read distinct and retries it", async () => {
    space.vaultEntries = [];
    space.refuse.vault_list = new ProtocolError("internal", "the Space refused the read");
    const view = await openVaultSummary();

    await waitFor(() => expect(button(view, "Try again")).toBeTruthy());
    expect(summary(view)).toContain("This could not be read.");
    expect(summary(view)).not.toContain("No credentials yet");

    space.refuse.vault_list = undefined;
    flush(() => fireEvent.click(button(view, "Try again")));
    await waitFor(() => expect(summary(view)).toContain("No credentials yet"));
    expect(summary(view)).not.toContain("This could not be read.");
  });

  it("keeps the last summary while a failed refresh offers Retry", async () => {
    space.vaultEntries = [{ ...siteKey }];
    const view = await openVaultSummary();
    expect(summary(view)).toContain("Credentials");

    space.refuse.vault_list = new ProtocolError("internal", "the Space refused the read");
    record("neha.vault.updated", {
      entry: "e1",
      owner: "u1",
      label: "Site API key",
      hint: "Sign in to the site.",
      bots: "all",
      value_replaced: false,
    });
    await waitFor(() => expect(summary(view)).toContain("This could not be read."));
    expect(summary(view)).toContain("Credentials");
    expect(summary(view)).not.toContain("No credentials yet");
  });
});
