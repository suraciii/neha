// The Vault section of Settings: the entries a User holds, one entry's own
// page, and the forms that add or change one. A phone shows one page at a time
// under the Settings head; a wide pane keeps its own title row. The entries
// themselves are the shell's shared read.
import type { JSX } from "@solidjs/web";
import type { Accessor } from "solid-js";
import { createEffect, createMemo, createSignal, For, onCleanup, Show } from "solid-js";
import type {
  Bot,
  Commands,
  Computer,
  McpServer,
  VaultEntry,
  VaultSet,
  VaultTemplate,
  VaultUpdate,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { vaultBotNames, vaultTemplateLabel } from "@/shared/lib/vault";
import { createNarrowViewport } from "@/shared/lib/viewport";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import { effectiveTemplate } from "../model/templates";
import { createVaultWorkspace, type VaultReadStatus } from "../model/workspace";
import CreateCredentialPage from "./CreateCredentialPage";
import EditCredentialPage from "./EditCredentialPage";
import ReplaceSecretPage from "./ReplaceSecretPage";
import VaultAddMenu from "./VaultAddMenu";
import VaultDetail from "./VaultDetail";
import VaultList from "./VaultList";
import "./VaultPage.css";
import "./VaultForm.css";

/** What a phone's Settings head shows while the Vault owns the pane. */
export interface VaultHead {
  title?: string;
  action?: JSX.Element;
  // What the head's Back does; the Settings list is the default.
  onBack?: () => void;
}

export interface VaultPageProps {
  mcpEvents: Accessor<number>;
  commands: Commands;
  bots: Accessor<Bot[]>;
  computers?: Accessor<Computer[]>;
  entries: Accessor<VaultEntry[]>;
  status: Accessor<VaultReadStatus>;
  onRefresh: () => Promise<"ready" | "error" | "superseded">;
  onOpenPlugins: () => void;
  // Narrows the phone's Settings head to the page that is open.
  onHead?: (head: VaultHead | null) => void;
}

type VaultView =
  | { kind: "list" }
  | { kind: "detail"; id: string }
  | { kind: "create"; template: VaultTemplate }
  | { kind: "edit"; id: string }
  | { kind: "replace"; id: string };

function viewTemplate(current: VaultView): VaultTemplate | null {
  return current.kind === "create" ? current.template : null;
}

function viewEntryId(current: VaultView): string | null {
  return current.kind === "detail" || current.kind === "edit" || current.kind === "replace"
    ? current.id
    : null;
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
  const botNames = createMemo(() => vaultBotNames(props.bots(), props.computers?.()));
  const workspace = createVaultWorkspace({
    commands: props.commands,
    entries,
    status: props.status,
    mcpEvents: props.mcpEvents,
    refresh: props.onRefresh,
  });
  const [view, setView] = createSignal<VaultView>({ kind: "list" });
  const [searchOpen, setSearchOpen] = createSignal(false);
  const [latest, setLatest] = createSignal<VaultEntry | null>(null);
  // A phone's header has room for marks; a wide head has room for the words.
  const narrow = createNarrowViewport();
  // The entry a form opened for. A live read may replace the listing object
  // after a conflict; the form keeps the snapshot it started from so the User's
  // draft is never rebuilt under them.
  const [formEntry, setFormEntry] = createSignal<VaultEntry | null>(null);

  const entryOf = (id: string): VaultEntry | null =>
    entries().find((entry) => entry.entry === id) ?? null;
  const openId = (): string | null => viewEntryId(view());

  function openList() {
    workspace.clearError();
    setView({ kind: "list" });
  }

  function openEntry(entry: VaultEntry) {
    workspace.clearError();
    setLatest(null);
    setSearchOpen(false);
    setView({ kind: "detail", id: entry.entry });
  }

  function startEdit(entry: VaultEntry) {
    workspace.clearError();
    setLatest(null);
    setFormEntry(entry);
    setView({ kind: "edit", id: entry.entry });
  }

  function startReplace(entry: VaultEntry) {
    workspace.clearError();
    setLatest(null);
    setFormEntry(entry);
    setView({ kind: "replace", id: entry.entry });
  }

  function startCreate(template: VaultTemplate) {
    workspace.clearError();
    workspace.clearNote();
    setLatest(null);
    setView({ kind: "create", template });
  }

  // An entry that another client removed must not leave its page open.
  createEffect(
    () => openId(),
    (id) => {
      if (id !== null && entryOf(id) === null) openList();
    },
  );

  // A phone names the open page in the Settings head and gives it one action.
  // The callback's value is Solid's cleanup slot, so this body returns nothing.
  createEffect(
    () => head(),
    (value) => {
      props.onHead?.(value);
    },
  );
  onCleanup(() => props.onHead?.(null));

  function head(): VaultHead {
    const current = view();
    switch (current.kind) {
      case "list":
        return {
          title: t("vault.title"),
          action: (
            <>
              <IconButton
                icon="search"
                label={t("vault.search")}
                onClick={() => setSearchOpen(true)}
              />
              <VaultAddMenu
                onPick={startCreate}
                compact={narrow()}
                buttonClass={narrow() ? "icon-btn" : "btn btn--quiet vault__add"}
              />
            </>
          ),
        };
      case "detail": {
        const entry = entryOf(current.id);
        const typeName = entry
          ? (vaultTemplateLabel(effectiveTemplate(entry)) ?? t("vault.template.custom"))
          : t("vault.title");
        return { title: typeName, onBack: openList };
      }
      case "create":
        return {
          title: t("vault.create.pageTitle", {
            template: vaultTemplateLabel(current.template) ?? t("vault.template.custom"),
          }),
          onBack: openList,
        };
      case "edit": {
        const entry = entryOf(current.id);
        return {
          title: t("vault.edit.pageTitle", {
            template: entry
              ? (vaultTemplateLabel(effectiveTemplate(entry)) ?? t("vault.template.custom"))
              : t("vault.edit.title"),
          }),
          onBack: () => setView({ kind: "detail", id: current.id }),
        };
      }
      case "replace":
        return {
          title: t("vault.replace.title"),
          onBack: () => setView({ kind: "detail", id: current.id }),
        };
    }
  }

  async function create(input: VaultSet): Promise<boolean> {
    if (!(await workspace.createEntry(input))) return false;
    setView({ kind: "list" });
    return true;
  }

  async function update(input: VaultUpdate): Promise<boolean> {
    const id = openId();
    if (!(await workspace.updateEntry(input))) return false;
    setView(id !== null && entryOf(id) !== null ? { kind: "detail", id } : { kind: "list" });
    return true;
  }

  async function remove(entry: VaultEntry): Promise<void> {
    if (await workspace.removeEntry(entry.entry)) setView({ kind: "list" });
  }

  // Adopting the refreshed access never resets the fields the User typed.
  function loadLatestAccess() {
    const id = openId();
    if (id === null) return;
    workspace.clearError();
    setLatest(entryOf(id));
  }

  const detailEntry = () => {
    const current = view();
    return current.kind === "detail" ? entryOf(current.id) : null;
  };

  return (
    <section class="settings-section vault" data-settings-vault>
      <Show when={view().kind === "list"}>
        {/* The Settings head names the section and carries the list's actions
            when the shell provides it. Standalone, the pane keeps its own row;
            either way the heading stays for the section's accessible name. */}
        <Show when={!props.onHead}>
          <header class="vault__head">
            <h2 class="settings-section__title">{t("vault.title")}</h2>
            <div class="vault__tools">
              <IconButton
                icon="search"
                label={t("vault.search")}
                onClick={() => setSearchOpen(true)}
              />
              <VaultAddMenu onPick={startCreate} buttonClass="btn btn--quiet vault__add" />
            </div>
          </header>
        </Show>
        <Show when={props.onHead}>
          <h2 class="settings-section__title vault__section-title">{t("vault.title")}</h2>
        </Show>
        <Show when={workspace.note()}>
          {(note) => (
            <p class="vault__note" role="status">
              <Icon name="check" size="sm" />
              {t(note())}
            </p>
          )}
        </Show>
        <Show when={workspace.error()}>
          {(message) => (
            <p class="vault__error" role="alert">
              {message()}
            </p>
          )}
        </Show>
        <Show when={props.status() === "error" && entries().length === 0}>
          <div class="vault__status" role="alert">
            <span>{t("vault.error.read")}</span>
            <button class="btn btn--quiet" type="button" onClick={() => void props.onRefresh()}>
              {t("common.retry")}
            </button>
          </div>
        </Show>
        <VaultList
          workspace={workspace}
          bots={props.bots()}
          botNames={botNames()}
          searchOpen={searchOpen()}
          onCloseSearch={() => {
            setSearchOpen(false);
            workspace.setQuery("");
            workspace.setBotScope(null);
          }}
          onOpen={openEntry}
        />
        <Show when={workspace.mcpServers().length > 0 || workspace.mcpStatus() === "error"}>
          <section class="vault-mcp" aria-label={t("vault.mcp.title")}>
            <h3>{t("vault.mcp.title")}</h3>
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
            <Show when={workspace.mcpServers().length > 0}>
              <ul class="vault-rows">
                <ForMcp servers={workspace.mcpServers()} onOpenPlugins={props.onOpenPlugins} />
              </ul>
            </Show>
          </section>
        </Show>
      </Show>

      <Show when={detailEntry()} keyed>
        {(entry) => (
          <VaultDetail
            entry={entry}
            botNames={botNames()}
            busy={workspace.busy()}
            error={workspace.error()}
            onBack={openList}
            onEdit={() => startEdit(entry)}
            onReplace={() => startReplace(entry)}
            onRemove={() => remove(entry)}
          />
        )}
      </Show>

      <Show when={viewTemplate(view())} keyed>
        {(template) => (
          <CreateCredentialPage
            template={template}
            bots={props.bots()}
            botNames={botNames()}
            entries={entries()}
            busy={workspace.busy()}
            error={workspace.error()}
            onBack={openList}
            onSubmit={create}
          />
        )}
      </Show>

      <Show when={view().kind === "edit" ? formEntry() : null} keyed>
        {(entry) => (
          <EditCredentialPage
            entry={entry}
            bots={props.bots()}
            botNames={botNames()}
            busy={workspace.busy()}
            error={workspace.error()}
            conflict={workspace.conflict()}
            latest={latest()}
            onLoadLatest={loadLatestAccess}
            onBack={() => setView({ kind: "detail", id: entry.entry })}
            onSave={update}
          />
        )}
      </Show>

      <Show when={view().kind === "replace" ? formEntry() : null} keyed>
        {(entry) => (
          <ReplaceSecretPage
            entry={entry}
            busy={workspace.busy()}
            error={workspace.error()}
            onBack={() => setView({ kind: "detail", id: entry.entry })}
            onSubmit={async (change) => {
              if (!(await workspace.replaceValue(entry.entry, change))) return false;
              setView({ kind: "detail", id: entry.entry });
              return true;
            }}
          />
        )}
      </Show>
    </section>
  );
}

function ForMcp(props: { servers: McpServer[]; onOpenPlugins: () => void }) {
  return (
    <For each={props.servers}>
      {(server) => (
        <li class="vault-mcp__row" data-vault-mcp={server.server}>
          <span class="vault-entry__copy">
            <span class="vault-entry__label">{server.name}</span>
            <span class="vault-entry__meta">
              {server.scope === "space" ? t("vault.mcp.scope.space") : t("vault.mcp.scope.user")} ·{" "}
              {server.by_name} ·{" "}
              {server.connected ? t("vault.mcp.connected") : t("vault.mcp.disconnected")}
              <Show when={server.credential}>{(kind) => <> · {credentialLabel(kind())}</>}</Show>
            </span>
          </span>
          <button class="btn btn--ghost" type="button" onClick={props.onOpenPlugins}>
            {t("vault.mcp.manage")}
            <Icon name="external" size="sm" />
          </button>
        </li>
      )}
    </For>
  );
}
