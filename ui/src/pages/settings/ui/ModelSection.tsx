// The Model section: the Space's default Model as one summary card, the
// Providers the Space connected as cards that open in place, the Providers a
// reader can add as a quick grid, and the catalog as one quiet line. Every
// decision a reader makes here is a Model they can use, not a protocol field.
import type { JSX } from "@solidjs/web";
import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import type {
  CatalogPreview,
  CatalogStatus,
  CatalogVendor,
  Model,
  ModelOverrideField,
  ModelOverrides,
  Provider,
  ProviderPreviewResult,
  ProviderProtocol,
  ProviderTestResult,
  SpaceCreditSummary,
  ThinkingLevel,
} from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import {
  modelEnabled,
  providerChooserName,
  providerDisplayName,
  providerEnabled,
} from "@/shared/lib/modelPresentation";
import { formatMicroUsd } from "@/shared/lib/usage";
import Button from "@/shared/ui/Button";
import FilterChip from "@/shared/ui/FilterChip";
import Icon from "@/shared/ui/Icon";
import ModelCaps from "@/shared/ui/ModelCaps";
import Popover from "@/shared/ui/Popover";
import ProviderConnectForm, { type CustomProviderInput } from "@/shared/ui/ProviderConnectForm";
import ProviderMark from "@/shared/ui/ProviderMark";
import type { SettingsReadStatus } from "../model/store";
import CatalogSection from "./settings/CatalogSection";
import ConnectedProviderCards from "./settings/ConnectedProviderCards";
import ModelRow from "./settings/ModelRow";
import type { createModelSectionState } from "./settings/sectionState";

const USAGE_GUIDE =
  "https://github.com/suraciii/neha/blob/main/docs/usage.md#provider-costs-and-limits";

// The Providers a reader is most likely to connect, in the order the quick
// grid shows them. A vendor the catalog no longer offers is skipped; a space
// with fewer than six popular vendors fills the grid from the catalog's order.
const POPULAR_VENDORS = [
  "openai",
  "anthropic",
  "google",
  "deepseek",
  "openrouter",
  "xai",
  "groq",
  "mistral",
];

// The section's own frame: a full section when it stands alone, a plain block
// inside the Models workbench so the page never nests two "Models" sections.
function SectionShell(props: { embedded?: boolean; children: JSX.Element }) {
  return props.embedded ? (
    <div class="settings-models__scope">{props.children}</div>
  ) : (
    <section class="settings-section settings-models" aria-label={t("settings.section.models")}>
      {props.children}
    </section>
  );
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
  // The level a Bot that follows the Space default runs at.
  defaultThinking?: ThinkingLevel | null;
  // The default Model the last Provider connect recorded, when it recorded
  // one. Null means the connect kept the existing default.
  lastProviderDefault?: string | null;
  admin: boolean;
  busy: boolean;
  // The Space's words for a failed Provider write, shown by the add form.
  failure?: string | null;
  // The unified Models workbench owns the section heading and scope switch.
  embedded?: boolean;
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
    name?: string;
    personal?: boolean;
  }) => Promise<boolean>;
  onProvider: (input: CustomProviderInput) => Promise<boolean>;
  onRefresh: (provider: string) => Promise<"endpoint" | "metadata" | false>;
  onTest: (provider: string) => Promise<ProviderTestResult>;
  onTestProvider?: (input: {
    baseUrl: string;
    apiKey: string;
    protocol: ProviderProtocol;
    model?: string;
  }) => Promise<ProviderTestResult>;
  onAddModels: (provider: string, names: string[]) => Promise<boolean>;
  onRemoveModel: (provider: string, model: string) => Promise<boolean>;
  onSetModelsEnabled: (provider: string, models: string[], enabled: boolean) => Promise<boolean>;
  onReplaceKey: (provider: string, apiKey: string) => Promise<boolean>;
  onProviderEdit?: (
    provider: string,
    changes: {
      enabled?: boolean;
      name?: string;
      base_url?: string;
      protocol?: ProviderProtocol;
      metadata_vendor?: string;
    },
  ) => Promise<boolean>;
  onRemove: (provider: string) => Promise<boolean>;
  onDefault: (model: string) => Promise<boolean>;
  onSet: (model: string, overrides: ModelOverrides) => Promise<boolean>;
  onReset: (model: string, fields: ModelOverrideField[]) => Promise<boolean>;
  onPreviewCatalog: (vendor: string, protocol: ProviderProtocol | null) => Promise<CatalogPreview>;
  onPreviewProvider: (input: {
    baseUrl: string;
    apiKey: string;
    protocol: ProviderProtocol;
    metadataVendor: string | null;
  }) => Promise<ProviderPreviewResult>;
}

