//! Operator Deployment plugin settings: catalog, discovery policy, and
//! official OAuth clients (Connectors).

import { createSignal, createUniqueId, For, onSettled, Show } from "solid-js";
import { t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import StatePill from "@/shared/ui/StatePill";
import Switch from "@/shared/ui/Switch";
import { call } from "../model/hostApi";
import type {
  AdminMcpOAuthClientInput,
  AdminMcpOAuthClientView,
  AdminPluginBuiltinView,
  AdminPluginIndex,
  AdminPluginSettings,
  AdminPluginSettingsView,
} from "../model/hostTypes";

type DirectoryChoice = "off" | "integrations_sh" | "mcp_registry";

type OAuthAuthMethod = "none" | "client_secret_basic" | "client_secret_post";

type PendingAction =
  | "settings-save"
  | "settings-reset"
  | "client-save"
  | "client-reset"
  | "client-delete";

function directoryChoiceOf(value: string | null | undefined): DirectoryChoice {
  return value === "integrations_sh" || value === "mcp_registry" ? value : "off";
}

function directoryDefaultUrl(kind: DirectoryChoice): string {
  return kind === "mcp_registry"
    ? "https://registry.modelcontextprotocol.io"
    : "https://integrations.sh";
}

function oauthMethodOf(value: string): OAuthAuthMethod {
  if (value === "none") return "none";
  if (value === "client_secret_post") return "client_secret_post";
  return "client_secret_basic";
}

function authMethodLabel(method: string): string {
  switch (method) {
    case "none":
      return t("console.admin.plugins.oauth.method.none");
    case "client_secret_post":
      return t("console.admin.plugins.oauth.method.post");
    default:
      return t("console.admin.plugins.oauth.method.basic");
  }
}

function clientName(client: AdminMcpOAuthClientView): string {
  const label = client.label?.trim() ?? "";
  return label === "" ? client.url : label;
}

function ToggleRow(props: {
  checked: boolean;
  onChange: (checked: boolean) => void;
  title: string;
  hint?: string;
  disabled?: boolean;
}) {
  const inputId = createUniqueId();
  return (
    <div class="host__plugins-toggle-row">
      <label class="host__plugins-toggle-copy" for={inputId}>
        <span class="host__plugins-toggle-title">{props.title}</span>
        <Show when={props.hint}>
          <span class="host__muted">{props.hint}</span>
        </Show>
      </label>
      <span class="host__plugins-toggle-control">
        <span class="host__plugins-onoff" aria-hidden="true">
          {props.checked ? t("console.admin.plugins.on") : t("console.admin.plugins.off")}
        </span>
        <Switch
          embedded
          id={inputId}
          checked={props.checked}
          disabled={props.disabled}
          onChange={props.onChange}
        />
      </span>
    </div>
  );
}

function BuiltinRow(props: {
  builtin: AdminPluginBuiltinView;
  hidden: boolean;
  disabled: boolean;
  onShown: (shown: boolean) => void;
}) {
  const inputId = createUniqueId();
  return (
    <li class="host__plugins-builtin">
      <label class="host__plugins-builtin-copy" for={inputId}>
        <span class="host__plugins-builtin-head">
          <strong>{props.builtin.name}</strong>
          <span class="badge badge--subtle">{props.builtin.category}</span>
        </span>
        <span class="host__plugins-builtin-desc">{props.builtin.description}</span>
      </label>
      <span class="host__plugins-toggle-control">
        <span class="host__plugins-onoff" aria-hidden="true">
          {t(
            props.hidden
              ? "console.admin.plugins.catalog.builtin.hidden"
              : "console.admin.plugins.catalog.builtin.shown",
          )}
        </span>
        <Switch
          embedded
          id={inputId}
          checked={!props.hidden}
          disabled={props.disabled}
          ariaLabel={t("console.admin.plugins.catalog.builtin.aria", {
            name: props.builtin.name,
          })}
          onChange={props.onShown}
        />
      </span>
    </li>
  );
}

export default function AdminPluginsTab(props: { busy: boolean }) {
  const [view, setView] = createSignal<AdminPluginSettingsView | null>(null);
  const [clients, setClients] = createSignal<AdminMcpOAuthClientView[]>([]);
  const [loading, setLoading] = createSignal(true);
  const [loadError, setLoadError] = createSignal<string | null>(null);
  const [pending, setPending] = createSignal<PendingAction | null>(null);

  const [builtinIndex, setBuiltinIndex] = createSignal(true);
  const [hiddenBuiltins, setHiddenBuiltins] = createSignal<string[]>([]);
  const [indexes, setIndexes] = createSignal<AdminPluginIndex[]>([]);
  const [sources, setSources] = createSignal<string[]>([]);
  const [directoryKind, setDirectoryKind] = createSignal<DirectoryChoice>("off");
  const [directoryUrl, setDirectoryUrl] = createSignal("");
  const [allowCustom, setAllowCustom] = createSignal(true);
  const [baseline, setBaseline] = createSignal("");

  const [newIndexUrl, setNewIndexUrl] = createSignal("");
  const [newIndexLabel, setNewIndexLabel] = createSignal("");
  const [newIndexTrusted, setNewIndexTrusted] = createSignal(false);
  const [newSource, setNewSource] = createSignal("");
  const [sourceError, setSourceError] = createSignal<string | null>(null);
  const [armedResetSettings, setArmedResetSettings] = createSignal(false);

  const [settingsNotice, setSettingsNotice] = createSignal<string | null>(null);
  const [settingsError, setSettingsError] = createSignal<string | null>(null);

  const [editingId, setEditingId] = createSignal<string | null>(null);
  const [clientUrl, setClientUrl] = createSignal("");
  const [clientLabel, setClientLabel] = createSignal("");
  const [clientId, setClientId] = createSignal("");
  const [clientSecret, setClientSecret] = createSignal("");
  const [clientAuthMethod, setClientAuthMethod] =
    createSignal<OAuthAuthMethod>("client_secret_basic");
  const [clientScopes, setClientScopes] = createSignal("");
  const [clientSendResource, setClientSendResource] = createSignal(true);
  const [formError, setFormError] = createSignal<string | null>(null);
  const [oauthNotice, setOauthNotice] = createSignal<string | null>(null);
  const [oauthError, setOauthError] = createSignal<string | null>(null);
  const [armedDelete, setArmedDelete] = createSignal<string | null>(null);
  const [armedResetClients, setArmedResetClients] = createSignal(false);

  const builtins = () => view()?.builtins ?? [];
  const source = () => view()?.source ?? "config";
  const locked = () => props.busy || pending() !== null || loading();
  const savingSettings = () => pending() === "settings-save";
  const savingClient = () => pending() === "client-save";
  const editingClient = () => clients().find((client) => client.id === editingId());

  function dirty(): boolean {
    return view() !== null && JSON.stringify(draftSettings()) !== baseline();
  }

  function draftSettings(): AdminPluginSettings {
    const kind = directoryKind();
    return {
      builtin_index: builtinIndex(),
      hidden_builtins: [...hiddenBuiltins()],
      indexes: indexes().map((entry) => ({
        base: entry.base.trim(),
        label: entry.label?.trim() ? entry.label.trim() : null,
        trusted: entry.trusted,
      })),
      sources: sources()
        .map((entry) => entry.trim())
        .filter((entry) => entry !== ""),
      public_directory_kind: kind === "off" ? null : kind,
      public_directory_url:
        kind === "off" || directoryUrl().trim() === "" ? null : directoryUrl().trim(),
      allow_custom_mcp_urls: allowCustom(),
    };
  }

  function applyView(next: AdminPluginSettingsView, keepDraft = false) {
    const preserve = keepDraft && dirty();
    setView(next);
    if (preserve) return;
    const effective = next.effective;
    setBuiltinIndex(effective.builtin_index);
    setHiddenBuiltins([...effective.hidden_builtins]);
    setIndexes(
      effective.indexes.map((entry) => ({
        base: entry.base,
        label: entry.label ?? null,
        trusted: entry.trusted,
      })),
    );
    setSources([...effective.sources]);
    setDirectoryKind(directoryChoiceOf(effective.public_directory_kind));
    setDirectoryUrl(effective.public_directory_url ?? "");
    setAllowCustom(effective.allow_custom_mcp_urls);
    setBaseline(JSON.stringify(draftSettings()));
  }

  function edited() {
    setSettingsNotice(null);
    setSettingsError(null);
  }

  function secretHint(): string {
    if (clientAuthMethod() === "none") {
      return editingClient()?.has_secret === true
        ? t("console.admin.plugins.oauth.secret.clearsHint")
        : t("console.admin.plugins.oauth.secret.unusedHint");
    }
    if (editingId() !== null && editingClient()?.has_secret === true) {
      return t("console.admin.plugins.oauth.secret.keepHint");
    }
    return t("console.admin.plugins.oauth.secret.addHint");
  }

  function resetClientForm() {
    setEditingId(null);
    setClientUrl("");
    setClientLabel("");
    setClientId("");
    setClientSecret("");
    setClientAuthMethod("client_secret_basic");
    setClientScopes("");
    setClientSendResource(true);
    setFormError(null);
  }

  function editClient(client: AdminMcpOAuthClientView) {
    setEditingId(client.id);
    setClientUrl(client.url);
    setClientLabel(client.label ?? "");
    setClientId(client.client_id);
    setClientSecret("");
    setClientAuthMethod(oauthMethodOf(client.auth_method));
    setClientScopes(client.scopes ?? "");
    setClientSendResource(client.send_resource);
    setFormError(null);
    setOauthError(null);
    setOauthNotice(null);
    setArmedDelete(null);
  }

  function cancelEdit() {
    resetClientForm();
    setOauthNotice(null);
  }

  function chooseAuthMethod(next: OAuthAuthMethod) {
    setClientAuthMethod(next);
    if (next === "none") setClientSecret("");
  }

  function toggleBuiltin(name: string, shown: boolean) {
    setHiddenBuiltins((current) => {
      if (shown) return current.filter((entry) => entry !== name);
      if (current.includes(name)) return current;
      return [...current, name];
    });
    edited();
  }

  function updateIndex(position: number, patch: Partial<AdminPluginIndex>) {
    setIndexes((current) =>
      current.map((entry, index) => (index === position ? { ...entry, ...patch } : entry)),
    );
    edited();
  }

  function removeIndex(position: number) {
    setIndexes((current) => current.filter((_, index) => index !== position));
    edited();
  }

  function addIndex(event: SubmitEvent) {
    event.preventDefault();
    if (locked()) return;
    const base = newIndexUrl().trim();
    if (base === "") return;
    const label = newIndexLabel().trim();
    setIndexes((current) => [
      ...current,
      { base, label: label === "" ? null : label, trusted: newIndexTrusted() },
    ]);
    setNewIndexUrl("");
    setNewIndexLabel("");
    setNewIndexTrusted(false);
    edited();
  }

  function removeSource(position: number) {
    setSources((current) => current.filter((_, index) => index !== position));
    edited();
  }

  function addSource(event: SubmitEvent) {
    event.preventDefault();
    if (locked()) return;
    const value = newSource().trim();
    if (value === "") return;
    if (sources().includes(value)) {
      setSourceError(t("console.admin.plugins.sources.duplicate"));
      return;
    }
    setSources((current) => [...current, value]);
    setNewSource("");
    setSourceError(null);
    edited();
  }

  function chooseDirectory(next: DirectoryChoice) {
    if (next !== directoryKind()) setDirectoryUrl("");
    setDirectoryKind(next);
    edited();
  }

  async function load() {
    setLoading(true);
    setLoadError(null);
    try {
      const [nextView, nextClients] = await Promise.all([
        call<AdminPluginSettingsView>("GET", "/api/host/admin/plugins"),
        call<AdminMcpOAuthClientView[]>("GET", "/api/host/admin/oauth-clients"),
      ]);
      applyView(nextView);
      setClients(nextClients);
    } catch (reason) {
      setLoadError(messageFor(reason));
    } finally {
      setLoading(false);
    }
  }

  async function reloadOAuthState(): Promise<void> {
    const [nextView, nextClients] = await Promise.all([
      call<AdminPluginSettingsView>("GET", "/api/host/admin/plugins"),
      call<AdminMcpOAuthClientView[]>("GET", "/api/host/admin/oauth-clients"),
    ]);
    applyView(nextView, true);
    setClients(nextClients);
  }

  async function saveSettings() {
    if (!dirty() || locked()) return;
    setPending("settings-save");
    setSettingsError(null);
    setSettingsNotice(null);
    try {
      const next = await call<AdminPluginSettingsView>(
        "PATCH",
        "/api/host/admin/plugins",
        draftSettings(),
      );
      applyView(next);
      setSettingsNotice(t("console.admin.plugins.saved"));
    } catch (reason) {
      setSettingsError(messageFor(reason));
    } finally {
      setPending(null);
    }
  }

  async function resetSettings() {
    if (locked()) return;
    setPending("settings-reset");
    setSettingsError(null);
    setSettingsNotice(null);
    try {
      const next = await call<AdminPluginSettingsView>("POST", "/api/host/admin/plugins/reset");
      applyView(next);
      setArmedResetSettings(false);
      setSettingsNotice(t("console.admin.plugins.reset_done"));
    } catch (reason) {
      setSettingsError(messageFor(reason));
    } finally {
      setPending(null);
    }
  }

  async function submitClient(event: SubmitEvent) {
    event.preventDefault();
    if (locked()) return;
    // Read the write-only secret into this local, then clear the field so no
    // secret survives a submit attempt in UI state. A secret is opaque bytes:
    // only an empty field keeps the stored secret or means a public client.
    const secret = clientSecret();
    setClientSecret("");
    setFormError(null);
    setOauthError(null);
    setOauthNotice(null);
    const url = clientUrl().trim();
    const clientIdValue = clientId().trim();
    const label = clientLabel().trim();
    const scopes = clientScopes().trim();
    const method = clientAuthMethod();
    const editing = editingId();
    if (url === "") {
      setFormError(t("console.admin.plugins.oauth.urlRequired"));
      return;
    }
    if (clientIdValue === "") {
      setFormError(t("console.admin.plugins.oauth.clientIdRequired"));
      return;
    }
    if (method !== "none" && secret === "") {
      const current =
        editing === null ? undefined : clients().find((client) => client.id === editing);
      if (editing === null || current?.has_secret !== true) {
        setFormError(t("console.admin.plugins.oauth.secretRequired"));
        return;
      }
    }
    const input: AdminMcpOAuthClientInput = {
      url,
      ...(label === "" ? {} : { label }),
      client_id: clientIdValue,
      ...(method !== "none" && secret !== "" ? { client_secret: secret } : {}),
      auth_method: method,
      ...(scopes === "" ? {} : { scopes }),
      send_resource: clientSendResource(),
    };
    setPending("client-save");
    let saved = false;
    try {
      if (editing === null) {
        await call<AdminMcpOAuthClientView>("POST", "/api/host/admin/oauth-clients", input);
      } else {
        await call<AdminMcpOAuthClientView>(
          "PATCH",
          `/api/host/admin/oauth-clients/${encodeURIComponent(editing)}`,
          input,
        );
      }
      saved = true;
    } catch (reason) {
      setFormError(messageFor(reason));
    }
    if (!saved) {
      setPending(null);
      return;
    }
    const notice = t(
      editing === null
        ? "console.admin.plugins.oauth.clientAdded"
        : "console.admin.plugins.oauth.clientUpdated",
    );
    resetClientForm();
    setOauthNotice(notice);
    try {
      await reloadOAuthState();
    } catch (reason) {
      setOauthError(messageFor(reason));
    } finally {
      setPending(null);
    }
  }

  async function deleteClient(client: AdminMcpOAuthClientView) {
    if (locked()) return;
    setPending("client-delete");
    setOauthError(null);
    setOauthNotice(null);
    let deleted = false;
    try {
      await call<null>("DELETE", `/api/host/admin/oauth-clients/${encodeURIComponent(client.id)}`);
      deleted = true;
    } catch (reason) {
      setOauthError(messageFor(reason));
    }
    if (!deleted) {
      setPending(null);
      return;
    }
    setArmedDelete(null);
    if (editingId() === client.id) resetClientForm();
    setClients((current) => current.filter((entry) => entry.id !== client.id));
    setOauthNotice(t("console.admin.plugins.oauth.clientDeleted", { name: clientName(client) }));
    try {
      await reloadOAuthState();
    } catch (reason) {
      setOauthError(messageFor(reason));
    } finally {
      setPending(null);
    }
  }

  async function resetOAuthClients() {
    if (locked()) return;
    setPending("client-reset");
    setOauthError(null);
    setOauthNotice(null);
    let nextClients: AdminMcpOAuthClientView[] | null = null;
    try {
      nextClients = await call<AdminMcpOAuthClientView[]>(
        "POST",
        "/api/host/admin/oauth-clients/reset",
      );
    } catch (reason) {
      setOauthError(messageFor(reason));
    }
    if (nextClients === null) {
      setPending(null);
      return;
    }
    setClients(nextClients);
    setArmedResetClients(false);
    setArmedDelete(null);
    resetClientForm();
    setOauthNotice(t("console.admin.plugins.oauth.reset_done"));
    try {
      const nextView = await call<AdminPluginSettingsView>("GET", "/api/host/admin/plugins");
      applyView(nextView, true);
    } catch (reason) {
      setOauthError(messageFor(reason));
    } finally {
      setPending(null);
    }
  }

  onSettled(() => {
    void load();
  });

  return (
    <div
      id="host-admin-panel-plugins"
      class="host__admin-stack"
      role="tabpanel"
      aria-labelledby="host-admin-tab-plugins"
      tabindex={0}
    >
      <Show when={loading() && view() === null}>
        <p class="host__muted" role="status">
          {t("common.loading")}
        </p>
      </Show>

      <Show when={loadError()}>
        {(message) => (
          <div class="host__error" role="alert">
            <span>
              {t("console.admin.plugins.loadError")} {message()}
            </span>
            <button
              class="btn btn--quiet"
              type="button"
              disabled={loading()}
              onClick={() => void load()}
            >
              {t("console.admin.retry")}
            </button>
          </div>
        )}
      </Show>

      <Show when={view()}>
        <section class="host__section" aria-labelledby="host-admin-plugins-title">
          <div class="host__section-head">
            <div class="host__plugins-lead">
              <h2 id="host-admin-plugins-title">{t("console.admin.plugins.title")}</h2>
              <p class="host__muted">{t("console.admin.plugins.hint")}</p>
            </div>
            <StatePill
              class="host__status"
              state={source() === "console" ? "attention" : "idle"}
              label={t(
                source() === "console"
                  ? "console.admin.plugins.status.console"
                  : "console.admin.plugins.status.config",
              )}
            />
          </div>
        </section>

        <section class="host__card" aria-labelledby="host-admin-plugins-catalog-title">
          <div class="host__plugins-lead">
            <h2 id="host-admin-plugins-catalog-title">
              {t("console.admin.plugins.catalog.title")}
            </h2>
            <p class="host__muted">{t("console.admin.plugins.catalog.hint")}</p>
          </div>

          <ToggleRow
            checked={builtinIndex()}
            onChange={(next) => {
              setBuiltinIndex(next);
              edited();
            }}
            title={t("console.admin.plugins.catalog.builtin.title")}
            hint={t("console.admin.plugins.catalog.builtin.hint")}
            disabled={locked()}
          />

          <Show when={builtinIndex()}>
            <Show
              when={builtins().length > 0}
              fallback={
                <p class="host__muted">{t("console.admin.plugins.catalog.builtin.empty")}</p>
              }
            >
              <ul class="host__plugins-builtins">
                <For each={builtins()}>
                  {(builtin) => (
                    <BuiltinRow
                      builtin={builtin}
                      hidden={hiddenBuiltins().includes(builtin.name)}
                      disabled={locked()}
                      onShown={(shown) => toggleBuiltin(builtin.name, shown)}
                    />
                  )}
                </For>
              </ul>
            </Show>
          </Show>

          <div class="host__plugins-subsection">
            <div class="host__plugins-subhead">
              <h3>{t("console.admin.plugins.indexes.title")}</h3>
              <p class="host__muted">{t("console.admin.plugins.indexes.hint")}</p>
            </div>
            <Show
              when={indexes().length > 0}
              fallback={<p class="host__muted">{t("console.admin.plugins.indexes.empty")}</p>}
            >
              <ul class="host__plugins-list">
                <For each={indexes()} keyed={false}>
                  {(entry, position) => (
                    <li class="host__plugins-index-row">
                      <div class="host__plugins-index-fields">
                        <label class="field">
                          <span class="field__label">{t("console.admin.plugins.indexes.url")}</span>
                          <input
                            class="input mono"
                            type="url"
                            name={`plugin_index_url_${position}`}
                            value={entry().base}
                            disabled={locked()}
                            onInput={(event) =>
                              updateIndex(position, { base: event.currentTarget.value })
                            }
                          />
                        </label>
                        <label class="field">
                          <span class="field__label">
                            {t("console.admin.plugins.indexes.label")}
                          </span>
                          <input
                            class="input"
                            type="text"
                            name={`plugin_index_label_${position}`}
                            value={entry().label ?? ""}
                            disabled={locked()}
                            onInput={(event) =>
                              updateIndex(position, { label: event.currentTarget.value })
                            }
                          />
                        </label>
                      </div>
                      <div class="host__plugins-row-controls">
                        <Switch
                          checked={entry().trusted}
                          name={`plugin_index_trusted_${position}`}
                          disabled={locked()}
                          onChange={(checked) => updateIndex(position, { trusted: checked })}
                        >
                          {t("console.admin.plugins.indexes.trusted")}
                        </Switch>
                        <button
                          class="btn btn--quiet"
                          type="button"
                          aria-label={t("console.admin.plugins.indexes.remove_aria", {
                            url: entry().base,
                          })}
                          disabled={locked()}
                          onClick={() => removeIndex(position)}
                        >
                          {t("console.admin.plugins.indexes.remove")}
                        </button>
                      </div>
                    </li>
                  )}
                </For>
              </ul>
            </Show>
            <form
              class="host__plugins-add"
              aria-label={t("console.admin.plugins.indexes.add")}
              onSubmit={addIndex}
            >
              <div class="host__plugins-index-fields">
                <label class="field">
                  <span class="field__label">{t("console.admin.plugins.indexes.url")}</span>
                  <input
                    class="input mono"
                    type="url"
                    name="plugin_index_url"
                    placeholder={t("console.admin.plugins.indexes.url.placeholder")}
                    value={newIndexUrl()}
                    disabled={locked()}
                    onInput={(event) => setNewIndexUrl(event.currentTarget.value)}
                  />
                </label>
                <label class="field">
                  <span class="field__label">{t("console.admin.plugins.indexes.label")}</span>
                  <input
                    class="input"
                    type="text"
                    name="plugin_index_label"
                    placeholder={t("console.admin.plugins.indexes.label.placeholder")}
                    value={newIndexLabel()}
                    disabled={locked()}
                    onInput={(event) => setNewIndexLabel(event.currentTarget.value)}
                  />
                </label>
              </div>
              <div class="host__plugins-row-controls">
                <Switch
                  checked={newIndexTrusted()}
                  name="plugin_index_trusted"
                  disabled={locked()}
                  onChange={setNewIndexTrusted}
                >
                  {t("console.admin.plugins.indexes.trusted")}
                </Switch>
                <button
                  class="btn btn--quiet"
                  type="submit"
                  disabled={locked() || newIndexUrl().trim() === ""}
                >
                  {t("console.admin.plugins.indexes.add")}
                </button>
              </div>
            </form>
          </div>

          <div class="host__plugins-subsection">
            <div class="host__plugins-subhead">
              <h3>{t("console.admin.plugins.sources.title")}</h3>
              <p class="host__muted">{t("console.admin.plugins.sources.hint")}</p>
            </div>
            <Show
              when={sources().length > 0}
              fallback={<p class="host__muted">{t("console.admin.plugins.sources.empty")}</p>}
            >
              <ul class="host__plugins-list">
                <For each={sources()} keyed={false}>
                  {(entry, position) => (
                    <li class="host__plugins-source">
                      <code class="host__id">{entry()}</code>
                      <button
                        class="btn btn--quiet"
                        type="button"
                        aria-label={t("console.admin.plugins.sources.remove_aria", {
                          source: entry(),
                        })}
                        disabled={locked()}
                        onClick={() => removeSource(position)}
                      >
                        {t("console.admin.plugins.sources.remove")}
                      </button>
                    </li>
                  )}
                </For>
              </ul>
            </Show>
            <form
              class="host__plugins-add"
              aria-label={t("console.admin.plugins.sources.add")}
              onSubmit={addSource}
            >
              <div class="field">
                <label class="field__label" for="host-plugin-source">
                  {t("console.admin.plugins.sources.label")}
                </label>
                <input
                  id="host-plugin-source"
                  class="input mono"
                  type="text"
                  name="plugin_source"
                  placeholder={t("console.admin.plugins.sources.placeholder")}
                  value={newSource()}
                  disabled={locked()}
                  onInput={(event) => {
                    setNewSource(event.currentTarget.value);
                    setSourceError(null);
                  }}
                />
                <Show when={sourceError()}>
                  {(message) => (
                    <span class="field__error" role="alert">
                      {message()}
                    </span>
                  )}
                </Show>
              </div>
              <div class="host__billing-actions">
                <button
                  class="btn btn--quiet"
                  type="submit"
                  disabled={locked() || newSource().trim() === ""}
                >
                  {t("console.admin.plugins.sources.add")}
                </button>
              </div>
            </form>
          </div>
        </section>

        <section class="host__card" aria-labelledby="host-admin-plugins-discovery-title">
          <div class="host__plugins-lead">
            <h2 id="host-admin-plugins-discovery-title">
              {t("console.admin.plugins.discovery.title")}
            </h2>
            <p class="host__muted">{t("console.admin.plugins.discovery.hint")}</p>
          </div>

          <div class="field">
            <span class="field__label">{t("console.admin.plugins.discovery.directory")}</span>
            <SegmentedControl<DirectoryChoice>
              class="host__plugins-segmented"
              label={t("console.admin.plugins.discovery.directory")}
              value={directoryKind()}
              disabled={locked()}
              items={[
                { value: "off", label: t("console.admin.plugins.discovery.off") },
                {
                  value: "integrations_sh",
                  label: t("console.admin.plugins.discovery.integrations"),
                },
                {
                  value: "mcp_registry",
                  label: t("console.admin.plugins.discovery.registry"),
                },
              ]}
              onChange={chooseDirectory}
            />
            <span class="field__hint">{t("console.admin.plugins.discovery.directory.hint")}</span>
          </div>

          <Show when={directoryKind() !== "off"}>
            <div class="field">
              <label class="field__label" for="host-plugin-directory-url">
                {t("console.admin.plugins.discovery.url")}
              </label>
              <input
                id="host-plugin-directory-url"
                class="input mono"
                type="url"
                name="plugin_public_directory_url"
                placeholder={directoryDefaultUrl(directoryKind())}
                value={directoryUrl()}
                disabled={locked()}
                onInput={(event) => {
                  setDirectoryUrl(event.currentTarget.value);
                  edited();
                }}
              />
              <span class="field__hint">
                {t("console.admin.plugins.discovery.url_hint", {
                  url: directoryDefaultUrl(directoryKind()),
                })}
              </span>
            </div>
          </Show>

          <ToggleRow
            checked={allowCustom()}
            onChange={(next) => {
              setAllowCustom(next);
              edited();
            }}
            title={t("console.admin.plugins.discovery.custom.title")}
            hint={t("console.admin.plugins.discovery.custom.hint")}
            disabled={locked()}
          />

          <div class="host__plugins-save">
            <div class="host__plugins-save-info">
              <Show when={dirty()}>
                <span class="host__muted">{t("console.admin.plugins.dirty")}</span>
              </Show>
              <Show when={settingsNotice()}>
                {(message) => (
                  <p class="host__notice" role="status">
                    {message()}
                  </p>
                )}
              </Show>
              <Show when={settingsError()}>
                {(message) => (
                  <p class="field__error" role="alert">
                    {message()}
                  </p>
                )}
              </Show>
            </div>
            <div class="host__plugins-save-actions">
              <Show when={source() === "console"}>
                <InlineConfirm
                  armed={armedResetSettings()}
                  label={t("console.admin.plugins.reset")}
                  confirmLabel={t("console.admin.plugins.reset_armed")}
                  hint={t("console.admin.plugins.reset_hint")}
                  tone="neutral"
                  disabled={locked()}
                  onArm={() => setArmedResetSettings(true)}
                  onCancel={() => setArmedResetSettings(false)}
                  onConfirm={resetSettings}
                />
              </Show>
              <button
                class="btn btn--primary"
                type="button"
                disabled={!dirty() || locked()}
                onClick={() => void saveSettings()}
              >
                {savingSettings()
                  ? t("console.admin.plugins.saving")
                  : t("console.admin.plugins.save")}
              </button>
            </div>
          </div>
        </section>

        <section class="host__card" aria-labelledby="host-admin-plugins-oauth-title">
          <div class="host__plugins-lead">
            <h2 id="host-admin-plugins-oauth-title">{t("console.admin.plugins.oauth.title")}</h2>
            <p class="host__muted">{t("console.admin.plugins.oauth.hint")}</p>
          </div>

          <Show
            when={clients().length > 0}
            fallback={<p class="host__muted">{t("console.admin.plugins.oauth.empty")}</p>}
          >
            <ul class="host__plugins-clients">
              <For each={clients()}>
                {(client) => {
                  const name = () => clientName(client);
                  return (
                    <li class="host__plugins-client">
                      <div class="host__plugins-client-main">
                        <div class="host__plugins-client-head">
                          <strong>{name()}</strong>
                          <span class="badge badge--subtle">
                            {t(
                              client.source === "console"
                                ? "console.admin.plugins.source.console"
                                : "console.admin.plugins.source.config",
                            )}
                          </span>
                          <span class="badge">
                            {t(
                              client.has_secret
                                ? "console.admin.plugins.oauth.secret.stored"
                                : "console.admin.plugins.oauth.secret.none",
                            )}
                          </span>
                        </div>
                        <Show when={client.label !== null && client.label.trim() !== ""}>
                          <span class="host__plugins-url">{client.url}</span>
                        </Show>
                        <dl class="host__plugins-facts">
                          <div class="host__plugins-fact">
                            <dt>{t("console.admin.plugins.oauth.clientId")}</dt>
                            <dd class="host__id">{client.client_id}</dd>
                          </div>
                          <div class="host__plugins-fact">
                            <dt>{t("console.admin.plugins.oauth.authMethod")}</dt>
                            <dd>{authMethodLabel(client.auth_method)}</dd>
                          </div>
                          <div class="host__plugins-fact">
                            <dt>{t("console.admin.plugins.oauth.scopes")}</dt>
                            <dd class={client.scopes ? "host__id" : undefined}>
                              {client.scopes ?? t("console.admin.plugins.oauth.scopes.default")}
                            </dd>
                          </div>
                          <div class="host__plugins-fact">
                            <dt>{t("console.admin.plugins.oauth.resource")}</dt>
                            <dd>
                              {t(
                                client.send_resource
                                  ? "console.admin.plugins.oauth.resource.sent"
                                  : "console.admin.plugins.oauth.resource.notSent",
                              )}
                            </dd>
                          </div>
                        </dl>
                      </div>
                      <div class="host__plugins-client-actions">
                        <button
                          class="btn btn--quiet"
                          type="button"
                          aria-label={t("console.admin.plugins.oauth.edit_aria", {
                            name: name(),
                          })}
                          disabled={locked()}
                          onClick={() => editClient(client)}
                        >
                          {t("console.admin.plugins.oauth.edit")}
                        </button>
                        <InlineConfirm
                          armed={armedDelete() === client.id}
                          label={t("console.admin.plugins.oauth.delete")}
                          ariaLabel={t("console.admin.plugins.oauth.delete_aria", {
                            name: name(),
                          })}
                          confirmLabel={t("console.admin.plugins.oauth.delete_armed", {
                            name: name(),
                          })}
                          hint={t("console.admin.plugins.oauth.delete_hint", {
                            name: name(),
                          })}
                          tone="danger"
                          disabled={locked()}
                          onArm={() => setArmedDelete(client.id)}
                          onCancel={() => setArmedDelete(null)}
                          onConfirm={() => deleteClient(client)}
                        />
                      </div>
                    </li>
                  );
                }}
              </For>
            </ul>
          </Show>

          <Show when={oauthNotice()}>
            {(message) => (
              <p class="host__notice" role="status">
                {message()}
              </p>
            )}
          </Show>
          <Show when={oauthError()}>
            {(message) => (
              <p class="field__error" role="alert">
                {message()}
              </p>
            )}
          </Show>

          <div class="host__plugins-oauth-form">
            <h3>
              {editingId() === null
                ? t("console.admin.plugins.oauth.addTitle")
                : t("console.admin.plugins.oauth.editTitle")}
            </h3>
            <form
              class="host__billing-form"
              aria-label={t(
                editingId() === null
                  ? "console.admin.plugins.oauth.addTitle"
                  : "console.admin.plugins.oauth.editTitle",
              )}
              onSubmit={(event) => void submitClient(event)}
            >
              <div class="host__billing-grid">
                <div class="field">
                  <label class="field__label" for="host-plugin-oauth-url">
                    {t("console.admin.plugins.oauth.url")}
                  </label>
                  <input
                    id="host-plugin-oauth-url"
                    class="input mono"
                    type="url"
                    name="oauth_client_url"
                    required
                    placeholder={t("console.admin.plugins.oauth.url.placeholder")}
                    value={clientUrl()}
                    disabled={locked()}
                    onInput={(event) => setClientUrl(event.currentTarget.value)}
                  />
                </div>
                <div class="field">
                  <label class="field__label" for="host-plugin-oauth-label">
                    {t("console.admin.plugins.oauth.label")}
                  </label>
                  <input
                    id="host-plugin-oauth-label"
                    class="input"
                    type="text"
                    name="oauth_client_label"
                    placeholder={t("console.admin.plugins.oauth.label.placeholder")}
                    value={clientLabel()}
                    disabled={locked()}
                    onInput={(event) => setClientLabel(event.currentTarget.value)}
                  />
                </div>
                <div class="field">
                  <label class="field__label" for="host-plugin-oauth-client-id">
                    {t("console.admin.plugins.oauth.clientId")}
                  </label>
                  <input
                    id="host-plugin-oauth-client-id"
                    class="input mono"
                    type="text"
                    name="oauth_client_id"
                    required
                    placeholder={t("console.admin.plugins.oauth.clientId.placeholder")}
                    value={clientId()}
                    autocomplete="off"
                    disabled={locked()}
                    onInput={(event) => setClientId(event.currentTarget.value)}
                  />
                </div>
                <div class="field">
                  <label class="field__label" for="host-plugin-oauth-secret">
                    {t("console.admin.plugins.oauth.secret")}
                  </label>
                  <input
                    id="host-plugin-oauth-secret"
                    class="input"
                    type="password"
                    name="oauth_client_secret"
                    autocomplete="off"
                    value={clientSecret()}
                    disabled={locked() || clientAuthMethod() === "none"}
                    aria-describedby="host-plugin-oauth-secret-hint"
                    onInput={(event) => setClientSecret(event.currentTarget.value)}
                  />
                  <span class="field__hint" id="host-plugin-oauth-secret-hint">
                    {secretHint()}
                  </span>
                </div>
              </div>

              <div class="field">
                <span class="field__label">{t("console.admin.plugins.oauth.authMethod")}</span>
                <SegmentedControl<OAuthAuthMethod>
                  class="host__plugins-segmented"
                  label={t("console.admin.plugins.oauth.authMethod")}
                  value={clientAuthMethod()}
                  disabled={locked()}
                  items={[
                    {
                      value: "none",
                      label: t("console.admin.plugins.oauth.method.short.none"),
                    },
                    {
                      value: "client_secret_basic",
                      label: t("console.admin.plugins.oauth.method.short.basic"),
                    },
                    {
                      value: "client_secret_post",
                      label: t("console.admin.plugins.oauth.method.short.post"),
                    },
                  ]}
                  onChange={chooseAuthMethod}
                />
                <span class="field__hint">{t("console.admin.plugins.oauth.authMethodHint")}</span>
              </div>

              <div class="field">
                <label class="field__label" for="host-plugin-oauth-scopes">
                  {t("console.admin.plugins.oauth.scopes")}
                </label>
                <input
                  id="host-plugin-oauth-scopes"
                  class="input mono"
                  type="text"
                  name="oauth_client_scopes"
                  placeholder={t("console.admin.plugins.oauth.scopes.placeholder")}
                  value={clientScopes()}
                  autocomplete="off"
                  disabled={locked()}
                  aria-describedby="host-plugin-oauth-scopes-hint"
                  onInput={(event) => setClientScopes(event.currentTarget.value)}
                />
                <span class="field__hint" id="host-plugin-oauth-scopes-hint">
                  {t("console.admin.plugins.oauth.scopes.hint")}
                </span>
              </div>

              <ToggleRow
                checked={clientSendResource()}
                onChange={setClientSendResource}
                title={t("console.admin.plugins.oauth.sendResource")}
                hint={t("console.admin.plugins.oauth.sendResource.hint")}
                disabled={locked()}
              />

              <Show when={formError()}>
                {(message) => (
                  <p class="field__error" role="alert">
                    {message()}
                  </p>
                )}
              </Show>

              <div class="host__billing-actions">
                <Show when={editingId() !== null}>
                  <button
                    class="btn btn--quiet"
                    type="button"
                    disabled={locked()}
                    onClick={cancelEdit}
                  >
                    {t("common.cancel")}
                  </button>
                </Show>
                <button class="btn btn--primary" type="submit" disabled={locked()}>
                  {savingClient()
                    ? t("console.admin.plugins.oauth.saving")
                    : editingId() === null
                      ? t("console.admin.plugins.oauth.add")
                      : t("console.admin.plugins.oauth.saveChanges")}
                </button>
              </div>
            </form>
          </div>

          <div class="host__plugins-oauth-reset">
            <InlineConfirm
              armed={armedResetClients()}
              label={t("console.admin.plugins.oauth.reset")}
              confirmLabel={t("console.admin.plugins.oauth.reset_armed")}
              hint={t("console.admin.plugins.oauth.reset_hint")}
              tone="neutral"
              disabled={locked()}
              onArm={() => setArmedResetClients(true)}
              onCancel={() => setArmedResetClients(false)}
              onConfirm={resetOAuthClients}
            />
          </div>
        </section>
      </Show>
    </div>
  );
}
