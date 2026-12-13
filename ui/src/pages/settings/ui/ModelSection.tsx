// The Model section: the Space's default Model as one summary card, then the
// Providers the Space connected as cards that open in place. Adding a Provider
// is one deliberate action that opens the shared form (catalog or custom
// endpoint), and the catalog's own status stays one quiet footer line. Every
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
  modelLabel,
  modelNeedsSource,
  modelProviderSource,
  providerEnabled,
  providerSourceName,
  safeProviderName,
} from "@/shared/lib/modelPresentation";
import { formatMicroUsd } from "@/shared/lib/usage";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import ModelCaps from "@/shared/ui/ModelCaps";
import Popover from "@/shared/ui/Popover";
import ProviderConnectForm, {
  type CustomProviderInput,
  type ProviderConnectInput,
  type ProviderPreviewInput,
} from "@/shared/ui/ProviderConnectForm";
import SearchInput from "@/shared/ui/SearchInput";
import type { SettingsReadStatus } from "../model/store";
import CatalogSection from "./settings/CatalogSection";
import ConnectedProviderCards from "./settings/ConnectedProviderCards";
import ModelRow from "./settings/ModelRow";
import SettingsAction from "./settings/SettingsAction";
import type { createModelSectionState } from "./settings/sectionState";

const USAGE_GUIDE =
  "https://github.com/suraciii/neha/blob/main/docs/usage.md#provider-costs-and-limits";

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
  onConnect: (input: ProviderConnectInput) => Promise<boolean>;
  onProvider: (input: CustomProviderInput) => Promise<boolean>;
  onRefresh: (provider: string) => Promise<"endpoint" | "metadata" | false>;
  onTest: (provider: string) => Promise<ProviderTestResult>;
  onTestProvider?: (input: {
    provider?: string;
    baseUrl?: string;
    apiKey?: string;
    protocol?: ProviderProtocol;
    model?: string;
  }) => Promise<ProviderTestResult>;
  onAddModels: (provider: string, names: string[]) => Promise<boolean>;
  onRemoveModel: (provider: string, model: string) => Promise<boolean>;
  onSetModelsEnabled: (provider: string, models: string[], enabled: boolean) => Promise<boolean>;
  onProviderEdit?: (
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
  onRemove: (provider: string) => Promise<boolean>;
  onDefault: (model: string) => Promise<boolean>;
  onSet: (model: string, overrides: ModelOverrides) => Promise<boolean>;
  onReset: (model: string, fields: ModelOverrideField[]) => Promise<boolean>;
  onPreviewCatalog: (vendor: string, protocol: ProviderProtocol | null) => Promise<CatalogPreview>;
  onPreviewProvider: (input: ProviderPreviewInput) => Promise<ProviderPreviewResult>;
}

