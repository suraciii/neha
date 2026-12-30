// The Vault in Personal settings: the list with its groups and search, one
// entry's own page, adding a credential from the template the add menu names,
// editing metadata and readable fields, replacing or repairing a secret,
// removing an entry, and the read-only MCP credentials. Every write goes
// through the fake Space's command boundary, so a test reads what the client
// actually sent.
import { fireEvent, waitFor, within } from "@solidjs/testing-library";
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

type FieldControl = HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement;

async function openVault(): Promise<View> {
  const view = renderApp();
  await openSettingsSection(view, "Vault");
  await waitFor(() => expect(element(view, "[data-settings-vault]")).toBeTruthy());
  return view;
}

function rows(view: View): HTMLElement[] {
  return Array.from(view.baseElement.querySelectorAll<HTMLElement>("[data-vault-entry]"));
}

function row(view: View, label: string): HTMLElement {
  const found = rows(view).find(
    (known) => known.querySelector(".vault-entry__label")?.textContent === label,
  );
  if (!found) throw new Error(`no ${label} row in the Vault`);
  return found;
}

function listedLabels(view: View): (string | null | undefined)[] {
  return rows(view).map((known) => known.querySelector(".vault-entry__label")?.textContent);
}

// One entry's page, opened from its row.
function openEntry(view: View, label: string) {
  const trigger = row(view, label).querySelector<HTMLButtonElement>(".vault-entry__button");
  if (!trigger) throw new Error(`no ${label} button in the Vault`);
  flush(() => fireEvent.click(trigger));
}

function detail(view: View): HTMLElement {
  const found = view.baseElement.querySelector<HTMLElement>(".vault-detail");
  if (!found) throw new Error("no entry page on screen");
  return found;
}

function detailValue(view: View, title: string): string {
  const line = Array.from(
    view.baseElement.querySelectorAll<HTMLElement>(".vault-detail__row"),
  ).find((candidate) => candidate.querySelector("dt")?.textContent === title);
  if (!line) throw new Error(`no ${title} row on the entry page`);
  return line.querySelector("dd")?.textContent ?? "";
}

function detailAction(view: View, label: string): HTMLButtonElement {
  const found = Array.from(
    view.baseElement.querySelectorAll<HTMLButtonElement>(".vault-detail__action"),
  ).find((candidate) => candidate.textContent?.trim() === label);
  if (!found) throw new Error(`no ${label} action on the entry page`);
  return found;
}

// The page a create, edit, or replace form draws its body in.
function pageBody(view: View, kind: "create" | "edit" | "replace"): HTMLElement {
  const found = view.baseElement.querySelector<HTMLElement>(`[data-vault-${kind}]`);
  if (!found) throw new Error(`no Vault ${kind} page on screen`);
  return found;
}

// The page's own Back: the Settings head carries it when the Vault is embedded.
function backToVault(view: View) {
  const back =
    view.baseElement.querySelector<HTMLButtonElement>(".settings__back") ??
    view.baseElement.querySelector<HTMLButtonElement>(".subpage-head .page__back");
  if (!back) throw new Error("no Vault page Back");
  flush(() => fireEvent.click(back));
}

// The title of the open Vault page: the Settings head when it names the page,
// or the standalone page's own row.
function pageTitle(view: View): string {
  const title =
    view.baseElement.querySelector<HTMLElement>(".subpage-head h2") ??
    view.baseElement.querySelector<HTMLElement>(".settings .dialog__title");
  if (!title) throw new Error("no Vault page title on screen");
  return title.textContent ?? "";
}

function submitPage(view: View): HTMLButtonElement {
  const primary = view.baseElement.querySelector<HTMLButtonElement>(
    ".vault-page__foot .btn--primary",
  );
  if (!primary) throw new Error("no primary action on the Vault page");
  flush(() => fireEvent.click(primary));
  return primary;
}

function field(container: HTMLElement, name: string): FieldControl {
  const found = container.querySelector<FieldControl>(`[name="${name}"]`);
  if (!found) throw new Error(`no field ${name}`);
  return found;
}

function typeInto(control: HTMLElement, value: string) {
  flush(() => fireEvent.input(control, { target: { value } }));
}

