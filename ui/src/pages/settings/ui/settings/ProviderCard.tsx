import { createEffect, createSignal, For, Show } from "solid-js";
import type {
  CatalogVendor,
  Model,
  ModelDeclaration,
  ModelOverrideField,
  ModelOverrides,
  ModelSetEnabledResult,
  Provider,
  ProviderProtocol,
  ProviderTest,
  ProviderTestResult,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { modelEnabled, providerDisplayName, providerEnabled } from "@/shared/lib/modelPresentation";
import ActionMenu from "@/shared/ui/ActionMenu";
import FilterChip from "@/shared/ui/FilterChip";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import { ProviderTestStatus } from "@/shared/ui/ProviderConnectionTest";
import ProviderMark from "@/shared/ui/ProviderMark";
import type { ProviderEditChanges, ProviderEditOutcome } from "../../model/settings";
import ModelRow from "./ModelRow";
import ProviderEditDialog from "./ProviderEditDialog";
import ProviderModelAdder from "./ProviderModelAdder";

// A Provider's state in the connected list: available, or paused by an Admin.
function ProviderStatus(props: { enabled: boolean }) {
  return (
    <span class={props.enabled ? "provider-card__state" : "provider-card__state is-paused"}>
      <span class="dot" aria-hidden="true" />
      {props.enabled ? t("settings.providers.configured") : t("settings.providers.paused")}
    </span>
  );
}

// One connected Provider: its identity in the head, its Models in the body. The
// head keeps the two frequent controls (open, more); the menu keeps the
// maintenance actions out of the row's way. The body owns what the reader came
// for: which Models are on, which are filtered, and how to add or remove the
// ones a custom endpoint declares by hand.
export default function ProviderCard(props: {
  provider: Provider;
  models: Model[];
  vendors: CatalogVendor[];
  admin: boolean;
  busy: boolean;
  armedRemove: string | null;
  onArmRemove: (provider: string) => void;
  onCancelRemove: () => void;
  onRemove: (provider: string) => Promise<unknown>;
  onRefresh: (provider: string) => Promise<unknown>;
  onEdit: (
    provider: string,
    changes: { enabled?: boolean; name?: string; base_url?: string; protocol?: ProviderProtocol },
  ) => Promise<boolean>;
  onSave: (provider: string, changes: ProviderEditChanges) => Promise<ProviderEditOutcome>;
  onChangeModels: (
    provider: string,
    changes: { add_models?: ModelDeclaration[]; remove_models?: string[] },
  ) => Promise<string | null>;
  onSetModelsEnabled: (
    provider: string,
    models: string[],
    enabled: boolean,
  ) => Promise<ModelSetEnabledResult | null>;
  onTest: (input: ProviderTest) => Promise<ProviderTestResult>;
  // The workbench owns the one note above its lists, so a note about a write
  // survives the refreshed Provider object replacing this card.
  onNote: (note: string | null) => void;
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
  // A disabled Personal Provider may still be removed, but not edited or
  // refreshed until an Admin allows Personal Providers again.
  maintain?: boolean;
  // The number of Models the Provider holds, before the reader's filter.
  total?: number;
}) {
  const [query, setQuery] = createSignal("");
  const [onlyEnabled, setOnlyEnabled] = createSignal(false);
  const [editing, setEditing] = createSignal(false);
  const [addingModels, setAddingModels] = createSignal(false);
  const [testing, setTesting] = createSignal(false);
  const [testResult, setTestResult] = createSignal<ProviderTestResult | null>(null);
  const [bulkBusy, setBulkBusy] = createSignal(false);
  // A key draft or an editor belongs to the permission that opened it. When the
  // Space stops allowing Personal Provider maintenance, the draft goes with it.
  createEffect(
    () => props.maintain,
    (maintain) => {
      if (maintain === false) {
        setEditing(false);
        setAddingModels(false);
        setTestResult(null);
      }
    },
  );
  const name = () => providerDisplayName(props.provider, props.vendors);
  const enabled = () => providerEnabled(props.provider);
  const total = () => props.total ?? props.models.length;
  const enabledCount = () =>
    props.enabledCount ?? props.models.filter((model) => modelEnabled(model)).length;
  const models = () => props.models;
  const custom = () => props.provider.vendor === null && props.provider.scope !== "deployment";
  // Space Members read the list but neither manage an Admin's Provider nor
  // write a Personal Provider the Space has disabled.
  const canMaintain = () => props.admin && props.maintain !== false;
  const shown = () => {
    const needle = query().trim().toLowerCase();
    return models().filter(
      (model) =>
        (!onlyEnabled() || modelEnabled(model)) &&
        (needle === "" ||
          model.name.toLowerCase().includes(needle) ||
          (model.display_name ?? "").toLowerCase().includes(needle)),
    );
  };

  async function testConnection() {
    if (props.busy || testing()) return;
    props.onNote(null);
    setTesting(true);
    setTestResult(null);
    props.onToggle(true);
    const result = await props.onTest({ provider: props.provider.id });
    setTesting(false);
    setTestResult(result);
  }

  // One command changes every Model the action names. "Only default" still
  // names the default: the Space keeps it enabled and reports it in the
  // answer's `kept_enabled`, so a stale local mark cannot pause the Model the
  // Space runs on.
  async function setAllEnabled(value: boolean) {
    if (props.busy || bulkBusy()) return;
    props.onNote(null);
    const ids = models().map((model) => model.id);
    if (ids.length === 0) return;
    setBulkBusy(true);
    const result = await props.onSetModelsEnabled(props.provider.id, ids, value);
    setBulkBusy(false);
    if (result?.kept_enabled && result.kept_enabled.length > 0) {
      props.onNote(t("settings.models.bulk.defaultKept"));
    }
  }

  async function addModels(names: string[]): Promise<string | null> {
    props.onNote(null);
    return props.onChangeModels(props.provider.id, {
      add_models: names.map((modelName) => ({ name: modelName })),
    });
  }

  async function removeModel(name: string): Promise<string | null> {
    props.onNote(null);
    return props.onChangeModels(props.provider.id, { remove_models: [name] });
  }

  async function saveProvider(changes: ProviderEditChanges): Promise<ProviderEditOutcome> {
    props.onNote(null);
    const outcome = await props.onSave(props.provider.id, changes);
    if (outcome.ok) {
      setEditing(false);
      props.onNote(t("settings.providers.edit.saved"));
    }
    return outcome;
  }

  async function removeProvider() {
    await props.onRemove(props.provider.id);
  }

  function toggleEditing() {
    setAddingModels(false);
    props.onNote(null);
    props.onToggle(true);
    setEditing(true);
  }

  return (
    <article
      class={["provider-card", props.open ? "is-open" : "", enabled() ? "" : "is-paused"]
        .filter(Boolean)
        .join(" ")}
    >
      <header class="provider-card__head">
        <ProviderMark name={name()} />
        <div class="provider-card__identity">
          <h3 class="provider-card__name">{name()}</h3>
          <p class="provider-card__meta">
            <ProviderStatus enabled={enabled()} />
            <span aria-hidden="true">·</span>
            <span>
              {enabledCount() === total()
                ? t("settings.models.providerModels", { count: total() })
                : t("settings.models.providerEnabledCount", {
                    enabled: enabledCount(),
                    total: total(),
                  })}
            </span>
          </p>
        </div>
        <div class="provider-card__actions">
          <Show
            when={props.armedRemove === props.provider.id}
            fallback={
              <>
                <button
                  class="row-action provider-card__expand"
                  type="button"
                  aria-expanded={props.open ? "true" : "false"}
                  aria-label={
                    props.open ? t("settings.models.collapse") : t("settings.models.group")
                  }
                  onClick={() => props.onToggle(!props.open)}
                >
                  <span>
                    {props.open ? t("settings.models.collapse") : t("settings.models.group")}
                  </span>
                  <Icon name={props.open ? "chevron-up" : "chevron-down"} size="sm" />
                </button>
                <Show when={props.admin}>
                  <ActionMenu
                    label={t("settings.models.provider.more", { name: name() })}
                    actionClass="icon-btn"
                    items={[
                      ...(props.maintain === false
                        ? []
                        : [
                            {
                              label: t("settings.providers.refresh"),
                              icon: "repeat" as const,
                              disabled: props.busy,
                              onSelect: () => {
                                props.onToggle(true);
                                void props.onRefresh(props.provider.id);
                              },
                            },
                            {
                              label: t("settings.providers.edit"),
                              icon: "edit" as const,
                              disabled: props.busy,
                              onSelect: toggleEditing,
                            },
                            {
                              label: t("settings.providers.test"),
                              icon: "wifi" as const,
                              disabled: props.busy || testing(),
                              onSelect: () => void testConnection(),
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
                      ...(canMaintain()
                        ? [
                            {
                              label: t("settings.providers.remove"),
                              icon: "trash" as const,
                              danger: true,
                              disabled: props.busy,
                              onSelect: () => props.onArmRemove(props.provider.id),
                            },
                          ]
                        : []),
                    ]}
                  />
                </Show>
              </>
            }
          >
            <InlineConfirm
              armed
              label={t("settings.providers.remove")}
              confirmLabel={t("settings.providers.remove.confirm")}
              hint={t("settings.providers.remove.hint")}
              disabled={props.busy}
              actionClass="row-action row-action--danger"
              onArm={() => props.onArmRemove(props.provider.id)}
              onCancel={props.onCancelRemove}
              onConfirm={removeProvider}
            />
          </Show>
        </div>
      </header>

      <Show when={props.open}>
        <div class="provider-card__body">
          <Show when={testing() || testResult()}>
            <div class="provider-card__test">
              <ProviderTestStatus testing={testing()} result={testResult()} />
            </div>
          </Show>

          <div class="provider-card__tools">
            <label class="model-row__search">
              <Icon name="search" size="sm" />
              <input
                class="input"
                type="search"
                name={`model_search_${props.provider.id}`}
                aria-label={t("settings.models.search")}
                placeholder={t("settings.models.search")}
                autocomplete="off"
                value={query()}
                onInput={(event) => setQuery(event.currentTarget.value)}
              />
            </label>
            <Show when={custom() && canMaintain()}>
              <button
                class="btn btn--quiet provider-card__add"
                type="button"
                disabled={props.busy}
                onClick={() => {
                  props.onNote(null);
                  props.onToggle(true);
                  setAddingModels((open) => !open);
                }}
              >
                <Icon name="plus" size="sm" />
                {t("settings.models.model.add")}
              </button>
            </Show>
          </div>

          <Show when={addingModels() && custom() && canMaintain()}>
            <ProviderModelAdder
              provider={props.provider}
              existing={models().map((model) => model.name)}
              busy={props.busy}
              onTest={() => props.onTest({ provider: props.provider.id })}
              onAdd={addModels}
              onClose={() => setAddingModels(false)}
              onNote={props.onNote}
            />
          </Show>

          <Show when={models().length > 0}>
            <div class="provider-card__filters">
              <fieldset class="model-filter" aria-label={t("settings.models.filter")}>
                <FilterChip active={!onlyEnabled()} onClick={() => setOnlyEnabled(false)}>
                  {t("settings.models.filter.all")}
                </FilterChip>
                <FilterChip active={onlyEnabled()} onClick={() => setOnlyEnabled(true)}>
                  {t("settings.models.filter.enabled")}
                </FilterChip>
              </fieldset>
              <Show when={canMaintain()}>
                <div class="provider-card__bulk">
                  <button
                    class="row-action"
                    type="button"
                    disabled={props.busy || bulkBusy() || enabledCount() === total()}
                    onClick={() => void setAllEnabled(true)}
                  >
                    {t("settings.models.bulk.enableAll")}
                  </button>
                  <Show when={props.holdsDefault}>
                    <button
                      class="row-action"
                      type="button"
                      disabled={props.busy || bulkBusy() || enabledCount() <= 1}
                      onClick={() => void setAllEnabled(false)}
                    >
                      {t("settings.models.bulk.onlyDefault")}
                    </button>
                  </Show>
                </div>
              </Show>
            </div>
          </Show>

          <Show
            when={shown().length > 0}
            fallback={
              <p class="rows__empty">
                {onlyEnabled() && total() > 0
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
                    busy={props.busy}
                    configurable={props.maintain !== false}
                    removable={custom() && props.maintain !== false}
                    providerEnabled={enabled()}
                    onSet={props.onSet}
                    onReset={props.onReset}
                    onDefault={enabled() ? props.onDefault : undefined}
                    onRemove={removeModel}
                  />
                )}
              </For>
              <Show when={shown().length === 0}>
                <p class="rows__empty" role="status">
                  {t("search.empty", { query: query().trim() })}
                </p>
              </Show>
            </div>
          </Show>
        </div>
      </Show>

      <Show when={editing()}>
        <ProviderEditDialog
          provider={props.provider}
          vendors={props.vendors}
          busy={props.busy}
          onClose={() => setEditing(false)}
          onSave={saveProvider}
          onTest={props.onTest}
        />
      </Show>
    </article>
  );
}
