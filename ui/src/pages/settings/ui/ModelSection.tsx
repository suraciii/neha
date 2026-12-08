// The Model section: one screen for everything about the Space's Models. The
// Providers the Space connected are rows; a row opens in place into its own
// editor; the Space's default Model is the one value the section states at the
// top. Adding a Provider is one action under the list, never a form that sits
// open beside it.
import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import type {
  CatalogPreview,
  CatalogStatus,
  CatalogVendor,
  Model,
  ModelOverrideField,
  ModelOverrides,
  ModelPricing,
  Provider,
  ProviderPreviewResult,
  ProviderProtocol,
  SpaceCreditSummary,
  ThinkingLevel,
} from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import {
  badgeSource,
  deprecated,
  type FieldSource,
  hasOverrides,
  metadataUnavailable,
  modelFieldSource,
  sourceOf,
} from "@/shared/lib/domain";
import {
  formatMicroUsd,
  formatModelRate,
  microUsdToInput,
  parseUsdInputToMicroUsd,
  pricingIsFree,
} from "@/shared/lib/usage";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import Popover from "@/shared/ui/Popover";
import ProviderConnectForm, { type CustomProviderInput } from "@/shared/ui/ProviderConnectForm";
import type { SettingsReadStatus } from "../model/store";
import CatalogSection from "./settings/CatalogSection";
import type { createModelSectionState } from "./settings/sectionState";

const USAGE_GUIDE =
  "https://github.com/suraciii/neha/blob/main/docs/usage.md#provider-costs-and-limits";

// A field's Override and Reset actions sit in the field's own row, so their
// visible words stay the action alone; the accessible name still says which
// field and Model they act on. The copy carries a `{field}` slot, which is
// empty here until the catalog names short forms.
function fieldAction(key: "model.field.override" | "model.field.reset"): string {
  return t(key, { field: "" }).trim();
}

// How much thought a Model can give, cheapest first.
const LEVELS: ThinkingLevel[] = ["off", "minimal", "low", "medium", "high", "max"];

const MODEL_FIELDS: { field: ModelOverrideField; label: MessageKey }[] = [
  { field: "context_limit", label: "model.field.context_limit" },
  { field: "max_output", label: "model.field.max_output" },
  { field: "reads_images", label: "model.field.reads_images" },
  { field: "tools", label: "model.field.tools" },
  { field: "thinking", label: "model.field.thinking" },
  { field: "pricing", label: "model.field.pricing" },
];

function sourceLabel(source: FieldSource): string {
  return t(`model.source.${source}`);
}

function ModelMarks(props: { model: Model; vendor: string | null }) {
  return (
    <span class="model-marks">
      <span class="badge">{sourceLabel(badgeSource(props.model, props.vendor))}</span>
      <Show when={props.model.is_default}>
        <span class="badge badge--default">{t("model.default")}</span>
      </Show>
      <Show when={deprecated(props.model)}>
        <span class="badge badge--warning">{t("model.deprecated")}</span>
      </Show>
      <Show when={metadataUnavailable(props.model, props.vendor)}>
        <span class="badge">{t("model.metadataUnavailable")}</span>
      </Show>
    </span>
  );
}

// One level of a Model's thinking mapping, as the Admin edits it.
interface ThinkingRow {
  offered: boolean;
  api: string;
}

function emptyThinkingRows(): Record<string, ThinkingRow> {
  const rows: Record<string, ThinkingRow> = {};
  for (const level of LEVELS) rows[level] = { offered: false, api: "" };
  return rows;
}

function thinkingRows(thinking: NonNullable<Model["thinking"]>): Record<string, ThinkingRow> {
  const rows = emptyThinkingRows();
  for (const option of thinking.levels) {
    rows[option.level] = { offered: true, api: option.api === null ? "" : String(option.api) };
  }
  return rows;
}

// The name a reader recognizes: the catalog vendor's name, else the host of a
// manual Provider's address.
function providerName(provider: Provider, vendors: CatalogVendor[]): string {
  const known = vendors.find((vendor) => vendor.id === provider.vendor);
  if (known) return known.name;
  try {
    return new URL(provider.base_url).host;
  } catch {
    return provider.base_url;
  }
}

export interface ModelSectionProps {
  state: ReturnType<typeof createModelSectionState>;
  providers: Provider[];
  models: Model[];
  vendors: CatalogVendor[];
  catalog: CatalogStatus | null;
  catalogLoadStatus: SettingsReadStatus;
  providersStatus: SettingsReadStatus;
  deploymentCredit?: SpaceCreditSummary | null;
  admin: boolean;
  busy: boolean;
  onCatalog: () => Promise<boolean>;
  onRefreshCatalog: () => Promise<void>;
  onRefreshProviders: () => Promise<void>;
  onNote: (note: MessageKey | null) => void;
  onConnect: (input: {
    vendor: string;
    apiKey: string;
    baseUrl: string | null;
    protocol: ProviderProtocol | null;
    thinking: ThinkingLevel | null;
  }) => Promise<boolean>;
  onProvider: (input: CustomProviderInput) => Promise<boolean>;
  onRefresh: (provider: string) => Promise<boolean>;
  onReplaceKey: (provider: string, apiKey: string) => Promise<boolean>;
  onRemove: (provider: string) => Promise<boolean>;
  onDefault: (model: string) => Promise<boolean>;
  onSet: (model: string, overrides: ModelOverrides) => Promise<boolean>;
  onReset: (model: string, fields: ModelOverrideField[]) => Promise<boolean>;
  onPreviewCatalog: (
    vendor: string,
    protocol: ProviderProtocol | null,
  ) => Promise<CatalogPreview | null>;
  onPreviewProvider: (input: {
    baseUrl: string;
    apiKey: string;
    protocol: ProviderProtocol;
    metadataVendor: string | null;
  }) => Promise<ProviderPreviewResult | null>;
}

