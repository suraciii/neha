// Direct VaultPage slice tests backed by an isolated fake Space.
// Covers listing, groups, search, Bot scope, add menu, built-in and custom
// creation, payment card validation/expiry, detail view, editing, same-name
// Bots, conflict recovery, secret replacement/repair, removal, MCP credentials,
// and error recovery with zero CSS class selectors.
import { fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush, Show } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { Bot, Commands, VaultEntry } from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { createFakeSpace } from "@/test/fakeSpace";
import { VAULT_LOGIN_SCHEMA, VAULT_SSH_SCHEMA } from "@/test/fakeSpace/vault";
import { button, mobile, stubApi, useView, type View } from "@/test/view";
import type { VaultReadStatus } from "../model/workspace";
import VaultPage, { type VaultHead } from "./VaultPage";

const fake = createFakeSpace();
useView(fake.space);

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
type GroupName = "all" | "login" | "card" | "contact" | "secrets";

interface RenderVaultOptions {
  bots?: Bot[];
}

async function openVault(options: RenderVaultOptions = {}) {
  stubApi({ space: fake.space });
  const commands = fake.createCommands() as unknown as Commands;
  const [entries, setEntries] = createSignal<VaultEntry[]>([]);
  const [status, setStatus] = createSignal<VaultReadStatus>("idle");
  const [mcpEvents] = createSignal(0);
  const [head, setHead] = createSignal<VaultHead | null>(null);
  const onOpenPlugins = vi.fn();
  const bots = options.bots ?? [fake.space.bot];

  const refresh = async (): Promise<"ready" | "error" | "superseded"> => {
    try {
      const result = await commands.command("vault_list", {});
      setEntries(result.entries);
      setStatus("ready");
      return "ready";
    } catch {
      setStatus("error");
      return "error";
    }
  };
  fake.space.handlers = {
    onEvent: (event) => {
      if (event.kind.startsWith("neha.vault.")) void refresh();
    },
  };

  const view = render(() => (
    <div>
      <Show when={head()}>
        {(current) => (
          <header data-vault-head>
            <Show when={current().onBack}>
              {(onBack) => (
                <button
                  type="button"
                  aria-label={t("settings.back")}
                  disabled={current().backDisabled}
                  onClick={() => onBack()()}
                >
                  {t("settings.back")}
                </button>
              )}
            </Show>
            <h1>{current().title}</h1>
            {current().action}
          </header>
        )}
      </Show>
      <VaultPage
        mcpEvents={mcpEvents}
        commands={commands}
        bots={() => bots}
        computers={() => fake.space.computers}
        entries={entries}
        status={status}
        onRefresh={refresh}
        onOpenPlugins={onOpenPlugins}
        onHead={setHead}
      />
    </div>
  ));

  void refresh();
  await waitFor(() => expect(view.baseElement.querySelector("[data-settings-vault]")).toBeTruthy());
  return { view, refresh, onOpenPlugins };
}

function threeBots(): Bot[] {
  return [fake.space.bot, fake.space.otherBot, fake.space.thirdBot];
}

function rows(view: View): HTMLElement[] {
  return Array.from(view.baseElement.querySelectorAll<HTMLElement>("[data-vault-entry]"));
}

function entryLabel(item: HTMLElement): string {
  // The entry button's first text span is the title row (label + optional Expired badge).
  const firstLabel = item.querySelector("button span span span");
  return firstLabel?.textContent ?? item.textContent ?? "";
}

function row(view: View, label: string): HTMLElement {
  const found = rows(view).find((known) => entryLabel(known) === label);
  if (!found) throw new Error(`no ${label} row in the Vault`);
  return found;
}

function listedLabels(view: View): string[] {
  return rows(view).map((known) => entryLabel(known));
}

function openEntry(view: View, label: string) {
  const trigger = within(row(view, label)).getByRole<HTMLButtonElement>("button");
  flush(() => fireEvent.click(trigger));
}

function detail(view: View): HTMLElement {
  const dl = view.baseElement.querySelector("dl");
  const container = dl?.parentElement;
  if (!container) throw new Error("no entry page on screen");
  return container;
}