export default function ModelSection(props: ModelSectionProps) {
  const { armedRemove, setArmedRemove } = props.state;
  const editProvider = props.onProviderEdit ?? (async () => false);
  // Adding is a deliberate act: the shared form (which owns the catalog search
  // and the custom endpoint) stays closed until the reader asks for it, so the
  // connected list stays the everyday content.
  const [adding, setAdding] = createSignal(false);
  const [enabledOnly, setEnabledOnly] = createSignal<Map<string, boolean>>(new Map());
  const toggleEnabledOnly = (provider: string, enabled: boolean) =>
    setEnabledOnly((current) => {
      const next = new Map(current);
      next.set(provider, enabled);
      return next;
    });
  const isOnlyEnabled = (provider: string) => enabledOnly().get(provider) === true;
  // Which connected Provider is open, kept here so a Provider write that
  // replaces the record object does not collapse the card under the reader.
  const [openProvider, setOpenProvider] = createSignal<string | null>(null);
  const toggleOpenProvider = (provider: string | null) => {
    if (provider !== null && !enabledOnly().has(provider)) {
      const list = modelsOf(provider);
      const active = list.filter((model) => modelEnabled(model)).length;
      toggleEnabledOnly(provider, active > 0 && active < list.length);
    }
    setOpenProvider(provider);
  };
  const [picking, setPicking] = createSignal(false);
  const [query, setQuery] = createSignal("");
  const [restoreFocus, setRestoreFocus] = createSignal(false);
  const [note, setNote] = createSignal<string | null>(null);

  let trigger: HTMLButtonElement | undefined;
  let picker: HTMLDivElement | undefined;
  let search: HTMLInputElement | undefined;
  let addTrigger: HTMLButtonElement | undefined;
  let addForm: HTMLDivElement | undefined;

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
  const defaultSource = () => {
    const model = defaultModel();
    return model === undefined
      ? ""
      : modelProviderSource(model, spaceAndDeploymentModels(), props.providers, props.vendors);
  };
  // A chooser row names its Provider only when another Provider offers a Model
  // with the same label; otherwise its group heading already says it.
  const modelSource = (model: Model) => {
    if (!modelNeedsSource(model, spaceAndDeploymentModels())) return "";
    return modelProviderSource(model, spaceAndDeploymentModels(), props.providers, props.vendors);
  };
  const modelsOf = (provider: string) =>
    props.models.filter((model) => model.provider === provider);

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

  // The Add action sits in the dialog head on a phone, so opening the form must
  // bring it into the pane's viewport; Cancel must give the keyboard back to
  // the action that opened it.
  createEffect(
    () => adding(),
    (open) => {
      if (!open) return;
      queueMicrotask(() => {
        addForm?.scrollIntoView?.({ block: "nearest" });
        addForm?.focus({ preventScroll: true });
      });
    },
  );

  const filteredGroups = createMemo(() => {
    const needle = query().trim().toLowerCase();
    return spaceProviders()
      .concat(deploymentProviders())
      .flatMap((provider) => {
        if (!providerEnabled(provider)) return [];
        const name = providerSourceName(provider, props.vendors, props.providers);
        const models = modelsOf(provider.id).filter(
          (model) =>
            modelEnabled(model) &&
            (model.name.trim().toLowerCase().includes(needle) ||
              (model.display_name ?? "").trim().toLowerCase().includes(needle) ||
              name.trim().toLowerCase().includes(needle)),
        );
        const heading = models.some((model) => !modelNeedsSource(model, spaceAndDeploymentModels()))
          ? name
          : null;
        return models.length === 0 ? [] : [{ heading, models, vendor: provider.vendor }];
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
      setAdding(false);
      setNote(addedNote(input.vendor, input.baseUrl));
    }
    return done;
  }

  async function connectCustom(input: CustomProviderInput) {
    setNote(null);
    const done = await props.onProvider(input);
    if (done) {
      setAdding(false);
      setNote(addedNote(null, input.baseUrl));
    }
    return done;
  }

  function closeAdd() {
    setAdding(false);
    queueMicrotask(() => addTrigger?.focus());
  }

  // A connect that makes its Model the Space default says both names, so the
  // note answers the question the reader is about to ask. The Space's answer,
  // not a best-fit Provider guess, decides whether a default moved.
  function addedNote(vendorId: string | null, baseUrl: string | null): string {
    const model = props.lastProviderDefault ?? null;
    if (model === null) return t("settings.providers.added");
    const known = vendorId === null ? undefined : props.vendors.find((v) => v.id === vendorId);
    const vendor = known?.name || safeProviderName(baseUrl ?? "") || t("setup.provider.custom");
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
                    <span class="model-default__name">
                      {modelLabel(model())}
                      <Show when={defaultSource()}>
                        {(source) => <span class="model-default-card__vendor"> · {source()}</span>}
                      </Show>
                    </span>
                    <ModelCaps model={model()} />
                  </>
                )}
              </Show>
            </span>
            <Icon name={picking() ? "chevron-up" : "chevron-down"} size="sm" />
          </button>
          <Show
            when={defaultModel()}
            fallback={
              <p class="model-default-card__hint">{t("settings.models.default.none.text")}</p>
            }
          >
            <Show when={props.defaultThinking}>
              <p class="model-default-card__hint">
                {t("settings.models.default.thinking", {
                  level: t(`level.${props.defaultThinking as ThinkingLevel}`),
                })}
              </p>
            </Show>
          </Show>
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
          <SearchInput
            ref={(el) => {
              search = el;
            }}
            size="sm"
            class="model-picker__search"
            name="default_model_search"
            ariaLabel={t("settings.models.default.search")}
            placeholder={t("settings.models.default.search")}
            value={query()}
            onInput={setQuery}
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
                    <Show when={group.heading}>
                      <p class="model-picker__group">{group.heading}</p>
                    </Show>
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
                            <span>{modelLabel(model)}</span>
                            <Show when={modelSource(model)}>
                              {(source) => (
                                <span
                                  class={
                                    source() === group.heading ? "sr-only" : "model-picker__id"
                                  }
                                >
                                  {source()}
                                </span>
                              )}
                            </Show>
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

      {/* Read state first: a failed or unfinished read never presents itself as
          an empty Space, and the retry stays next to the failure. */}
      <Show when={props.providersStatus === "error"}>
        <div class="settings-error-bar">
          <p class="panel__note">{t("settings.read.error")}</p>
          <Button
            variant="quiet"
            disabled={props.busy || props.providersStatus === "loading"}
            onClick={() => void props.onRefreshProviders()}
          >
            {t("common.retry")}
          </Button>
        </div>
      </Show>
      <Show when={props.providersStatus === "idle" || props.providersStatus === "loading"}>
        <p class="rows__empty" role="status">
          {t("common.loading")}
        </p>
      </Show>

      <Show when={note()}>
        <p class="panel__note settings-models__note" role="status">
          {note()}
        </p>
      </Show>

      {/* The Providers this Space can use come first. Adding is one deliberate
          action in the same row as the count; in the dialog it moves beside the
          pane title, so the list itself stays quiet. */}
      <Show when={spaceProviders().length > 0 || (props.admin && !adding())}>
        <div class="model-list-head">
          <Show when={spaceProviders().length > 0}>
            <h3 class="model-list-head__title">
              {t("settings.models.connected.count", { count: spaceProviders().length })}
            </h3>
          </Show>
          <Show when={props.admin && !adding()}>
            <SettingsAction>
              <Button
                ref={(element) => {
                  addTrigger = element;
                }}
                variant="quiet"
                disabled={props.busy || props.providersStatus === "loading"}
                onClick={() => {
                  setNote(null);
                  setAdding(true);
                }}
              >
                <Icon name="plus" size="sm" />
                {t("settings.providers.add")}
              </Button>
            </SettingsAction>
          </Show>
        </div>
      </Show>

      <Show when={spaceProviders().length > 0}>
        <ConnectedProviderCards
          providers={spaceProviders()}
          vendors={props.vendors}
          admin={props.admin}
          busy={props.busy}
          openProvider={openProvider()}
          onToggleProvider={toggleOpenProvider}
          armedRemove={armedRemove()}
          onArmRemove={setArmedRemove}
          onCancelRemove={() => setArmedRemove(null)}
          onRemove={remove}
          onRefresh={refresh}
          onTest={props.onTest}
          onAddModels={props.onAddModels}
          onRemoveModel={props.onRemoveModel}
          onSetModelsEnabled={props.onSetModelsEnabled}
          onTestProvider={props.onTestProvider}
          onEdit={editProvider}
          onSet={props.onSet}
          onReset={props.onReset}
          onDefault={props.onDefault}
          modelsFor={(id) => modelsOf(id)}
          totalFor={(id) => modelsOf(id).length}
          enabledFor={(id) => modelsOf(id).filter((model) => modelEnabled(model)).length}
          defaultFor={(id) => modelsOf(id).some((model) => model.is_default)}
          onlyEnabledFor={isOnlyEnabled}
          onToggleOnlyEnabled={toggleEnabledOnly}
        />
      </Show>

      <Show
        when={
          !adding() &&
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

      {/* The shared form asks its own first question: a Provider from the
          catalog or a custom endpoint. It owns Cancel, so it exists only while
          the reader is adding. */}
      <Show when={props.admin}>
        <Show when={adding()}>
          <div
            class="model-add"
            ref={(element) => {
              addForm = element;
            }}
            tabindex={-1}
          >
            <span class="model-add__title">{t("settings.providers.add")}</span>
            <ProviderConnectForm
              vendors={props.vendors}
              busy={props.busy}
              cancelInCustom
              failure={props.failure}
              initialMode="catalog"
              onConnect={connect}
              onProvider={connectCustom}
              onPreviewCatalog={props.onPreviewCatalog}
              onPreviewProvider={props.onPreviewProvider}
              onTestProvider={props.onTestProvider}
              onCancel={closeAdd}
              submitLabel={t("setup.connect")}
            />
          </div>
        </Show>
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

      <Show when={!props.admin}>
        <p class="panel__note">{t("settings.providers.adminOnly")}</p>
      </Show>

      <p class="panel__note settings-models__usage">
        <a href={USAGE_GUIDE} target="_blank" rel="noopener noreferrer">
          {t("settings.models.usage.link")}
        </a>
      </p>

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
}
