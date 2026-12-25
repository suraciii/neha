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
import { locale, type MessageKey, t } from "@/shared/i18n";
import { vendorDisplayName } from "@/shared/lib/domain";
import { messageFor, providerWriteError } from "@/shared/lib/errors";
import {
  modelEnabled,
  modelLabel,
  modelsWithIncompatibleCustomThinking,
  providerDisplayName,
  providerEnabled,
  providerHost,
  providerSourceName,
  providerTestMessage,
  safeProviderName,
} from "@/shared/lib/models";
import ActionMenu from "@/shared/ui/ActionMenu";
import Badge from "@/shared/ui/Badge";
import Button from "@/shared/ui/Button";
import { Field, Input, Select } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import PasswordInput from "@/shared/ui/PasswordInput";
import ProviderMark from "@/shared/ui/ProviderMark";
import SearchInput from "@/shared/ui/SearchInput";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import VendorPicker from "@/shared/ui/VendorPicker";
import ModelRow from "./ModelRow";
import { MODEL_ROLES, type ModelRole, modelRole, modelRoleLabel } from "./modelRole";
import "./ProviderCard.css";

// The protocol a Provider speaks, in the reader's words.
function protocolLabel(protocol: string): string {
  return t(`settings.protocol.${protocol}` as MessageKey);
}

// The Provider list's forward action: a refresh from the endpoint, or a
// metadata-only refresh that touches no network.
export type ProviderRefreshOutcome = "endpoint" | "metadata" | false;

function matchesText(text: string, query: string): boolean {
  const words = query
    .trim()
    .toLowerCase()
    .split(/\s+/u)
    .filter((word) => word !== "");
  if (words.length === 0) return true;
  const haystack = text.toLowerCase();
  return words.every((word) => haystack.includes(word));
}

