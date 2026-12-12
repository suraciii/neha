// The Vault workspace: one main-area surface that lists the signed-in User's
// credentials, narrows them, adds and edits them, and shows the MCP servers
// that hold a credential (read-only; Plugins owns their configuration). A
// value is never shown and a write-only field is never read back.

import type { Accessor } from "solid-js";
import { createEffect, createSignal, For, Show } from "solid-js";
import type { Bot, Commands, VaultEntry, VaultSet, VaultTemplate, VaultUpdate } from "@/shared/api";
import { t } from "@/shared/i18n";
import { vaultShownValues, vaultTemplateLabel } from "@/shared/lib/vault";
import { Input, Select } from "@/shared/ui/Field";
import FilterChip from "@/shared/ui/FilterChip";
import Icon, { type IconName } from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import { vaultBotsLabel, vaultLastUsedLabel, vaultVariableHint } from "../model/display";
import { VAULT_TEMPLATES } from "../model/templates";
import { createVaultWorkspace, type VaultReadStatus } from "../model/workspace";
import CreateCredentialDialog from "./CreateCredentialDialog";
import EditCredentialDialog from "./EditCredentialDialog";
import ReplaceSecretDialog, { type VaultReplaceChange } from "./ReplaceSecretDialog";
import "./VaultPage.css";

export interface VaultPageProps {
  // Whether the Vault is the surface the roster selected.
  open: Accessor<boolean>;
  // Moves each time the roster selects the Vault, so the page reads again.
  openings: Accessor<number>;
  // Library and MCP record events, which move the read-only MCP section. The
  // Vault's own record events refresh the shared listing in the shell, so the
  // page does not read it again for the same event.
  mcpEvents: Accessor<number>;
  commands: Commands;
  bots: Accessor<Bot[]>;
  entries: Accessor<VaultEntry[]>;
  status: Accessor<VaultReadStatus>;
  onRefresh: () => Promise<"ready" | "error" | "superseded">;
  // Leaves the workspace for the Chat list; the narrow header's Back action.
  onBack: () => void;
  // Opens Plugins, where an MCP server's credential is configured.
  onOpenPlugins: () => void;
}

type VaultDialog =
  | { kind: "create"; template: VaultTemplate }
  | { kind: "edit"; entry: string }
  | { kind: "replace"; entry: string }
  | null;

const templateIcons: Record<VaultTemplate, IconName> = {
  secret: "key",
  ssh: "terminal",
  login: "globe",
  database: "server",
  custom: "grid",
};

function EmptyVault(props: { onAdd: (template: VaultTemplate) => void }) {
  return (
    <section class="vault-start" aria-label={t("vault.add")}>
      <h2>{t("vault.empty.title")}</h2>
      <p>{t("vault.empty.text")}</p>
      <div class="vault-start__choices">
        <For each={VAULT_TEMPLATES}>
          {(template) => (
            <button
              class="btn btn--ghost vault-start__choice"
              type="button"
              aria-label={t("vault.addTemplate", {
                template: vaultTemplateLabel(template) ?? template,
              })}
              onClick={() => props.onAdd(template)}
            >
              <Icon name={templateIcons[template]} />
              {vaultTemplateLabel(template)}
              <Icon name="chevron-right" size="sm" />
            </button>
          )}
        </For>
      </div>
      <p class="vault__subtitle">
        <Icon name="lock" size="sm" />
        {t("vault.subtitle")}
      </p>
    </section>
  );
}

// One template's badge label. A record written before templates shows the word
// the record still carries instead of claiming a template it never had.
function templateLabel(entry: VaultEntry): string {
  return entry.template != null
    ? (vaultTemplateLabel(entry.template) ?? entry.template)
    : t("vault.kind.secret");
}

// The credential kind an MCP server holds, in the reader's words.
function credentialLabel(kind: string): string {
  switch (kind) {
    case "space":
      return t("vault.mcp.credential.space");
    case "user":
      return t("vault.mcp.credential.user");
    case "space-and-user":
      return t("vault.mcp.credential.both");
    default:
      return kind;
  }
}

