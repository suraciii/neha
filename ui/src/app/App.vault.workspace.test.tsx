// The Vault in Personal settings: the list and its narrowing,
// creating a credential from a template or a custom schema, editing metadata
// and readable fields, replacing a secret, removing an entry, and the
// read-only MCP credentials. Every write goes through the fake Space's command
// boundary, so a test reads what the client actually sent.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { VaultEntry } from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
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
  return view;
}

function rows(view: View): HTMLElement[] {
  return Array.from(view.container.querySelectorAll<HTMLElement>("[data-vault-entry]"));
}

function row(view: View, label: string): HTMLElement {
  const found = rows(view).find(
    (known) => known.querySelector(".vault-row__label")?.textContent === label,
  );
  if (!found) throw new Error(`no ${label} row in the Vault`);
  return found;
}

function listedLabels(view: View): (string | null | undefined)[] {
  return rows(view).map((known) => known.querySelector(".vault-row__label")?.textContent);
}

function field(container: HTMLElement, name: string): HTMLInputElement {
  const input = container.querySelector<HTMLInputElement>(`[name="${name}"]`);
  if (!input) throw new Error(`no field ${name}`);
  return input;
}

function typed(container: HTMLElement, name: string, value: string) {
  fireEvent.input(field(container, name), { target: { value } });
  flush();
}

function buttonIn(container: HTMLElement, label: string): HTMLButtonElement {
  const control = Array.from(container.querySelectorAll<HTMLButtonElement>("button")).find(
    (candidate) => candidate.textContent?.trim() === label,
  );
  if (!control) throw new Error(`no ${label} button in the surface`);
  return control;
}

function choose(container: HTMLElement, name: string, value: string) {
  const select = container.querySelector<HTMLSelectElement>(`select[name="${name}"]`);
  if (!select) throw new Error(`no select ${name}`);
  flush(() => fireEvent.change(select, { target: { value } }));
}

function rowAction(view: View, label: string, action: string) {
  const trigger = row(view, label).querySelector<HTMLButtonElement>('[aria-haspopup="menu"]');
  if (!trigger) throw new Error(`no actions for ${label}`);
  flush(() => fireEvent.click(trigger));
  const menu = document.querySelector<HTMLElement>('.action-menu [role="menu"]');
  if (!menu) throw new Error(`no menu for ${label}`);
  flush(() => fireEvent.click(buttonIn(menu, action)));
}

// A drawer renders above the Settings dialog through a portal.
function dialog(): HTMLElement {
  const found = document.querySelector<HTMLElement>(".vault-drawer");
  if (!found) throw new Error("no Vault dialog on screen");
  return found;
}

function dialogButton(label: string): HTMLButtonElement {
  const control = Array.from(dialog().querySelectorAll<HTMLButtonElement>("button")).find(
    (candidate) => candidate.textContent?.trim() === label,
  );
  if (!control) throw new Error(`no ${label} button in the dialog`);
  return control;
}

// Lets the answers of reads that already started land before counting them.
async function settle() {
  for (let turn = 0; turn < 8; turn += 1) await Promise.resolve();
  await new Promise((resolve) => setTimeout(resolve, 0));
}

// Every Bot the fake Space lists: Scout, Quill, and Sage.
function threeBots() {
  space.chats = [space.chat, space.otherChat, space.thirdChat];
}

