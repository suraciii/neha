// The Vault section of Settings: the entries a User holds, one entry's own
// page, and the forms that add or change one. A phone shows one page at a time
// under the Settings head; a wide pane keeps its own title row. The entries
// themselves are the shell's shared read.
import type { JSX } from "@solidjs/web";
import type { Accessor } from "solid-js";
import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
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
import { createNarrowViewport, openShortcutLayer } from "@/shared/lib/interaction";
import { vaultBotNames, vaultTemplateLabel } from "@/shared/lib/vault";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import IconButton from "@/shared/ui/IconButton";
import SearchInput from "@/shared/ui/SearchInput";
import { vaultCreateTitle } from "../model/display";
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
  /** Blocks Back while this Vault page's write is pending. */
  backDisabled?: boolean;
  /** How many phone pages above the Settings sections this page sits. */
  subpageDepth?: 1 | 2;
}

export interface VaultPageProps {
  mcpEvents: Accessor<number>;
  commands: Commands;
  bots: Accessor<Bot[]>;
  computers?: Accessor<Computer[]>;
  entries: Accessor<VaultEntry[]>;
  status: Accessor<VaultReadStatus>;
  // A one-person Local Deployment has no other person to attribute a Space
  // MCP credential to, so its rows omit the scope/owner prefix.
  soloLocal?: boolean;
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
  let searchButton: HTMLButtonElement | undefined;
  const [latest, setLatest] = createSignal<VaultEntry | null>(null);
  const [expiryUpdatedNote, setExpiryUpdatedNote] = createSignal(false);
  const narrow = createNarrowViewport();
  const hasHead = () => props.onHead !== undefined;
  const inlineHeadSearch = () => hasHead() && !narrow();
  const toolsInHead = () => hasHead();
  const addLabel = () => (narrow() ? t("common.add") : t("vault.add"));
  // The entry a form opened for. A live read may replace the listing object
  // after a conflict; the form keeps the snapshot it started from so the User's
  // draft is never rebuilt under them.
  const [formEntry, setFormEntry] = createSignal<VaultEntry | null>(null);

  const entryOf = (id: string): VaultEntry | null =>
    entries().find((entry) => entry.entry === id) ?? null;
  const openId = (): string | null => viewEntryId(view());
  const showHead = () => props.onHead === undefined;

  function openList() {
    if (workspace.busy()) return;
    workspace.clearError();
    setExpiryUpdatedNote(false);
    setView({ kind: "list" });
  }

  function openEntry(entry: VaultEntry) {
    workspace.clearError();
    setLatest(null);
    setExpiryUpdatedNote(false);
    setView({ kind: "detail", id: entry.entry });
  }

  function startEdit(entry: VaultEntry) {
    workspace.clearError();
    setLatest(null);
    setExpiryUpdatedNote(false);
    setFormEntry(entry);
    setView({ kind: "edit", id: entry.entry });
  }

  function startReplace(entry: VaultEntry) {
    workspace.clearError();
    setLatest(null);
    setExpiryUpdatedNote(false);
    setFormEntry(entry);
    setView({ kind: "replace", id: entry.entry });
  }

  function startCreate(template: VaultTemplate) {
    workspace.clearError();
    workspace.clearNote();
    setLatest(null);
    setView({ kind: "create", template });
  }

  function closeSearch() {
    workspace.clearSearch();
    searchButton?.focus();
  }

  function tools() {
    return (
      <>
        <Show
          when={inlineHeadSearch()}
          fallback={
            <IconButton
              ref={(button) => {
                searchButton = button;
              }}
              icon="search"
              class="vault__search-toggle"
              shape="circle"
              variant="quiet"
              label={t("vault.search")}
              ariaExpanded={workspace.searchOpen()}
              onClick={() => (workspace.searchOpen() ? closeSearch() : workspace.openSearch())}
            />
          }
        >
          <SearchInput
            class="vault__head-search"
            size="sm"
            ariaLabel={t("vault.search")}
            placeholder={t("vault.search")}
            value={workspace.query()}
            onInput={(value) => workspace.setQuery(value)}
          />
        </Show>
        <VaultAddMenu onPick={startCreate} label={addLabel()} />
      </>
    );
  }

  // An entry that another client removed must not leave its page open.
  createEffect(
    () => {
      const id = openId();
      return !workspace.busy() && id !== null && entryOf(id) === null;
    },
    (missing) => {
      if (missing) {
        workspace.clearError();
        setView({ kind: "list" });
      }
    },
  );

  // On a phone the controls sit beside the title, leaving a full row for filters.
  // The callback's value is Solid's cleanup slot, so this body returns nothing.
  createEffect(
    () => head(),
    (value) => {
      props.onHead?.(value);
      // Escape leaves the entry page or form before it closes the whole
      // Settings. A write that is still pending owns the page, so the next
      // Escape stays on it too.
      const back = value?.onBack;
      if (!back) return;
      const layer = {
        id: "vault-page",
        close: () => {
          if (workspace.busy()) release = openShortcutLayer(layer);
          else back();
        },
      };
      let release = openShortcutLayer(layer);
      return () => release();
    },
  );
  createEffect(
    () => props.onHead,
    (onHead) => (onHead ? () => onHead(null) : undefined),
  );

