import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import type {
  CatalogVendor,
  Model,
  ModelOverrideField,
  ModelOverrides,
  Provider,
  ProviderProtocol,
  ProviderTestResult,
} from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { messageFor, providerWriteError } from "@/shared/lib/errors";
import {
  modelEnabled,
  providerDisplayName,
  providerEnabled,
  providerHost,
  providerSourceName,
  safeProviderName,
} from "@/shared/lib/modelPresentation";
import { providerTestMessage } from "@/shared/lib/providerTest";
import ActionMenu from "@/shared/ui/ActionMenu";
import Badge from "@/shared/ui/Badge";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import ProviderMark from "@/shared/ui/ProviderMark";
import SearchInput from "@/shared/ui/SearchInput";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import StatePill from "@/shared/ui/StatePill";
import VendorPicker from "@/shared/ui/VendorPicker";
import ModelRow from "./ModelRow";

// The protocol a Provider speaks, in the reader's words.
function protocolLabel(protocol: string): string {
  return t(`settings.protocol.${protocol}` as MessageKey);
}

// The Provider list's forward action: a refresh from the endpoint, or a
// metadata-only refresh that touches no network.
export type ProviderRefreshOutcome = "endpoint" | "metadata" | false;

// One connected Provider: its identity in the head, its Models in the body. The
// head keeps the two frequent controls (open, more); the menu keeps the
// maintenance actions out of the row's way. The body owns in-place editing,
// the connection probe, and the Model list's add/remove/batch controls.
export default function ProviderCard(props: {
  provider: Provider;
  // The Providers shown beside this one. Two cards may share a name; the
  // heading then adds the endpoint's host so the cards stay tellable apart.
  siblings?: Provider[];
  models: Model[];
  vendors: CatalogVendor[];
  admin: boolean;
  busy: boolean;
  armedRemove: string | null;
  onArmRemove: (provider: string) => void;
  onCancelRemove: () => void;
  onRemove: (provider: string) => Promise<unknown>;
  onRefresh: (provider: string) => Promise<ProviderRefreshOutcome>;
  onTest: (provider: string) => Promise<ProviderTestResult>;
  onTestProvider?: (input: {
    provider: string;
    baseUrl?: string;
    apiKey?: string;
    protocol?: ProviderProtocol;
  }) => Promise<ProviderTestResult>;
  onEdit: (
    provider: string,
    changes: {
      enabled?: boolean;
      name?: string;
      base_url?: string;
      protocol?: ProviderProtocol;
      metadata_vendor?: string;
      api_key?: string;
    },
  ) => Promise<boolean>;
  onAddModels: (provider: string, names: string[]) => Promise<boolean>;
  onRemoveModel: (provider: string, model: string) => Promise<boolean>;
  onSetModelsEnabled: (provider: string, models: string[], enabled: boolean) => Promise<boolean>;
  onSet: (model: string, overrides: ModelOverrides) => Promise<boolean>;
  onReset: (model: string, fields: ModelOverrideField[]) => Promise<boolean>;
  onDefault?: (model: string) => Promise<boolean>;
  // How many of the Provider's Models are enabled, before the reader's filter.
  enabledCount?: number;
  // Whether this Provider holds the Space's default Model, which cannot be
  // paused out from under the Space.
  holdsDefault?: boolean;
  // The surface that lists the cards owns which one is open: a Provider write
  // replaces the record object, and the card must keep the state the reader
  // left it in rather than collapsing under them.
  open: boolean;
  onToggle: (open: boolean) => void;
  // The card's Enabled filter is owned by the list so a Provider write that
  // replaces the record does not reset it.
  onlyEnabled?: boolean;
  onToggleOnlyEnabled?: (enabled: boolean) => void;
  // A disabled Personal Provider may still be removed, but not edited or
  // refreshed until an Admin allows Personal Providers again.
  maintain?: boolean;
  // The number of Models the Provider holds, before the reader's filter.
  total?: number;
}) {
  const [query, setQuery] = createSignal("");
  const [editing, setEditing] = createSignal(false);
  const [editName, setEditName] = createSignal("");
  const [editBaseUrl, setEditBaseUrl] = createSignal("");
  const [editProtocol, setEditProtocol] = createSignal<ProviderProtocol>("chat_completions");
  const [editMetadataVendor, setEditMetadataVendor] = createSignal("");
  const [editKey, setEditKey] = createSignal("");
  const [showEditKey, setShowEditKey] = createSignal(false);
  const [addingModels, setAddingModels] = createSignal(false);
  const [newModels, setNewModels] = createSignal("");
  const [discovered, setDiscovered] = createSignal<string[]>([]);
  const [selectedDiscovered, setSelectedDiscovered] = createSignal<Set<string>>(new Set<string>());
  const [fetchingModels, setFetchingModels] = createSignal(false);
  const [fetchError, setFetchError] = createSignal<string | null>(null);
  const [note, setNote] = createSignal<string | null>(null);
  const [testing, setTesting] = createSignal(false);
  const [testResult, setTestResult] = createSignal<ProviderTestResult | null>(null);
  const [saving, setSaving] = createSignal(false);
  let menuTrigger: HTMLButtonElement | undefined;
  // A key draft belongs to the permission that opened it. When the Space stops
  // allowing Personal Provider maintenance, the draft goes with the form.
  createEffect(
    () => props.maintain,
    (maintain) => {
      if (maintain === false) {
        setEditing(false);
        setEditKey("");
        setAddingModels(false);
      }
    },
  );
  const name = () =>
    providerSourceName(props.provider, props.vendors, props.siblings ?? [props.provider]);
  const markName = () => providerDisplayName(props.provider, props.vendors);
  const host = () => providerHost(props.provider);
  const editableName = () => safeProviderName(props.provider.name ?? "");
  const enabled = () => providerEnabled(props.provider);
  const custom = () => props.provider.vendor === null;
  // A catalog connection may override its endpoint or protocol. Only collapse
  // an exact catalog match; never hide a gateway behind the vendor's name.
  const matchesCatalog = () =>
    props.vendors.some(
      (vendor) =>
        vendor.id === props.provider.vendor &&
        vendor.api === props.provider.base_url &&
        vendor.protocol === props.provider.protocol,
    );
  const total = () => props.total ?? props.models.length;
  const enabledCount = () =>
    props.enabledCount ?? props.models.filter((model) => modelEnabled(model)).length;
  const models = () => props.models;
  const filteredByState = createMemo(() =>
    props.onlyEnabled === true ? models().filter((model) => modelEnabled(model)) : models(),
  );
  const shown = () => {
    const needle = query().trim().toLowerCase();
    if (needle === "") return filteredByState();
    return filteredByState().filter(
      (model) =>
        model.name.toLowerCase().includes(needle) ||
        (model.display_name ?? "").toLowerCase().includes(needle),
    );
  };
  const otherModels = () => models().filter((model) => !model.is_default);
  // The edit form's Save answers only a stated change: a blank key on
  // unchanged fields is not a write.
  const editDirty = () => {
    if (editKey().trim() !== "") return true;
    if (editName().trim() !== editableName()) return true;
    if (!custom()) return false;
    return (
      (editBaseUrl().trim() !== "" && editBaseUrl().trim() !== props.provider.base_url) ||
      editProtocol() !== props.provider.protocol ||
      editMetadataVendor().trim() !== (props.provider.metadata_vendor ?? "")
    );
  };
  const anyOtherEnabled = () => otherModels().some((model) => modelEnabled(model));
  const canMaintainModels = () => props.admin && props.maintain !== false && enabled();

  function showNote(text: string | null) {
    setNote(text);
  }

  // An edit form starts from the record. The key stays out of it: it is write
  // only, and an empty field keeps the saved one.
  function openEdit() {
    setEditing(true);
    setAddingModels(false);
    setNote(null);
    setEditName(editableName());
    // An empty replacement keeps the saved endpoint. Never prefill embedded
    // credentials just because an Admin opened the form to change a name.
    const url = props.provider.base_url;
    setEditBaseUrl(/[?#@]/.test(url) ? "" : url);
    setEditProtocol((props.provider.protocol as ProviderProtocol) ?? "chat_completions");
    setEditMetadataVendor(props.provider.metadata_vendor ?? "");
    setEditKey("");
    setShowEditKey(false);
    setTestResult(null);
  }

  async function saveEdit() {
    if (props.busy || saving()) return;
    const changes: {
      name?: string;
      base_url?: string;
      protocol?: ProviderProtocol;
      metadata_vendor?: string;
      api_key?: string;
    } = {};
    const nextName = editName().trim();
    if (nextName !== editableName()) changes.name = nextName;
    if (custom()) {
      const nextBase = editBaseUrl().trim();
      if (nextBase !== "" && nextBase !== props.provider.base_url) changes.base_url = nextBase;
      if (editProtocol() !== props.provider.protocol) changes.protocol = editProtocol();
      const nextMetadata = editMetadataVendor().trim();
      if (nextMetadata !== (props.provider.metadata_vendor ?? "")) {
        changes.metadata_vendor = nextMetadata;
      }
    }
    if (editKey().trim() !== "") changes.api_key = editKey().trim();
    setSaving(true);
    // One command moves the address and its replacement key together. A blank
    // field keeps the sealed key.
    const saved =
      Object.keys(changes).length === 0 ? true : await props.onEdit(props.provider.id, changes);
    setSaving(false);
    if (saved) {
      setEditing(false);
      setEditKey("");
      setShowEditKey(false);
      showNote(t("settings.providers.edited"));
    }
  }

  async function refresh() {
    if (props.busy) return;
    showNote(null);
    const outcome = await props.onRefresh(props.provider.id);
    if (outcome === "endpoint") showNote(t("settings.providers.refreshed"));
    else if (outcome === "metadata") showNote(t("settings.providers.refreshed.metadata"));
  }

  async function test() {
    if (props.busy || testing()) return;
    showNote(null);
    setTestResult(null);
    setTesting(true);
    try {
      setTestResult(await props.onTest(props.provider.id));
    } catch (reason) {
      setTestResult(null);
      showNote(messageFor(providerWriteError(reason)));
    } finally {
      setTesting(false);
    }
  }

  async function testEdit() {
    if (props.busy || testing()) return;
    showNote(null);
    setTestResult(null);
    setTesting(true);
    try {
      const key = editKey().trim();
      // The saved Provider names the address and protocol to fall back to and
      // keeps its sealed key when this probe sends no draft one.
      const result = props.onTestProvider
        ? await props.onTestProvider({
            provider: props.provider.id,
            ...(custom() &&
            editBaseUrl().trim() !== "" &&
            editBaseUrl().trim() !== props.provider.base_url
              ? { baseUrl: editBaseUrl().trim() }
              : {}),
            ...(custom() && editProtocol() !== props.provider.protocol
              ? { protocol: editProtocol() }
              : {}),
            ...(key !== "" ? { apiKey: key } : {}),
          })
        : await props.onTest(props.provider.id);
      setTestResult(result);
    } catch (reason) {
      setTestResult(null);
      showNote(messageFor(providerWriteError(reason)));
    } finally {
      setTesting(false);
    }
  }

  function toggleAddModels() {
    const next = !addingModels();
    setAddingModels(next);
    setEditing(false);
    if (next) {
      setNewModels("");
      setDiscovered([]);
      setSelectedDiscovered(new Set<string>());
      setFetchError(null);
    }
  }

  async function fetchModels() {
    if (props.busy || fetchingModels()) return;
    setFetchingModels(true);
    setFetchError(null);
    try {
      const result = await props.onTest(props.provider.id);
      const existing = new Set(models().map((model) => model.name));
      if (!result.ok) {
        setDiscovered([]);
        setSelectedDiscovered(new Set<string>());
        setFetchError(providerTestMessage(result));
        return;
      }
      const fresh = (result.models ?? []).filter((name) => !existing.has(name));
      setDiscovered(fresh);
      setSelectedDiscovered(new Set<string>());
      if (fresh.length === 0) setFetchError(t("settings.providers.addModel.empty"));
    } catch (reason) {
      setDiscovered([]);
      setFetchError(messageFor(providerWriteError(reason)));
    } finally {
      setFetchingModels(false);
    }
  }

  function toggleDiscovered(name: string) {
    setSelectedDiscovered((current) => {
      const next = new Set(current);
      if (next.has(name)) next.delete(name);
      else next.add(name);
      return next;
    });
  }

  async function addModels() {
    if (props.busy || saving()) return;
    const names = newModels()
      .split(/[,，\n]+/)
      .map((entry) => entry.trim())
      .filter((entry, index, all) => entry !== "" && all.indexOf(entry) === index);
    const selected = [...selectedDiscovered()];
    const allNames = [...new Set([...selected, ...names])];
    if (allNames.length === 0) return;
    setSaving(true);
    const saved = await props.onAddModels(props.provider.id, allNames);
    setSaving(false);
    if (saved) {
      setNewModels("");
      setDiscovered([]);
      setSelectedDiscovered(new Set<string>());
      setAddingModels(false);
      showNote(t("settings.providers.addModel.done"));
    }
  }

  async function removeModel(model: string) {
    if (props.busy || saving()) return;
    setSaving(true);
    const saved = await props.onRemoveModel(props.provider.id, model);
    setSaving(false);
    if (saved) {
      showNote(t("settings.providers.removeModel.done"));
    }
  }

  async function enableAll() {
    if (props.busy || saving()) return;
    setSaving(true);
    const saved = await props.onSetModelsEnabled(
      props.provider.id,
      models()
        .filter((model) => !modelEnabled(model))
        .map((model) => model.id),
      true,
    );
    setSaving(false);
    if (saved) showNote(t("settings.providers.modelsEnabled"));
  }

  async function keepOnlyDefault() {
    if (props.busy || saving() || !props.holdsDefault) return;
    setSaving(true);
    const saved = await props.onSetModelsEnabled(
      props.provider.id,
      otherModels()
        .filter((model) => modelEnabled(model))
        .map((model) => model.id),
      false,
    );
    setSaving(false);
    if (saved) showNote(t("settings.providers.modelsEnabled"));
  }

  return (
    <article
      class={["provider-card", props.open ? "is-open" : "", enabled() ? "" : "is-paused"]
        .filter(Boolean)
        .join(" ")}
    >
      <header class="provider-card__head">
        <ProviderMark
          name={markName()}
          vendor={props.provider.vendor ?? props.provider.metadata_vendor}
        />
        <div class="provider-card__identity">
          <h3 class="provider-card__name">{name()}</h3>
          <p class="provider-card__meta">
            <StatePill
              state={enabled() ? "connected" : "idle"}
              label={
                enabled() ? t("settings.providers.configured") : t("settings.providers.paused")
              }
            />
            <span aria-hidden="true">·</span>
            <span>
              {enabledCount() === total()
                ? total() === 1
                  ? t("settings.models.providerOneModel")
                  : t("settings.models.providerModels", { count: total() })
                : t("settings.models.providerEnabledCount", {
                    enabled: enabledCount(),
                    total: total(),
                  })}
            </span>
          </p>
          <Show when={props.open || !matchesCatalog()}>
            <p class="provider-card__meta provider-card__address">
              <Show when={host() && host() !== markName()}>
                <span class="mono">{host()}</span>
              </Show>
              <Badge>{protocolLabel(props.provider.protocol)}</Badge>
            </p>
          </Show>
        </div>
        <div class="provider-card__actions">
          <Button
            variant="ghost"
            size="sm"
            class="provider-card__expand"
            ariaExpanded={props.open}
            ariaLabel={t(
              props.open ? "settings.models.provider.collapse" : "settings.models.provider.expand",
              { name: name() },
            )}
            onClick={() => props.onToggle(!props.open)}
          >
            <span>{props.open ? t("settings.models.collapse") : t("settings.models.group")}</span>
            <Icon name={props.open ? "chevron-up" : "chevron-down"} size="sm" />
          </Button>
          <Show when={props.admin}>
            <ActionMenu
              label={t("settings.models.provider.more", { name: name() })}
              onTrigger={(element) => {
                menuTrigger = element;
              }}
              items={[
                ...(props.maintain === false
                  ? []
                  : [
                      {
                        label: t("settings.providers.test"),
                        icon: "wifi" as const,
                        disabled: props.busy || testing(),
                        onSelect: () => {
                          props.onToggle(true);
                          void test();
                        },
                      },
                      {
                        label: t("settings.providers.refresh"),
                        icon: "repeat" as const,
                        disabled: props.busy,
                        onSelect: () => {
                          props.onToggle(true);
                          void refresh();
                        },
                      },
                      {
                        label: t("settings.providers.edit"),
                        icon: "edit" as const,
                        disabled: props.busy,
                        onSelect: () => {
                          props.onToggle(true);
                          openEdit();
                        },
                      },
                      {
                        label:
                          enabled() && props.holdsDefault
                            ? t("settings.providers.pause.default")
                            : enabled()
                              ? t("settings.providers.pause")
                              : t("settings.providers.enable"),
                        icon: enabled() ? ("pause" as const) : ("play" as const),
                        disabled: props.busy || (enabled() && props.holdsDefault === true),
                        onSelect: () =>
                          void props.onEdit(props.provider.id, { enabled: !enabled() }),
                      },
                    ]),
                {
                  label: t("settings.providers.remove"),
                  icon: "trash" as const,
                  danger: true,
                  disabled: props.busy,
                  onSelect: () => props.onArmRemove(props.provider.id),
                },
              ]}
            />
          </Show>
        </div>
        <Show when={props.admin}>
          <InlineConfirm
            armed={props.armedRemove === props.provider.id}
            hiddenTrigger
            fallback={() => menuTrigger}
            label={t("settings.providers.remove")}
            confirmLabel={t("settings.providers.remove.confirm")}
            hint={t("settings.providers.remove.hint")}
            disabled={props.busy}
            actionClass="btn btn--ghost btn--ghost-danger btn--sm"
            onArm={() => props.onArmRemove(props.provider.id)}
            onCancel={props.onCancelRemove}
            onConfirm={async () => {
              await props.onRemove(props.provider.id);
            }}
          />
        </Show>
      </header>

      <Show when={props.open}>
        <div class="provider-card__body">
          <Show when={note()}>
            <p class="panel__note settings-models__note" role="status">
              {note()}
            </p>
          </Show>

          <Show when={editing() && props.maintain !== false}>
            <form
              class="provider-edit"
              onSubmit={(event) => {
                event.preventDefault();
                void saveEdit();
              }}
            >
              <label class="field">
                <span class="field__label">{t("settings.providers.rename.label")}</span>
                <input
                  class="input"
                  name="provider_name"
                  type="text"
                  autocomplete="off"
                  placeholder={t("settings.providers.rename.placeholder")}
                  value={editName()}
                  onInput={(event) => setEditName(event.currentTarget.value)}
                />
              </label>
              <Show when={custom()}>
                <div class="field-row">
                  <label class="field">
                    <span class="field__label">{t("settings.providers.baseUrl")}</span>
                    <input
                      class="input mono"
                      name="provider_base_url"
                      inputmode="url"
                      autocomplete="off"
                      placeholder={t("settings.providers.edit.savedAddress")}
                      value={editBaseUrl()}
                      onInput={(event) => setEditBaseUrl(event.currentTarget.value)}
                    />
                  </label>
                  <label class="field">
                    <span class="field__label">{t("settings.providers.protocol")}</span>
                    <select
                      class="input"
                      name="provider_protocol"
                      value={editProtocol()}
                      onChange={(event) =>
                        setEditProtocol(event.currentTarget.value as ProviderProtocol)
                      }
                    >
                      <option value="chat_completions">
                        {t("settings.protocol.chat_completions")}
                      </option>
                      <option value="openai_responses">
                        {t("settings.protocol.openai_responses")}
                      </option>
                      <option value="anthropic_messages">
                        {t("settings.protocol.anthropic_messages")}
                      </option>
                    </select>
                  </label>
                </div>
                <div class="field">
                  <span class="field__label">{t("settings.providers.metadataVendor")}</span>
                  <VendorPicker
                    name="provider_metadata_vendor"
                    ariaLabel={t("settings.providers.metadataVendor")}
                    emptyLabel={t("settings.providers.metadataVendor.none")}
                    searchPlaceholder={t("settings.models.quick.search")}
                    value={editMetadataVendor()}
                    options={props.vendors.map((vendor) => ({
                      value: vendor.id,
                      label: vendor.name,
                    }))}
                    onChange={setEditMetadataVendor}
                  />
                </div>
              </Show>
              <label class="field">
                <span class="field__label">{t("settings.providers.edit.key")}</span>
                <div class="provider-key-field">
                  <input
                    class="input"
                    name="replace_api_key"
                    type={showEditKey() ? "text" : "password"}
                    autocomplete="off"
                    placeholder={t("settings.providers.replace.label")}
                    value={editKey()}
                    onInput={(event) => setEditKey(event.currentTarget.value)}
                  />
                  <IconButton
                    class="provider-key-field__toggle"
                    icon={showEditKey() ? "eye-off" : "eye"}
                    label={showEditKey() ? t("setup.apiKey.hide") : t("setup.apiKey.show")}
                    ariaPressed={showEditKey()}
                    onClick={() => setShowEditKey((shown) => !shown)}
                  />
                </div>
                <span class="field__hint">{t("settings.providers.edit.hint")}</span>
              </label>
              <div class="provider-edit__actions">
                <Button
                  variant="quiet"
                  onClick={() => {
                    setEditing(false);
                    setEditKey("");
                  }}
                >
                  {t("common.cancel")}
                </Button>
                <Button
                  variant="quiet"
                  disabled={props.busy || testing()}
                  onClick={() => void testEdit()}
                >
                  {testing() ? t("common.working") : t("settings.providers.test")}
                </Button>
                <Button
                  variant="primary"
                  type="submit"
                  disabled={props.busy || saving() || !editDirty()}
                >
                  {props.busy || saving() ? t("common.working") : t("common.save")}
                </Button>
              </div>
            </form>
          </Show>

          <Show when={testResult()}>
            {(result) => (
              <div
                class={
                  result().ok
                    ? "provider-test provider-test--ok"
                    : "provider-test provider-test--warn"
                }
                role="status"
              >
                <p class="provider-test__line">{providerTestMessage(result())}</p>
                <Show when={result().model_found !== undefined}>
                  <p class="caption">
                    {result().model_found
                      ? t("settings.providers.test.modelFound")
                      : t("settings.providers.test.modelMissing")}
                  </p>
                </Show>
                <Show when={props.maintain !== false && custom() && result().suggested_base_url}>
                  {(suggested) => (
                    <button
                      class="link-btn"
                      type="button"
                      onClick={() => {
                        // Initialize the edit form from the saved Provider only
                        // when closed; when already editing, keep unsaved name,
                        // protocol, metadata, and replacement key edits intact.
                        if (!editing()) openEdit();
                        setEditBaseUrl(suggested());
                        setTestResult(null);
                      }}
                    >
                      {t("settings.providers.test.useSuggested", { url: suggested() })}
                    </button>
                  )}
                </Show>
              </div>
            )}
          </Show>

          <div class="provider-card__tools">
            <SearchInput
              size="sm"
              name={`model_search_${props.provider.id}`}
              ariaLabel={t("settings.models.search")}
              placeholder={t("settings.models.search")}
              value={query()}
              onInput={setQuery}
            />
            <Show when={custom() && canMaintainModels()}>
              <Button
                variant="ghost"
                size="sm"
                disabled={props.busy || saving()}
                onClick={toggleAddModels}
              >
                <Icon name="plus" size="sm" />
                {t("settings.providers.addModel")}
              </Button>
            </Show>
          </div>

          <div class="model-filter provider-card__filters">
            <SegmentedControl<"all" | "enabled">
              label={t("settings.models.filter")}
              value={props.onlyEnabled === true ? "enabled" : "all"}
              items={[
                {
                  value: "all",
                  label: t("settings.models.filter.allCount", { count: total() }),
                },
                {
                  value: "enabled",
                  label: t("settings.models.filter.enabledCount", { count: enabledCount() }),
                },
              ]}
              onChange={(value) => props.onToggleOnlyEnabled?.(value === "enabled")}
            />
            <Show when={canMaintainModels()}>
              <span class="provider-card__batch">
                <button
                  class="link-btn"
                  type="button"
                  disabled={props.busy || saving() || enabledCount() === total()}
                  onClick={() => void enableAll()}
                >
                  {t("settings.providers.enableAll")}
                </button>
                <button
                  class="link-btn"
                  type="button"
                  disabled={props.busy || saving() || !props.holdsDefault || !anyOtherEnabled()}
                  onClick={() => void keepOnlyDefault()}
                >
                  {t("settings.providers.keepDefault")}
                </button>
              </span>
            </Show>
          </div>

          <Show when={addingModels() && canMaintainModels()}>
            <form
              class="provider-add-model"
              onSubmit={(event) => {
                event.preventDefault();
                void addModels();
              }}
            >
              <div class="provider-add-model__discover">
                <Button
                  variant="quiet"
                  disabled={props.busy || fetchingModels()}
                  onClick={() => void fetchModels()}
                >
                  {fetchingModels()
                    ? t("settings.providers.addModel.fetching")
                    : t("settings.providers.addModel.fetch")}
                </Button>
                <Show when={fetchError()}>
                  {(message) => (
                    <p class="field__hint" role="status">
                      {message()}
                    </p>
                  )}
                </Show>
                <Show when={discovered().length > 0}>
                  <div class="provider-add-model__list">
                    <For each={discovered()}>
                      {(name) => (
                        <label class="check">
                          <input
                            type="checkbox"
                            checked={selectedDiscovered().has(name)}
                            onChange={() => toggleDiscovered(name)}
                          />
                          <span class="mono">{name}</span>
                        </label>
                      )}
                    </For>
                  </div>
                </Show>
              </div>
              <label class="field">
                <span class="field__label">{t("settings.providers.addModel.title")}</span>
                <textarea
                  class="input mono provider-manual__input"
                  name="new_models"
                  rows={2}
                  placeholder={t("settings.providers.addModel.placeholder")}
                  value={newModels()}
                  onInput={(event) => setNewModels(event.currentTarget.value)}
                />
                <span class="field__hint">{t("settings.providers.addModel.hint")}</span>
              </label>
              <div class="provider-edit__actions">
                <Button
                  variant="quiet"
                  onClick={() => {
                    setAddingModels(false);
                    setNewModels("");
                  }}
                >
                  {t("common.cancel")}
                </Button>
                <Button
                  variant="primary"
                  type="submit"
                  disabled={
                    props.busy ||
                    saving() ||
                    (newModels().trim() === "" && selectedDiscovered().size === 0)
                  }
                >
                  {t("settings.providers.addModel")}
                </Button>
              </div>
            </form>
          </Show>

          <Show
            when={models().length > 0}
            fallback={
              <p class="rows__empty">
                {props.onlyEnabled === true
                  ? t("settings.models.filter.empty")
                  : t("settings.models.empty.provider")}
              </p>
            }
          >
            <div class="model-list">
              <For each={shown()}>
                {(model) => (
                  <ModelRow
                    model={model}
                    vendor={props.provider.vendor}
                    protocol={props.provider.protocol}
                    admin={props.admin}
                    busy={props.busy || saving()}
                    configurable={props.maintain !== false}
                    providerEnabled={enabled()}
                    onSet={props.onSet}
                    onReset={props.onReset}
                    onDefault={enabled() ? props.onDefault : undefined}
                    onRemove={
                      custom() && canMaintainModels() && !model.is_default
                        ? async () => removeModel(model.name)
                        : undefined
                    }
                  />
                )}
              </For>
              <Show when={shown().length === 0}>
                <p class="rows__empty" role="status">
                  {query().trim() !== ""
                    ? t("search.empty", { query: query().trim() })
                    : t("settings.models.filter.empty")}
                </p>
              </Show>
            </div>
          </Show>
        </div>
      </Show>
    </article>
  );
}