describe("App Vault workspace", () => {
  it("lists the caller's entries with their template, Bots, values, and variables", async () => {
    space.vaultEntries = [
      { ...sshEntry, last_used: { at: "2026-11-01T09:33:00.000Z", bot: "b1", bot_name: "Scout" } },
      loginEntry,
      { ...loginEntry, entry: "e3", name: "old-key", label: "Old key", readable: false },
    ];
    const view = await openVault();

    await waitFor(() => expect(rows(view)).toHaveLength(3));
    const ssh = row(view, "Prod bastion");
    expect(ssh.textContent).toContain("SSH key");
    expect(ssh.textContent).toContain("All Bots");
    expect(ssh.textContent).not.toContain("PROD_BASTION_PRIVATE_KEY_FILE");
    const details = ssh.querySelector<HTMLButtonElement>("button[aria-expanded=false]");
    if (!details) throw new Error("no credential details");
    flush(() => fireEvent.click(details));
    expect(details.getAttribute("aria-expanded")).toBe("true");
    expect(ssh.textContent).toContain("prod-bastion");
    expect(ssh.textContent).toContain("Reach the production bastion.");
    expect(ssh.textContent).toContain("10.0.1.5");
    expect(ssh.textContent).toContain("PROD_BASTION_PRIVATE_KEY_FILE");
    expect(ssh.textContent).toContain("by Scout");
    expect(row(view, "Old key").textContent).toContain("Needs attention");
    expect(row(view, "Site login").textContent).not.toContain("Needs attention");
    expect(view.container.textContent).not.toContain("Showing 3 of 3");

    // The reader's language reaches both the section and its navigation.
    flush(() => setLocale("zh-CN"));
    await waitFor(() => expect(element(view, ".vault__head h2").textContent).toBe("凭证库"));
    expect(row(view, "Prod bastion").textContent).toContain("SSH 密钥");
    expect(settingsSection(view, "凭证库").getAttribute("aria-current")).toBe("page");
  });

  it("starts the first credential from a template and then offers filters", async () => {
    space.vaultEntries = [];
    const view = await openVault();
    await waitFor(() => expect(view.container.textContent).toContain("No credentials yet"));
    expect(view.container.querySelector('[name="vault_search"]')).toBeNull();
    expect(view.container.textContent).not.toContain("Showing 0 of 0");

    flush(() => fireEvent.click(button(view, "SSH key")));
    await waitFor(() => expect(dialog()).toBeTruthy());
    expect(field(dialog(), "vault_create_template").value).toBe("ssh");

    typed(dialog(), "vault_create_label", "Prod bastion");
    expect(field(dialog(), "vault_create_name").value).toBe("prod-bastion");
    typed(dialog(), "vault_create_hint", "Reach the production bastion.");
    typed(dialog(), "vault-create-field-host", "10.0.1.5");
    typed(dialog(), "vault-create-field-username", "ubuntu");
    typed(dialog(), "vault-create-field-private_key", "-----BEGIN KEY-----");

    flush(() => fireEvent.click(dialogButton("Add credential")));
    await waitFor(() => expect(space.vaultSets).toHaveLength(1));
    const sent = space.vaultSets[0]!;
    // A built-in names its template and lets the Space resolve the schema; the
    // write-only field travels apart from the readable ones.
    expect(sent.template).toBe("ssh");
    expect(sent.schema).toBeNull();
    expect(sent.secrets).toEqual({ private_key: "-----BEGIN KEY-----" });
    expect(sent.values).toMatchObject({ host: "10.0.1.5", username: "ubuntu", port: 22 });
    expect(sent.bots).toBe("all");
    await waitFor(() => expect(document.querySelector(".vault-drawer")).toBeNull());
    await waitFor(() => expect(row(view, "Prod bastion")).toBeTruthy());
    expect(row(view, "Prod bastion").textContent).toContain("SSH key");
    expect(field(view.container, "vault_search").value).toBe("");
    expect(view.container.textContent).not.toContain("Showing 1 of 1");
  });

  it("points to a missing identifier and saves a new credential without granting any Bot", async () => {
    threeBots();
    const view = await openVault();
    flush(() => fireEvent.click(buttonIn(element(view, ".vault__head"), "Add credential")));
    await waitFor(() => expect(dialog()).toBeTruthy());
    typed(dialog(), "vault_create_label", "工作凭据");
    flush(() => fireEvent.click(dialogButton("Add credential")));
    await waitFor(() => expect(document.activeElement).toBe(field(dialog(), "vault_create_name")));
    expect(field(dialog(), "vault_create_hint").getAttribute("aria-invalid")).toBe("true");
    expect(field(dialog(), "vault-create-field-value").getAttribute("aria-invalid")).toBe("true");
    expect(space.vaultSets).toHaveLength(0);

    typed(dialog(), "vault_create_name", "work-key");
    typed(dialog(), "vault_create_hint", "For work");
    typed(dialog(), "vault-create-field-value", "fixture");
    const draft = field(dialog(), "vault-create-field-value");
    expect(draft.type).toBe("password");
    const reveal = dialog().querySelector<HTMLButtonElement>(
      'button[aria-label="Show entered API key"]',
    );
    if (!reveal) throw new Error("missing draft visibility control");
    flush(() => fireEvent.click(reveal));
    expect(draft.type).toBe("text");
    expect(draft.value).toBe("fixture");
    expect(space.vaultSets).toHaveLength(0);
    flush(() => fireEvent.click(reveal));
    expect(draft.type).toBe("password");
    flush(() => fireEvent.click(field(dialog(), "vault_create_all_bots")));
    expect(dialog().textContent).toContain("No Bot can use it yet.");
    flush(() => fireEvent.click(dialogButton("Add credential")));
    await waitFor(() => expect(space.vaultSets[0]?.bots).toEqual({ chosen: [] }));
  });

  it("creates a custom credential with two fields, one secret", async () => {
    space.vaultEntries = [];
    const view = await openVault();
    await waitFor(() => expect(view.container.textContent).toContain("No credentials yet"));
    flush(() => fireEvent.click(buttonIn(element(view, ".vault__head"), "Add credential")));
    await waitFor(() => expect(dialog()).toBeTruthy());
    choose(dialog(), "vault_create_template", "custom");

    typed(dialog(), "vault_create_label", "Deploy hook");
    typed(dialog(), "vault_create_hint", "Call the deploy hook.");
    typed(dialog(), "vault_custom_key_1", "token");
    typed(dialog(), "vault_custom_title_1", "Token");
    flush(() => fireEvent.click(field(dialog(), "vault_custom_secret_1")));
    flush(() => fireEvent.click(field(dialog(), "vault_custom_required_1")));
    flush(() => fireEvent.click(dialogButton("Add field")));
    typed(dialog(), "vault_custom_key_2", "endpoint");
    typed(dialog(), "vault_custom_title_2", "Endpoint");
    typed(dialog(), "vault-create-field-token", "s3cret-token");
    typed(dialog(), "vault-create-field-endpoint", "https://deploy.example.com");
    // The live preview marks the required field before a save ever sends a
    // schema: the builder derives the mark from the rows as they stand.
    expect(
      field(dialog(), "vault-create-field-token")
        .closest(".vault-field")
        ?.querySelector(".vault-field__required"),
    ).toBeTruthy();
    expect(
      field(dialog(), "vault-create-field-endpoint")
        .closest(".vault-field")
        ?.querySelector(".vault-field__required"),
    ).toBeNull();

    flush(() => fireEvent.click(dialogButton("Add credential")));
    await waitFor(() => expect(space.vaultSets).toHaveLength(1));
    const sent = space.vaultSets[0]!;
    expect(sent.template).toBe("custom");
    expect(sent.schema?.fields).toEqual([
      { key: "token", title: "Token", type: "string", "x-secret": true },
      { key: "endpoint", title: "Endpoint", type: "string" },
    ]);
    expect(sent.schema?.required).toEqual(["token"]);
    expect(sent.secrets).toEqual({ token: "s3cret-token" });
    expect(sent.values).toEqual({ endpoint: "https://deploy.example.com" });
    await waitFor(() => expect(row(view, "Deploy hook")).toBeTruthy());
  });

  it("refuses a custom schema that breaks the field rules", async () => {
    space.vaultEntries = [];
    const view = await openVault();
    await waitFor(() => expect(view.container.textContent).toContain("No credentials yet"));
    flush(() => fireEvent.click(buttonIn(element(view, ".vault__head"), "Add credential")));
    await waitFor(() => expect(dialog()).toBeTruthy());
    choose(dialog(), "vault_create_template", "custom");

    typed(dialog(), "vault_create_label", "Broken credential");
    typed(dialog(), "vault_create_hint", "Exercise the builder's checks.");
    typed(dialog(), "vault_custom_key_1", "Bad-Key");
    typed(dialog(), "vault_custom_title_1", "Bad key");
    flush(() => fireEvent.click(dialogButton("Add field")));
    typed(dialog(), "vault_custom_key_2", "endpoint");
    typed(dialog(), "vault_custom_title_2", "Endpoint");

    flush(() => fireEvent.click(dialogButton("Add credential")));
    await waitFor(() =>
      expect(dialog().textContent).toContain(
        "A key starts with a letter and holds lower-case letters, digits, or underscores.",
      ),
    );
    expect(space.vaultSets).toEqual([]);

    typed(dialog(), "vault_custom_key_1", "bad_key");
    flush(() => fireEvent.click(dialogButton("Add credential")));
    await waitFor(() =>
      expect(dialog().textContent).toContain("Declare at least one secret field."),
    );
    expect(space.vaultSets).toEqual([]);
    // The dialog stays open with the rows to fix; it does not write a broken
    // schema and it does not drop the User's work.
    expect(dialog().querySelector('[name="vault_custom_key_2"]')).toBeTruthy();
  });

  it("searches label, name, hint, and readable values", async () => {
    space.vaultEntries = [sshEntry, loginEntry];
    const view = await openVault();
    await waitFor(() => expect(rows(view)).toHaveLength(2));

    typed(view.container, "vault_search", "10.0.1.5");
    await waitFor(() => expect(listedLabels(view)).toEqual(["Prod bastion"]));
    expect(view.container.querySelector(".vault-count")?.textContent).toBe("Showing 1 of 2");

    typed(view.container, "vault_search", "sign in");
    await waitFor(() => expect(listedLabels(view)).toEqual(["Site login"]));

    typed(view.container, "vault_search", "nothing-matches");
    await waitFor(() => expect(view.container.textContent).toContain("No matching credentials"));
    expect(field(view.container, "vault_search").value).toBe("nothing-matches");
    flush(() => fireEvent.click(button(view, "Clear filters")));
    await waitFor(() => expect(listedLabels(view)).toEqual(["Prod bastion", "Site login"]));
  });

  it("narrows by template, Bot, and needs attention", async () => {
    threeBots();
    space.vaultEntries = [
      sshEntry,
      { ...loginEntry, bots: { chosen: ["b2"] } },
      {
        ...loginEntry,
        entry: "e3",
        name: "paused",
        label: "Paused",
        bots: { chosen: [] },
        readable: false,
      },
    ];
    const view = await openVault();
    await waitFor(() => expect(rows(view)).toHaveLength(3));

    flush(() => fireEvent.click(button(view, "Filters")));
    choose(view.container, "vault_template_filter", "ssh");
    await waitFor(() => expect(listedLabels(view)).toEqual(["Prod bastion"]));
    choose(view.container, "vault_template_filter", "all");
    await waitFor(() => expect(rows(view)).toHaveLength(3));

    // A Bot filter keeps every entry a Bot may use, including the shared ones.
    const select = element<HTMLSelectElement>(view, 'select[name="vault_bot_filter"]');
    fireEvent.change(select, { target: { value: "b2" } });
    flush();
    await waitFor(() => expect(listedLabels(view)).toEqual(["Prod bastion", "Site login"]));
    expect(row(view, "Site login").textContent).toContain("Bots: Quill");

    fireEvent.change(select, { target: { value: "all" } });
    flush();
    await waitFor(() => expect(rows(view)).toHaveLength(3));
    flush(() => fireEvent.click(field(view.container, "vault_repair_only")));
    await waitFor(() => expect(listedLabels(view)).toEqual(["Paused"]));
  });

  it("counts collapsed filters separately from the visible search and clears both", async () => {
    mobile();
    space.vaultEntries = [sshEntry, loginEntry];
    const view = await openVault();
    await waitFor(() => expect(rows(view)).toHaveLength(2));
    const toggle = button(view, "Filters");
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    flush(() => fireEvent.click(toggle));
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    choose(view.container, "vault_template_filter", "ssh");
    flush(() => fireEvent.click(field(view.container, "vault_repair_only")));
    flush(() => fireEvent.click(toggle));
    typed(view.container, "vault_search", "site");
    expect(toggle.textContent).toContain("2");
    expect(listedLabels(view)).toEqual([]);
    flush(() => fireEvent.click(button(view, "Clear filters")));
    expect(toggle.textContent).toBe("Filters");
    expect(listedLabels(view)).toEqual(["Prod bastion", "Site login"]);
  });

  it("edits metadata, Bots, and readable fields", async () => {
    threeBots();
    space.vaultEntries = [{ ...sshEntry }];
    const view = await openVault();
    await waitFor(() => expect(rows(view)).toHaveLength(1));

    rowAction(view, "Prod bastion", "Edit");
    await waitFor(() => expect(dialog()).toBeTruthy());
    expect(dialog().classList.contains("vault-drawer")).toBe(true);
    typed(dialog(), "vault_edit_label", "Prod bastion (new)");
    typed(dialog(), "vault_edit_hint", "Reach the new bastion.");
    typed(dialog(), "vault-edit-field-host", "10.2.2.2");
    // The Bots choice starts at every Bot; unchecking all narrows it.
    flush(() => fireEvent.click(field(dialog(), "vault_edit_all_bots")));
    await waitFor(() => expect(field(dialog(), "vault_edit_bot_b1")).toBeTruthy());
    flush(() => fireEvent.click(field(dialog(), "vault_edit_bot_b1")));
    flush(() => fireEvent.click(field(dialog(), "vault_edit_bot_b3")));
    // Returning from global access must not silently expand the selected subset.
    flush(() => fireEvent.click(field(dialog(), "vault_edit_all_bots")));
    flush(() => fireEvent.click(field(dialog(), "vault_edit_all_bots")));

    flush(() => fireEvent.click(dialogButton("Save changes")));
    await waitFor(() => expect(space.vaultUpdates).toHaveLength(1));
    expect(space.vaultUpdates[0]).toEqual({
      entry: "e1",
      label: "Prod bastion (new)",
      hint: "Reach the new bastion.",
      bots: { chosen: ["b2"] },
      // A Bots change names the list the form was built from.
      expected_bots: "all",
      values: { host: "10.2.2.2" },
    });
    await waitFor(() => expect(row(view, "Prod bastion (new)")).toBeTruthy());
    expect(row(view, "Prod bastion (new)").textContent).toContain("Bots: Quill");
  });

  it("replaces a secret with empty inputs and an explicit optional clear", async () => {
    space.vaultEntries = [{ ...sshEntry }];
    const view = await openVault();
    await waitFor(() => expect(rows(view)).toHaveLength(1));

    rowAction(view, "Prod bastion", "Replace value");
    await waitFor(() => expect(dialog()).toBeTruthy());
    expect(dialog().classList.contains("vault-drawer")).toBe(true);
    // Every secret input opens empty: a saved secret is never read back.
    expect(field(dialog(), "vault-replace-field-private_key").value).toBe("");
    typed(dialog(), "vault-replace-field-private_key", "-----BEGIN NEW KEY-----");
    flush(() => fireEvent.click(field(dialog(), "vault_replace_clear_passphrase")));
    flush(() => fireEvent.click(dialogButton("Replace")));

    await waitFor(() => expect(space.vaultReplacements).toHaveLength(1));
    expect(space.vaultReplacements[0]).toEqual({
      entry: "e1",
      secrets: { private_key: "-----BEGIN NEW KEY-----", passphrase: "" },
    });
    await waitFor(() => expect(document.querySelector(".vault-drawer")).toBeNull());
  });

  it("repairs an unreadable entry only once every required secret is filled", async () => {
    const broken: VaultEntry = {
      ...sshEntry,
      entry: "e9",
      name: "broken-key",
      label: "Broken key",
      template: "custom",
      readable: false,
      values: {},
      variables: [],
      schema: {
        type: "object",
        fields: [
          { key: "private_key", title: "Private key", type: "string", "x-secret": true },
          { key: "passphrase", title: "Passphrase", type: "string", "x-secret": true },
        ],
        required: ["private_key"],
      },
    };
    space.vaultEntries = [broken];
    const view = await openVault();
    await waitFor(() => expect(rows(view)).toHaveLength(1));

    rowAction(view, "Broken key", "Replace value");
    await waitFor(() => expect(dialog()).toBeTruthy());
    // The value cannot be opened, so the form says how to repair it and offers
    // no partial clear that would rotate a value it could not read.
    expect(dialog().textContent).toContain("This entry cannot be read.");
    expect(dialog().querySelector('[name="vault_replace_clear_passphrase"]')).toBeNull();

    // The optional secret alone cannot repair the entry: the required one is
    // still missing, so the write never leaves the page.
    typed(dialog(), "vault-replace-field-passphrase", "only-the-optional");
    flush(() => fireEvent.click(dialogButton("Replace")));
    expect(space.vaultReplacements).toEqual([]);
    expect(dialog()).toBeTruthy();

    typed(dialog(), "vault-replace-field-private_key", "-----BEGIN REPAIRED KEY-----");
    flush(() => fireEvent.click(dialogButton("Replace")));
    await waitFor(() => expect(space.vaultReplacements).toHaveLength(1));
    expect(space.vaultReplacements[0]).toEqual({
      entry: "e9",
      secrets: {
        private_key: "-----BEGIN REPAIRED KEY-----",
        passphrase: "only-the-optional",
      },
    });
    await waitFor(() => expect(document.querySelector(".vault-drawer")).toBeNull());
  });

  it("removes an entry after a second press and says so", async () => {
    space.vaultEntries = [{ ...sshEntry }];
    const view = await openVault();
    await waitFor(() => expect(rows(view)).toHaveLength(1));

    typed(view.container, "vault_search", "bastion");
    rowAction(view, "Prod bastion", "Remove");
    expect(space.vaultRemoves).toEqual([]);
    await waitFor(() => expect(button(view, "Remove entry?")).toBeTruthy());
    expect(view.container.textContent).toContain(
      "This removes prod-bastion and its saved value. Bots can no longer use it.",
    );
    flush(() => fireEvent.click(button(view, "Remove entry?")));
    await waitFor(() => expect(space.vaultRemoves).toEqual(["e1"]));
    await waitFor(() => expect(rows(view)).toHaveLength(0));
    expect(view.container.textContent).toContain("No credentials yet");
    expect(view.container.querySelector(".vault__note")?.textContent).toBe("Credential removed");

    // The last search must not hide the next credential once the toolbar returns.
    space.vaultEntries = [loginEntry];
    record("neha.vault.saved", loginEntry);
    await waitFor(() => expect(listedLabels(view)).toEqual(["Site login"]));
    expect(field(view.container, "vault_search").value).toBe("");
  });

  it("shows the MCP servers that hold a credential and nothing else", async () => {
    const view = await openVault();
    await waitFor(() => expect(view.container.querySelector('[data-vault-mcp="s1"]')).toBeTruthy());
    expect(view.container.textContent).toContain("No credentials yet");
    expect(view.container.querySelector('[name="vault_bot_filter"]')).toBeNull();
    expect(view.container.querySelector('[data-vault-mcp="s3"]')).toBeTruthy();
    expect(view.container.querySelector('[data-vault-mcp="s2"]')).toBeNull();
    expect(view.container.textContent).toContain("MCP credentials");
    expect(view.container.textContent).toContain("Space credential");
    expect(view.container.textContent).toContain("Connected");

    flush(() => fireEvent.click(button(view, "Manage in Plugins")));
    await waitFor(() => expect(element(view, ".library__head h1").textContent).toBe("Plugins"));
    expect(view.container.querySelector(".settings")).toBeNull();
  });

  it("hides the MCP section when no server holds a credential", async () => {
    space.servers = [];
    const view = await openVault();
    await waitFor(() => expect(space.asked).toContain("mcp_list"));
    expect(view.container.querySelector(".vault-mcp")).toBeNull();
    expect(view.container.textContent).not.toContain("MCP credentials");
  });

  it("keeps a failed read distinct, retries it, and refreshes on record events", async () => {
    space.refuse.vault_list = new ProtocolError("internal", "the Space refused the read");
    const view = await openVault();
    await waitFor(() =>
      expect(view.container.textContent).toContain("The Vault could not be read"),
    );
    expect(view.container.textContent).not.toContain("No credentials yet");

    space.refuse.vault_list = undefined;
    flush(() => fireEvent.click(button(view, "Try again")));
    await waitFor(() => expect(view.container.textContent).toContain("No credentials yet"));

    // Another client's change reaches the open workspace through the record.
    space.vaultEntries = [{ ...sshEntry }];
    record("neha.vault.saved", {
      entry: "e1",
      owner: "u1",
      kind: "secret",
      name: "prod-bastion",
      label: "Prod bastion",
      hint: "Reach the production bastion.",
      bots: "all",
      template: "ssh",
      schema: null,
      values: sshEntry.values,
    });
    await waitFor(() => expect(row(view, "Prod bastion")).toBeTruthy());
  });

  it("keeps a custom row's input mounted and focused while the User types", async () => {
    space.vaultEntries = [];
    const view = await openVault();
    await waitFor(() => expect(view.container.textContent).toContain("No credentials yet"));
    flush(() => fireEvent.click(buttonIn(element(view, ".vault__head"), "Add credential")));
    await waitFor(() => expect(dialog()).toBeTruthy());
    choose(dialog(), "vault_create_template", "custom");

    const key = field(dialog(), "vault_custom_key_1");
    key.focus();
    for (const typedSoFar of ["r", "re", "reg", "regi", "regio", "region"]) {
      fireEvent.input(key, { target: { value: typedSoFar } });
      flush();
      // A re-created row would drop the focus and the next character.
      expect(document.activeElement).toBe(key);
      expect(field(dialog(), "vault_custom_key_1")).toBe(key);
    }
    expect(key.value).toBe("region");
  });

  it("keeps a public text field's choices and clears them for a secret", async () => {
    space.vaultEntries = [];
    const view = await openVault();
    await waitFor(() => expect(view.container.textContent).toContain("No credentials yet"));
    flush(() => fireEvent.click(buttonIn(element(view, ".vault__head"), "Add credential")));
    await waitFor(() => expect(dialog()).toBeTruthy());
    choose(dialog(), "vault_create_template", "custom");

    typed(dialog(), "vault_custom_key_1", "engine");
    typed(dialog(), "vault_custom_title_1", "Engine");
    typed(dialog(), "vault_custom_choices_1", "postgres, mysql");
    // Editing another property of the row leaves the choices alone.
    typed(dialog(), "vault_custom_title_1", "Engine type");
    expect(field(dialog(), "vault_custom_choices_1").value).toBe("postgres, mysql");

    flush(() => fireEvent.click(field(dialog(), "vault_custom_secret_1")));
    expect(dialog().querySelector('[name="vault_custom_choices_1"]')).toBeNull();
    flush(() => fireEvent.click(field(dialog(), "vault_custom_secret_1")));
    // A secret field carries no enum, so the choices are gone on the way back.
    expect(field(dialog(), "vault_custom_choices_1").value).toBe("");
  });

  it("fills a custom field's default without typing and accepts a decimal step", async () => {
    space.vaultEntries = [];
    const view = await openVault();
    await waitFor(() => expect(view.container.textContent).toContain("No credentials yet"));
    flush(() => fireEvent.click(buttonIn(element(view, ".vault__head"), "Add credential")));
    await waitFor(() => expect(dialog()).toBeTruthy());
    choose(dialog(), "vault_create_template", "custom");

    typed(dialog(), "vault_create_label", "Ratio credential");
    typed(dialog(), "vault_create_hint", "Hold a ratio.");
    typed(dialog(), "vault_custom_key_1", "ratio");
    typed(dialog(), "vault_custom_title_1", "Ratio");
    const typeSelect = dialog().querySelector<HTMLSelectElement>(
      'select[name="vault_custom_type_1"]',
    );
    if (!typeSelect) throw new Error("no custom field type control");
    fireEvent.change(typeSelect, { target: { value: "number" } });
    flush();
    typed(dialog(), "vault_custom_default_1", "1.5");
    flush(() => fireEvent.click(field(dialog(), "vault_custom_required_1")));
    flush(() => fireEvent.click(dialogButton("Add field")));
    typed(dialog(), "vault_custom_key_2", "token");
    typed(dialog(), "vault_custom_title_2", "Token");
    flush(() => fireEvent.click(field(dialog(), "vault_custom_secret_2")));

    const ratio = dialog().querySelector<HTMLInputElement>('[name="vault-create-field-ratio"]');
    if (!ratio) throw new Error("no generated ratio field");
    // The value input is named for the field, and a decimal starts at the
    // field's declared default.
    expect(ratio.getAttribute("aria-label")).toBe("Value for Ratio");
    expect(ratio.getAttribute("step")).toBe("any");
    expect(ratio.value).toBe("1.5");
    typed(dialog(), "vault-create-field-token", "s3cret-token");

    flush(() => fireEvent.click(dialogButton("Add credential")));
    await waitFor(() => expect(space.vaultSets).toHaveLength(1));
    const sent = space.vaultSets[0]!;
    expect(sent.values).toEqual({ ratio: 1.5 });
    expect(sent.schema?.required).toEqual(["ratio"]);
    expect(sent.schema?.fields[0]).toMatchObject({ key: "ratio", type: "number", default: 1.5 });
    expect(sent.secrets).toEqual({ token: "s3cret-token" });
  });

  it("shows a refused removal with the Space's words and keeps the entry", async () => {
    space.vaultEntries = [{ ...sshEntry }];
    space.refuse.vault_remove = new ProtocolError("invalid_argument", "the Space refused it");
    const view = await openVault();
    await waitFor(() => expect(rows(view)).toHaveLength(1));

    rowAction(view, "Prod bastion", "Remove");
    await waitFor(() => expect(button(view, "Remove entry?")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Remove entry?")));
    await waitFor(() => expect(view.container.querySelector('[role="alert"]')).toBeTruthy());
    expect(view.container.querySelector('[role="alert"]')?.textContent).toBe(
      "There is a problem with that value.",
    );
    // The refusal leaves the entry in place and the row armed for another try.
    expect(row(view, "Prod bastion")).toBeTruthy();
    expect(space.vaultRemoves).toEqual([]);
  });

  it("reads the Vault listing once per opening and once per change", async () => {
    space.vaultEntries = [{ ...sshEntry }];
    const view = await openVault();
    await waitFor(() => expect(rows(view)).toHaveLength(1));
    await settle();
    // Only the whole-Vault listing counts: a Chat's Card reads its own
    // requests with `chat` named, which is a different read.
    const reads = () =>
      space.frames.filter(
        (frame) =>
          frame.name === "vault_list" &&
          (frame.args as { chat?: string } | undefined)?.chat === undefined,
      ).length;
    expect(reads()).toBe(1);

    rowAction(view, "Prod bastion", "Remove");
    await waitFor(() => expect(button(view, "Remove entry?")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Remove entry?")));
    await waitFor(() => expect(rows(view)).toHaveLength(0));
    await settle();
    // The record refreshed the shared listing; the page did not read it again.
    expect(reads()).toBe(2);
  });

  it("recovers a stale Bots conflict by loading the latest access and saving again", async () => {
    threeBots();
    space.vaultEntries = [{ ...sshEntry }];
    const view = await openVault();
    await waitFor(() => expect(rows(view)).toHaveLength(1));
    const reads = () =>
      space.frames.filter(
        (frame) =>
          frame.name === "vault_list" &&
          (frame.args as { chat?: string } | undefined)?.chat === undefined,
      ).length;
    const before = reads();

    rowAction(view, "Prod bastion", "Edit");
    await waitFor(() => expect(dialog()).toBeTruthy());
    typed(dialog(), "vault_edit_label", "Prod bastion (new)");
    // The User narrows the entry to Quill and Sage, but another client moves
    // the Bots to Sage alone before this write lands.
    flush(() => fireEvent.click(field(dialog(), "vault_edit_all_bots")));
    await waitFor(() => expect(field(dialog(), "vault_edit_bot_b1")).toBeTruthy());
    flush(() => fireEvent.click(field(dialog(), "vault_edit_bot_b1")));
    space.vaultEntries[0]!.bots = { chosen: ["b3"] };
    flush(() => fireEvent.click(dialogButton("Save changes")));

    await waitFor(() => expect(dialog().textContent).toContain("the Vault entry's Bots changed"));
    // The refusal read the listing again and offered the latest access.
    await waitFor(() => expect(reads()).toBe(before + 1));
    expect(space.vaultUpdates).toHaveLength(1);
    expect(dialog().textContent).toContain("Load latest access");

    // Loading the latest adopts the other client's Bots without touching the
    // label draft the User typed.
    flush(() => fireEvent.click(dialogButton("Load latest access")));
    await waitFor(() => expect(field(dialog(), "vault_edit_bot_b3").checked).toBe(true));
    expect(field(dialog(), "vault_edit_bot_b1").checked).toBe(false);
    expect(field(dialog(), "vault_edit_bot_b2").checked).toBe(false);
    expect(field(dialog(), "vault_edit_label").value).toBe("Prod bastion (new)");
    // The refusal is answered: the error strip and the conflict card leave with
    // the latest access the form adopted.
    await waitFor(() => expect(dialog().querySelector(".vault-conflict")).toBeNull());
    expect(dialog().querySelector('[role="alert"]')).toBeNull();

    flush(() => fireEvent.click(dialogButton("Save changes")));
    await waitFor(() => expect(space.vaultUpdates).toHaveLength(2));
    // The second write is based on the latest list and changes no Bots, so the
    // other client's change survives this save.
    expect(space.vaultUpdates[1]).toEqual({
      entry: "e1",
      label: "Prod bastion (new)",
      expected_bots: { chosen: ["b3"] },
    });
    await waitFor(() => expect(document.querySelector(".vault-drawer")).toBeNull());
    expect(space.vaultEntries[0]?.label).toBe("Prod bastion (new)");
    expect(space.vaultEntries[0]?.bots).toEqual({ chosen: ["b3"] });
    // The conflict read and the saved entry's event each read the listing once.
    await waitFor(() => expect(reads()).toBe(before + 2));
  });

  it("follows a delivered entry's last use without a second read", async () => {
    space.vaultEntries = [{ ...sshEntry }];
    const view = await openVault();
    await waitFor(() => expect(rows(view)).toHaveLength(1));
    // Let the session's calibration reads finish, so the event lands on a
    // settled page rather than being replayed over an answer still arriving.
    await settle();
    const reads = () =>
      space.frames.filter(
        (frame) =>
          frame.name === "vault_list" &&
          (frame.args as { chat?: string } | undefined)?.chat === undefined,
      ).length;
    const before = reads();

    flush(() => fireEvent.click(element(view, ".vault-row__toggle")));
    expect(row(view, "Prod bastion").textContent).toContain("Never used");
    space.useVault("e1", "b1", "2026-11-01T09:33:00.000Z");
    await waitFor(() => expect(row(view, "Prod bastion").textContent).toContain("by Scout"));
    expect(reads()).toBe(before + 1);
  });

  it("retains the last entries when a refresh fails in Settings", async () => {
    space.vaultEntries = [loginEntry];
    const view = await openVault();
    await waitFor(() => expect(listedLabels(view)).toEqual(["Site login"]));
    space.refuse.vault_list = new ProtocolError("internal", "the Space refused the read");
    record("neha.vault.updated", { ...loginEntry, value_replaced: false });
    await waitFor(() => expect(button(view, "Try again")).toBeTruthy());
    expect(listedLabels(view)).toEqual(["Site login"]);
    expect(view.container.textContent).not.toContain("No credentials yet");
  });

  it("returns from Vault to the phone settings list without another history step", async () => {
    history.replaceState(null, "");
    mobile();
    const view = await openVault();
    const stack = history.length;
    expect(history.state?.section).toBe("vault");
    flush(() => fireEvent.click(element(view, ".settings__back")));
    await waitFor(() => expect(view.container.querySelector(".vault__head")).toBeNull());
    expect(history.state?.settings).toBe(true);
    expect(history.state?.section).toBeNull();
    expect(document.activeElement).toBe(settingsSection(view, "Vault"));
    expect(history.length).toBe(stack);
  });

  it("restores a legacy standalone Vault route inside Settings", async () => {
    history.replaceState({ view: "vault", settings: false }, "");
    mobile();
    space.vaultEntries = [{ ...sshEntry }];
    const restored = renderApp();
    await waitFor(() => expect(rows(restored)).toHaveLength(1));
    expect(element(restored, ".settings .dialog__title").textContent).toBe("Vault");
  });
});