function VaultRow(props: {
  entry: VaultEntry;
  bots: Bot[];
  busy: boolean;
  armed: boolean;
  onArm: () => void;
  onCancel: () => void;
  onRemove: () => Promise<void>;
  onEdit: () => void;
  onReplace: () => void;
}) {
  const values = () => vaultShownValues(props.entry);
  const lastUsed = () => vaultLastUsedLabel(props.entry.last_used);
  return (
    <li class="vault-row" data-vault-entry={props.entry.entry}>
      <div class="vault-row__main">
        <div class="vault-row__head">
          <span class="vault-row__label">{props.entry.label}</span>
          <span class="chip vault-row__template">{templateLabel(props.entry)}</span>
        </div>
        <p class="vault-row__hint">{props.entry.hint}</p>
        <Show when={values().length > 0}>
          <div class="vault-row__values">
            <For each={values()}>
              {(value) => (
                <span class="vault-row__value" title={`${value.title}: ${value.text}`}>
                  <span class="vault-row__value-title">{value.title}</span>
                  <span class="vault-row__value-text">{value.text}</span>
                </span>
              )}
            </For>
          </div>
        </Show>
        <div class="vault-row__variables">
          <span>{t("vault.field.name")}</span>
          <code>{props.entry.name}</code>
          <Show when={(props.entry.variables ?? []).length > 0}>
            <span>{t("vault.row.variables")}</span>
            <For each={props.entry.variables ?? []}>
              {(variable) => (
                <code class="vault-row__variable" title={vaultVariableHint(variable)}>
                  <Show when={variable.file}>
                    <Icon name="file" size="sm" />
                  </Show>
                  {variable.variable}
                </code>
              )}
            </For>
          </Show>
        </div>
        <div class="vault-row__meta">
          <span>
            <Icon name="users" size="sm" />
            {vaultBotsLabel(props.entry.bots, props.bots)}
          </span>
          <Show when={lastUsed()}>
            {(text) => (
              <span>
                <Icon name="clock" size="sm" />
                {text()}
              </span>
            )}
          </Show>
        </div>
        {/* Only an explicit false needs repair: a Space written before the
            flag answers no field, and its entries are readable. */}
        <Show when={props.entry.readable === false}>
          <span class="banner vault-row__warning">
            <Icon name="alert" size="sm" />
            <span>
              <b>{t("vault.row.needsAttention.title")}</b> {t("vault.row.needsAttention.text")}
            </span>
          </span>
        </Show>
      </div>
      <button class="btn btn--ghost" type="button" disabled={props.busy} onClick={props.onEdit}>
        {t("vault.action.edit")}
      </button>
      <button class="btn btn--ghost" type="button" disabled={props.busy} onClick={props.onReplace}>
        {t("vault.action.replace")}
      </button>
      <InlineConfirm
        actionClass="btn btn--ghost"
        armed={props.armed}
        label={t("common.remove")}
        confirmLabel={t("vault.remove.confirm")}
        hint={t("vault.remove.hint", { name: props.entry.name })}
        disabled={props.busy}
        onArm={props.onArm}
        onCancel={props.onCancel}
        onConfirm={props.onRemove}
      />
    </li>
  );
}