function detailHeading(view: View): string {
  const heading = within(detail(view)).getByRole("heading", { level: 3 });
  return heading.textContent ?? "";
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

function pageBody(view: View, kind: "create" | "edit" | "replace"): HTMLElement {
  const found = view.baseElement.querySelector<HTMLElement>(`[data-vault-${kind}]`);
  if (!found) throw new Error(`no Vault ${kind} page on screen`);
  return found;
}

function backToVault(view: View) {
  const back = within(view.baseElement).getByRole<HTMLButtonElement>("button", {
    name: t("settings.back"),
  });
  flush(() => fireEvent.click(back));
}

function pageTitle(view: View): string {
  const heading = view.baseElement.querySelector<HTMLElement>("[data-vault-head] h1");
  if (!heading) throw new Error("no Vault page title on screen");
  return heading.textContent ?? "";
}

function submitButton(view: View): HTMLButtonElement {
  const primary = view.baseElement.querySelector<HTMLButtonElement>('form button[type="submit"]');
  if (!primary) throw new Error("no primary action on the Vault page");
  return primary;
}

function submitPage(view: View): HTMLButtonElement {
  const primary = submitButton(view);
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

function choose(container: HTMLElement, name: string, value: string) {
  const select = container.querySelector<HTMLSelectElement>(`select[name="${name}"]`);
  if (!select) throw new Error(`no select ${name}`);
  flush(() => fireEvent.change(select, { target: { value } }));
}

function group(view: View, name: GroupName): HTMLButtonElement {
  const found = view.baseElement.querySelector<HTMLButtonElement>(`button[data-group="${name}"]`);
  if (!found) throw new Error(`no ${name} group in the Vault`);
  return found;
}

function groupCount(view: View, name: GroupName): string {
  const buttonEl = group(view, name);
  const spans = Array.from(buttonEl.querySelectorAll("span"));
  const count = spans.at(-1);
  if (!count) throw new Error(`no ${name} group count`);
  return count.textContent ?? "";
}

function chooseGroup(view: View, name: GroupName) {
  flush(() => fireEvent.click(group(view, name)));
}

function addTrigger(view: View): HTMLButtonElement {
  return within(view.baseElement).getByRole<HTMLButtonElement>("button", {
    name: t("vault.add"),
  });
}

function openAddMenu(view: View): HTMLElement {
  flush(() => fireEvent.click(addTrigger(view)));
  return within(document.body).getByRole<HTMLElement>("menu", { name: t("vault.add") });
}

function pickTemplate(view: View, name: string) {
  const menu = openAddMenu(view);
  flush(() => fireEvent.click(within(menu).getByRole("menuitem", { name })));
}

function openSearch(view: View) {
  if (view.baseElement.querySelector('input[aria-label="Search Vault"]')) return;
  const trigger = within(view.baseElement).getByRole<HTMLButtonElement>("button", {
    name: "Search Vault",
  });
  flush(() => fireEvent.click(trigger));
}

function searchInput(view: View): HTMLInputElement {
  const found = view.baseElement.querySelector<HTMLInputElement>(
    'input[aria-label="Search Vault"]',
  );
  if (!found) throw new Error("no Search Vault input in the view");
  return found;
}

function searchScope(view: View): HTMLSelectElement {
  const found = view.baseElement.querySelector<HTMLSelectElement>('select[aria-label="Bot"]');
  if (!found) throw new Error("no Bot scope filter in the view");
  return found;
}

function listReads(): number {
  return fake.space.frames.filter(
    (frame) =>
      frame.name === "vault_list" &&
      (frame.args as { chat?: string } | undefined)?.chat === undefined,
  ).length;
}

describe("VaultPage workspace slice", () => {
  it("lists the caller's entries with their values, Bots, and last use", async () => {
    fake.space.vaultEntries = [
      { ...sshEntry, last_used: { at: "2026-11-01T09:33:00.000Z", bot: "b1", bot_name: "Scout" } },
      loginEntry,
      { ...loginEntry, entry: "e3", name: "old-key", label: "Old key", readable: false },
    ];
    const { view } = await openVault();

    await waitFor(() => expect(rows(view)).toHaveLength(3));
    expect(listedLabels(view)).toEqual(["Prod bastion", "Site login", "Old key"]);
    const ssh = row(view, "Prod bastion");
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
    expect(detailHeading(view)).toBe("Prod bastion");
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

    // The reader's language reaches the section, rows, and entry page's words.
    flush(() => setLocale("zh-CN"));
    await waitFor(() =>
      expect(within(view.baseElement).getByRole("heading", { level: 2 }).textContent).toBe(
        "凭证库",
      ),
    );
    expect(row(view, "Prod bastion").textContent).toContain("全部 Bot");
    openEntry(view, "Prod bastion");
    await waitFor(() => expect(detail(view)).toBeTruthy());
    expect(pageTitle(view)).toBe("SSH 密钥");
    expect(detailValue(view, "主机")).toBe("10.0.1.5");
  });

  it("opens the add menu from its trigger with the down arrow", async () => {
    const { view } = await openVault();
    const trigger = addTrigger(view);
    expect(trigger.classList.contains("btn--primary")).toBe(true);
    expect(trigger.classList.contains("btn--sm")).toBe(true);
    expect(within(document.body).queryByRole("menu", { name: "Add credential" })).toBeNull();

    flush(() => fireEvent.keyDown(trigger, { key: "ArrowDown" }));
    const menu = await waitFor(() =>
      within(document.body).getByRole("menu", { name: "Add credential" }),
    );
    expect(document.activeElement?.textContent?.trim()).toBe("Website login");
    expect(
      within(menu)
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
    expect(within(menu).getByRole("separator")).toBeTruthy();
  });

  it("starts the first credential from the template the add menu names", async () => {
    fake.space.vaultEntries = [];
    const { view } = await openVault();
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain("No personal credentials yet"),
    );
    // Collapsible search bar is not mounted on desktop inline-head mode.
    expect(view.baseElement.querySelector('button[aria-label="Close search"]')).toBeNull();

    pickTemplate(view, "SSH key");
    await waitFor(() => expect(pageBody(view, "create")).toBeTruthy());
    expect(pageTitle(view)).toBe("Add SSH key");
    expect(view.baseElement.querySelector('[name="vault_create_template"]')).toBeNull();
    const create = pageBody(view, "create");

    typed(create, "vault_create_label", "Prod bastion");
    expect((field(create, "vault_create_name") as HTMLInputElement).value).toBe("prod-bastion");
    typed(create, "vault_create_hint", "Reach the production bastion.");
    typed(create, "vault-create-field-host", "10.0.1.5");
    typed(create, "vault-create-field-username", "ubuntu");
    typed(create, "vault-create-field-private_key", "-----BEGIN KEY-----");
    expect(create.textContent).toContain("No Bot can use it yet.");
    flush(() => fireEvent.click(within(create).getByRole("button", { name: "All Bots" })));
    expect(create.textContent).toContain("All current and future Bots");

    submitPage(view);
    await waitFor(() => expect(fake.space.vaultSets).toHaveLength(1));
    const sent = fake.space.vaultSets[0]!;
    expect(sent.template).toBe("ssh");
    expect(sent.schema).toBeNull();
    expect(sent.secrets).toEqual({ private_key: "-----BEGIN KEY-----" });
    expect(sent.values).toMatchObject({ host: "10.0.1.5", username: "ubuntu", port: 22 });
    expect(sent.bots).toBe("all");
    await waitFor(() => expect(view.baseElement.querySelector("[data-vault-create]")).toBeNull());
    await waitFor(() => expect(row(view, "Prod bastion")).toBeTruthy());
    expect(row(view, "Prod bastion").textContent).toContain("10.0.1.5 · 22 · ubuntu");
    expect(groupCount(view, "all")).toBe("1");
    expect(groupCount(view, "secrets")).toBe("1");
    expect(group(view, "secrets").getAttribute("aria-pressed")).toBe("false");
  });

  it("keeps search and filters when adding is cancelled and clears them after a save", async () => {
    fake.space.vaultEntries = [sshEntry, { ...loginEntry, bots: { chosen: ["b2"] } }];
    const { view } = await openVault({ bots: threeBots() });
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
    expect(searchInput(view).value).toBe("");
    expect(group(view, "all").getAttribute("aria-pressed")).toBe("true");
    expect(groupCount(view, "secrets")).toBe("2");
  });

  it("points to a missing identifier and saves a new technical credential without granting any Bot", async () => {
    const { view } = await openVault({ bots: threeBots() });
    await waitFor(() => expect(groupCount(view, "secrets")).toBe("0"));
    pickTemplate(view, "Environment secret");
    await waitFor(() => expect(pageBody(view, "create")).toBeTruthy());
    let create = pageBody(view, "create");
    typed(create, "vault_create_label", "工作凭据");
    submitPage(view);
    await waitFor(() => expect(document.activeElement).toBe(field(create, "vault_create_name")));
    create = pageBody(view, "create");
    expect(field(create, "vault-create-field-value").getAttribute("aria-invalid")).toBe("true");
    expect(fake.space.vaultSets).toHaveLength(0);

    typed(create, "vault_create_name", "work-key");
    typed(create, "vault-create-field-value", "fixture");
    const draft = field(create, "vault-create-field-value") as HTMLInputElement;
    expect(draft.type).toBe("password");
    const reveal = within(create).getByRole<HTMLButtonElement>("button", {
      name: "Show entered Environment secret",
    });
    flush(() => fireEvent.click(reveal));
    expect(draft.type).toBe("text");
    expect(draft.value).toBe("fixture");
    expect(fake.space.vaultSets).toHaveLength(0);
    flush(() => fireEvent.click(reveal));
    expect(draft.type).toBe("password");
    expect(
      within(create).getByRole("button", { name: "Selected Bots", pressed: true }),
    ).toBeTruthy();
    expect(create.textContent).toContain("No Bot can use it yet.");
    submitPage(view);
    await waitFor(() => expect(fake.space.vaultSets[0]?.bots).toEqual({ chosen: [] }));
    expect(fake.space.vaultSets[0]?.hint).toBe("");
  });

  it("creates, edits, and replaces a payment card with local validation, derived metadata, and expiry badge", async () => {
    fake.space.vaultEntries = [];
    const { view } = await openVault();
    await waitFor(() => expect(groupCount(view, "card")).toBe("0"));
    chooseGroup(view, "card");
    await waitFor(() => expect(button(view, "Add Payment card")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Add Payment card")));
    await waitFor(() => expect(pageBody(view, "create")).toBeTruthy());
    const create = pageBody(view, "create");
    expect(create.querySelector('[name="vault_create_name"]')).toBeNull();
    expect(create.textContent).toContain("Card details stay encrypted in your Space.");

    // Bad Luhn card number is rejected locally without sending a command.
    typed(create, "vault-create-field-card_number", "4242424242424243");
    typed(create, "vault-create-field-expiry", "0828");
    submitPage(view);
    await waitFor(() =>
      expect(create.textContent).toContain("Check the card number and try again."),
    );
    expect(fake.space.vaultSets).toHaveLength(0);

    // Valid card with Chinese nickname auto-generates a valid ASCII slug and defaults to Primary Bot.
    typed(create, "vault-create-field-card_number", "4242424242424242");
    expect(create.textContent).toContain("Visa");
    typed(create, "vault-create-field-cvv", "123");
    typed(create, "vault_create_label", "旅行卡");
    submitPage(view);

    await waitFor(() => expect(fake.space.vaultSets).toHaveLength(1));
    const sent = fake.space.vaultSets[0]!;
    expect(sent.template).toBe("card");
    expect(sent.label).toBe("旅行卡");
    expect(sent.name).toMatch(/^[a-z0-9-]+$/);
    expect(sent.secrets).toEqual({ card_number: "4242424242424242", cvv: "123" });
    expect(sent.values).toEqual({ exp_month: 8, exp_year: 2028 });
    expect(sent.bots).toEqual({ chosen: ["b1"] });
    await waitFor(() => expect(row(view, "旅行卡")).toBeTruthy());
    expect(row(view, "旅行卡").textContent).toContain("Visa · •••• 4242 · 08/28");
    expect(groupCount(view, "card")).toBe("1");

    openEntry(view, "旅行卡");
    await waitFor(() => expect(detail(view)).toBeTruthy());
    expect(detailValue(view, "Card")).toBe("Visa · •••• 4242");
    expect(detailValue(view, "Expiry")).toBe("08/28");
    expect(detail(view).textContent).toContain("Replace card number or security code");
  });

  it("creates a custom credential with two fields, one secret", async () => {
    fake.space.vaultEntries = [];
    const { view } = await openVault();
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
    flush(() => fireEvent.click(within(create).getByRole("button", { name: "Add field" })));
    typed(create, "vault_custom_key_2", "endpoint");
    typed(create, "vault_custom_title_2", "Endpoint");
    typed(create, "vault-create-field-token", "s3cret-token");
    typed(create, "vault-create-field-endpoint", "https://deploy.example.com");
    // The live preview marks the required field before a save ever sends a schema.
    expect(field(create, "vault-create-field-token").getAttribute("aria-required")).toBe("true");
    expect(field(create, "vault-create-field-endpoint").getAttribute("aria-required")).toBeNull();

    submitPage(view);
    await waitFor(() => expect(fake.space.vaultSets).toHaveLength(1));
    const sent = fake.space.vaultSets[0]!;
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
    fake.space.vaultEntries = [];
    const { view } = await openVault();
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
    flush(() => fireEvent.click(within(create).getByRole("button", { name: "Add field" })));
    typed(create, "vault_custom_key_2", "endpoint");
    typed(create, "vault_custom_title_2", "Endpoint");

    submitPage(view);
    await waitFor(() =>
      expect(create.textContent).toContain(
        "A key starts with a letter and holds lower-case letters, digits, or underscores.",
      ),
    );
    expect(fake.space.vaultSets).toEqual([]);

    typed(create, "vault_custom_key_1", "bad_key");
    submitPage(view);
    await waitFor(() => expect(fake.space.vaultSets).toHaveLength(1));
    const sent = fake.space.vaultSets[0]!;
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
    fake.space.vaultEntries = [sshEntry, loginEntry];
    const { view } = await openVault();
    await waitFor(() => expect(rows(view)).toHaveLength(2));

    openSearch(view);
    await waitFor(() => expect(searchInput(view)).toBeTruthy());
    typeInto(searchInput(view), "10.0.1.5");
    await waitFor(() => expect(listedLabels(view)).toEqual(["Prod bastion"]));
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
    fake.space.vaultEntries = [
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
    const { view } = await openVault({ bots: threeBots() });
    await waitFor(() => expect(rows(view)).toHaveLength(3));

    expect(group(view, "secrets").getAttribute("aria-pressed")).toBe("false");
    chooseGroup(view, "secrets");
    await waitFor(() => expect(listedLabels(view)).toEqual(["Prod bastion"]));
    expect(group(view, "secrets").getAttribute("aria-pressed")).toBe("true");
    chooseGroup(view, "login");
    await waitFor(() => expect(listedLabels(view)).toEqual(["Site login", "Paused"]));
    chooseGroup(view, "all");
    await waitFor(() => expect(rows(view)).toHaveLength(3));

    openSearch(view);
    await waitFor(() => expect(searchScope(view)).toBeTruthy());
    flush(() => fireEvent.change(searchScope(view), { target: { value: "b2" } }));
    await waitFor(() => expect(listedLabels(view)).toEqual(["Prod bastion", "Site login"]));
    expect(row(view, "Site login").textContent).toContain("Bots: Quill");

    openEntry(view, "Site login");
    await waitFor(() => expect(detail(view)).toBeTruthy());
    backToVault(view);
    await waitFor(() => expect(searchScope(view).value).toBe("b2"));
    expect(listedLabels(view)).toEqual(["Prod bastion", "Site login"]);

    flush(() => fireEvent.change(searchScope(view), { target: { value: "none" } }));
    await waitFor(() => expect(listedLabels(view)).toEqual(["Paused"]));

    flush(() => fireEvent.change(searchScope(view), { target: { value: "all" } }));
    await waitFor(() => expect(rows(view)).toHaveLength(3));
    expect(row(view, "Paused").textContent).toContain("Needs attention");
  });

  it("counts every group the search reaches and clears the search and group together", async () => {
    mobile();
    fake.space.vaultEntries = [sshEntry, loginEntry];
    const { view } = await openVault();
    await waitFor(() => expect(rows(view)).toHaveLength(2));
    expect(group(view, "all").getAttribute("aria-pressed")).toBe("true");

    chooseGroup(view, "secrets");
    await waitFor(() => expect(listedLabels(view)).toEqual(["Prod bastion"]));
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
    expect(view.baseElement.querySelector('input[aria-label="Search Vault"]')).toBeNull();
  });

  it("distinguishes same-name Bots without silently dropping an unavailable grant", async ({
    onTestFinished,
  }) => {
    const original = fake.space.otherBot.name;
    onTestFinished(() => {
      fake.space.otherBot.name = original;
    });
    fake.space.otherBot.name = fake.space.bot.name;
    const bots = { chosen: ["b2", "hidden-peer"] };
    fake.space.vaultEntries = [{ ...sshEntry, bots }];
    const { view } = await openVault({ bots: threeBots() });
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
      expect(fake.space.vaultUpdates[0]).toMatchObject({
        expected_bots: bots,
        bots: { chosen: ["b2", "b1"] },
      }),
    );
  });

  it("edits metadata, Bots, and readable fields on the entry's page", async () => {
    fake.space.vaultEntries = [{ ...sshEntry }];
    const { view } = await openVault({ bots: threeBots() });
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
    flush(() => fireEvent.click(within(edit).getByRole("button", { name: "Selected Bots" })));
    await waitFor(() => expect(field(edit, "vault_edit_bot_b1")).toBeTruthy());
    flush(() => fireEvent.click(field(edit, "vault_edit_bot_b1")));
    flush(() => fireEvent.click(field(edit, "vault_edit_bot_b3")));
    // Returning from global access must not silently expand the selected subset.
    flush(() => fireEvent.click(within(edit).getByRole("button", { name: "All Bots" })));
    flush(() => fireEvent.click(within(edit).getByRole("button", { name: "Selected Bots" })));

    submitPage(view);
    await waitFor(() => expect(fake.space.vaultUpdates).toHaveLength(1));
    expect(fake.space.vaultUpdates[0]).toEqual({
      entry: "e1",
      label: "Prod bastion (new)",
      hint: "Reach the new bastion.",
      bots: { chosen: ["b2"] },
      expected_bots: "all",
      values: { host: "10.2.2.2" },
    });
    await waitFor(() => expect(detailHeading(view)).toBe("Prod bastion (new)"));
    expect(detailValue(view, "Bots that may use it")).toBe("Quill");

    backToVault(view);
    await waitFor(() => expect(row(view, "Prod bastion (new)")).toBeTruthy());
    expect(row(view, "Prod bastion (new)").textContent).toContain("Bots: Quill");
  });

  it("replaces a secret with empty inputs and an explicit optional clear", async () => {
    fake.space.vaultEntries = [{ ...sshEntry }];
    const { view } = await openVault();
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

    await waitFor(() => expect(fake.space.vaultReplacements).toHaveLength(1));
    expect(fake.space.vaultReplacements[0]).toEqual({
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
    fake.space.vaultEntries = [legacy];
    const { view } = await openVault();
    await waitFor(() => expect(rows(view)).toHaveLength(1));
    expect(groupCount(view, "secrets")).toBe("1");
    expect(groupCount(view, "card")).toBe("0");

    openEntry(view, "Old key");
    await waitFor(() => expect(detail(view)).toBeTruthy());
    flush(() => fireEvent.click(detailAction(view, "Replace value")));
    await waitFor(() => expect(pageBody(view, "replace")).toBeTruthy());
    typed(pageBody(view, "replace"), "vault_replace_value", "sk-legacy-replaced");
    submitPage(view);

    await waitFor(() => expect(fake.space.vaultReplacements).toHaveLength(1));
    expect(fake.space.vaultReplacements[0]).toEqual({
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
    fake.space.vaultEntries = [broken];
    const { view } = await openVault();
    await waitFor(() => expect(rows(view)).toHaveLength(1));

    openEntry(view, "Broken key");
    await waitFor(() => expect(detail(view)).toBeTruthy());
    expect(detail(view).textContent).toContain("Needs attention");
    flush(() => fireEvent.click(detailAction(view, "Replace secret")));
    await waitFor(() => expect(pageBody(view, "replace")).toBeTruthy());
    const replace = pageBody(view, "replace");
    expect(replace.textContent).toContain("This entry cannot be read.");
    expect(replace.querySelector('[name="vault_replace_clear_passphrase"]')).toBeNull();

    typed(replace, "vault-replace-field-passphrase", "only-the-optional");
    expect(submitButton(view).disabled).toBe(true);
    submitPage(view);
    expect(fake.space.vaultReplacements).toEqual([]);
    expect(pageBody(view, "replace")).toBeTruthy();

    typed(replace, "vault-replace-field-private_key", "-----BEGIN REPAIRED KEY-----");
    submitPage(view);
    await waitFor(() => expect(fake.space.vaultReplacements).toHaveLength(1));
    expect(fake.space.vaultReplacements[0]).toEqual({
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
    fake.space.vaultEntries = [{ ...sshEntry }];
    const { view, refresh } = await openVault();
    await waitFor(() => expect(rows(view)).toHaveLength(1));

    openSearch(view);
    await waitFor(() => expect(searchInput(view)).toBeTruthy());
    typeInto(searchInput(view), "bastion");
    await waitFor(() => expect(listedLabels(view)).toEqual(["Prod bastion"]));
    openEntry(view, "Prod bastion");
    await waitFor(() => expect(detail(view)).toBeTruthy());
    flush(() => fireEvent.click(detailAction(view, "Remove")));
    expect(fake.space.vaultRemoves).toEqual([]);
    await waitFor(() => expect(button(view, "Remove entry?")).toBeTruthy());
    expect(detail(view).textContent).toContain(
      "This removes prod-bastion and its saved value. Bots can no longer use it.",
    );
    flush(() => fireEvent.click(button(view, "Remove entry?")));
    await waitFor(() => expect(fake.space.vaultRemoves).toEqual(["e1"]));
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain("No personal credentials yet"),
    );
    expect(rows(view)).toHaveLength(0);
    expect(
      within(view.baseElement)
        .getAllByRole("status")
        .map((el) => el.textContent),
    ).toContain("Credential removed");

    // The last search must not hide the next credential once the list returns.
    fake.space.vaultEntries = [loginEntry];
    await refresh();
    await waitFor(() => expect(listedLabels(view)).toEqual(["Site login"]));
    expect(searchInput(view).value).toBe("");
  });

  it("shows the MCP servers that hold a credential and nothing else", async () => {
    const { view, onOpenPlugins } = await openVault();
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-vault-mcp="s1"]')).toBeTruthy(),
    );
    expect(view.baseElement.textContent).toContain("No personal credentials yet");
    await waitFor(() => expect(groupCount(view, "all")).toBe("0"));
    for (const name of ["login", "card", "contact", "secrets"] as const) {
      expect(groupCount(view, name)).toBe("0");
    }
    expect(group(view, "secrets").textContent).toContain("Secrets");
    expect(view.baseElement.querySelector('select[aria-label="Bot"]')).toBeNull();
    expect(view.baseElement.querySelector('[data-vault-mcp="s3"]')).toBeTruthy();
    expect(view.baseElement.querySelector('[data-vault-mcp="s2"]')).toBeNull();
    expect(view.baseElement.textContent).toContain("Plugin credentials");
    expect(view.baseElement.textContent).not.toContain("Space credential");
    expect(view.baseElement.textContent).toContain("Connected");

    flush(() => fireEvent.click(button(view, "Manage in Plugins")));
    expect(onOpenPlugins).toHaveBeenCalledTimes(1);
  });

  it("hides the MCP section when no server holds a credential", async () => {
    fake.space.servers = [];
    const { view } = await openVault();
    await waitFor(() => expect(fake.space.asked).toContain("mcp_list"));
    expect(view.baseElement.querySelector('section[aria-label="Plugin credentials"]')).toBeNull();
    expect(view.baseElement.textContent).not.toContain("Plugin credentials");
  });

  it("keeps a failed read distinct, retries it, and updates when refreshed", async () => {
    fake.space.refuse.vault_list = new ProtocolError("internal", "the Space refused the read");
    const { view, refresh } = await openVault();
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain("The Vault could not be refreshed."),
    );
    expect(view.baseElement.textContent).not.toContain("No personal credentials yet");
    expect(view.baseElement.querySelector('fieldset[aria-label="Filter by type"]')).toBeNull();
    expect(view.baseElement.textContent).not.toContain("Loading credentials…");

    fake.space.refuse.vault_list = undefined;
    flush(() => fireEvent.click(button(view, "Try again")));
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain("No personal credentials yet"),
    );
    expect(groupCount(view, "all")).toBe("0");

    fake.space.vaultEntries = [{ ...sshEntry }];
    await refresh();
    await waitFor(() => expect(row(view, "Prod bastion")).toBeTruthy());
  });

  it("keeps a custom row's input mounted and focused while the User types", async () => {
    fake.space.vaultEntries = [];
    const { view } = await openVault();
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
      expect(document.activeElement).toBe(key);
      expect(field(create, "vault_custom_key_1")).toBe(key);
    }
    expect(key.value).toBe("region");
  });

  it("keeps a public text field's choices and clears them for a secret", async () => {
    fake.space.vaultEntries = [];
    const { view } = await openVault();
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain("No personal credentials yet"),
    );
    pickTemplate(view, "Custom");
    await waitFor(() => expect(pageBody(view, "create")).toBeTruthy());
    const create = pageBody(view, "create");

    typed(create, "vault_custom_key_1", "engine");
    typed(create, "vault_custom_title_1", "Engine");
    typed(create, "vault_custom_choices_1", "postgres, mysql");
    typed(create, "vault_custom_title_1", "Engine type");
    expect((field(create, "vault_custom_choices_1") as HTMLInputElement).value).toBe(
      "postgres, mysql",
    );

    flush(() => fireEvent.click(field(create, "vault_custom_secret_1")));
    expect(create.querySelector('[name="vault_custom_choices_1"]')).toBeNull();
    flush(() => fireEvent.click(field(create, "vault_custom_secret_1")));
    expect((field(create, "vault_custom_choices_1") as HTMLInputElement).value).toBe("");
  });

  it("fills a custom field's default without typing and accepts a decimal step", async () => {
    fake.space.vaultEntries = [];
    const { view } = await openVault();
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
    flush(() => fireEvent.click(within(create).getByRole("button", { name: "Add field" })));
    typed(create, "vault_custom_key_2", "token");
    typed(create, "vault_custom_title_2", "Token");
    flush(() => fireEvent.click(field(create, "vault_custom_secret_2")));

    const ratio = field(create, "vault-create-field-ratio") as HTMLInputElement;
    expect(ratio.getAttribute("aria-label")).toBe("Value for Ratio");
    expect(ratio.getAttribute("step")).toBe("any");
    expect(ratio.value).toBe("1.5");
    typed(create, "vault-create-field-token", "s3cret-token");

    submitPage(view);
    await waitFor(() => expect(fake.space.vaultSets).toHaveLength(1));
    const sent = fake.space.vaultSets[0]!;
    expect(sent.values).toEqual({ ratio: 1.5 });
    expect(sent.schema?.required).toEqual(["ratio"]);
    expect(sent.schema?.fields[0]).toMatchObject({ key: "ratio", type: "number", default: 1.5 });
    expect(sent.secrets).toEqual({ token: "s3cret-token" });
  });

  it("shows a refused removal with the Space's words and keeps the entry", async () => {
    fake.space.vaultEntries = [{ ...sshEntry }];
    fake.space.refuse.vault_remove = new ProtocolError("invalid_argument", "the Space refused it");
    const { view } = await openVault();
    await waitFor(() => expect(rows(view)).toHaveLength(1));

    openEntry(view, "Prod bastion");
    await waitFor(() => expect(detail(view)).toBeTruthy());
    flush(() => fireEvent.click(detailAction(view, "Remove")));
    await waitFor(() => expect(button(view, "Remove entry?")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Remove entry?")));
    await waitFor(() =>
      expect(within(detail(view)).getByRole("alert").textContent).toBe(
        "There is a problem with that value.",
      ),
    );
    expect(fake.space.vaultRemoves).toEqual([]);
    backToVault(view);
    await waitFor(() => expect(row(view, "Prod bastion")).toBeTruthy());
  });

  it("recovers a stale Bots conflict by loading the latest access and saving again", async () => {
    fake.space.vaultEntries = [{ ...sshEntry }];
    const { view } = await openVault({ bots: threeBots() });
    await waitFor(() => expect(rows(view)).toHaveLength(1));
    const before = listReads();

    openEntry(view, "Prod bastion");
    await waitFor(() => expect(detail(view)).toBeTruthy());
    flush(() => fireEvent.click(detailAction(view, "Edit")));
    await waitFor(() => expect(pageBody(view, "edit")).toBeTruthy());
    const edit = pageBody(view, "edit");
    typed(edit, "vault_edit_label", "Prod bastion (new)");
    flush(() => fireEvent.click(within(edit).getByRole("button", { name: "Selected Bots" })));
    await waitFor(() => expect(field(edit, "vault_edit_bot_b1")).toBeTruthy());
    flush(() => fireEvent.click(field(edit, "vault_edit_bot_b1")));
    fake.space.vaultEntries[0]!.bots = { chosen: ["b3"] };
    submitPage(view);

    await waitFor(() =>
      expect(pageBody(view, "edit").textContent).toContain("the Vault entry's Bots changed"),
    );
    expect((field(pageBody(view, "edit"), "vault_edit_label") as HTMLInputElement).value).toBe(
      "Prod bastion (new)",
    );
    await waitFor(() => expect(listReads()).toBe(before + 1));
    expect(fake.space.vaultUpdates).toHaveLength(1);
    await waitFor(() =>
      expect(
        within(pageBody(view, "edit")).getByRole("button", { name: "Load latest access" }),
      ).toBeTruthy(),
    );

    flush(() =>
      fireEvent.click(
        within(pageBody(view, "edit")).getByRole("button", { name: "Load latest access" }),
      ),
    );
    const recovered = pageBody(view, "edit");
    await waitFor(() =>
      expect((field(recovered, "vault_edit_bot_b3") as HTMLInputElement).checked).toBe(true),
    );
    expect((field(recovered, "vault_edit_bot_b1") as HTMLInputElement).checked).toBe(false);
    expect((field(recovered, "vault_edit_bot_b2") as HTMLInputElement).checked).toBe(false);
    expect((field(recovered, "vault_edit_label") as HTMLInputElement).value).toBe(
      "Prod bastion (new)",
    );
    await waitFor(() =>
      expect(
        within(pageBody(view, "edit")).queryByRole("button", { name: "Load latest access" }),
      ).toBeNull(),
    );
    expect(pageBody(view, "edit").querySelector('[role="alert"]')).toBeNull();

    submitPage(view);
    await waitFor(() => expect(fake.space.vaultUpdates).toHaveLength(2));
    expect(fake.space.vaultUpdates[1]).toEqual({
      entry: "e1",
      label: "Prod bastion (new)",
      expected_bots: { chosen: ["b3"] },
    });
    await waitFor(() => expect(view.baseElement.querySelector("[data-vault-edit]")).toBeNull());
    expect(fake.space.vaultEntries[0]?.label).toBe("Prod bastion (new)");
    expect(fake.space.vaultEntries[0]?.bots).toEqual({ chosen: ["b3"] });
    await waitFor(() => expect(listReads()).toBe(before + 2));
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
    fake.space.vaultEntries = [expiredCard];
    const { view } = await openVault();
    await waitFor(() => expect(row(view, "Old travel card")).toBeTruthy());
    expect(row(view, "Old travel card").textContent).toContain("Expired");

    openEntry(view, "Old travel card");
    await waitFor(() => expect(detail(view)).toBeTruthy());
    flush(() => fireEvent.click(detailAction(view, "Edit")));
    await waitFor(() => expect(pageBody(view, "edit")).toBeTruthy());
    const edit = pageBody(view, "edit");
    typed(edit, "vault_edit_label", "Archived travel card");
    submitPage(view);
    await waitFor(() => expect(fake.space.vaultUpdates).toHaveLength(1));
    expect(fake.space.vaultUpdates[0]).toEqual({
      entry: "e-card-exp",
      label: "Archived travel card",
      expected_bots: { chosen: ["b1"] },
    });
    await waitFor(() => expect(detail(view)).toBeTruthy());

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
    expect(fake.space.vaultReplacements).toHaveLength(0);

    typed(replace, "vault-replace-field-card_number", "");
    typed(replace, "vault-replace-field-cvv", "789");
    submitPage(view);
    await waitFor(() => expect(fake.space.vaultReplacements).toHaveLength(1));
    expect(fake.space.vaultReplacements[0]).toEqual({
      entry: "e-card-exp",
      secrets: { cvv: "789" },
    });
  });

  it("avoids Space-reserved env prefixes when auto-generating consumer login slugs", async () => {
    fake.space.vaultEntries = [];
    const { view } = await openVault();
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
    await waitFor(() => expect(fake.space.vaultSets).toHaveLength(1));
    expect(fake.space.vaultSets[0]?.name).toBe("login-neha-ai");
    expect(fake.space.vaultSets[0]?.label).toBe("neha.ai");
    expect(fake.space.vaultSets[0]?.hint).toBe("");
  });
});