export default function ModelSection(props: ModelSectionProps) {
  const { armedRemove, setArmedRemove } = props.state;
  const [onlyEnabled, setOnlyEnabled] = createSignal(false);
  const editProvider = props.onProviderEdit ?? (async () => false);
  // Where a new Provider comes from: null shows the quick grid, "catalog" and
  // "custom" open the shared form with that choice already made.
  const [adding, setAdding] = createSignal<"catalog" | "custom" | null>(null);
  // Which connected Provider is open, kept here so a Provider write that
  // replaces the record object does not collapse the card under the reader.
  const [openProvider, setOpenProvider] = createSignal<string | null>(null);
  const [initialVendor, setInitialVendor] = createSignal("");
  const [quickQuery, setQuickQuery] = createSignal("");
  const [picking, setPicking] = createSignal(false);
  const [query, setQuery] = createSignal("");
  const [restoreFocus, setRestoreFocus] = createSignal(false);
  const [note, setNote] = createSignal<string | null>(null);

  let trigger: HTMLButtonElement | undefined;
  let picker: HTMLDivElement | undefined;
  let search: HTMLInputElement | undefined;

  const deploymentProviders = createMemo(() =>
    props.providers.filter((provider) => provider.scope === "deployment"),
  );
  const spaceProviders = createMemo(() =>
    props.providers.filter(
      (provider) => provider.scope !== "deployment" && provider.scope !== "personal",
    ),
  );
  const spaceAndDeploymentModels = createMemo(() =>
    props.models.filter((model) => model.scope !== "personal"),
  );
  const defaultModel = createMemo(() =>
    spaceAndDeploymentModels().find((model) => model.is_default),
  );
  // A Model whose Provider the record no longer lists is not usable, and a
  // paused one cannot serve. Neither may keep the chooser open.
  const providerActive = (provider: string) => {
    const known = props.providers.find((entry) => entry.id === provider);
    return known !== undefined && providerEnabled(known);
  };
  const availableDefaultModels = createMemo(() =>
    spaceAndDeploymentModels().filter(
      (model) => model.tools && modelEnabled(model) && providerActive(model.provider),
    ),
  );
  const defaultProvider = createMemo(() => {
    const model = defaultModel();
    return model === undefined
      ? undefined
      : props.providers.find((provider) => provider.id === model.provider);
  });
  const defaultVendor = () => {
    const provider = defaultProvider();
    return provider === undefined ? "" : providerDisplayName(provider, props.vendors);
  };
  const modelsOf = (provider: string) =>
    props.models.filter((model) => model.provider === provider);

  const connectable = createMemo(() => props.vendors.filter((vendor) => vendor.selectable));
  const vendorsByName = (left: CatalogVendor, right: CatalogVendor) =>
    left.name.localeCompare(right.name);
  const popular = createMemo(() => {
    const entries = connectable();
    // A small directory is its own shortlist; a real one gets the familiar six
    // and leaves the rest to search.
    if (entries.length <= 12) return [...entries].sort(vendorsByName);
    const byId = new Map(entries.map((vendor) => [vendor.id, vendor]));
    return POPULAR_VENDORS.map((id) => byId.get(id)).filter(
      (vendor): vendor is CatalogVendor => vendor !== undefined,
    );
  });
  const quickVendors = createMemo(() => {
    const needle = quickQuery().trim().toLowerCase();
    const popularIds = new Set(popular().map((vendor) => vendor.id));
    return connectable()
      .filter(
        (vendor) =>
          needle === "" ||
          vendor.name.toLowerCase().includes(needle) ||
          vendor.id.toLowerCase().includes(needle),
      )
      .filter((vendor) => needle !== "" || !popularIds.has(vendor.id))
      .sort(vendorsByName);
  });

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

  const filteredGroups = createMemo(() => {
    const needle = query().trim().toLowerCase();
    return spaceProviders()
      .concat(deploymentProviders())
      .flatMap((provider) => {
        if (!providerEnabled(provider)) return [];
        const name = providerChooserName(
          provider,
          props.vendors,
          spaceProviders().concat(deploymentProviders()),
        );
        const models = modelsOf(provider.id).filter(
          (model) =>
            modelEnabled(model) &&
            (model.name.trim().toLowerCase().includes(needle) ||
              (model.display_name ?? "").trim().toLowerCase().includes(needle) ||
              name.trim().toLowerCase().includes(needle)),
        );
        return models.length === 0 ? [] : [{ name, models, vendor: provider.vendor }];
      });
  });

  async function refresh(provider: string) {
    if (props.busy) return false;
    setNote(null);
    const outcome = await props.onRefresh(provider);
    if (outcome === "endpoint") setNote(t("settings.providers.refreshed"));
    else if (outcome === "metadata") setNote(t("settings.providers.refreshed.metadata"));
    return outcome;
  }

  async function remove(provider: string) {
    if (props.busy) return;
    setNote(null);
    if (await props.onRemove(provider)) {
      setArmedRemove(null);
      setNote(t("settings.providers.removed"));
    }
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
    event.preventDefault();
    const radios = enabledRadios();
    const at = radios.indexOf(target);
    if (at === -1) return;
    radios[(at + step + radios.length) % radios.length]?.focus();
  }

  async function connect(input: Parameters<ModelSectionProps["onConnect"]>[0]) {
    setNote(null);
    const done = await props.onConnect(input);
    if (done) {
      setAdding(null);
      setInitialVendor("");
      setNote(addedNote(input.vendor, input.baseUrl));
    }
    return done;
  }

  async function connectCustom(input: CustomProviderInput) {
    setNote(null);
    const done = await props.onProvider(input);
    if (done) {
      setAdding(null);
      setInitialVendor("");
      setNote(addedNote(null, input.baseUrl));
    }
    return done;
  }

  // A connect that makes its Model the Space default says both names, so the
  // note answers the question the reader is about to ask. The Space's answer,
  // not a best-fit Provider guess, decides whether a default moved.
  function addedNote(vendorId: string | null, baseUrl: string | null): string {
    const model = props.lastProviderDefault ?? null;
    if (model === null) return t("settings.providers.added");
    const known = vendorId === null ? undefined : props.vendors.find((v) => v.id === vendorId);
    let address = "";
    if (baseUrl !== null) {
      try {
        address = new URL(baseUrl).host;
      } catch {
        address = baseUrl;
      }
    }
    const vendor =
      known?.name ?? (address !== "" ? address : vendorId) ?? t("setup.provider.custom");
    return t("settings.providers.added.default", { vendor, model });
  }

  return (
    <SectionShell embedded={props.embedded}>
      <Show when={!props.embedded}>
        <div class="model-head">
          <h2 class="settings-section__title">{t("settings.section.models")}</h2>
        </div>
      </Show>

      {/* The Space's default Model: the one value this page states at the top,
          with the hosted credit beside it when a Deployment funds the Space. */}

      <section
        class={`model-default-card${defaultModel() ? "" : " model-default-card--empty"}`}
        aria-label={t("settings.models.default.title")}
      >
        <div class="model-default-card__text">
          <span class="model-default-card__label">
            <Show when={!defaultModel()}>
              <Icon name="alert" size="sm" class="model-default-card__mark" />
            </Show>
            {t("settings.models.default")}
            <Show when={defaultVendor()}>
              {(vendor) => <span class="model-default-card__vendor"> · {vendor()}</span>}
            </Show>
          </span>
          <button
            ref={trigger}
            class="model-default"
            type="button"
            aria-haspopup="dialog"
            aria-expanded={picking() ? "true" : "false"}
            disabled={!props.admin || availableDefaultModels().length === 0 || props.busy}
            onClick={() => showPicker(!picking(), true)}
          >
            <span class="model-default__value">
              <Show
                when={defaultModel()}
                fallback={<span>{t("settings.models.default.none")}</span>}
              >
                {(model) => (
                  <>
                    <span class="model-default__name">{model().display_name ?? model().name}</span>
                    <ModelCaps model={model()} />
                  </>
                )}
              </Show>
            </span>
            <Icon name={picking() ? "chevron-up" : "chevron-down"} size="sm" />
          </button>
          <p class="model-default-card__hint">
            {defaultModel()
              ? t("settings.models.default.summary.hint")
              : t("settings.models.default.none.text")}
            <Show when={defaultModel() && props.defaultThinking}>
              {" "}
              {t("settings.models.default.thinking", {
                level: t(`level.${props.defaultThinking as ThinkingLevel}`),
              })}
            </Show>
          </p>
          <Show when={props.deploymentCredit}>
            {(credit) => (
              <div class="model-credit">
                <div class="model-credit__line">
                  <span>
                    {t("settings.models.credit.progress", {
                      remaining: formatMicroUsd(credit().remaining_micro_usd),
                      granted: formatMicroUsd(credit().granted_micro_usd),
                    })}
                  </span>
                  <Show when={credit().global_paused}>
                    <span class="badge">{t("settings.models.deployment.paused")}</span>
                  </Show>
                  <Show when={!credit().global_paused && credit().suspended}>
                    <span class="badge">{t("settings.models.deployment.suspended")}</span>
                  </Show>
                </div>
                <div class="model-credit__track" aria-hidden="true">
                  <span
                    class="model-credit__fill"
                    style={{
                      width: `${Math.max(
                        0,
                        Math.min(
                          100,
                          credit().granted_micro_usd > 0
                            ? (credit().remaining_micro_usd / credit().granted_micro_usd) * 100
                            : 0,
                        ),
                      )}%`,
                    }}
                  />
                </div>
              </div>
            )}
          </Show>
        </div>
      </section>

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
                          title={model.tools ? undefined : t("settings.models.setDefault.noTools")}
                        >
                          <input
                            type="radio"
                            name="default_model"
                            value={model.id}
                            checked={model.is_default}
                            disabled={!model.tools || !modelEnabled(model) || props.busy}
                            onChange={() => void makeDefault(model.id)}
                            onKeyDown={radioKeyDown}
                          />
                          <span class="model-picker__name">
                            <span>{model.display_name ?? model.name}</span>
                            <ModelCaps model={model} />
                          </span>
                          <Show when={model.is_default}>
                            <span class="badge badge--default">{t("model.default")}</span>
                          </Show>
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
        <div class="model-list-head">
          <h3 class="model-list-head__title">{t("settings.models.deployment.title")}</h3>
        </div>
        <p class="field__hint">{t("settings.models.deployment.hint")}</p>
        <div class="model-list">
          <For each={deploymentProviders()}>
            {(provider) => (
              <For each={modelsOf(provider.id)}>
                {(model) => (
                  <ModelRow
                    model={model}
                    vendor={provider.vendor}
                    protocol={provider.protocol}
                    admin={props.admin}
                    configurable={false}
                    busy={props.busy}
                    providerEnabled={providerEnabled(provider)}
                    showPausedMark
                    onSet={props.onSet}
                    onReset={props.onReset}
                    onDefault={props.admin ? props.onDefault : undefined}
                  />
                )}
              </For>
            )}
          </For>
        </div>
      </Show>

      <div class="model-list-head">
        <h3 class="model-list-head__title">
          {spaceProviders().length > 0
            ? t("settings.models.connected.count", { count: spaceProviders().length })
            : t("settings.models.connected")}
        </h3>
        <Show when={props.admin}>
          <Button
            variant="quiet"
            disabled={props.busy || props.providersStatus === "loading"}
            onClick={() => {
              setNote(null);
              setAdding("catalog");
              setInitialVendor("");
            }}
          >
            <Icon name="plus" size="sm" />
            {t("settings.providers.add")}
          </Button>
        </Show>
      </div>

      <Show when={spaceProviders().length > 0}>
        <fieldset class="model-filter" aria-label={t("settings.models.filter")}>
          <FilterChip active={!onlyEnabled()} onClick={() => setOnlyEnabled(false)}>
            {t("settings.models.filter.all")}
          </FilterChip>
          <FilterChip active={onlyEnabled()} onClick={() => setOnlyEnabled(true)}>
            {t("settings.models.filter.enabled")}
          </FilterChip>
        </fieldset>
        <ConnectedProviderCards
          providers={spaceProviders()}
          vendors={props.vendors}
          admin={props.admin}
          busy={props.busy}
          openProvider={openProvider()}
          onToggleProvider={setOpenProvider}
          armedRemove={armedRemove()}
          onArmRemove={setArmedRemove}
          onCancelRemove={() => setArmedRemove(null)}
          onRemove={remove}
          onRefresh={refresh}
          onTest={props.onTest}
          onAddModels={props.onAddModels}
          onRemoveModel={props.onRemoveModel}
          onSetModelsEnabled={props.onSetModelsEnabled}
          onReplaceKey={props.onReplaceKey}
          onEdit={editProvider}
          onSet={props.onSet}
          onReset={props.onReset}
          onDefault={props.onDefault}
          modelsFor={(id) =>
            onlyEnabled() ? modelsOf(id).filter((model) => modelEnabled(model)) : modelsOf(id)
          }
          totalFor={(id) => modelsOf(id).length}
          enabledFor={(id) => modelsOf(id).filter((model) => modelEnabled(model)).length}
          defaultFor={(id) => modelsOf(id).some((model) => model.is_default)}
          onlyEnabled={onlyEnabled()}
        />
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

      {/* Adding a Provider starts from what a reader has: a familiar name or an
          endpoint they run themselves. The form only opens once that choice is
          made, so it never asks a protocol question before a key. */}

      <Show when={props.admin}>
        <Show when={adding() === null}>
          <section class="model-quick" aria-label={t("settings.models.quick.title")}>
            <h3 class="model-list-head__title">{t("settings.models.quick.title")}</h3>
            <label class="model-row__search">
              <Icon name="search" size="sm" />
              <input
                class="input"
                type="search"
                name="provider_search"
                aria-label={t("settings.models.quick.search")}
                placeholder={t("settings.models.quick.search")}
                autocomplete="off"
                value={quickQuery()}
                onInput={(event) => setQuickQuery(event.currentTarget.value)}
              />
            </label>
            <Show when={quickQuery().trim() === ""}>
              <Show when={popular().length > 0}>
                <p class="model-quick__label">{t("settings.models.quick.popular")}</p>
                <div class="model-quick__grid">
                  <For each={popular()}>
                    {(vendor) => <VendorCard vendor={vendor} onPick={pickVendor} />}
                  </For>
                </div>
              </Show>
              <button
                class="vendor-card vendor-card--custom"
                type="button"
                onClick={() => setAdding("custom")}
              >
                <span class="vendor-card__mark" aria-hidden="true">
                  <Icon name="plus" size="sm" />
                </span>
                <span class="vendor-card__name">{t("settings.models.quick.custom")}</span>
                <span class="vendor-card__meta">{t("settings.models.quick.custom.hint")}</span>
              </button>
            </Show>
            <Show when={quickQuery().trim() !== ""}>
              <Show
                when={quickVendors().length > 0}
                fallback={
                  <p class="rows__empty" role="status">
                    {t("settings.models.quick.empty", { query: quickQuery().trim() })}
                  </p>
                }
              >
                <p class="model-quick__label">{t("settings.models.quick.all")}</p>
                <div class="model-quick__grid">
                  <For each={quickVendors()}>
                    {(vendor) => <VendorCard vendor={vendor} onPick={pickVendor} />}
                  </For>
                </div>
              </Show>
            </Show>
          </section>
        </Show>

        <Show when={adding() !== null}>
          <div class="model-add">
            <span class="model-add__title">{t("settings.providers.add")}</span>
            <ProviderConnectForm
              vendors={props.vendors}
              busy={props.busy}
              cancelInCustom
              failure={props.failure}
              initialVendor={initialVendor() === "" ? undefined : initialVendor()}
              initialMode={adding() ?? undefined}
              onConnect={connect}
              onProvider={connectCustom}
              onPreviewCatalog={props.onPreviewCatalog}
              onPreviewProvider={props.onPreviewProvider}
              onTestProvider={props.onTestProvider}
              onCancel={() => {
                setAdding(null);
                setInitialVendor("");
              }}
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
    </SectionShell>
  );

  function pickVendor(vendor: CatalogVendor) {
    setInitialVendor(vendor.id);
    setAdding("catalog");
  }
}

// One Provider a reader can connect, as a card in the quick grid.
function VendorCard(props: { vendor: CatalogVendor; onPick: (vendor: CatalogVendor) => void }) {
  return (
    <button class="vendor-card" type="button" onClick={() => props.onPick(props.vendor)}>
      <ProviderMark name={props.vendor.name} />
      <span class="vendor-card__name">{props.vendor.name}</span>
      <span class="vendor-card__meta">
        {t("settings.models.providerModels", { count: props.vendor.model_count })}
      </span>
    </button>
  );
}