  function head(): VaultHead {
    const current = view();
    switch (current.kind) {
      case "list":
        return {
          title: t("vault.title"),
          action: toolsInHead() ? tools() : undefined,
        };
      case "detail": {
        const entry = entryOf(current.id);
        const typeName = entry
          ? (vaultTemplateLabel(effectiveTemplate(entry)) ?? t("vault.template.custom"))
          : t("vault.title");
        return {
          title: typeName,
          onBack: openList,
          backDisabled: workspace.busy(),
          subpageDepth: 1,
        };
      }
      case "create":
        return {
          title: vaultCreateTitle(current.template),
          onBack: openList,
          backDisabled: workspace.busy(),
          subpageDepth: 1,
        };
      case "edit": {
        const entry = entryOf(current.id);
        return {
          title: t("vault.edit.pageTitle", {
            template: entry
              ? (vaultTemplateLabel(effectiveTemplate(entry)) ?? t("vault.template.custom"))
              : t("vault.edit.title"),
          }),
          onBack: () => {
            if (!workspace.busy()) setView({ kind: "detail", id: current.id });
          },
          backDisabled: workspace.busy(),
          subpageDepth: 2,
        };
      }
      case "replace":
        return {
          title: t("vault.replace.title"),
          onBack: () => {
            if (!workspace.busy()) setView({ kind: "detail", id: current.id });
          },
          backDisabled: workspace.busy(),
          subpageDepth: 2,
        };
    }
  }

  async function create(input: VaultSet): Promise<boolean> {
    if (!(await workspace.createEntry(input))) return false;
    // A search or group chosen before opening the form can hide the new row.
    workspace.clearNarrowing();
    setView({ kind: "list" });
    return true;
  }

  async function update(input: VaultUpdate): Promise<boolean> {
    const id = openId();
    const editing = formEntry();
    const cardExpiryChanged =
      editing !== null &&
      effectiveTemplate(editing) === "card" &&
      input.values != null &&
      ("exp_month" in input.values || "exp_year" in input.values);
    if (!(await workspace.updateEntry(input))) return false;
    setExpiryUpdatedNote(cardExpiryChanged);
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
        <h2 class="settings-section__title">{t("vault.title")}</h2>
        <Show when={workspace.note()}>
          {(note) => (
            <Banner tone="success" role="status" class="vault__note">
              {t(note())}
            </Banner>
          )}
        </Show>
        <Show when={workspace.error()}>
          {(message) => (
            <Banner tone="error" role="alert" class="vault__error">
              {message()}
            </Banner>
          )}
        </Show>
        <Show when={props.status() === "error"}>
          <Banner
            tone="error"
            role="alert"
            class="vault__status"
            retryLabel={t("common.retry")}
            onRetry={() => void props.onRefresh()}
          >
            {t("vault.error.read")}
          </Banner>
        </Show>
        <VaultList
          workspace={workspace}
          bots={props.bots()}
          botNames={botNames()}
          tools={toolsInHead() ? undefined : <div class="vault__tools">{tools()}</div>}
          inlineSearch={inlineHeadSearch()}
          addLabel={addLabel()}
          onCreate={startCreate}
          onCloseSearch={closeSearch}
          onOpen={openEntry}
        />
        <Show when={workspace.mcpServers().length > 0 || workspace.mcpStatus() === "error"}>
          <section class="vault-mcp" aria-label={t("vault.mcp.title")}>
            <h3>{t("vault.mcp.title")}</h3>
            <Show when={workspace.mcpStatus() === "error"}>
              <Banner
                tone="error"
                role="alert"
                class="vault__status"
                retryLabel={t("common.retry")}
                onRetry={() => void workspace.refreshMcp()}
              >
                {t("vault.mcp.error")}
              </Banner>
            </Show>
            <Show when={workspace.mcpServers().length > 0}>
              <ul class="vault-rows">
                <ForMcp
                  servers={workspace.mcpServers()}
                  soloLocal={props.soloLocal === true}
                  onOpenPlugins={props.onOpenPlugins}
                />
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
            expiryUpdatedNote={expiryUpdatedNote()}
            showHead={showHead()}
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
            showHead={showHead()}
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
            showHead={showHead()}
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
            showHead={showHead()}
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

function ForMcp(props: { servers: McpServer[]; soloLocal?: boolean; onOpenPlugins: () => void }) {
  return (
    <For each={props.servers}>
      {(server) => (
        <li class="vault-mcp__row" data-vault-mcp={server.server}>
          <span class="vault-entry__copy">
            <span class="vault-entry__label">{server.name}</span>
            <span class="vault-entry__meta">
              <Show when={!props.soloLocal}>
                {server.scope === "space" ? t("vault.mcp.scope.space") : t("vault.mcp.scope.user")}{" "}
                · {server.by_name} ·{" "}
              </Show>
              {server.connected ? t("vault.mcp.connected") : t("vault.mcp.disconnected")}
              <Show when={!props.soloLocal ? server.credential : null}>
                {(kind) => <> · {credentialLabel(kind())}</>}
              </Show>
            </span>
          </span>
          <Button variant="ghost" size="sm" iconEnd="external" onClick={props.onOpenPlugins}>
            {t("vault.mcp.manage")}
          </Button>
        </li>
      )}
    </For>
  );
}