function typed(container: HTMLElement, name: string, value: string) {
  typeInto(field(container, name), value);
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

type GroupName = "all" | "login" | "card" | "contact" | "secrets";

function group(view: View, name: GroupName): HTMLButtonElement {
  const found = view.baseElement.querySelector<HTMLButtonElement>(
    `.vault-group[data-group="${name}"]`,
  );
  if (!found) throw new Error(`no ${name} group in the Vault`);
  return found;
}

function groupCount(view: View, name: GroupName): string {
  const count = group(view, name).querySelector<HTMLElement>(".chip__count");
  if (!count) throw new Error(`no ${name} group count`);
  return count.textContent ?? "";
}

function chooseGroup(view: View, name: GroupName) {
  flush(() => fireEvent.click(group(view, name)));
}

// The add menu the toolbar's Add credential button opens.
function openAddMenu(view: View): HTMLElement {
  const trigger = view.baseElement.querySelector<HTMLButtonElement>(".vault__add");
  if (!trigger) throw new Error("no Add credential button in the Vault");
  flush(() => fireEvent.click(trigger));
  const menu = document.querySelector<HTMLElement>(".vault-add__pop");
  if (!menu) throw new Error("no add menu on screen");
  return menu;
}

// Choosing a template opens its form as a page; the page offers no switcher.
function pickTemplate(view: View, name: string) {
  const menu = openAddMenu(view);
  const item = Array.from(menu.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')).find(
    (candidate) => candidate.textContent?.trim() === name,
  );
  if (!item) throw new Error(`no ${name} template in the add menu`);
  flush(() => fireEvent.click(item));
}

function openSearch(view: View) {
  if (view.baseElement.querySelector(".vault__head-search input")) return;
  const trigger = view.baseElement.querySelector<HTMLButtonElement>('[aria-label="Search Vault"]');
  if (!trigger) throw new Error("no search button in the Vault");
  flush(() => fireEvent.click(trigger));
}

function searchInput(view: View): HTMLInputElement {
  return element<HTMLInputElement>(view, ".vault__head-search input, .vault-search__input input");
}

function searchScope(view: View): HTMLSelectElement {
  return element<HTMLSelectElement>(view, ".vault-toolbar__scope, .vault-search__scope");
}

// Lets the answers of reads that already started land before counting them.
async function settle() {
  for (let turn = 0; turn < 8; turn += 1) await Promise.resolve();
  await new Promise((resolve) => setTimeout(resolve, 0));
}

// The whole-Vault reads, not a Chat's Card reads that name their Chat.
function listReads(): number {
  return space.frames.filter(
    (frame) =>
      frame.name === "vault_list" &&
      (frame.args as { chat?: string } | undefined)?.chat === undefined,
  ).length;
}

// Every Bot the fake Space lists: Scout, Quill, and Sage.
function threeBots() {
  space.chats = [space.chat, space.otherChat, space.thirdChat];
}

describe("App Vault workspace", () => {
  it("lists the caller's entries with their values, Bots, and last use", async () => {
    space.vaultEntries = [
      { ...sshEntry, last_used: { at: "2026-11-01T09:33:00.000Z", bot: "b1", bot_name: "Scout" } },
      loginEntry,
      { ...loginEntry, entry: "e3", name: "old-key", label: "Old key", readable: false },
    ];
    const view = await openVault();

    await waitFor(() => expect(rows(view)).toHaveLength(3));
    expect(listedLabels(view)).toEqual(["Prod bastion", "Site login", "Old key"]);
    const ssh = row(view, "Prod bastion");
    // A row names the entry by the readable values, not by its type.
    expect(ssh.textContent).toContain("10.0.1.5 · 22 · ubuntu");
    expect(ssh.textContent).toContain("All Bots");
    // A write-only value never reaches a row.
    expect(ssh.textContent).not.toContain("PROD_BASTION_PRIVATE_KEY_FILE");
    expect(ssh.textContent).not.toContain("BEGIN KEY");
    expect(row(view, "Old key").textContent).toContain("Needs attention");
    expect(row(view, "Site login").textContent).not.toContain("Needs attention");
    expect(groupCount(view, "all")).toBe("3");
    expect(group(view, "all").classList.contains("chip--button")).toBe(true);

    // A row is the entry's way in: its page names the type, the values, the
    // hint, the granted Bots, the name a Bot uses, and the last use.
    openEntry(view, "Prod bastion");
    await waitFor(() => expect(detail(view)).toBeTruthy());
    expect(pageTitle(view)).toBe("SSH key");
    expect(element(view, ".vault-detail__name").textContent).toBe("Prod bastion");
    const shown = detail(view);
    expect(shown.textContent).toContain("prod-bastion");
    expect(shown.textContent).toContain("Reach the production bastion.");
    expect(shown.textContent).toContain("10.0.1.5");
    expect(shown.textContent).toContain("ubuntu");
    expect(detailValue(view, "Bots that may use it")).toBe("All current and future Bots");
    expect(detailValue(view, "Last used")).toContain("by Scout");
    expect(shown.textContent).not.toContain("PROD_BASTION_PRIVATE_KEY_FILE");
    expect(shown.textContent).not.toContain("BEGIN KEY");

    backToVault(view);
    await waitFor(() => expect(rows(view)).toHaveLength(3));

    // The reader's language reaches the section, its navigation, the rows, and
    // the entry page's own words.
    flush(() => setLocale("zh-CN"));
    await waitFor(() =>
      expect(element(view, ".vault .settings-section__title").textContent).toBe("凭证库"),
    );
    expect(row(view, "Prod bastion").querySelector(".vault-entry__scope")?.textContent).toBe(
      "全部 Bot",
    );
    expect(settingsSection(view, "凭证库").getAttribute("aria-current")).toBe("page");
    openEntry(view, "Prod bastion");
    await waitFor(() => expect(detail(view)).toBeTruthy());
    expect(pageTitle(view)).toBe("SSH 密钥");
    expect(detailValue(view, "主机")).toBe("10.0.1.5");
  });

  it("opens the add menu from its trigger with the down arrow", async () => {
    const view = await openVault();
    const trigger = view.baseElement.querySelector<HTMLButtonElement>(".vault__add");
    if (!trigger) throw new Error("no Add credential button in the Vault");
    expect(trigger.classList.contains("btn--primary")).toBe(true);
    expect(trigger.classList.contains("btn--sm")).toBe(true);
    expect(document.querySelector(".vault-add__pop")).toBeNull();

    flush(() => fireEvent.keyDown(trigger, { key: "ArrowDown" }));
    await waitFor(() => expect(document.querySelector(".vault-add__pop")).toBeTruthy());
    // The first entry takes the keyboard, so the list is usable without a click.
    expect(document.activeElement?.textContent?.trim()).toBe("Website login");
    expect(
      within(element<HTMLElement>(view, ".vault-add__pop"))
        .getAllByRole("menuitem")
        .map((item) => item.textContent?.trim()),
    ).toEqual([
      "Website login",
      "Payment card",
      "Contact",
      "Environment secret",
      "SSH key",
      "Database",
      "Custom",
    ]);
    expect(
      within(element<HTMLElement>(view, ".vault-add__pop")).getByRole("separator"),
    ).toBeTruthy();
  });

  it("starts the first credential from the template the add menu names", async () => {
    space.vaultEntries = [];
    const view = await openVault();
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain("No personal credentials yet"),
    );
    // Search stays folded away until the User asks for it.
    expect(view.baseElement.querySelector(".vault-search")).toBeNull();

    pickTemplate(view, "SSH key");
    await waitFor(() => expect(pageBody(view, "create")).toBeTruthy());
    // The menu chose the template; the form never offers another one.
    expect(pageTitle(view)).toBe("Add SSH key");
    expect(view.baseElement.querySelector('[name="vault_create_template"]')).toBeNull();
    const create = pageBody(view, "create");

    typed(create, "vault_create_label", "Prod bastion");
    expect((field(create, "vault_create_name") as HTMLInputElement).value).toBe("prod-bastion");
    typed(create, "vault_create_hint", "Reach the production bastion.");
    typed(create, "vault-create-field-host", "10.0.1.5");
    typed(create, "vault-create-field-username", "ubuntu");
    typed(create, "vault-create-field-private_key", "-----BEGIN KEY-----");
    // The form starts without granting a Bot; granting every Bot is one press.
    expect(create.textContent).toContain("No Bot can use it yet.");
    flush(() => fireEvent.click(within(create).getByRole("button", { name: "All Bots" })));
    expect(create.textContent).toContain("All current and future Bots");

    submitPage(view);
    await waitFor(() => expect(space.vaultSets).toHaveLength(1));
    const sent = space.vaultSets[0]!;
    // A built-in names its template and lets the Space resolve the schema; the
    // write-only field travels apart from the readable ones.
    expect(sent.template).toBe("ssh");
    expect(sent.schema).toBeNull();
    expect(sent.secrets).toEqual({ private_key: "-----BEGIN KEY-----" });
    expect(sent.values).toMatchObject({ host: "10.0.1.5", username: "ubuntu", port: 22 });
    expect(sent.bots).toBe("all");
    await waitFor(() => expect(view.baseElement.querySelector("[data-vault-create]")).toBeNull());
    await waitFor(() => expect(row(view, "Prod bastion")).toBeTruthy());
    expect(row(view, "Prod bastion").textContent).toContain("10.0.1.5 · 22 · ubuntu");
    // The count updates in the group that holds the new entry.
    expect(groupCount(view, "all")).toBe("1");
    expect(groupCount(view, "secrets")).toBe("1");
    expect(group(view, "secrets").getAttribute("aria-pressed")).toBe("false");
    expect(view.baseElement.querySelector(".vault-search")).toBeNull();
  });

  it("keeps search and filters when adding is cancelled and clears them after a save", async () => {
    threeBots();
    space.vaultEntries = [sshEntry, { ...loginEntry, bots: { chosen: ["b2"] } }];
    const view = await openVault();
    await waitFor(() => expect(rows(view)).toHaveLength(2));

    chooseGroup(view, "login");
    openSearch(view);
    await waitFor(() => expect(searchInput(view)).toBeTruthy());
    typeInto(searchInput(view), "site");
    flush(() => fireEvent.change(searchScope(view), { target: { value: "b2" } }));
    await waitFor(() => expect(listedLabels(view)).toEqual(["Site login"]));

    pickTemplate(view, "Environment secret");
    await waitFor(() => expect(pageBody(view, "create")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Cancel")));
    await waitFor(() => expect(view.baseElement.querySelector("[data-vault-create]")).toBeNull());
    // Cancelling returns to the list exactly as the User narrowed it.
    expect(searchInput(view).value).toBe("site");
    expect(searchScope(view).value).toBe("b2");
    expect(group(view, "login").getAttribute("aria-pressed")).toBe("true");

    pickTemplate(view, "Environment secret");
    await waitFor(() => expect(pageBody(view, "create")).toBeTruthy());
    const create = pageBody(view, "create");
    typed(create, "vault_create_label", "Work key");
    typed(create, "vault_create_hint", "For work.");
    typed(create, "vault-create-field-value", "fixture");
    submitPage(view);
    await waitFor(() => expect(row(view, "Work key")).toBeTruthy());
    // The saved entry is not hidden by the search, Bot filter, or group.
    expect(searchInput(view).value).toBe("");
    expect(group(view, "all").getAttribute("aria-pressed")).toBe("true");
    expect(groupCount(view, "secrets")).toBe("2");
  });

  it("points to a missing identifier and saves a new technical credential without granting any Bot", async () => {
    threeBots();
    const view = await openVault();
    await waitFor(() => expect(groupCount(view, "secrets")).toBe("0"));
    pickTemplate(view, "Environment secret");
    await waitFor(() => expect(pageBody(view, "create")).toBeTruthy());
    let create = pageBody(view, "create");
    typed(create, "vault_create_label", "工作凭据");
    submitPage(view);
    await waitFor(() => expect(document.activeElement).toBe(field(create, "vault_create_name")));
    create = pageBody(view, "create");
    expect(field(create, "vault-create-field-value").getAttribute("aria-invalid")).toBe("true");
    expect(space.vaultSets).toHaveLength(0);

    typed(create, "vault_create_name", "work-key");
    typed(create, "vault-create-field-value", "fixture");
    const draft = field(create, "vault-create-field-value") as HTMLInputElement;
    expect(draft.type).toBe("password");
    const reveal = create.querySelector<HTMLButtonElement>(
      'button[aria-label="Show entered Environment secret"]',
    );
    if (!reveal) throw new Error("missing draft visibility control");
    flush(() => fireEvent.click(reveal));
    expect(draft.type).toBe("text");
    expect(draft.value).toBe("fixture");
    expect(space.vaultSets).toHaveLength(0);
    flush(() => fireEvent.click(reveal));
    expect(draft.type).toBe("password");
    // A new technical credential grants no Bot until the User says so.
    expect(
      within(create).getByRole("button", { name: "Selected Bots", pressed: true }),
    ).toBeTruthy();
    expect(create.textContent).toContain("No Bot can use it yet.");
    submitPage(view);
    await waitFor(() => expect(space.vaultSets[0]?.bots).toEqual({ chosen: [] }));
    expect(space.vaultSets[0]?.hint).toBe("");
  });

  it("creates, edits, and replaces a payment card with local validation, derived metadata, and expiry badge", async () => {
    space.vaultEntries = [];
    const view = await openVault();
    chooseGroup(view, "card");
    await waitFor(() => expect(button(view, "Add Payment card")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Add Payment card")));
    await waitFor(() => expect(pageBody(view, "create")).toBeTruthy());
    const create = pageBody(view, "create");
    // Consumer card form hides the technical identifier field.
    expect(create.querySelector('[name="vault_create_name"]')).toBeNull();
    expect(create.textContent).toContain("Card details stay encrypted in your Space.");

    // Bad Luhn card number is rejected locally without sending a command.
    typed(create, "vault-create-field-card_number", "4242424242424243");
    typed(create, "vault-create-field-expiry", "0828");
    submitPage(view);
    await waitFor(() =>
      expect(create.textContent).toContain("Check the card number and try again."),
    );
    expect(space.vaultSets).toHaveLength(0);

    // Valid card with Chinese nickname auto-generates a valid ASCII slug and defaults to Primary Bot.
    typed(create, "vault-create-field-card_number", "4242424242424242");
    expect(create.querySelector(".vault-card-number__brand")?.textContent).toBe("Visa");
    typed(create, "vault-create-field-cvv", "123");
    typed(create, "vault_create_label", "旅行卡");
    submitPage(view);

    await waitFor(() => expect(space.vaultSets).toHaveLength(1));
    const sent = space.vaultSets[0]!;
    expect(sent.template).toBe("card");
    expect(sent.label).toBe("旅行卡");
    expect(sent.name).toMatch(/^[a-z0-9-]+$/);
    expect(sent.secrets).toEqual({ card_number: "4242424242424242", cvv: "123" });
    expect(sent.values).toEqual({ exp_month: 8, exp_year: 2028 });
    expect(sent.bots).toEqual({ chosen: ["b1"] });
    await waitFor(() => expect(row(view, "旅行卡")).toBeTruthy());
    expect(row(view, "旅行卡").textContent).toContain("Visa · •••• 4242 · 08/28");
    expect(groupCount(view, "card")).toBe("1");

    // Opening the card detail hides the technical slug and shows masked card + expiry.
    openEntry(view, "旅行卡");
    await waitFor(() => expect(detail(view)).toBeTruthy());
    expect(detailValue(view, "Card")).toBe("Visa · •••• 4242");
    expect(detailValue(view, "Expiry")).toBe("08/28");
    expect(detail(view).textContent).toContain("Replace card number or security code");
  });

  it("creates a custom credential with two fields, one secret", async () => {
    space.vaultEntries = [];
    const view = await openVault();
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain("No personal credentials yet"),
    );
    pickTemplate(view, "Custom");
    await waitFor(() => expect(pageBody(view, "create")).toBeTruthy());
    const create = pageBody(view, "create");

    typed(create, "vault_create_label", "Deploy hook");
    typed(create, "vault_create_hint", "Call the deploy hook.");
    typed(create, "vault_custom_key_1", "token");
    typed(create, "vault_custom_title_1", "Token");
    flush(() => fireEvent.click(field(create, "vault_custom_secret_1")));
    flush(() => fireEvent.click(field(create, "vault_custom_required_1")));
    flush(() => fireEvent.click(buttonIn(create, "Add field")));
    typed(create, "vault_custom_key_2", "endpoint");
    typed(create, "vault_custom_title_2", "Endpoint");
    typed(create, "vault-create-field-token", "s3cret-token");
    typed(create, "vault-create-field-endpoint", "https://deploy.example.com");
    // The live preview marks the required field before a save ever sends a
    // schema: the builder derives the mark from the rows as they stand.
    expect(
      field(create, "vault-create-field-token")
        .closest(".vault-field")
        ?.querySelector(".vault-field__required"),
    ).toBeTruthy();
    expect(
      field(create, "vault-create-field-endpoint")
        .closest(".vault-field")
        ?.querySelector(".vault-field__required"),
    ).toBeNull();

    submitPage(view);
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

  it("saves a public-only custom schema and refuses a broken key", async () => {
    space.vaultEntries = [];
    const view = await openVault();
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain("No personal credentials yet"),
    );
    pickTemplate(view, "Custom");
    await waitFor(() => expect(pageBody(view, "create")).toBeTruthy());
    const create = pageBody(view, "create");

    typed(create, "vault_create_label", "Broken credential");
    typed(create, "vault_create_hint", "Exercise the builder's checks.");
    typed(create, "vault_custom_key_1", "Bad-Key");
    typed(create, "vault_custom_title_1", "Bad key");
    flush(() => fireEvent.click(buttonIn(create, "Add field")));
    typed(create, "vault_custom_key_2", "endpoint");
    typed(create, "vault_custom_title_2", "Endpoint");

    submitPage(view);
    await waitFor(() =>
      expect(create.textContent).toContain(
        "A key starts with a letter and holds lower-case letters, digits, or underscores.",
      ),
    );
    expect(space.vaultSets).toEqual([]);

    typed(create, "vault_custom_key_1", "bad_key");
    submitPage(view);
    await waitFor(() => expect(space.vaultSets).toHaveLength(1));
    const sent = space.vaultSets[0]!;
    expect(sent.template).toBe("custom");
    expect(sent.schema?.fields).toEqual([
      { key: "bad_key", title: "Bad key", type: "string" },
      { key: "endpoint", title: "Endpoint", type: "string" },
    ]);
    expect(sent.secrets ?? {}).toEqual({});
    expect(sent.values ?? {}).toEqual({});
    await waitFor(() => expect(row(view, "Broken credential")).toBeTruthy());
  });

  it("searches label, name, hint, and readable values", async () => {
    space.vaultEntries = [sshEntry, loginEntry];
    const view = await openVault();
    await waitFor(() => expect(rows(view)).toHaveLength(2));

    openSearch(view);
    await waitFor(() => expect(searchInput(view)).toBeTruthy());
    typeInto(searchInput(view), "10.0.1.5");
    await waitFor(() => expect(listedLabels(view)).toEqual(["Prod bastion"]));
    // Every group counts the entries the search reaches, so a narrow answer
    // still says where it looked.
    expect(groupCount(view, "all")).toBe("1");
    expect(groupCount(view, "login")).toBe("0");

    typeInto(searchInput(view), "sign in");
    await waitFor(() => expect(listedLabels(view)).toEqual(["Site login"]));

    typeInto(searchInput(view), "prod-bastion");
    await waitFor(() => expect(listedLabels(view)).toEqual(["Prod bastion"]));

    typeInto(searchInput(view), "nothing-matches");
    await waitFor(() => expect(view.baseElement.textContent).toContain("No matching credentials"));
    expect(searchInput(view).value).toBe("nothing-matches");
    flush(() => fireEvent.click(button(view, "Clear filters")));
    await waitFor(() => expect(listedLabels(view)).toEqual(["Prod bastion", "Site login"]));
    expect(searchInput(view).value).toBe("");
  });

  it("narrows by group, Bot scope, and an unreadable row", async () => {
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

    // SSH keys belong to Secrets.
    expect(group(view, "secrets").getAttribute("aria-pressed")).toBe("false");
    chooseGroup(view, "secrets");
    await waitFor(() => expect(listedLabels(view)).toEqual(["Prod bastion"]));
    expect(group(view, "secrets").getAttribute("aria-pressed")).toBe("true");
    chooseGroup(view, "login");
    await waitFor(() => expect(listedLabels(view)).toEqual(["Site login", "Paused"]));
    chooseGroup(view, "all");
    await waitFor(() => expect(rows(view)).toHaveLength(3));

    // A Bot scope keeps every entry a Bot may use, including the shared ones.
    openSearch(view);
    await waitFor(() => expect(searchScope(view)).toBeTruthy());
    flush(() => fireEvent.change(searchScope(view), { target: { value: "b2" } }));
    await waitFor(() => expect(listedLabels(view)).toEqual(["Prod bastion", "Site login"]));
    expect(row(view, "Site login").textContent).toContain("Bots: Quill");

    // A Bot-only filter stays visible after the entry page and still narrows.
    openEntry(view, "Site login");
    await waitFor(() => expect(detail(view)).toBeTruthy());
    backToVault(view);
    await waitFor(() => expect(searchScope(view).value).toBe("b2"));
    expect(listedLabels(view)).toEqual(["Prod bastion", "Site login"]);

    flush(() => fireEvent.change(searchScope(view), { target: { value: "none" } }));
    await waitFor(() => expect(listedLabels(view)).toEqual(["Paused"]));

    flush(() => fireEvent.change(searchScope(view), { target: { value: "all" } }));
    await waitFor(() => expect(rows(view)).toHaveLength(3));
    // A value the Space cannot open says so on its row, and the page that
    // repairs it names the same state.
    expect(row(view, "Paused").querySelector(".vault-entry__warn")?.textContent).toContain(
      "Needs attention",
    );
  });

  it("counts every group the search reaches and clears the search and group together", async () => {
    mobile();
    space.vaultEntries = [sshEntry, loginEntry];
    const view = await openVault();
    await waitFor(() => expect(rows(view)).toHaveLength(2));
    expect(group(view, "all").getAttribute("aria-pressed")).toBe("true");

    chooseGroup(view, "secrets");
    await waitFor(() => expect(listedLabels(view)).toEqual(["Prod bastion"]));
    // The count is of everything the search reaches, not of the rows the
    // chosen group leaves.
    expect(groupCount(view, "login")).toBe("1");
    expect(groupCount(view, "all")).toBe("2");

    openSearch(view);
    await waitFor(() => expect(searchInput(view)).toBeTruthy());
    typeInto(searchInput(view), "site");
    await waitFor(() => expect(view.baseElement.textContent).toContain("No matching credentials"));
    expect(groupCount(view, "all")).toBe("1");
    expect(groupCount(view, "secrets")).toBe("0");

    flush(() => fireEvent.click(button(view, "Clear filters")));
    await waitFor(() => expect(listedLabels(view)).toEqual(["Prod bastion", "Site login"]));
    expect(group(view, "all").getAttribute("aria-pressed")).toBe("true");
    expect(view.baseElement.querySelector(".vault-search")).toBeNull();
  });

  it("distinguishes same-name Bots without silently dropping an unavailable grant", async ({
    onTestFinished,
  }) => {
    threeBots();
    const original = space.otherBot.name;
    onTestFinished(() => {
      space.otherBot.name = original;
    });
    space.otherBot.name = space.bot.name;
    const bots = { chosen: ["b2", "hidden-peer"] };
    space.vaultEntries = [{ ...sshEntry, bots }];
    const view = await openVault();
    await waitFor(() => expect(row(view, "Prod bastion").textContent).toContain("Unavailable (1)"));
    openEntry(view, "Prod bastion");
    await waitFor(() =>
      expect(detailValue(view, "Bots that may use it")).toContain("Unavailable (1)"),
    );
    flush(() => fireEvent.click(detailAction(view, "Edit")));
    const edit = pageBody(view, "edit");
    expect(edit.textContent).not.toContain("hidden-peer");
    const choices = within(edit).getAllByRole("checkbox", { name: /Scout/ });
    expect(choices).toHaveLength(2);
    expect(choices[0]?.closest("label")?.textContent).not.toBe(
      choices[1]?.closest("label")?.textContent,
    );
    const unavailable = within(edit).getByRole("checkbox", {
      name: "Unavailable Bot",
      checked: true,
    });
    flush(() => fireEvent.click(field(edit, "vault_edit_bot_b1")));
    expect((unavailable as HTMLInputElement).checked).toBe(true);
    flush(() => fireEvent.click(unavailable));
    submitPage(view);
    await waitFor(() =>
      expect(space.vaultUpdates[0]).toMatchObject({
        expected_bots: bots,
        bots: { chosen: ["b2", "b1"] },
      }),
    );
  });

  it("edits metadata, Bots, and readable fields on the entry's page", async () => {
    threeBots();
    space.vaultEntries = [{ ...sshEntry }];
    const view = await openVault();
    await waitFor(() => expect(rows(view)).toHaveLength(1));

    openEntry(view, "Prod bastion");
    await waitFor(() => expect(detail(view)).toBeTruthy());
    flush(() => fireEvent.click(detailAction(view, "Edit")));
    await waitFor(() => expect(pageBody(view, "edit")).toBeTruthy());
    const edit = pageBody(view, "edit");
    expect(edit.classList.contains("vault-form")).toBe(true);
    typed(edit, "vault_edit_label", "Prod bastion (new)");
    typed(edit, "vault_edit_hint", "Reach the new bastion.");
    typed(edit, "vault-edit-field-host", "10.2.2.2");
    // The Bots choice starts at every Bot. Narrow it to specific Bots.
    flush(() => fireEvent.click(within(edit).getByRole("button", { name: "Selected Bots" })));
    await waitFor(() => expect(field(edit, "vault_edit_bot_b1")).toBeTruthy());
    flush(() => fireEvent.click(field(edit, "vault_edit_bot_b1")));
    flush(() => fireEvent.click(field(edit, "vault_edit_bot_b3")));
    // Returning from global access must not silently expand the selected subset.
    flush(() => fireEvent.click(within(edit).getByRole("button", { name: "All Bots" })));
    flush(() => fireEvent.click(within(edit).getByRole("button", { name: "Selected Bots" })));

    submitPage(view);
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
    await waitFor(() =>
      expect(element(view, ".vault-detail__name").textContent).toBe("Prod bastion (new)"),
    );
    expect(detailValue(view, "Bots that may use it")).toBe("Quill");

    backToVault(view);
    await waitFor(() => expect(row(view, "Prod bastion (new)")).toBeTruthy());
    expect(row(view, "Prod bastion (new)").textContent).toContain("Bots: Quill");
  });

  it("replaces a secret with empty inputs and an explicit optional clear", async () => {
    space.vaultEntries = [{ ...sshEntry }];
    const view = await openVault();
    await waitFor(() => expect(rows(view)).toHaveLength(1));

    openEntry(view, "Prod bastion");
    await waitFor(() => expect(detail(view)).toBeTruthy());
    flush(() => fireEvent.click(detailAction(view, "Replace value")));
    await waitFor(() => expect(pageBody(view, "replace")).toBeTruthy());
    const replace = pageBody(view, "replace");
    // Every secret input opens empty: a saved secret is never read back.
    expect((field(replace, "vault-replace-field-private_key") as HTMLTextAreaElement).value).toBe(
      "",
    );
    typed(replace, "vault-replace-field-private_key", "-----BEGIN NEW KEY-----");
    flush(() => fireEvent.click(field(replace, "vault_replace_clear_passphrase")));
    submitPage(view);

    await waitFor(() => expect(space.vaultReplacements).toHaveLength(1));
    expect(space.vaultReplacements[0]).toEqual({
      entry: "e1",
      secrets: { private_key: "-----BEGIN NEW KEY-----", passphrase: "" },
    });
    await waitFor(() => expect(view.baseElement.querySelector("[data-vault-replace]")).toBeNull());
    expect(detail(view)).toBeTruthy();
  });

  it("replaces the value a record written before schemas holds", async () => {
    const legacy: VaultEntry = {
      entry: "e8",
      kind: "secret",
      name: "old-key",
      label: "Old key",
      hint: "Written before schemas existed.",
      bots: "all",
      template: null,
      schema: null,
      values: {},
      variables: [{ field: "value", variable: "OLD_KEY_VALUE", file: false }],
      readable: true,
      last_used: null,
      owner: "u1",
    };
    space.vaultEntries = [legacy];
    const view = await openVault();
    await waitFor(() => expect(rows(view)).toHaveLength(1));
    expect(groupCount(view, "secrets")).toBe("1");
    expect(groupCount(view, "card")).toBe("0");

    openEntry(view, "Old key");
    await waitFor(() => expect(detail(view)).toBeTruthy());
    // A record written before schemas holds one sealed value, so the entry page
    // still offers its replacement.
    flush(() => fireEvent.click(detailAction(view, "Replace value")));
    await waitFor(() => expect(pageBody(view, "replace")).toBeTruthy());
    typed(pageBody(view, "replace"), "vault_replace_value", "sk-legacy-replaced");
    submitPage(view);

    await waitFor(() => expect(space.vaultReplacements).toHaveLength(1));
    expect(space.vaultReplacements[0]).toEqual({
      entry: "e8",
      value: "sk-legacy-replaced",
    });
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

    openEntry(view, "Broken key");
    await waitFor(() => expect(detail(view)).toBeTruthy());
    expect(detail(view).textContent).toContain("Needs attention");
    flush(() => fireEvent.click(detailAction(view, "Replace secret")));
    await waitFor(() => expect(pageBody(view, "replace")).toBeTruthy());
    const replace = pageBody(view, "replace");
    // The value cannot be opened, so the form says how to repair it and offers
    // no partial clear that would rotate a value it could not read.
    expect(replace.textContent).toContain("This entry cannot be read.");
    expect(replace.querySelector('[name="vault_replace_clear_passphrase"]')).toBeNull();

    // The optional secret alone cannot repair the entry: the required one is
    // still missing, so the write never leaves the page.
    typed(replace, "vault-replace-field-passphrase", "only-the-optional");
    const primary = view.baseElement.querySelector<HTMLButtonElement>(
      ".vault-page__foot .btn--primary",
    );
    expect(primary?.disabled).toBe(true);
    submitPage(view);
    expect(space.vaultReplacements).toEqual([]);
    expect(pageBody(view, "replace")).toBeTruthy();

    typed(replace, "vault-replace-field-private_key", "-----BEGIN REPAIRED KEY-----");
    submitPage(view);
    await waitFor(() => expect(space.vaultReplacements).toHaveLength(1));
    expect(space.vaultReplacements[0]).toEqual({
      entry: "e9",
      secrets: {
        private_key: "-----BEGIN REPAIRED KEY-----",
        passphrase: "only-the-optional",
      },
    });
    await waitFor(() => expect(view.baseElement.querySelector("[data-vault-replace]")).toBeNull());
    await waitFor(() => expect(detail(view).textContent).not.toContain("Needs attention"));
  });

  it("removes an entry after a second press and says so", async () => {
    space.vaultEntries = [{ ...sshEntry }];
    const view = await openVault();
    await waitFor(() => expect(rows(view)).toHaveLength(1));

    openSearch(view);
    await waitFor(() => expect(searchInput(view)).toBeTruthy());
    typeInto(searchInput(view), "bastion");
    await waitFor(() => expect(listedLabels(view)).toEqual(["Prod bastion"]));
    openEntry(view, "Prod bastion");
    await waitFor(() => expect(detail(view)).toBeTruthy());
    flush(() => fireEvent.click(detailAction(view, "Remove")));
    expect(space.vaultRemoves).toEqual([]);
    await waitFor(() => expect(button(view, "Remove entry?")).toBeTruthy());
    expect(detail(view).textContent).toContain(
      "This removes prod-bastion and its saved value. Bots can no longer use it.",
    );
    flush(() => fireEvent.click(button(view, "Remove entry?")));
    await waitFor(() => expect(space.vaultRemoves).toEqual(["e1"]));
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain("No personal credentials yet"),
    );
    expect(rows(view)).toHaveLength(0);
    expect(view.baseElement.querySelector(".vault__note")?.textContent).toBe("Credential removed");

    // The last search must not hide the next credential once the list returns.
    space.vaultEntries = [loginEntry];
    record("neha.vault.saved", loginEntry);
    await waitFor(() => expect(listedLabels(view)).toEqual(["Site login"]));
    expect(searchInput(view).value).toBe("");
  });

  it("shows the MCP servers that hold a credential and nothing else", async () => {
    const view = await openVault();
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-vault-mcp="s1"]')).toBeTruthy(),
    );
    expect(view.baseElement.textContent).toContain("No personal credentials yet");
    // An empty Vault still names all five groups; plugin credentials add to none.
    await waitFor(() => expect(groupCount(view, "all")).toBe("0"));
    for (const name of ["login", "card", "contact", "secrets"] as const) {
      expect(groupCount(view, name)).toBe("0");
    }
    expect(group(view, "secrets").textContent).toContain("Secrets");
    expect(view.baseElement.querySelector(".vault-search__scope")).toBeNull();
    expect(view.baseElement.querySelector('[data-vault-mcp="s3"]')).toBeTruthy();
    expect(view.baseElement.querySelector('[data-vault-mcp="s2"]')).toBeNull();
    expect(view.baseElement.textContent).toContain("Plugin credentials");
    expect(view.baseElement.textContent).toContain("Space credential");
    expect(view.baseElement.textContent).toContain("Connected");

    flush(() => fireEvent.click(button(view, "Manage in Plugins")));
    await waitFor(() => expect(element(view, ".library__head h1").textContent).toBe("Plugins"));
    expect(view.baseElement.querySelector(".settings")).toBeNull();
  });

  it("hides the MCP section when no server holds a credential", async () => {
    space.servers = [];
    const view = await openVault();
    await waitFor(() => expect(space.asked).toContain("mcp_list"));
    expect(view.baseElement.querySelector(".vault-mcp")).toBeNull();
    expect(view.baseElement.textContent).not.toContain("Plugin credentials");
  });

  it("keeps a failed read distinct, retries it, and refreshes on record events", async () => {
    space.refuse.vault_list = new ProtocolError("internal", "the Space refused the read");
    const view = await openVault();
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain("The Vault could not be refreshed."),
    );
    expect(view.baseElement.textContent).not.toContain("No personal credentials yet");
    // A failed first read is not an empty Vault: no zero counts, no loading line.
    expect(view.baseElement.querySelector(".vault-groups")).toBeNull();
    expect(view.baseElement.textContent).not.toContain("Loading credentials…");

    space.refuse.vault_list = undefined;
    flush(() => fireEvent.click(button(view, "Try again")));
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain("No personal credentials yet"),
    );
    expect(groupCount(view, "all")).toBe("0");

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
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain("No personal credentials yet"),
    );
    pickTemplate(view, "Custom");
    await waitFor(() => expect(pageBody(view, "create")).toBeTruthy());
    const create = pageBody(view, "create");

    const key = field(create, "vault_custom_key_1") as HTMLInputElement;
    key.focus();
    for (const typedSoFar of ["r", "re", "reg", "regi", "regio", "region"]) {
      fireEvent.input(key, { target: { value: typedSoFar } });
      flush();
      // A re-created row would drop the focus and the next character.
      expect(document.activeElement).toBe(key);
      expect(field(create, "vault_custom_key_1")).toBe(key);
    }
    expect(key.value).toBe("region");
  });

  it("keeps a public text field's choices and clears them for a secret", async () => {
    space.vaultEntries = [];
    const view = await openVault();
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain("No personal credentials yet"),
    );
    pickTemplate(view, "Custom");
    await waitFor(() => expect(pageBody(view, "create")).toBeTruthy());
    const create = pageBody(view, "create");

    typed(create, "vault_custom_key_1", "engine");
    typed(create, "vault_custom_title_1", "Engine");
    typed(create, "vault_custom_choices_1", "postgres, mysql");
    // Editing another property of the row leaves the choices alone.
    typed(create, "vault_custom_title_1", "Engine type");
    expect((field(create, "vault_custom_choices_1") as HTMLInputElement).value).toBe(
      "postgres, mysql",
    );

    flush(() => fireEvent.click(field(create, "vault_custom_secret_1")));
    expect(create.querySelector('[name="vault_custom_choices_1"]')).toBeNull();
    flush(() => fireEvent.click(field(create, "vault_custom_secret_1")));
    // A secret field carries no enum, so the choices are gone on the way back.
    expect((field(create, "vault_custom_choices_1") as HTMLInputElement).value).toBe("");
  });

  it("fills a custom field's default without typing and accepts a decimal step", async () => {
    space.vaultEntries = [];
    const view = await openVault();
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain("No personal credentials yet"),
    );
    pickTemplate(view, "Custom");
    await waitFor(() => expect(pageBody(view, "create")).toBeTruthy());
    const create = pageBody(view, "create");

    typed(create, "vault_create_label", "Ratio credential");
    typed(create, "vault_create_hint", "Hold a ratio.");
    typed(create, "vault_custom_key_1", "ratio");
    typed(create, "vault_custom_title_1", "Ratio");
    choose(create, "vault_custom_type_1", "number");
    typed(create, "vault_custom_default_1", "1.5");
    flush(() => fireEvent.click(field(create, "vault_custom_required_1")));
    flush(() => fireEvent.click(buttonIn(create, "Add field")));
    typed(create, "vault_custom_key_2", "token");
    typed(create, "vault_custom_title_2", "Token");
    flush(() => fireEvent.click(field(create, "vault_custom_secret_2")));

    const ratio = field(create, "vault-create-field-ratio") as HTMLInputElement;
    // The value input is named for the field, and a decimal starts at the
    // field's declared default.
    expect(ratio.getAttribute("aria-label")).toBe("Value for Ratio");
    expect(ratio.getAttribute("step")).toBe("any");
    expect(ratio.value).toBe("1.5");
    typed(create, "vault-create-field-token", "s3cret-token");

    submitPage(view);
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

    openEntry(view, "Prod bastion");
    await waitFor(() => expect(detail(view)).toBeTruthy());
    flush(() => fireEvent.click(detailAction(view, "Remove")));
    await waitFor(() => expect(button(view, "Remove entry?")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Remove entry?")));
    await waitFor(() => expect(view.baseElement.querySelector('[role="alert"]')).toBeTruthy());
    expect(view.baseElement.querySelector('[role="alert"]')?.textContent).toBe(
      "There is a problem with that value.",
    );
    // The refusal leaves the entry in place and writes nothing.
    expect(space.vaultRemoves).toEqual([]);
    backToVault(view);
    await waitFor(() => expect(row(view, "Prod bastion")).toBeTruthy());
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
    // The record's refresh runs after its coalescing window closes.
    await waitFor(() => expect(listReads()).toBe(2));
    await settle();
    // The record refreshed the shared listing; the page did not read it again.
    expect(listReads()).toBe(2);
  });

  it("recovers a stale Bots conflict by loading the latest access and saving again", async () => {
    threeBots();
    space.vaultEntries = [{ ...sshEntry }];
    const view = await openVault();
    await waitFor(() => expect(rows(view)).toHaveLength(1));
    const before = listReads();

    openEntry(view, "Prod bastion");
    await waitFor(() => expect(detail(view)).toBeTruthy());
    flush(() => fireEvent.click(detailAction(view, "Edit")));
    await waitFor(() => expect(pageBody(view, "edit")).toBeTruthy());
    const edit = pageBody(view, "edit");
    typed(edit, "vault_edit_label", "Prod bastion (new)");
    // The User narrows the entry to Quill and Sage, but another client moves
    // the Bots to Sage alone before this write lands.
    flush(() => fireEvent.click(within(edit).getByRole("button", { name: "Selected Bots" })));
    await waitFor(() => expect(field(edit, "vault_edit_bot_b1")).toBeTruthy());
    flush(() => fireEvent.click(field(edit, "vault_edit_bot_b1")));
    space.vaultEntries[0]!.bots = { chosen: ["b3"] };
    submitPage(view);

    await waitFor(() =>
      expect(pageBody(view, "edit").textContent).toContain("the Vault entry's Bots changed"),
    );
    // The refused write refreshed the listing; the draft the User typed stays.
    expect((field(pageBody(view, "edit"), "vault_edit_label") as HTMLInputElement).value).toBe(
      "Prod bastion (new)",
    );
    // The refusal read the listing again and offered the latest access.
    await waitFor(() => expect(listReads()).toBe(before + 1));
    expect(space.vaultUpdates).toHaveLength(1);
    await waitFor(() => expect(pageBody(view, "edit").textContent).toContain("Load latest access"));

    // Loading the latest adopts the other client's Bots without touching the
    // label draft the User typed.
    flush(() => fireEvent.click(button(view, "Load latest access")));
    const recovered = pageBody(view, "edit");
    await waitFor(() =>
      expect((field(recovered, "vault_edit_bot_b3") as HTMLInputElement).checked).toBe(true),
    );
    expect((field(recovered, "vault_edit_bot_b1") as HTMLInputElement).checked).toBe(false);
    expect((field(recovered, "vault_edit_bot_b2") as HTMLInputElement).checked).toBe(false);
    expect((field(recovered, "vault_edit_label") as HTMLInputElement).value).toBe(
      "Prod bastion (new)",
    );
    // The refusal is answered: the error strip and the conflict card leave with
    // the latest access the form adopted.
    await waitFor(() => expect(pageBody(view, "edit").querySelector(".vault-conflict")).toBeNull());
    expect(pageBody(view, "edit").querySelector('[role="alert"]')).toBeNull();

    submitPage(view);
    await waitFor(() => expect(space.vaultUpdates).toHaveLength(2));
    // The second write is based on the latest list and changes no Bots, so the
    // other client's change survives this save.
    expect(space.vaultUpdates[1]).toEqual({
      entry: "e1",
      label: "Prod bastion (new)",
      expected_bots: { chosen: ["b3"] },
    });
    await waitFor(() => expect(view.baseElement.querySelector("[data-vault-edit]")).toBeNull());
    expect(space.vaultEntries[0]?.label).toBe("Prod bastion (new)");
    expect(space.vaultEntries[0]?.bots).toEqual({ chosen: ["b3"] });
    // The conflict read and the saved entry's event each read the listing once.
    await waitFor(() => expect(listReads()).toBe(before + 2));
  });

  it("follows a delivered entry's last use without a second read", async () => {
    space.vaultEntries = [{ ...sshEntry }];
    const view = await openVault();
    await waitFor(() => expect(rows(view)).toHaveLength(1));
    // Let the session's calibration reads finish, so the event lands on a
    // settled page rather than being replayed over an answer still arriving.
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
    // The failed refresh leaves the entries the User was reading.
    await waitFor(() => expect(button(view, "Try again")).toBeTruthy());
    expect(listedLabels(view)).toEqual(["Site login"]);
    expect(view.baseElement.textContent).not.toContain("No personal credentials yet");

    // The next answer replaces them, so the failed read did not freeze the list.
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
    flush(() => fireEvent.click(element(view, ".settings__back")));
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
      await waitFor(() => expect(pageBody(view, "edit")).toBeTruthy());
      typed(pageBody(view, "edit"), "vault_edit_label", "Pending rename");
      submitPage(view);
      const back = view.baseElement.querySelector<HTMLButtonElement>(".settings__back");
      await waitFor(() => expect(back?.disabled).toBe(true));
      flush(() => fireEvent.click(back as HTMLButtonElement));
      await Promise.resolve();
      expect(pageBody(view, "edit")).toBeTruthy();
      expect(view.baseElement.querySelector(".dialog.settings")).toBeTruthy();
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
    await waitFor(() => expect(view.baseElement.querySelector(".vault-detail")).toBeNull());
    expect(view.baseElement.querySelector(".dialog.settings")).toBeTruthy();

    openEntry(view, "Prod bastion");
    await waitFor(() => expect(detail(view)).toBeTruthy());
    flush(() => fireEvent.click(detailAction(view, "Edit")));
    await waitFor(() => expect(pageBody(view, "edit")).toBeTruthy());
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(view.baseElement.querySelector("[data-vault-edit]")).toBeNull());
    expect(detail(view)).toBeTruthy();
    expect(view.baseElement.querySelector(".dialog.settings")).toBeTruthy();
  });

  it("allows editing an expired card's metadata and rotating CVV without re-entering card number", async () => {
    const expiredCard: VaultEntry = {
      entry: "e-card-exp",
      kind: "secret",
      name: "visa-4242",
      label: "Old travel card",
      hint: "",
      bots: { chosen: ["b1"] },
      template: "card",
      schema: null,
      values: {
        brand: "Visa",
        last4: "4242",
        exp_month: 1,
        exp_year: 2020,
        cardholder_name: "Ada Lovelace",
      },
      variables: [],
      readable: true,
      last_used: null,
      owner: "u1",
    };
    space.vaultEntries = [expiredCard];
    const view = await openVault();
    await waitFor(() => expect(row(view, "Old travel card")).toBeTruthy());
    expect(row(view, "Old travel card").textContent).toContain("Expired");

    // Editing nickname on an expired card must not be blocked by the unchanged past expiry.
    openEntry(view, "Old travel card");
    await waitFor(() => expect(detail(view)).toBeTruthy());
    flush(() => fireEvent.click(detailAction(view, "Edit")));
    await waitFor(() => expect(pageBody(view, "edit")).toBeTruthy());
    const edit = pageBody(view, "edit");
    typed(edit, "vault_edit_label", "Archived travel card");
    submitPage(view);
    await waitFor(() => expect(space.vaultUpdates).toHaveLength(1));
    expect(space.vaultUpdates[0]).toEqual({
      entry: "e-card-exp",
      label: "Archived travel card",
      expected_bots: { chosen: ["b1"] },
    });
    await waitFor(() => expect(detail(view)).toBeTruthy());

    // Partial replacement on a readable card lets the User update only CVV
    // without marking card_number required, rejects invalid Luhn, and lets an
    // explicit CVV clear override an invalid draft.
    flush(() => fireEvent.click(detailAction(view, "Replace card number or security code")));
    await waitFor(() => expect(pageBody(view, "replace")).toBeTruthy());
    const replace = pageBody(view, "replace");
    expect(
      field(replace, "vault-replace-field-card_number").getAttribute("aria-required"),
    ).toBeNull();

    typed(replace, "vault-replace-field-card_number", "4242424242424243");
    submitPage(view);
    await waitFor(() =>
      expect(replace.textContent).toContain("Check the card number and try again."),
    );
    expect(space.vaultReplacements).toHaveLength(0);

    typed(replace, "vault-replace-field-card_number", "");
    typed(replace, "vault-replace-field-cvv", "789");
    submitPage(view);
    await waitFor(() => expect(space.vaultReplacements).toHaveLength(1));
    expect(space.vaultReplacements[0]).toEqual({
      entry: "e-card-exp",
      secrets: { cvv: "789" },
    });
  });

  it("avoids Space-reserved env prefixes when auto-generating consumer login slugs", async () => {
    space.vaultEntries = [];
    const view = await openVault();
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain("No personal credentials yet"),
    );
    pickTemplate(view, "Website login");
    await waitFor(() => expect(pageBody(view, "create")).toBeTruthy());
    const create = pageBody(view, "create");
    typed(create, "vault-create-field-url", "https://neha.ai/login");
    typed(create, "vault-create-field-username", "ada");
    typed(create, "vault-create-field-password", "s3cret");
    submitPage(view);
    await waitFor(() => expect(space.vaultSets).toHaveLength(1));
    expect(space.vaultSets[0]?.name).toBe("login-neha-ai");
    expect(space.vaultSets[0]?.label).toBe("neha.ai");
    expect(space.vaultSets[0]?.hint).toBe("");
  });

  it("restores a legacy standalone Vault route inside Settings", async () => {
    history.replaceState({ view: "vault", settings: false }, "");
    mobile();
    space.vaultEntries = [{ ...sshEntry }];
    const restored = renderApp();
    await waitFor(() => expect(rows(restored)).toHaveLength(1));
    await waitFor(() =>
      expect(element(restored, ".settings .dialog__title").textContent).toBe("Vault"),
    );
  });
});