export default function VaultPage(props: VaultPageProps) {
  const workspace = createVaultWorkspace({
    commands: props.commands,
    bots: props.bots,
    entries: props.entries,
    status: props.status,
    open: props.open,
    openings: props.openings,
    mcpEvents: props.mcpEvents,
    refresh: props.onRefresh,
  });
  const [dialog, setDialog] = createSignal<VaultDialog>(null);
  const createTemplate = () => {
    const current = dialog();
    return current?.kind === "create" ? current.template : null;
  };
  // The entry the open dialog edits, captured when it opened. A record event
  // that changes the entry updates the row underneath but never resets the
  // draft the dialog holds; an entry that disappears closes the dialog.
  const [dialogEntry, setDialogEntry] = createSignal<VaultEntry | null>(null);
  // The entry the list refreshed to after a conflict. The editor adopts only
  // its Bots, so the User's draft survives and the next save carries the
  // latest access.
  const [latestEntry, setLatestEntry] = createSignal<VaultEntry | null>(null);
  const [armed, setArmed] = createSignal<string | null>(null);
  const [filtersOpen, setFiltersOpen] = createSignal(false);

  const entries = () => props.entries() ?? [];
  createEffect(
    () => {
      const current = dialog();
      if (current === null || current.kind === "create") return null;
      return entries().some((entry) => entry.entry === current.entry) ? null : current.entry;
    },
    (missing) => {
      if (missing === null) return;
      setDialog(null);
      setDialogEntry(null);
    },
  );

  const loading = () =>
    (props.status() === "idle" || props.status() === "loading") && entries().length === 0;
  const failed = () => props.status() === "error" && entries().length === 0;
  const refreshFailed = () => props.status() === "error" && entries().length > 0;
  const empty = () => props.status() === "ready" && entries().length === 0;

  function openCreate(template: VaultTemplate) {
    workspace.clearError();
    workspace.clearNote();
    setArmed(null);
    setDialogEntry(null);
    setLatestEntry(null);
    setDialog({ kind: "create", template });
  }

  function openEdit(entry: VaultEntry) {
    workspace.clearError();
    workspace.clearNote();
    setArmed(null);
    setDialogEntry(entry);
    setLatestEntry(null);
    setDialog({ kind: "edit", entry: entry.entry });
  }

  function openReplace(entry: VaultEntry) {
    workspace.clearError();
    workspace.clearNote();
    setArmed(null);
    setDialogEntry(entry);
    setLatestEntry(null);
    setDialog({ kind: "replace", entry: entry.entry });
  }

  function closeDialog() {
    setDialog(null);
    setDialogEntry(null);
    setLatestEntry(null);
    workspace.clearError();
  }

  // The conflict recovery the editor offers: the refreshed listing's entry,
  // adopted by the still-open form.
  function loadLatestAccess() {
    const current = dialog();
    if (current === null || current.kind !== "edit") return;
    // The refusal is answered once the latest access is loaded, so the error
    // strip and the conflict card leave with the draft the User keeps.
    workspace.clearError();
    setLatestEntry(entries().find((entry) => entry.entry === current.entry) ?? null);
  }

  async function removeEntry(entry: string) {
    if (await workspace.removeEntry(entry)) setArmed(null);
  }

  function toggleRepair() {
    workspace.setRepairOnly(!workspace.repairOnly());
  }

  return (
    <Show when={props.open()}>
      <header class="vault__head">
        <div class="vault__head-inner">
          {/* The roster is the phone's home surface, so the workspace carries
              its own Back there; the wide roster keeps the way out. */}
          <button
            class="icon-btn page__back vault__back"
            type="button"
            title={t("common.back")}
            aria-label={t("common.back")}
            onClick={props.onBack}
          >
            <Icon name="chevron-left" size="sm" />
          </button>
          <h1 class="vault__title">{t("vault.title")}</h1>
          <button class="btn btn--primary" type="button" onClick={() => openCreate("secret")}>
            <Icon name="plus" size="sm" />
            {t("vault.add")}
          </button>
        </div>
      </header>

      <div class="vault__scroll">
        <div class="vault__body">
          <Show when={entries().length > 0}>
            <p class="vault__subtitle">
              <Icon name="lock" size="sm" />
              {t("vault.subtitle")}
            </p>
            <div class="vault-toolbar">
              <div class="vault-toolbar__controls">
                <div class="vault-toolbar__search">
                  <Icon name="search" size="sm" />
                  <Input
                    type="search"
                    name="vault_search"
                    value={workspace.query()}
                    placeholder={t("vault.search")}
                    ariaLabel={t("vault.search")}
                    onInput={(event) => workspace.setQuery(event.currentTarget.value)}
                  />
                </div>
                <button
                  class="btn btn--quiet vault-toolbar__toggle"
                  type="button"
                  aria-expanded={filtersOpen() ? "true" : "false"}
                  aria-controls="vault-scope vault-templates"
                  onClick={() => setFiltersOpen((open) => !open)}
                >
                  <Icon name="filter" size="sm" />
                  {t("vault.filters")}
                  <Show when={workspace.filterCount() > 0}>
                    <span class="chip__count">{workspace.filterCount()}</span>
                  </Show>
                </button>
                <div id="vault-scope" class="vault-toolbar__scope">
                  <Select
                    size="sm"
                    name="vault_bot_filter"
                    ariaLabel={t("vault.filter.bot")}
                    value={workspace.botFilter()}
                    onChange={(event) => workspace.setBotFilter(event.currentTarget.value)}
                  >
                    <option value="all">{t("vault.filter.bot.all")}</option>
                    <For each={props.bots()}>
                      {(bot) => <option value={bot.id}>{bot.name}</option>}
                    </For>
                  </Select>
                  <FilterChip active={workspace.repairOnly()} onClick={toggleRepair}>
                    {t("vault.filter.repair")}
                  </FilterChip>
                </div>
              </div>
              {/* biome-ignore lint/a11y/useSemanticElements: these are filter chips, not a form fieldset. */}
              <div
                id="vault-templates"
                class="vault-toolbar__templates"
                role="group"
                aria-label={t("vault.filter.template")}
              >
                <FilterChip
                  active={workspace.templateFilter() === "all"}
                  onClick={() => workspace.setTemplateFilter("all")}
                >
                  {t("vault.filter.template.all")}
                </FilterChip>
                <For each={VAULT_TEMPLATES}>
                  {(template) => (
                    <FilterChip
                      active={workspace.templateFilter() === template}
                      onClick={() =>
                        workspace.setTemplateFilter(
                          workspace.templateFilter() === template ? "all" : template,
                        )
                      }
                    >
                      {vaultTemplateLabel(template)}
                    </FilterChip>
                  )}
                </For>
              </div>
              <span class="vault-count" role="status" aria-live="polite">
                {t("vault.count", { shown: workspace.visible().length, total: entries().length })}
              </span>
            </div>
          </Show>

          <Show when={dialog() === null ? workspace.error() : null}>
            {(message) => (
              <p class="vault__status" role="alert">
                {message()}
              </p>
            )}
          </Show>

          <Show when={workspace.note()}>
            {(note) => (
              <p class="vault__note" role="status" aria-live="polite">
                {t(note())}
              </p>
            )}
          </Show>

          <Show when={refreshFailed()}>
            <div class="vault__status vault__status--error" role="alert">
              <span>{t("vault.error.read")}</span>
              <button class="btn btn--quiet" type="button" onClick={() => void props.onRefresh()}>
                {t("common.retry")}
              </button>
            </div>
          </Show>

          <Show when={failed()}>
            <div class="vault-state" role="alert">
              <p class="vault-state__title">{t("vault.error.title")}</p>
              <p class="vault-state__text">{t("vault.error.text")}</p>
              <button class="btn btn--quiet" type="button" onClick={() => void props.onRefresh()}>
                {t("common.retry")}
              </button>
            </div>
          </Show>

          <Show when={loading()}>
            <p class="rows__empty" role="status">
              {t("vault.loading")}
            </p>
          </Show>

          <Show when={empty()}>
            <EmptyVault onAdd={openCreate} />
          </Show>

          <Show when={entries().length > 0 && workspace.visible().length === 0}>
            <div class="vault-state">
              <p class="vault-state__title">{t("vault.noMatch.title")}</p>
              <p class="vault-state__text">{t("vault.noMatch.text")}</p>
              <button class="btn btn--quiet" type="button" onClick={workspace.clearFilters}>
                {t("vault.filter.clear")}
              </button>
            </div>
          </Show>

          <Show when={workspace.visible().length > 0}>
            <ul class="vault-list" aria-label={t("vault.title")}>
              <For each={workspace.visible()}>
                {(entry) => (
                  <VaultRow
                    entry={entry}
                    bots={props.bots()}
                    busy={workspace.busy()}
                    armed={armed() === entry.entry}
                    onArm={() => setArmed(entry.entry)}
                    onCancel={() => setArmed(null)}
                    onRemove={() => removeEntry(entry.entry)}
                    onEdit={() => openEdit(entry)}
                    onReplace={() => openReplace(entry)}
                  />
                )}
              </For>
            </ul>
          </Show>

          <Show when={workspace.mcpServers().length > 0 || workspace.mcpStatus() === "error"}>
            <section class="vault-mcp" aria-label={t("vault.mcp.title")}>
              <div class="vault-mcp__head">
                <h2 class="vault-mcp__title">{t("vault.mcp.title")}</h2>
                <p class="vault-mcp__hint">{t("vault.mcp.hint")}</p>
              </div>
              <Show when={workspace.mcpStatus() === "error"}>
                <div class="vault-mcp__error" role="alert">
                  <span>{t("vault.mcp.error")}</span>
                  <button
                    class="btn btn--quiet"
                    type="button"
                    onClick={() => void workspace.refreshMcp()}
                  >
                    {t("common.retry")}
                  </button>
                </div>
              </Show>
              <ul class="vault-mcp__list">
                <For each={workspace.mcpServers()}>
                  {(server) => (
                    <li class="vault-mcp__row" data-vault-mcp={server.server}>
                      <div class="vault-mcp__main">
                        <span class="vault-mcp__name">{server.name}</span>
                        <span class="chip">
                          {server.scope === "space"
                            ? t("vault.mcp.scope.space")
                            : t("vault.mcp.scope.user")}
                        </span>
                        <Show when={server.credential}>
                          {(kind) => (
                            <span class="chip chip--default">{credentialLabel(kind())}</span>
                          )}
                        </Show>
                        <span class="vault-mcp__meta">
                          {server.by_name} ·{" "}
                          {server.connected
                            ? t("vault.mcp.connected")
                            : t("vault.mcp.disconnected")}
                        </span>
                      </div>
                      <button class="btn btn--quiet" type="button" onClick={props.onOpenPlugins}>
                        {t("vault.mcp.manage")}
                        <Icon name="external" size="sm" />
                      </button>
                    </li>
                  )}
                </For>
              </ul>
            </section>
          </Show>
        </div>
      </div>

      <Show when={createTemplate()} keyed>
        {(template) => (
          <CreateCredentialDialog
            initialTemplate={template}
            bots={props.bots()}
            entries={entries()}
            busy={workspace.busy()}
            error={workspace.error()}
            onClose={closeDialog}
            onSubmit={(input: VaultSet) => workspace.createEntry(input)}
          />
        )}
      </Show>

      <Show when={dialog()?.kind === "edit" ? dialogEntry() : null} keyed>
        {(entry) => (
          <EditCredentialDialog
            entry={entry}
            bots={props.bots()}
            busy={workspace.busy()}
            error={workspace.error()}
            conflict={workspace.conflict()}
            latest={latestEntry()}
            onLoadLatest={loadLatestAccess}
            onClose={closeDialog}
            onSave={(input: VaultUpdate) => workspace.updateEntry(input)}
            onReplace={() => {
              setLatestEntry(null);
              setDialog({ kind: "replace", entry: entry.entry });
            }}
          />
        )}
      </Show>

      <Show when={dialog()?.kind === "replace" ? dialogEntry() : null} keyed>
        {(entry) => (
          <ReplaceSecretDialog
            entry={entry}
            busy={workspace.busy()}
            error={workspace.error()}
            onClose={closeDialog}
            onSubmit={(change: VaultReplaceChange) => workspace.replaceValue(entry.entry, change)}
          />
        )}
      </Show>
    </Show>
  );
}
