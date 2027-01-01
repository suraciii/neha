// Cross-surface `<App />` shell wiring for Vault inside Settings: navigation
// to Plugins, shared record-feed refresh coalescing, live `useVault` updates,
// failed-refresh retention, mobile history back, pending-write Back blocking,
// Escape layer priority, and legacy standalone Vault route restoration.
// Slice-local VaultPage behavior lives in `pages/vault/ui/VaultWorkspace.slice.test.tsx`.
import { fireEvent, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { VaultEntry } from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { space } from "@/test/fakeSpace";
import { VAULT_LOGIN_SCHEMA, VAULT_SSH_SCHEMA } from "@/test/fakeSpace/vault";
import {
  button,
  element,
  mobile,
  openSettingsSection,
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

const sshEntry: VaultEntry = {
  entry: "e1",
  kind: "secret",
  name: "prod-bastion",
  label: "Prod bastion",
  hint: "Reach the production bastion.",
  bots: "all",
  template: "ssh",
  schema: VAULT_SSH_SCHEMA,
  values: { host: "10.0.1.5", port: 22, username: "ubuntu" },
  variables: [
    { field: "private_key", variable: "PROD_BASTION_PRIVATE_KEY_FILE", file: true },
    { field: "passphrase", variable: "PROD_BASTION_PASSPHRASE", file: false },
  ],
  readable: true,
  last_used: null,
  owner: "u1",
};

const loginEntry: VaultEntry = {
  entry: "e2",
  kind: "secret",
  name: "site-login",
  label: "Site login",
  hint: "Sign in to the site.",
  bots: "all",
  template: "login",
  schema: VAULT_LOGIN_SCHEMA,
  values: { url: "https://example.com", username: "ada" },
  variables: [{ field: "password", variable: "SITE_LOGIN_PASSWORD", file: false }],
  readable: true,
  last_used: null,
  owner: "u1",
};

async function openVault(): Promise<View> {
  const view = renderApp();
  await openSettingsSection(view, "Vault");
  await waitFor(() => expect(element(view, "[data-settings-vault]")).toBeTruthy());
  return view;
}

function rows(view: View): HTMLElement[] {
  return Array.from(view.baseElement.querySelectorAll<HTMLElement>("[data-vault-entry]"));
}

function entryLabel(item: HTMLElement): string {
  const firstLabel = item.querySelector("button span span span");
  return firstLabel?.textContent ?? item.textContent ?? "";
}

function listedLabels(view: View): string[] {
  return rows(view).map((known) => entryLabel(known));
}

function openEntry(view: View, label: string) {
  const found = rows(view).find((known) => entryLabel(known) === label);
  if (!found) throw new Error(`no ${label} row in the Vault`);
  flush(() => fireEvent.click(within(found).getByRole("button")));
}

function detail(view: View): HTMLElement {
  const dl = view.baseElement.querySelector("dl");
  const container = dl?.parentElement;
  if (!container) throw new Error("no entry page on screen");
  return container;
}

function detailValue(view: View, title: string): string {
  const terms = Array.from(detail(view).querySelectorAll("dt"));
  const term = terms.find((candidate) => candidate.textContent === title);
  const definition = term?.nextElementSibling;
  if (!definition) throw new Error(`no ${title} row on the entry page`);
  return definition.textContent ?? "";
}

function detailAction(view: View, label: string): HTMLButtonElement {
  return within(detail(view)).getByRole<HTMLButtonElement>("button", { name: label });
}

function settingsDialog(view: View): HTMLElement {
  return within(view.baseElement).getByRole("dialog");
}

function settingsBackButton(view: View): HTMLButtonElement {
  return within(settingsDialog(view)).getByRole<HTMLButtonElement>("button", {
    name: "Back to Settings",
  });
}

function submitPage(view: View) {
  const primary = settingsDialog(view).querySelector<HTMLButtonElement>(
    'form button[type="submit"]',
  );
  if (!primary) throw new Error("no primary action on the Vault page");
  flush(() => fireEvent.click(primary));
}

async function settle() {
  for (let turn = 0; turn < 8; turn += 1) await Promise.resolve();
  await new Promise((resolve) => setTimeout(resolve, 0));
}

function listReads(): number {
  return space.frames.filter(
    (frame) =>
      frame.name === "vault_list" &&
      (frame.args as { chat?: string } | undefined)?.chat === undefined,
  ).length;
}

describe("App Vault workspace shell wiring", () => {
  it("opens Plugins in Settings from Vault's Manage in Plugins action", async () => {
    const view = await openVault();
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-vault-mcp="s1"]')).toBeTruthy(),
    );

    flush(() => fireEvent.click(button(view, "Manage in Plugins")));
    await waitFor(() =>
      expect(within(view.baseElement).getByRole("heading", { name: "Plugins" })).toBeTruthy(),
    );
    expect(view.baseElement.querySelector('[aria-label="Plugins"]')).toBeTruthy();
    expect(view.baseElement.querySelector("[data-settings-vault]")).toBeNull();
  });

  it("reads the Vault listing once per opening and once per change", async () => {
    space.vaultEntries = [{ ...sshEntry }];
    const view = await openVault();
    await waitFor(() => expect(rows(view)).toHaveLength(1));
    await settle();
    expect(listReads()).toBe(1);

    openEntry(view, "Prod bastion");
    await waitFor(() => expect(detail(view)).toBeTruthy());
    flush(() => fireEvent.click(detailAction(view, "Remove")));
    await waitFor(() => expect(button(view, "Remove entry?")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Remove entry?")));
    await waitFor(() => expect(rows(view)).toHaveLength(0));
    await waitFor(() => expect(listReads()).toBe(2));
    await settle();
    expect(listReads()).toBe(2);
  });

  it("follows a delivered entry's last use without a second read", async () => {
    space.vaultEntries = [{ ...sshEntry }];
    const view = await openVault();
    await waitFor(() => expect(rows(view)).toHaveLength(1));
    await settle();
    const before = listReads();

    openEntry(view, "Prod bastion");
    await waitFor(() => expect(detail(view)).toBeTruthy());
    expect(detailValue(view, "Last used")).toBe("Never used");
    space.useVault("e1", "b1", "2026-11-01T09:33:00.000Z");
    await waitFor(() => expect(detailValue(view, "Last used")).toContain("by Scout"));
    expect(listReads()).toBe(before + 1);
  });

  it("retains the last entries when a refresh fails in Settings", async () => {
    space.vaultEntries = [loginEntry];
    const view = await openVault();
    await waitFor(() => expect(listedLabels(view)).toEqual(["Site login"]));
    await settle();
    const before = listReads();

    space.refuse.vault_list = new ProtocolError("internal", "the Space refused the read");
    record("neha.vault.updated", { ...loginEntry, value_replaced: false });
    await waitFor(() => expect(listReads()).toBe(before + 1));
    await waitFor(() => expect(button(view, "Try again")).toBeTruthy());
    expect(listedLabels(view)).toEqual(["Site login"]);
    expect(view.baseElement.textContent).not.toContain("No personal credentials yet");

    space.vaultEntries = [{ ...loginEntry, label: "Site login (new)" }];
    space.refuse.vault_list = undefined;
    record("neha.vault.updated", { ...loginEntry, value_replaced: false });
    await waitFor(() => expect(listedLabels(view)).toEqual(["Site login (new)"]));
  });

  it("returns from Vault to the phone settings list without another history step", async () => {
    history.replaceState(null, "");
    mobile();
    const view = await openVault();
    const stack = history.length;
    expect(history.state?.section).toBe("vault");
    flush(() => fireEvent.click(settingsBackButton(view)));
    await waitFor(() => expect(view.baseElement.querySelector("[data-settings-vault]")).toBeNull());
    expect(history.state?.settings).toBe(true);
    expect(history.state?.section).toBeNull();
    expect(document.activeElement).toBe(settingsSection(view, "Vault"));
    expect(history.length).toBe(stack);
  });

  it("blocks the Settings head Back while a Vault write is pending", async () => {
    space.vaultEntries = [{ ...sshEntry }];
    const release = space.holdCommand("vault_update");
    try {
      const view = await openVault();
      await waitFor(() => expect(rows(view)).toHaveLength(1));
      openEntry(view, "Prod bastion");
      await waitFor(() => expect(detail(view)).toBeTruthy());
      flush(() => fireEvent.click(detailAction(view, "Edit")));
      const edit = await waitFor(() => element<HTMLElement>(view, "[data-vault-edit]"));
      const labelInput = edit.querySelector<HTMLInputElement>('[name="vault_edit_label"]')!;
      flush(() => fireEvent.input(labelInput, { target: { value: "Pending rename" } }));
      submitPage(view);
      const back = settingsBackButton(view);
      await waitFor(() => expect(back.disabled).toBe(true));
      flush(() => fireEvent.click(back));
      await Promise.resolve();
      expect(view.baseElement.querySelector("[data-vault-edit]")).toBeTruthy();
      expect(settingsDialog(view)).toBeTruthy();
    } finally {
      release();
      await Promise.resolve();
      await Promise.resolve();
    }
  });

  it("steps back through the entry page on Escape before closing Settings", async () => {
    space.vaultEntries = [{ ...sshEntry }];
    const view = await openVault();
    await waitFor(() => expect(rows(view)).toHaveLength(1));
    openEntry(view, "Prod bastion");
    await waitFor(() => expect(detail(view)).toBeTruthy());
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(view.baseElement.querySelector("dl")).toBeNull());
    expect(settingsDialog(view)).toBeTruthy();

    openEntry(view, "Prod bastion");
    await waitFor(() => expect(detail(view)).toBeTruthy());
    flush(() => fireEvent.click(detailAction(view, "Edit")));
    await waitFor(() => expect(view.baseElement.querySelector("[data-vault-edit]")).toBeTruthy());
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(view.baseElement.querySelector("[data-vault-edit]")).toBeNull());
    expect(detail(view)).toBeTruthy();
    expect(settingsDialog(view)).toBeTruthy();
  });

  it("restores a legacy standalone Vault route inside Settings", async () => {
    history.replaceState({ view: "vault", settings: false }, "");
    mobile();
    space.vaultEntries = [{ ...sshEntry }];
    const restored = renderApp();
    await waitFor(() => expect(rows(restored)).toHaveLength(1));
    await waitFor(() => {
      const dialog = settingsDialog(restored);
      const labelledBy = dialog.getAttribute("aria-labelledby");
      const title = labelledBy ? document.getElementById(labelledBy) : null;
      expect(title?.textContent).toBe("Vault");
    });
  });
});