// One connected Provider. Collapsed it is a single quiet line: the brand mark,
// the name a reader knows, the arrow that opens it, and a menu for maintenance.
// The mark, the name, and the arrow are one hit target. Opened, it lists the
// Models the Provider offers under the use each serves, indented against a
// rule that shows what belongs to the Provider above it.
export default function ProviderCard(props: {
  provider: Provider;
  // The Providers shown beside this one. Two cards may share a name; the
  // heading then adds the endpoint's suffix so the cards stay tellable apart.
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
  onSet: (model: string, overrides: ModelOverrides) => Promise<boolean>;
  onReset: (model: string, fields: ModelOverrideField[]) => Promise<boolean>;
  // Opens one Model's configuration page in place of the Models pane.
  onConfigure?: (model: Model) => void;
  // Whether this Provider holds the Space's default Model. It then cannot be
  // disabled or removed out from under the Space; the menu says why.
  holdsDefault?: boolean;
  // The surface that lists the cards owns which are open: a Provider write
  // replaces the record object, and the card must keep the state the reader
  // left it in rather than collapsing under them.
  open: boolean;
  onToggle: (open: boolean) => void;
  // A disabled Personal Provider may still be removed, but not edited,
  // refreshed, or re-tested until an Admin allows Personal Providers again.
  maintain?: boolean;
}) {
  const [editing, setEditing] = createSignal(false);
  const [editName, setEditName] = createSignal("");
  const [editBaseUrl, setEditBaseUrl] = createSignal("");
  const [editProtocol, setEditProtocol] = createSignal<ProviderProtocol>("chat_completions");
  const [editMetadataVendor, setEditMetadataVendor] = createSignal("");
  const [editKey, setEditKey] = createSignal("");
  const [note, setNote] = createSignal<string | null>(null);
  const [testing, setTesting] = createSignal(false);
  const [testResult, setTestResult] = createSignal<ProviderTestResult | null>(null);
  const [saving, setSaving] = createSignal(false);
  const adaptedCustomModels = createMemo(() =>
    !editing() || editProtocol() === props.provider.protocol
      ? []
      : modelsWithIncompatibleCustomThinking(props.models, editProtocol()),
  );
  const protocolResetHint = () => {
    const affected = adaptedCustomModels();
    if (affected.length === 0) return "";
    const protocol = protocolLabel(editProtocol());
    const separator = locale().startsWith("zh") ? "、" : ", ";
    if (affected.length <= 2) {
      return t("settings.providers.edit.protocolThinkingReset", {
        protocol,
        models: affected.map(modelLabel).join(separator),
      });
    }
    return t("settings.providers.edit.protocolThinkingResetMany", {
      protocol,
      models: affected.slice(0, 2).map(modelLabel).join(separator),
      count: affected.length,
    });
  };
  const [query, setQuery] = createSignal("");
  const [onlyEnabled, setOnlyEnabled] = createSignal(false);
  // A row disabled while the Enabled filter is on stays put with its own undo,
  // so the list never jumps under the pointer that just changed it.
  const [retained, setRetained] = createSignal<ReadonlySet<string>>(new Set<string>());
  let menuTrigger: HTMLButtonElement | undefined;
  // A key draft belongs to the permission that opened it. When the Space stops
  // allowing Personal Provider maintenance, the draft goes with the form.
  createEffect(
    () => props.maintain,
    (maintain) => {
      if (maintain === false) {
        setEditing(false);
        setEditKey("");
      }
    },
  );
  // Rows render by `model.id`, so a write that answers by reading the list
  // again keeps each row's switch, its pending state, and the keyboard.
  const byId = createMemo(() => new Map(props.models.map((model) => [model.id, model])));
  const name = () =>
    providerSourceName(props.provider, props.vendors, props.siblings ?? [props.provider]);
  const markName = () => providerDisplayName(props.provider, props.vendors);
  const host = () => providerHost(props.provider);
  const editableName = () => safeProviderName(props.provider.name ?? "");
  const enabled = () => providerEnabled(props.provider);
  const custom = () => props.provider.vendor === null;
  const maintainable = () => props.maintain !== false;
  const total = () => props.models.length;
  const enabledCount = () => props.models.filter((model) => modelEnabled(model)).length;
  const long = () => total() > 6;
  // Only a list long enough to hide rows earns a search, and only a partly
  // curated Provider earns the state filter.
  const canFilter = () =>
    long() && enabled() && (onlyEnabled() || (enabledCount() > 0 && enabledCount() < total()));
  const failed = () => testResult() !== null && testResult()?.ok === false;
  const summary = () => {
    if (!enabled()) return t("settings.providers.disabledState");
    if (failed()) return providerTestMessage(testResult() as ProviderTestResult);
    if (total() > 0 && enabledCount() === 0) return t("settings.providers.modelsAllDisabled");
    return "";
  };
  const roles = createMemo<ModelRole[]>(() => {
    const present = new Set<ModelRole>(props.models.map((model) => modelRole(model)));
    return MODEL_ROLES.filter((role) => present.has(role));
  });
  const matching = createMemo(() =>
    props.models.filter((model) =>
      matchesText(
        `${model.display_name ?? ""} ${model.name} ${modelRoleLabel(modelRole(model))}`,
        query(),
      ),
    ),
  );
  const activeMatching = () => matching().filter((model) => modelEnabled(model));
  const visible = createMemo(() =>
    canFilter() && onlyEnabled()
      ? matching().filter((model) => modelEnabled(model) || retained().has(model.id))
      : matching(),
  );
  const groupIds = (role: ModelRole) =>
    visible()
      .filter((model) => modelRole(model) === role)
      .map((model) => model.id);
  const onlyEnabledView = () => canFilter() && onlyEnabled();

  function clearRetained() {
    setRetained(new Set<string>());
  }

  function search(value: string) {
    clearRetained();
    setQuery(value);
  }

  function selectFilter(next: "all" | "enabled") {
    clearRetained();
    setOnlyEnabled(next === "enabled");
  }

  // A second press belongs to this switch, never to another Model: a row the
  // Enabled filter would hide stays with its own undo until the reader picks
  // another view.
  function retain(model: Model) {
    if (onlyEnabledView()) setRetained((kept) => new Set(kept).add(model.id));
  }

  function showNote(text: string | null) {
    setNote(text);
  }

  // An edit form starts from the record. The key stays out of it: it is write
  // only, and an empty field keeps the saved one.
  function openEdit() {
    setEditing(true);
    setNote(null);
    setEditName(editableName());
    // An empty replacement keeps the saved endpoint. Never prefill embedded
    // credentials just because an Admin opened the form to change a name.
    const url = props.provider.base_url;
    setEditBaseUrl(/[?#@]/u.test(url) ? "" : url);
    setEditProtocol((props.provider.protocol as ProviderProtocol) ?? "chat_completions");
    setEditMetadataVendor(props.provider.metadata_vendor ?? "");
    setEditKey("");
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

  // Folding ends the undo window without changing the search or filter.
  function fold() {
    clearRetained();
    props.onToggle(!props.open);
  }

  return (
    <article
      class={["provider-card", props.open ? "is-open" : "", enabled() ? "" : "is-disabled"]
        .filter(Boolean)
        .join(" ")}
      data-provider={props.provider.id}
    >
      <header class="provider-card__head">
        <button
          type="button"
          class="provider-card__toggle"
          data-provider-toggle={props.provider.id}
          aria-expanded={props.open ? "true" : "false"}
          aria-controls={`provider-models-${props.provider.id}`}
          aria-label={t(
            props.open ? "settings.models.provider.collapse" : "settings.models.provider.expand",
            { name: name() },
          )}
          onClick={fold}
        >
          <ProviderMark
            name={markName()}
            vendor={props.provider.vendor ?? props.provider.metadata_vendor}
          />
          <span class="provider-card__name">{name()}</span>
          <Icon name="chevron-down" size="sm" class="provider-card__arrow" />
          <Show when={summary()}>
            <span
              class="provider-card__status"
              id={`provider-status-${props.provider.id}`}
              data-error={failed() ? "true" : undefined}
            >
              {summary()}
            </span>
          </Show>
        </button>
        <Show when={props.admin}>
          <Show when={failed() && maintainable()}>
            <Button variant="quiet" size="sm" disabled={props.busy || testing()} onClick={test}>
              {t("settings.providers.retry")}
            </Button>
          </Show>
          <ActionMenu
            label={t("settings.models.provider.more", { name: name() })}
            header={
              <>
                <Show when={host() !== "" && host() !== name()}>
                  <span class="provider-card__host mono">{host()}</span>
                </Show>
                <Show when={props.holdsDefault}>
                  <span class="provider-card__reason">
                    {t("settings.providers.disable.defaultHint")}
                  </span>
                </Show>
              </>
            }
            onTrigger={(element) => {
              menuTrigger = element;
            }}
            items={[
              ...(maintainable()
                ? [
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
                      label: enabled()
                        ? t(
                            props.holdsDefault
                              ? "settings.providers.disable.default"
                              : "settings.providers.disable",
                          )
                        : t("settings.providers.enable"),
                      icon: enabled() ? ("minus" as const) : ("check" as const),
                      // Taking the Space's default Model away is a change the
                      // reader makes in the default picker, not here.
                      disabled: props.busy || (enabled() && props.holdsDefault === true),
                      onSelect: () => void props.onEdit(props.provider.id, { enabled: !enabled() }),
                    },
                  ]
                : []),
              {
                label: t("settings.providers.remove"),
                icon: "trash" as const,
                danger: true,
                // The Space's default Model must keep the Provider that serves
                // it, so its own removal is refused with the same sentence.
                disabled: props.busy || props.holdsDefault === true,
                onSelect: () => props.onArmRemove(props.provider.id),
              },
            ]}
          />
        </Show>
        <Show when={props.admin}>
          <InlineConfirm
            armed={props.armedRemove === props.provider.id}
            hiddenTrigger
            fallback={() => menuTrigger}
            label={t("settings.providers.remove")}
            confirmLabel={t("settings.providers.remove.confirm")}
            hint={t("settings.providers.remove.hint")}
            disabled={props.busy}
            actionVariant="ghost-danger"
            actionSize="sm"
            onArm={() => props.onArmRemove(props.provider.id)}
            onCancel={props.onCancelRemove}
            onConfirm={async () => {
              await props.onRemove(props.provider.id);
            }}
          />
        </Show>
      </header>

      <div
        id={`provider-models-${props.provider.id}`}
        class="provider-card__body"
        hidden={!props.open}
      >
        <Show when={props.open}>
          <Show when={note()}>
            <p class="panel__note settings-models__note" role="status">
              {note()}
            </p>
          </Show>

          <Show when={editing() && maintainable()}>
            <form
              class="provider-edit"
              onSubmit={(event) => {
                event.preventDefault();
                void saveEdit();
              }}
            >
              <Field label={t("settings.providers.rename.label")} forId="provider-edit-name">
                <Input
                  id="provider-edit-name"
                  name="provider_name"
                  autocomplete="off"
                  placeholder={t("settings.providers.rename.placeholder")}
                  value={editName()}
                  onInput={(event) => setEditName(event.currentTarget.value)}
                />
              </Field>
              <Show when={custom()}>
                <div class="field-row">
                  <Field label={t("settings.providers.baseUrl")} forId="provider-edit-base-url">
                    <Input
                      id="provider-edit-base-url"
                      class="mono"
                      name="provider_base_url"
                      inputmode="url"
                      autocomplete="off"
                      placeholder={t("settings.providers.edit.savedAddress")}
                      value={editBaseUrl()}
                      onInput={(event) => setEditBaseUrl(event.currentTarget.value)}
                    />
                  </Field>
                  <Field label={t("settings.providers.protocol")} forId="provider-edit-protocol">
                    <Select
                      id="provider-edit-protocol"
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
                    </Select>
                  </Field>
                </div>
                <Show when={protocolResetHint()}>
                  <p class="field__hint" role="status">
                    {protocolResetHint()}
                  </p>
                </Show>
                <Field label={t("settings.providers.metadataVendor")}>
                  <VendorPicker
                    name="provider_metadata_vendor"
                    ariaLabel={t("settings.providers.metadataVendor")}
                    emptyLabel={t("settings.providers.metadataVendor.none")}
                    searchPlaceholder={t("settings.models.search")}
                    value={editMetadataVendor()}
                    options={props.vendors.map((vendor) => ({
                      value: vendor.id,
                      label: vendorDisplayName(vendor, locale()),
                    }))}
                    onChange={setEditMetadataVendor}
                  />
                </Field>
              </Show>
              <Field
                label={t("settings.providers.edit.key")}
                forId="provider-edit-key"
                hint={t("settings.providers.edit.hint")}
              >
                <PasswordInput
                  id="provider-edit-key"
                  name="replace_api_key"
                  autocomplete="off"
                  placeholder={t("settings.providers.replace.label")}
                  value={editKey()}
                  onInput={(event) => setEditKey(event.currentTarget.value)}
                  showLabel={t("setup.apiKey.show")}
                  hideLabel={t("setup.apiKey.hide")}
                />
              </Field>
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
                <Button variant="primary" type="submit" disabled={props.busy || saving()}>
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
                <Show when={maintainable() && custom() && result().suggested_base_url}>
                  {(suggested) => (
                    <Button
                      variant="link"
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
                    </Button>
                  )}
                </Show>
              </div>
            )}
          </Show>

          <div class="provider-card__address">
            <Show when={host() && host() !== markName()}>
              <span class="mono">{host()}</span>
            </Show>
            <Badge>{protocolLabel(props.provider.protocol)}</Badge>
          </div>

          <Show when={long()}>
            <div class="provider-card__tools">
              <SearchInput
                size="sm"
                name={`model_search_${props.provider.id}`}
                ariaLabel={t("settings.models.search")}
                placeholder={t("settings.providers.searchModels")}
                value={query()}
                onInput={search}
              />
              <Show when={canFilter()}>
                <SegmentedControl<"all" | "enabled">
                  label={t("settings.models.filter")}
                  value={onlyEnabled() ? "enabled" : "all"}
                  items={[
                    {
                      value: "all",
                      label: t("settings.models.filter.allCount", { count: matching().length }),
                    },
                    {
                      value: "enabled",
                      label: t("settings.models.filter.enabledCount", {
                        count: activeMatching().length,
                      }),
                    },
                  ]}
                  onChange={selectFilter}
                />
              </Show>
            </div>
          </Show>

          <Show
            when={visible().length > 0}
            fallback={
              <p class="provider-card__empty" role="status">
                {total() === 0
                  ? t("settings.models.empty.provider")
                  : matching().length > 0
                    ? t("settings.providers.modelsEmpty.disabled")
                    : t("settings.providers.modelsEmpty")}
              </p>
            }
          >
            <div class="provider-card__models">
              <For each={roles()}>
                {(role) => (
                  <Show when={groupIds(role).length > 0}>
                    <div class="model-group">
                      <Show when={roles().length > 1}>
                        <h3 class="model-group__title">{modelRoleLabel(role)}</h3>
                      </Show>
                      <For each={groupIds(role)}>
                        {(id) => (
                          <Show when={byId().get(id)}>
                            {(model) => (
                              <ModelRow
                                model={model()}
                                vendor={props.provider.vendor}
                                protocol={props.provider.protocol}
                                admin={props.admin}
                                busy={props.busy || saving()}
                                configurable={maintainable()}
                                providerEnabled={enabled()}
                                showPausedMark={props.provider.scope === "deployment"}
                                retained={retained().has(model().id)}
                                onSet={props.onSet}
                                onReset={props.onReset}
                                onConfigure={props.onConfigure}
                                onDisable={retain}
                              />
                            )}
                          </Show>
                        )}
                      </For>
                    </div>
                  </Show>
                )}
              </For>
            </div>
          </Show>
        </Show>
      </div>
    </article>
  );
}