export default function ModelSection(props: ModelSectionProps) {
  const { armedRemove, setArmedRemove } = props.state;
  // The Provider whose row is open. One at a time: opening another closes it.
  const [open, setOpen] = createSignal<string | null>(null);
  // Whether the add form is open, and what it holds.
  const [adding, setAdding] = createSignal(false);
  // Whether the default Model's chooser is open.
  const [picking, setPicking] = createSignal(false);
  const [query, setQuery] = createSignal("");
  // Escape and a committed choice return focus to the value that opened the
  // chooser. A write disables that value for a moment, so the return waits.
  const [restoreFocus, setRestoreFocus] = createSignal(false);
  // The Provider whose key is being replaced and the draft key. The Provider an
  // Admin armed with a first press belongs to the dialog's section state, so a
  // phone's Back keeps that confirmation beside its row.
  const [replacing, setReplacing] = createSignal<string | null>(null);
  const [replacement, setReplacement] = createSignal("");
  // What the last accepted action did, so a quiet write still answers.
  const [note, setNote] = createSignal<string | null>(null);

  let trigger: HTMLButtonElement | undefined;
  let picker: HTMLDivElement | undefined;
  let search: HTMLInputElement | undefined;

  function showPicker(open: boolean, restore = false) {
    if (open === picking()) return;
    setRestoreFocus(false);
    setPicking(open);
    if (open) {
      setQuery("");
      queueMicrotask(() => {
        if (picking()) search?.focus();
      });
    } else if (restore) setRestoreFocus(true);
  }

  createEffect(
    () => restoreFocus() && !picking() && !props.busy,
    (canRestore) => {
      if (!canRestore) return;
      queueMicrotask(() => {
        if (!restoreFocus() || picking() || props.busy) return;
        setRestoreFocus(false);
        if (trigger?.isConnected) trigger.focus();
      });
    },
  );

  const deploymentProviders = createMemo(() =>
    props.providers.filter((provider) => provider.scope === "deployment"),
  );
  const spaceProviders = createMemo(() =>
    props.providers.filter(
      (provider) => provider.scope !== "deployment" && provider.scope !== "personal",
    ),
  );
  const spaceAndDeploymentProviders = createMemo(() =>
    props.providers.filter((provider) => provider.scope !== "personal"),
  );
  const spaceAndDeploymentModels = createMemo(() =>
    props.models.filter((model) => model.scope !== "personal"),
  );

  const defaultModel = createMemo(() =>
    spaceAndDeploymentModels().find((model) => model.is_default),
  );

  const modelsOf = (provider: string) =>
    props.models.filter((model) => model.provider === provider);

  const filteredGroups = createMemo(() => {
    const needle = query().trim().toLowerCase();
    return spaceAndDeploymentProviders().flatMap((provider) => {
      const name = providerName(provider, props.vendors);
      const models = modelsOf(provider.id).filter(
        (model) =>
          model.name.trim().toLowerCase().includes(needle) ||
          (model.display_name ?? "").trim().toLowerCase().includes(needle) ||
          name.trim().toLowerCase().includes(needle),
      );
      return models.length === 0 ? [] : [{ name, models, vendor: provider.vendor }];
    });
  });

  async function refresh(provider: string) {
    if (props.busy) return;
    setNote(null);
    if (await props.onRefresh(provider)) setNote(t("settings.providers.refreshed"));
  }

  async function replaceKey(provider: string) {
    if (props.busy || replacement().trim() === "") return;
    setNote(null);
    if (await props.onReplaceKey(provider, replacement().trim())) {
      setReplacing(null);
      setReplacement("");
      setNote(t("settings.providers.keySaved"));
    }
  }

  async function remove(provider: string) {
    if (props.busy) return;
    setNote(null);
    if (await props.onRemove(provider)) {
      setArmedRemove(null);
      setOpen(null);
      setNote(t("settings.providers.removed"));
    }
  }

  function providerRemoval(provider: Provider) {
    return (
      <InlineConfirm
        armed={armedRemove() === provider.id}
        label={t("settings.providers.remove")}
        confirmLabel={t("settings.providers.remove.confirm")}
        hint={t("settings.providers.remove.hint")}
        disabled={props.busy}
        actionClass="row-action row-action--danger"
        onArm={() => setArmedRemove(provider.id)}
        onCancel={() => setArmedRemove(null)}
        onConfirm={() => remove(provider.id)}
      />
    );
  }

  async function makeDefault(model: string) {
    if (props.busy || !picking()) return;
    setNote(null);
    showPicker(false, true);
    if (await props.onDefault(model)) setNote(t("settings.models.setDefault.done"));
  }

  function enabledRadios(): HTMLInputElement[] {
    return Array.from(
      picker?.querySelectorAll<HTMLInputElement>('input[type="radio"]:not(:disabled)') ?? [],
    );
  }

  function searchKeyDown(event: KeyboardEvent) {
    if (event.isComposing) return;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      const radios = enabledRadios();
      const next = event.key === "ArrowDown" ? radios[0] : radios.at(-1);
      if (!next) return;
      event.preventDefault();
      next.focus();
      return;
    }
    if (event.key !== "Enter") return;
    const matches = filteredGroups().reduce((count, group) => count + group.models.length, 0);
    const only = enabledRadios()[0];
    if (matches !== 1 || !only) return;
    event.preventDefault();
    void makeDefault(only.value);
  }

  function radioKeyDown(event: KeyboardEvent) {
    if (event.isComposing) return;
    const target = event.target;
    if (!(target instanceof HTMLInputElement) || target.type !== "radio" || target.disabled) {
      return;
    }
    if (event.key === " " || event.key === "Enter") {
      event.preventDefault();
      void makeDefault(target.value);
      return;
    }
    const step =
      event.key === "ArrowDown" || event.key === "ArrowRight"
        ? 1
        : event.key === "ArrowUp" || event.key === "ArrowLeft"
          ? -1
          : 0;
    if (step === 0) return;
    // The browser's own radio handling checks the next row, which would save
    // while the User is only moving through the choices. Move focus instead.
    event.preventDefault();
    const radios = enabledRadios();
    const at = radios.indexOf(target);
    if (at === -1) return;
    radios[(at + step + radios.length) % radios.length]?.focus();
  }

  return (
    <section class="settings-section" aria-label={t("settings.section.models")}>
      <div class="model-head">
        <h2 class="settings-section__title">{t("settings.section.models")}</h2>
        <button
          ref={trigger}
          class="model-default"
          type="button"
          aria-haspopup="dialog"
          aria-expanded={picking() ? "true" : "false"}
          disabled={!props.admin || props.models.length === 0 || props.busy}
          onClick={() => showPicker(!picking(), true)}
        >
          <span class="model-default__label">{t("settings.models.default")}</span>
          <span>
            {defaultModel()?.display_name ??
              defaultModel()?.name ??
              t("settings.models.default.none")}
          </span>
          <Icon name={picking() ? "chevron-up" : "chevron-down"} size="sm" />
        </button>
        <Popover
          anchor={trigger}
          open={picking()}
          onClose={() => showPicker(false, true)}
          align="end"
          maxWidth={460}
          role="dialog"
          label={t("settings.models.default.title")}
          class="model-picker"
        >
          <div ref={picker} class="model-picker__body">
            <p class="model-picker__title">{t("settings.models.default.title")}</p>
            <input
              ref={search}
              class="input model-picker__search"
              type="search"
              name="default_model_search"
              aria-label={t("settings.models.default.search")}
              placeholder={t("settings.models.default.search")}
              autocomplete="off"
              value={query()}
              onInput={(event) => setQuery(event.currentTarget.value)}
              onKeyDown={searchKeyDown}
            />
            <Show
              when={filteredGroups().length > 0}
              fallback={
                <p class="model-picker__empty" role="status">
                  {t("settings.models.default.empty", { query: query().trim() })}
                </p>
              }
            >
              <div
                class="model-picker__list"
                role="radiogroup"
                aria-label={t("settings.models.default.title")}
              >
                <For each={filteredGroups()}>
                  {(group) => (
                    <>
                      <p class="model-picker__group">{group.name}</p>
                      <For each={group.models}>
                        {(model) => (
                          <label
                            class={`model-picker__row${model.is_default ? " is-active" : ""}`}
                            title={
                              model.tools ? undefined : t("settings.models.setDefault.noTools")
                            }
                          >
                            <input
                              type="radio"
                              name="default_model"
                              value={model.id}
                              checked={model.is_default}
                              disabled={!model.tools || props.busy}
                              onChange={() => void makeDefault(model.id)}
                              onKeyDown={radioKeyDown}
                            />
                            <span class="model-picker__name">
                              <span>{model.display_name ?? model.name}</span>
                              <Show when={model.display_name && model.display_name !== model.name}>
                                <span class="model-picker__id mono">{model.name}</span>
                              </Show>
                            </span>
                            <ModelMarks model={model} vendor={group.vendor} />
                          </label>
                        )}
                      </For>
                    </>
                  )}
                </For>
              </div>
            </Show>
          </div>
        </Popover>
      </div>

      <Show when={!defaultModel() && props.models.length > 0}>
        <p class="field__hint field__hint--warn">{t("settings.models.default.hint")}</p>
      </Show>

      <p class="panel__note settings-models__usage">
        {t("settings.models.usage.note")}{" "}
        <a href={USAGE_GUIDE} target="_blank" rel="noopener noreferrer">
          {t("settings.models.usage.link")}
        </a>
      </p>

      <Show when={note()}>
        <p class="panel__note settings-models__note" role="status">
          {note()}
        </p>
      </Show>

      <Show when={props.providersStatus === "error"}>
        <div class="panel__foot panel__foot--end">
          <p class="panel__note">{t("settings.read.error")}</p>
          <button
            class="btn btn--quiet"
            type="button"
            disabled={props.busy || props.providersStatus === "loading"}
            onClick={() => void props.onRefreshProviders()}
          >
            {t("common.retry")}
          </button>
        </div>
      </Show>
      <Show when={props.providersStatus === "idle" || props.providersStatus === "loading"}>
        <p class="rows__empty" role="status">
          {t("common.loading")}
        </p>
      </Show>
      <Show when={deploymentProviders().length > 0}>
        <div class="usage-block">
          <h3 class="usage-block__title">{t("settings.models.deployment.title")}</h3>
          <p class="field__hint">{t("settings.models.deployment.hint")}</p>
          <Show when={props.deploymentCredit}>
            {(credit) => (
              <p class="panel__note">
                {t("settings.models.deployment.credit", {
                  remaining: formatMicroUsd(credit().remaining_micro_usd),
                  spent: formatMicroUsd(credit().spent_micro_usd),
                  granted: formatMicroUsd(credit().granted_micro_usd),
                })}
                {credit().global_paused ? ` · ${t("settings.models.deployment.paused")}` : ""}
                {!credit().global_paused && credit().suspended
                  ? ` · ${t("settings.models.deployment.suspended")}`
                  : ""}
              </p>
            )}
          </Show>
          <div class="rows">
            <For each={deploymentProviders()}>
              {(provider) => (
                <div class="provider-open">
                  <div class="provider-line">
                    <span class="provider-line__name">{providerName(provider, props.vendors)}</span>
                    <span class="badge">{t("settings.usage.scope.deployment")}</span>
                  </div>
                  <div class="provider-group">
                    <For each={modelsOf(provider.id)}>
                      {(model) => (
                        <div class="model-line">
                          <div class="model-line__text">
                            <span class="model-line__name">{model.display_name ?? model.name}</span>
                            <Show when={model.is_default}>
                              <span class="badge badge--default">{t("model.default")}</span>
                            </Show>
                            <Show when={formatModelRate(model.pricing)}>
                              {(rate) => <span class="badge mono">{rate()} / 1M</span>}
                            </Show>
                          </div>
                        </div>
                      )}
                    </For>
                  </div>
                </div>
              )}
            </For>
          </div>
        </div>
      </Show>

      <Show when={spaceProviders().length > 0}>
        <div class="rows">
          <For each={spaceProviders()}>
            {(provider) => (
              <Show
                when={open() === provider.id}
                fallback={
                  <div class="row">
                    <span class="provider-line__name">
                      {providerName(provider, props.vendors)}
                      <Show when={modelsOf(provider.id).length === 0}>
                        <span class="provider-line__state">
                          {t("settings.models.empty.provider")}
                        </span>
                      </Show>
                    </span>
                    <Show when={!props.admin || armedRemove() !== provider.id}>
                      <button
                        class="row-action"
                        type="button"
                        aria-expanded="false"
                        onClick={() => {
                          setNote(null);
                          setOpen(provider.id);
                        }}
                      >
                        {props.admin ? t("settings.models.edit") : t("settings.models.view")}
                      </button>
                    </Show>
                    <Show when={props.admin}>{providerRemoval(provider)}</Show>
                  </div>
                }
              >
                <div class="provider-open">
                  <div class="provider-line">
                    <span class="provider-line__name">{providerName(provider, props.vendors)}</span>
                    <button
                      class="row-action"
                      type="button"
                      aria-expanded="true"
                      onClick={() => setOpen(null)}
                    >
                      {t("settings.models.collapse")}
                    </button>
                  </div>

                  <div class="provider-group">
                    <span class="provider-key">
                      <span class="provider-key__label">{t("setup.apiKey")}</span>
                      <span class="key-state">
                        <span class="dot" />
                        {t("settings.providers.configured")}
                      </span>
                      <Show when={props.admin && replacing() !== provider.id}>
                        <Button
                          variant="ghost"
                          size="sm"
                          disabled={props.busy}
                          onClick={() => {
                            setNote(null);
                            setReplacement("");
                            setReplacing(provider.id);
                          }}
                        >
                          {t("settings.providers.replace")}
                        </Button>
                      </Show>
                    </span>

                    <Show when={replacing() === provider.id}>
                      <form
                        class="provider-replace"
                        onSubmit={(event) => {
                          event.preventDefault();
                          void replaceKey(provider.id);
                        }}
                      >
                        <input
                          class="input"
                          name="replace_api_key"
                          type="password"
                          autocomplete="off"
                          aria-label={t("settings.providers.replace.label")}
                          value={replacement()}
                          onInput={(event) => setReplacement(event.currentTarget.value)}
                        />
                        <button
                          class="btn btn--quiet"
                          type="button"
                          onClick={() => {
                            setReplacing(null);
                            setReplacement("");
                          }}
                        >
                          {t("common.cancel")}
                        </button>
                        <button
                          class="btn btn--primary"
                          type="submit"
                          disabled={props.busy || replacement().trim() === ""}
                        >
                          {props.busy ? t("common.working") : t("common.save")}
                        </button>
                      </form>
                    </Show>

                    <div class="provider-models__head">
                      <span class="provider-group__title">{t("settings.models.group")}</span>
                      <Show when={props.admin}>
                        <button
                          class="row-action"
                          type="button"
                          disabled={props.busy}
                          onClick={() => void refresh(provider.id)}
                        >
                          {props.busy ? t("common.working") : t("settings.providers.refresh")}
                        </button>
                      </Show>
                    </div>

                    <Show
                      when={modelsOf(provider.id).length > 0}
                      fallback={<p class="rows__empty">{t("settings.models.empty.provider")}</p>}
                    >
                      <For each={modelsOf(provider.id)}>
                        {(model) => (
                          <ModelLine
                            model={model}
                            vendors={props.vendors}
                            admin={props.admin}
                            vendor={provider.vendor}
                            protocol={provider.protocol}
                            busy={props.busy}
                            onSet={props.onSet}
                            onReset={props.onReset}
                          />
                        )}
                      </For>
                    </Show>
                  </div>
                </div>
              </Show>
            )}
          </For>
        </div>
      </Show>

      <Show
        when={
          props.providersStatus === "ready" &&
          spaceProviders().length === 0 &&
          deploymentProviders().length === 0
        }
      >
        <div class="side-empty">
          <p class="side-empty__title">{t("settings.providers.empty.title")}</p>
          <p class="side-empty__text">{t("settings.providers.empty.text")}</p>
        </div>
      </Show>

      <Show when={props.admin}>
        <Show
          when={adding()}
          fallback={
            <button
              class="btn btn--quiet btn--wide"
              type="button"
              onClick={() => {
                setNote(null);
                setOpen(null);
                setAdding(true);
              }}
            >
              <Icon name="plus" size="sm" />
              {t("settings.providers.add")}
            </button>
          }
        >
          <div class="model-add">
            <span class="model-add__title">{t("settings.providers.add")}</span>
            <ProviderConnectForm
              vendors={props.vendors}
              busy={props.busy}
              cancelInCustom
              onConnect={async (input) => {
                setNote(null);
                const done = await props.onConnect(input);
                if (done) {
                  setAdding(false);
                  setNote(t("settings.providers.added"));
                }
                return done;
              }}
              onProvider={async (input) => {
                setNote(null);
                const done = await props.onProvider(input);
                if (done) {
                  setAdding(false);
                  setNote(t("settings.providers.added"));
                }
                return done;
              }}
              onPreviewCatalog={props.onPreviewCatalog}
              onPreviewProvider={props.onPreviewProvider}
              onCancel={() => setAdding(false)}
              submitLabel={t("setup.connect")}
            />
          </div>
        </Show>
      </Show>

      <Show when={!props.admin}>
        <p class="panel__note">{t("settings.providers.adminOnly")}</p>
      </Show>

      <CatalogSection
        catalog={props.catalog}
        status={props.catalogLoadStatus}
        admin={props.admin}
        busy={props.busy}
        onCatalog={props.onCatalog}
        onRefresh={props.onRefreshCatalog}
        onNote={(note) => {
          setNote(null);
          props.onNote(note);
        }}
      />
    </section>
  );
}

