// Settings owns the shared Vault read. This panel owns the filters, credential
// editors, and read-only MCP list for as long as the section is open.
import type { Accessor } from "solid-js";
import { createEffect, createSignal, For, Show } from "solid-js";
import type { Bot, Commands, VaultEntry, VaultTemplate } from "@/shared/api";
import { t } from "@/shared/i18n";
import { vaultShownValues, vaultTemplateLabel } from "@/shared/lib/vault";
import ActionMenu from "@/shared/ui/ActionMenu";
import CheckRow from "@/shared/ui/CheckRow";
import { Input, Select } from "@/shared/ui/Field";
import Icon, { type IconName } from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import { vaultBotsLabel, vaultLastUsedLabel, vaultVariableHint } from "../model/display";
import { VAULT_TEMPLATES } from "../model/templates";
import { createVaultWorkspace, type VaultReadStatus } from "../model/workspace";
import CreateCredentialDialog from "./CreateCredentialDialog";
import EditCredentialDialog from "./EditCredentialDialog";
import ReplaceSecretDialog from "./ReplaceSecretDialog";
import "./VaultPage.css";
import "./VaultForm.css";

export interface VaultPageProps {
  mcpEvents: Accessor<number>;
  commands: Commands;
  bots: Accessor<Bot[]>;
  entries: Accessor<VaultEntry[]>;
  status: Accessor<VaultReadStatus>;
  onRefresh: () => Promise<"ready" | "error" | "superseded">;
  onOpenPlugins: () => void;
}

// Keep the snapshot that opened a form. Live reads must not reset a draft.
type VaultDialog =
  | { kind: "create"; template: VaultTemplate }
  | { kind: "edit" | "replace"; entry: VaultEntry };

const templateIcons: Record<VaultTemplate, IconName> = {
  secret: "key",
  ssh: "terminal",
  login: "globe",
  database: "server",
  custom: "grid",
};

function EmptyVault(props: { onAdd: (template: VaultTemplate) => void }) {
  return (
    <div class="vault-start">
      <h3>{t("vault.empty.title")}</h3>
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
    </div>
  );
}

function VaultToolbar(props: {
  workspace: ReturnType<typeof createVaultWorkspace>;
  bots: Bot[];
  total: number;
}) {
  const w = props.workspace;
  const [open, setOpen] = createSignal(false);
  const narrowed = () => w.query().trim() !== "" || w.filterCount() > 0;
  let search: HTMLInputElement | undefined;
  function clear() {
    w.clearFilters();
    search?.focus();
  }

  return (
    <div class="vault-toolbar">
      <div class="vault-toolbar__controls">
        <div class="vault-toolbar__search">
          <Icon name="search" size="sm" />
          <Input
            type="search"
            name="vault_search"
            ref={(input) => {
              search = input;
            }}
            value={w.query()}
            placeholder={t("vault.search")}
            ariaLabel={t("vault.search")}
            onInput={(event) => w.setQuery(event.currentTarget.value)}
          />
        </div>
        <button
          class="btn btn--quiet vault-toolbar__toggle"
          type="button"
          aria-expanded={open() ? "true" : "false"}
          aria-controls="vault-filters"
          onClick={() => setOpen((value) => !value)}
        >
          <Icon name="filter" size="sm" />
          {t("vault.filters")}
          <Show when={w.filterCount() > 0}>
            <span class="chip__count">{w.filterCount()}</span>
          </Show>
        </button>
      </div>
      <div class="vault-filters" id="vault-filters" hidden={!open()}>
        <div class="vault-filters__fields">
          <div class="field">
            <label class="field__label" for="vault-type">
              {t("vault.filter.template")}
            </label>
            <Select
              id="vault-type"
              name="vault_template_filter"
              value={w.templateFilter()}
              onChange={(event) =>
                w.setTemplateFilter(
                  VAULT_TEMPLATES.find((type) => type === event.currentTarget.value) ?? "all",
                )
              }
            >
              <option value="all">{t("vault.filter.template.all")}</option>
              <For each={VAULT_TEMPLATES}>
                {(type) => <option value={type}>{vaultTemplateLabel(type)}</option>}
              </For>
            </Select>
          </div>
          <div class="field">
            <label class="field__label" for="vault-bot">
              {t("vault.filter.bot")}
            </label>
            <Select
              id="vault-bot"
              name="vault_bot_filter"
              value={w.botFilter()}
              onChange={(event) => w.setBotFilter(event.currentTarget.value)}
            >
              <option value="all">{t("vault.filter.bot.all")}</option>
              <For each={props.bots}>{(bot) => <option value={bot.id}>{bot.name}</option>}</For>
            </Select>
          </div>
        </div>
        <CheckRow
          label={t("vault.filter.repair")}
          name="vault_repair_only"
          status=""
          checked={w.repairOnly()}
          onChange={(next) => w.setRepairOnly(next)}
        />
      </div>
      <Show when={narrowed()}>
        <div class="vault-toolbar__result">
          <span class="vault-count" role="status">
            {t("vault.count", { shown: w.visible().length, total: props.total })}
          </span>
          <button class="btn btn--ghost btn--sm" type="button" onClick={clear}>
            {t("vault.filter.clear")}
          </button>
        </div>
      </Show>
    </div>
  );
}