// One Model inside its Provider. Every Model can show its resolved metadata;
// an Admin can override any field, including a catalog Model's, without
// expanding the row writing anything.
export function ModelLine(props: {
  model: Model;
  vendors: CatalogVendor[];
  admin: boolean;
  vendor: string | null;
  protocol: string;
  busy: boolean;
  onSet: (model: string, overrides: ModelOverrides) => Promise<boolean>;
  onReset: (model: string, fields: ModelOverrideField[]) => Promise<boolean>;
}) {
  const model = () => props.model;
  const hasThinkingField = () => "thinking" in model();
  const editable = () => props.admin && hasThinkingField();
  const [open, setOpen] = createSignal(false);
  const [editing, setEditing] = createSignal<ModelOverrideField | null>(null);
  const [numberDraft, setNumberDraft] = createSignal("");
  const [boolDraft, setBoolDraft] = createSignal(false);
  const [thinkingMode, setThinkingMode] = createSignal<"disabled" | "mapping">("mapping");
  const [rows, setRows] = createSignal<Record<string, ThinkingRow> | null>(null);
  const [priceFree, setPriceFree] = createSignal(false);
  const [priceInput, setPriceInput] = createSignal("");
  const [priceOutput, setPriceOutput] = createSignal("");
  const [priceCacheRead, setPriceCacheRead] = createSignal("");
  const [priceCacheWrite, setPriceCacheWrite] = createSignal("");
  const [showCachePrices, setShowCachePrices] = createSignal(false);
  const [saved, setSaved] = createSignal(false);

  const row = (level: ThinkingLevel): ThinkingRow => rows()?.[level] ?? { offered: false, api: "" };
  const canSaveMapping = () => LEVELS.some((level) => level !== "off" && row(level).offered);
  const overridden = (field: ModelOverrideField) =>
    model().overrides?.[field] !== null && model().overrides?.[field] !== undefined;
  const canReset = (field: ModelOverrideField) =>
    overridden(field) || (field !== "pricing" && sourceOf(model(), props.vendor).kind === "legacy");
  function thinkingValue(): string {
    const thinking = model().thinking;
    if (thinking === null) return t("level.off");
    return thinking.levels.map((option) => t(`level.${option.level}`)).join(" · ");
  }

  function pricingValue(): string {
    const pricing = model().pricing;
    if (!pricing) return t("settings.models.pricing.unpriced");
    if (pricingIsFree(pricing)) return t("settings.models.pricing.free");
    return `${formatModelRate(pricing)} / 1M`;
  }

  function value(field: ModelOverrideField): string {
    if (field === "context_limit") return model().context_limit.toLocaleString();
    if (field === "max_output") return model().max_output.toLocaleString();
    if (field === "reads_images")
      return t(model().reads_images ? "model.metadata.yes" : "model.metadata.no");
    if (field === "tools") return t(model().tools ? "model.metadata.yes" : "model.metadata.no");
    if (field === "pricing") return pricingValue();
    return thinkingValue();
  }

  function toggle() {
    const next = !open();
    setOpen(next);
    setEditing(null);
    setRows(null);
    setSaved(false);
  }

  function beginEdit(field: ModelOverrideField) {
    setEditing(field);
    setSaved(false);
    if (field === "context_limit") setNumberDraft(String(model().context_limit));
    if (field === "max_output") setNumberDraft(String(model().max_output));
    if (field === "reads_images") setBoolDraft(model().reads_images);
    if (field === "tools") setBoolDraft(model().tools);
    if (field === "thinking") {
      const override = model().overrides?.thinking;
      const thinking = model().thinking;
      setThinkingMode(override?.mode === "disabled" ? "disabled" : "mapping");
      setRows(thinking === null ? emptyThinkingRows() : thinkingRows(thinking));
    }
    if (field === "pricing") {
      const p = model().pricing;
      setPriceFree(pricingIsFree(p));
      setPriceInput(p ? microUsdToInput(p.input) : "");
      setPriceOutput(p ? microUsdToInput(p.output) : "");
      setPriceCacheRead(p?.cache_read != null ? microUsdToInput(p.cache_read) : "");
      setPriceCacheWrite(p?.cache_write != null ? microUsdToInput(p.cache_write) : "");
      setShowCachePrices(p?.cache_read != null || p?.cache_write != null);
    }
  }

  function buildPricingDraft(): ModelPricing | null {
    if (priceFree()) {
      return { input: 0, output: 0, cache_read: 0, cache_write: 0 };
    }
    const input = parseUsdInputToMicroUsd(priceInput());
    const output = parseUsdInputToMicroUsd(priceOutput());
    if (input === null || output === null) return null;
    const cacheReadRaw = priceCacheRead().trim();
    const cacheWriteRaw = priceCacheWrite().trim();
    const cacheRead = cacheReadRaw === "" ? null : parseUsdInputToMicroUsd(cacheReadRaw);
    const cacheWrite = cacheWriteRaw === "" ? null : parseUsdInputToMicroUsd(cacheWriteRaw);
    if (cacheReadRaw !== "" && cacheRead === null) return null;
    if (cacheWriteRaw !== "" && cacheWrite === null) return null;
    return {
      input,
      output,
      ...(cacheRead !== null ? { cache_read: cacheRead } : {}),
      ...(cacheWrite !== null ? { cache_write: cacheWrite } : {}),
    };
  }

  function saveDisabled(): boolean {
    if (props.busy) return true;
    if (editing() === "tools" && model().is_default) return true;
    if (editing() === "context_limit" || editing() === "max_output") {
      const parsed = Number(numberDraft());
      return !Number.isInteger(parsed) || parsed <= 0;
    }
    if (editing() === "pricing") {
      return buildPricingDraft() === null;
    }
    if (editing() !== "thinking" || thinkingMode() !== "mapping") return false;
    if (!canSaveMapping()) return true;
    return LEVELS.some((level) => row(level).offered && !validThinkingApi(row(level).api));
  }

  function validThinkingApi(api: string): boolean {
    const value = api.trim();
    if (value === "") return true;
    if (props.protocol !== "anthropic_messages") return true;
    const tokens = Number(value);
    return Number.isInteger(tokens) && tokens >= 1024;
  }

  async function save() {
    const field = editing();
    if (field === null || saveDisabled()) return;
    let overrides: ModelOverrides;
    if (field === "context_limit" || field === "max_output") {
      overrides = { [field]: Number(numberDraft()) };
    } else if (field === "reads_images" || field === "tools") {
      overrides = { [field]: boolDraft() };
    } else if (field === "pricing") {
      const pricing = buildPricingDraft();
      if (!pricing) return;
      overrides = { pricing };
    } else if (thinkingMode() === "disabled") {
      overrides = { thinking: { mode: "disabled" } };
    } else {
      const levels = LEVELS.filter((level) => row(level).offered).map((level) => {
        const api = row(level).api.trim();
        const value = props.protocol === "anthropic_messages" && api !== "" ? Number(api) : api;
        return { level, api: level === "off" || api === "" ? null : value };
      });
      overrides = { thinking: { mode: "mapping", levels } };
    }
    if (await props.onSet(model().id, overrides)) {
      setEditing(null);
      setRows(null);
      setSaved(true);
    }
  }

  async function reset(field: ModelOverrideField) {
    if (props.busy) return;
    if (await props.onReset(model().id, [field])) {
      setEditing(null);
      setRows(null);
      setSaved(true);
    }
  }

  async function resetAll() {
    if (props.busy) return;
    if (await props.onReset(model().id, [])) {
      setEditing(null);
      setRows(null);
      setSaved(true);
    }
  }

  return (
    <div class="model-line">
      <div class="model-line__text">
        <span class="model-line__name">{model().display_name ?? model().name}</span>
        <Show when={model().display_name && model().display_name !== model().name}>
          <span class="model-line__id mono">{model().name}</span>
        </Show>
        <ModelMarks model={model()} vendor={props.vendor} />
        <button
          class="row-action"
          type="button"
          aria-label={t("model.metadata.titleFor", {
            name: model().display_name ?? model().name,
          })}
          aria-expanded={open() ? "true" : "false"}
          onClick={toggle}
        >
          {t("model.metadata.title")}
          <Icon name={open() ? "chevron-up" : "chevron-down"} size="sm" />
        </button>
      </div>

      <Show when={open()}>
        <div class="model-metadata">
          <p class="field__hint">{t("model.metadata.hint")}</p>
          <div class="model-metadata__rows">
            <For each={MODEL_FIELDS}>
              {(definition) => (
                <Show when={definition.field !== "thinking" || hasThinkingField()}>
                  <div class="model-metadata__row">
                    <div class="model-metadata__value">
                      <span class="model-metadata__label">{t(definition.label)}</span>
                      <span>{value(definition.field)}</span>
                      <span class="badge">
                        {sourceLabel(modelFieldSource(model(), props.vendor, definition.field))}
                      </span>
                    </div>
                    <div class="model-metadata__actions">
                      <Show when={editable() && editing() !== definition.field}>
                        <button
                          class="row-action"
                          type="button"
                          aria-label={t("model.field.overrideFor", {
                            field: t(definition.label),
                            name: model().display_name ?? model().name,
                          })}
                          disabled={props.busy}
                          onClick={() => beginEdit(definition.field)}
                        >
                          {fieldAction("model.field.override")}
                        </button>
                      </Show>
                      <Show when={editable() && canReset(definition.field)}>
                        <button
                          class="row-action"
                          type="button"
                          aria-label={t("model.field.resetFor", {
                            field: t(definition.label),
                            name: model().display_name ?? model().name,
                          })}
                          disabled={props.busy}
                          onClick={() => void reset(definition.field)}
                        >
                          {fieldAction("model.field.reset")}
                        </button>
                      </Show>
                    </div>

                    <Show when={editable() && editing() === definition.field}>
                      <div class="model-metadata__editor">
                        <Show
                          when={
                            definition.field === "context_limit" ||
                            definition.field === "max_output"
                          }
                          fallback={
                            <Show
                              when={definition.field === "pricing"}
                              fallback={
                                <Show
                                  when={definition.field === "thinking"}
                                  fallback={
                                    <label class="check">
                                      <input
                                        type="checkbox"
                                        name={`override_${definition.field}`}
                                        checked={boolDraft()}
                                        disabled={
                                          props.busy ||
                                          (definition.field === "tools" && model().is_default)
                                        }
                                        onChange={(event) =>
                                          setBoolDraft(event.currentTarget.checked)
                                        }
                                      />
                                      <span>
                                        {t(
                                          boolDraft() ? "model.metadata.yes" : "model.metadata.no",
                                        )}
                                      </span>
                                    </label>
                                  }
                                >
                                  <label class="field">
                                    <span class="field__label">{t("model.thinking.override")}</span>
                                    <select
                                      class="input"
                                      name="override_thinking"
                                      value={thinkingMode()}
                                      disabled={props.busy}
                                      onChange={(event) =>
                                        setThinkingMode(
                                          event.currentTarget.value as "disabled" | "mapping",
                                        )
                                      }
                                    >
                                      <option value="disabled">
                                        {t("model.thinking.disabled")}
                                      </option>
                                      <option value="mapping">{t("model.thinking.mapping")}</option>
                                    </select>
                                  </label>
                                  <Show when={thinkingMode() === "disabled"}>
                                    <p class="field__hint">{t("model.thinking.disabledHint")}</p>
                                  </Show>
                                  <Show when={thinkingMode() === "mapping"}>
                                    <p class="field__hint">{t("model.thinking.mappingHint")}</p>
                                    <div class="model-thinking__rows">
                                      <For each={LEVELS}>
                                        {(level) => (
                                          <div class="model-thinking__row">
                                            <label class="check">
                                              <input
                                                type="checkbox"
                                                name={`thinking_offered_${level}`}
                                                checked={row(level).offered}
                                                disabled={props.busy}
                                                onChange={(event) =>
                                                  setRows({
                                                    ...(rows() ?? emptyThinkingRows()),
                                                    [level]: {
                                                      ...row(level),
                                                      offered: event.currentTarget.checked,
                                                    },
                                                  })
                                                }
                                              />
                                              <span>{t(`level.${level}`)}</span>
                                            </label>
                                            <input
                                              class="input mono"
                                              name={`thinking_api_${level}`}
                                              value={
                                                level === "off"
                                                  ? t("settings.models.thinking.off")
                                                  : row(level).api
                                              }
                                              placeholder={t("settings.models.thinking.value")}
                                              aria-label={t("settings.models.thinking.valueFor", {
                                                level: t(`level.${level}`),
                                              })}
                                              disabled={
                                                props.busy || level === "off" || !row(level).offered
                                              }
                                              onInput={(event) =>
                                                setRows({
                                                  ...(rows() ?? emptyThinkingRows()),
                                                  [level]: {
                                                    ...row(level),
                                                    api: event.currentTarget.value,
                                                  },
                                                })
                                              }
                                            />
                                          </div>
                                        )}
                                      </For>
                                    </div>
                                  </Show>
                                </Show>
                              }
                            >
                              <div class="model-pricing-editor">
                                <label class="check">
                                  <input
                                    type="checkbox"
                                    name="override_pricing_free"
                                    checked={priceFree()}
                                    disabled={props.busy}
                                    onChange={(event) => setPriceFree(event.currentTarget.checked)}
                                  />
                                  <span>{t("settings.models.pricing.free")}</span>
                                </label>
                                <Show when={!priceFree()}>
                                  <div class="model-pricing-editor__grid">
                                    <label class="field">
                                      <span class="field__label">
                                        {t("settings.models.pricing.input")}
                                      </span>
                                      <input
                                        class="input mono"
                                        name="override_pricing_input"
                                        type="text"
                                        inputmode="decimal"
                                        placeholder="0.00"
                                        value={priceInput()}
                                        disabled={props.busy}
                                        onInput={(event) =>
                                          setPriceInput(event.currentTarget.value)
                                        }
                                      />
                                    </label>
                                    <label class="field">
                                      <span class="field__label">
                                        {t("settings.models.pricing.output")}
                                      </span>
                                      <input
                                        class="input mono"
                                        name="override_pricing_output"
                                        type="text"
                                        inputmode="decimal"
                                        placeholder="0.00"
                                        value={priceOutput()}
                                        disabled={props.busy}
                                        onInput={(event) =>
                                          setPriceOutput(event.currentTarget.value)
                                        }
                                      />
                                    </label>
                                  </div>
                                  <button
                                    class="row-action"
                                    type="button"
                                    aria-expanded={showCachePrices() ? "true" : "false"}
                                    onClick={() => setShowCachePrices(!showCachePrices())}
                                  >
                                    {t("settings.models.pricing.advanced")}
                                  </button>
                                  <Show when={showCachePrices()}>
                                    <div class="model-pricing-editor__grid">
                                      <label class="field">
                                        <span class="field__label">
                                          {t("settings.models.pricing.cacheRead")}
                                        </span>
                                        <input
                                          class="input mono"
                                          name="override_pricing_cache_read"
                                          type="text"
                                          inputmode="decimal"
                                          placeholder="0.00"
                                          value={priceCacheRead()}
                                          disabled={props.busy}
                                          onInput={(event) =>
                                            setPriceCacheRead(event.currentTarget.value)
                                          }
                                        />
                                      </label>
                                      <label class="field">
                                        <span class="field__label">
                                          {t("settings.models.pricing.cacheWrite")}
                                        </span>
                                        <input
                                          class="input mono"
                                          name="override_pricing_cache_write"
                                          type="text"
                                          inputmode="decimal"
                                          placeholder="0.00"
                                          value={priceCacheWrite()}
                                          disabled={props.busy}
                                          onInput={(event) =>
                                            setPriceCacheWrite(event.currentTarget.value)
                                          }
                                        />
                                      </label>
                                    </div>
                                  </Show>
                                </Show>
                              </div>
                            </Show>
                          }
                        >
                          <input
                            class="input mono"
                            name={`override_${definition.field}`}
                            type="number"
                            min="1"
                            aria-label={t("model.field.override", { field: t(definition.label) })}
                            value={numberDraft()}
                            disabled={props.busy}
                            onInput={(event) => setNumberDraft(event.currentTarget.value)}
                          />
                        </Show>
                        <Show when={definition.field === "tools" && model().is_default}>
                          <p class="field__hint field__hint--warn">
                            {t("model.metadata.defaultTools")}
                          </p>
                        </Show>
                        <div class="row__actions">
                          <button
                            class="btn btn--quiet"
                            type="button"
                            disabled={props.busy}
                            onClick={() => {
                              setEditing(null);
                              setRows(null);
                            }}
                          >
                            {t("common.cancel")}
                          </button>
                          <button
                            class="btn btn--primary"
                            type="button"
                            disabled={saveDisabled()}
                            onClick={() => void save()}
                          >
                            {t("common.save")}
                          </button>
                        </div>
                      </div>
                    </Show>
                  </div>
                </Show>
              )}
            </For>
          </div>
          <Show
            when={
              editable() &&
              (hasOverrides(model().overrides) || sourceOf(model(), props.vendor).kind === "legacy")
            }
          >
            <button
              class="btn btn--quiet"
              type="button"
              disabled={props.busy}
              onClick={() => void resetAll()}
            >
              {t("model.metadata.restoreAll")}
            </button>
          </Show>
          <Show when={saved()}>
            <span class="field__hint" role="status">
              {t("model.metadata.saved")}
            </span>
          </Show>
        </div>
      </Show>
    </div>
  );
}