function VaultDetails(props: { entry: VaultEntry }) {
  return (
    <div class="vault-details">
      <p>{props.entry.hint}</p>
      <dl>
        <dt>{t("vault.field.name")}</dt>
        <dd>
          <code>{props.entry.name}</code>
        </dd>
        <For each={vaultShownValues(props.entry)}>
          {(value) => (
            <>
              <dt>{value.title}</dt>
              <dd>{value.text}</dd>
            </>
          )}
        </For>
        <Show when={props.entry.variables?.length}>
          <dt>{t("vault.row.variables")}</dt>
          <dd>
            <For each={props.entry.variables}>
              {(variable) => (
                <code class="vault-details__variable" title={vaultVariableHint(variable)}>
                  <Show when={variable.file}>
                    <Icon name="file" size="sm" />
                  </Show>
                  {variable.variable}
                </code>
              )}
            </For>
          </dd>
        </Show>
      </dl>
      <Show when={vaultLastUsedLabel(props.entry.last_used)}>
        {(last) => <p class="vault-details__last">{last()}</p>}
      </Show>
    </div>
  );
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
  const [expanded, setExpanded] = createSignal(false);
  let menu: HTMLButtonElement | undefined;
  return (
    <li class="vault-row" data-vault-entry={props.entry.entry}>
      <div class="vault-row__head">
        <button
          type="button"
          class="vault-row__toggle"
          aria-expanded={expanded() ? "true" : "false"}
          onClick={() => setExpanded((value) => !value)}
        >
          <Icon name={templateIcons[props.entry.template ?? "secret"] ?? "key"} />
          <span class="vault-row__copy">
            <span class="vault-row__label">{props.entry.label}</span>
            <span class="vault-row__meta">
              {vaultTemplateLabel(props.entry.template) ?? t("vault.kind.secret")} ·{" "}
              {vaultBotsLabel(props.entry.bots, props.bots)}
            </span>
          </span>
          <Icon name={expanded() ? "chevron-up" : "chevron-down"} size="sm" />
        </button>
        <ActionMenu
          label={t("vault.action.menu", { label: props.entry.label })}
          onTrigger={(button) => {
            menu = button;
          }}
          disabled={props.busy}
          items={[
            { label: t("vault.action.edit"), icon: "edit", onSelect: props.onEdit },
            { label: t("vault.action.replace"), icon: "key", onSelect: props.onReplace },
            { label: t("common.remove"), icon: "trash", danger: true, onSelect: props.onArm },
          ]}
        />
      </div>
      <Show when={props.entry.readable === false}>
        <div class="vault-row__warning">
          <Icon name="alert" size="sm" />
          <span>
            <b>{t("vault.row.needsAttention.title")}</b> {t("vault.row.needsAttention.text")}
          </span>
        </div>
      </Show>
      <Show when={expanded()}>
        <VaultDetails entry={props.entry} />
      </Show>
      <InlineConfirm
        armed={props.armed}
        hiddenTrigger
        fallback={() => menu}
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

export default function VaultPage(props: VaultPageProps) {
  const entries = () => props.entries() ?? [];
  const workspace = createVaultWorkspace({
    commands: props.commands,
    entries,
    status: props.status,
    mcpEvents: props.mcpEvents,
    refresh: props.onRefresh,
  });
  const [dialog, setDialog] = createSignal<VaultDialog | null>(null);
  const [latestEntry, setLatestEntry] = createSignal<VaultEntry | null>(null);
  const [armed, setArmed] = createSignal<string | null>(null);
  const createTemplate = () => {
    const current = dialog();
    return current?.kind === "create" ? current.template : null;
  };
  const editing = (kind: "edit" | "replace") => {
    const current = dialog();
    return current?.kind === kind ? current.entry : null;
  };
  createEffect(
    () => {
      const current = dialog();
      return (
        current &&
        current.kind !== "create" &&
        !entries().some((entry) => entry.entry === current.entry.entry)
      );
    },
    (missing) => {
      if (missing) closeDialog();
    },
  );

  function showDialog(next: VaultDialog) {
    workspace.clearError();
    workspace.clearNote();
    setArmed(null);
    setLatestEntry(null);
    setDialog(next);
  }

  function closeDialog() {
    setDialog(null);
    setLatestEntry(null);
    workspace.clearError();
  }

  // Only adopt the refreshed Bot access. Preserve every other form field.
  function loadLatestAccess() {
    const entry = editing("edit");
    if (!entry) return;
    workspace.clearError();
    setLatestEntry(entries().find((candidate) => candidate.entry === entry.entry) ?? null);
  }

  const hasEntries = () => entries().length > 0;
  return (
    <section class="settings-section vault" data-settings-vault>
      <header class="vault__head">
        <div>
          <h2 class="settings-section__title">{t("vault.title")}</h2>
          <p class="vault__subtitle">{t("vault.subtitle")}</p>
        </div>
        <button
          class="btn btn--primary"
          type="button"
          onClick={() => showDialog({ kind: "create", template: "secret" })}
        >
          <Icon name="plus" size="sm" />
          {t("vault.add")}
        </button>
      </header>
      <Show when={hasEntries()}>
        <VaultToolbar workspace={workspace} bots={props.bots()} total={entries().length} />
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
          <p class="vault__note" role="status">
            {t(note())}
          </p>
        )}
      </Show>
      <Show when={props.status() === "error"}>
        <div class="vault__status" role="alert">
          <span>{hasEntries() ? t("vault.error.read") : t("vault.error.title")}</span>
          <button class="btn btn--quiet" type="button" onClick={() => void props.onRefresh()}>
            {t("common.retry")}
          </button>
        </div>
      </Show>
      <Show when={!hasEntries() && (props.status() === "idle" || props.status() === "loading")}>
        <p class="rows__empty" role="status">
          {t("vault.loading")}
        </p>
      </Show>
      <Show when={!hasEntries() && props.status() === "ready"}>
        <EmptyVault onAdd={(template) => showDialog({ kind: "create", template })} />
      </Show>
      <Show when={hasEntries() && workspace.visible().length === 0}>
        <div class="vault-state">
          <h3>{t("vault.noMatch.title")}</h3>
          <p>{t("vault.noMatch.text")}</p>
        </div>
      </Show>
      <Show when={workspace.visible().length > 0}>
        <ul class="vault-list" aria-label={t("vault.title")}>
          {/* A live refresh replaces the data, not the open menu or details. */}
          <For each={workspace.visible()} keyed={(entry) => entry.entry}>
            {(entry) => (
              <VaultRow
                entry={entry()}
                bots={props.bots()}
                busy={workspace.busy()}
                armed={armed() === entry().entry}
                onArm={() => setArmed(entry().entry)}
                onCancel={() => setArmed(null)}
                onRemove={async () => {
                  if (await workspace.removeEntry(entry().entry)) setArmed(null);
                }}
                onEdit={() => showDialog({ kind: "edit", entry: entry() })}
                onReplace={() => showDialog({ kind: "replace", entry: entry() })}
              />
            )}
          </For>
        </ul>
      </Show>
      <Show when={workspace.mcpServers().length > 0 || workspace.mcpStatus() === "error"}>
        <section class="vault-mcp" aria-label={t("vault.mcp.title")}>
          <h3>{t("vault.mcp.title")}</h3>
          <p class="vault__subtitle">{t("vault.mcp.hint")}</p>
          <Show when={workspace.mcpStatus() === "error"}>
            <div class="vault__status" role="alert">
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
          <ul class="vault-list">
            <For each={workspace.mcpServers()}>
              {(server) => (
                <li class="vault-mcp__row" data-vault-mcp={server.server}>
                  <div class="vault-row__copy">
                    <span class="vault-row__label">{server.name}</span>
                    <span class="vault-row__meta">
                      {server.scope === "space"
                        ? t("vault.mcp.scope.space")
                        : t("vault.mcp.scope.user")}{" "}
                      · {server.by_name} ·{" "}
                      {server.connected ? t("vault.mcp.connected") : t("vault.mcp.disconnected")}
                    </span>
                    <Show when={server.credential}>
                      {(kind) => <span class="vault-row__meta">{credentialLabel(kind())}</span>}
                    </Show>
                  </div>
                  <button class="btn btn--ghost" type="button" onClick={props.onOpenPlugins}>
                    {t("vault.mcp.manage")}
                    <Icon name="external" size="sm" />
                  </button>
                </li>
              )}
            </For>
          </ul>
        </section>
      </Show>
      <Show when={createTemplate()} keyed>
        {(template) => (
          <CreateCredentialDialog
            initialTemplate={template}
            bots={props.bots()}
            entries={entries()}
            busy={workspace.busy()}
            error={workspace.error()}
            onClose={closeDialog}
            onSubmit={workspace.createEntry}
          />
        )}
      </Show>
      <Show when={editing("edit")} keyed>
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
            onSave={workspace.updateEntry}
            onReplace={() => showDialog({ kind: "replace", entry })}
          />
        )}
      </Show>
      <Show when={editing("replace")} keyed>
        {(entry) => (
          <ReplaceSecretDialog
            entry={entry}
            busy={workspace.busy()}
            error={workspace.error()}
            onClose={closeDialog}
            onSubmit={(change) => workspace.replaceValue(entry.entry, change)}
          />
        )}
      </Show>
    </section>
  );
}
