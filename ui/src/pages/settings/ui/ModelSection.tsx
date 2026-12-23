// The Model section: the Space's default Model as one summary card, then the
// Providers the Space connected as cards that open in place. Adding a Provider
// is one deliberate action that opens the shared form (catalog or custom
// endpoint), and the catalog's own status stays one quiet footer line. Every
// decision a reader makes here is a Model they can use, not a protocol field.
import type { JSX } from "@solidjs/web";
import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import type {
  CatalogModelMatch,
  CatalogStatus,
  CatalogVendor,
  Commands,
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
import { t } from "@/shared/i18n";
import { openShortcutLayer } from "@/shared/lib/interaction";
import {
  modelEnabled,
  modelLabel,
  modelProviderSource,
  providerEnabled,
  providerSourceName,
  safeProviderName,
} from "@/shared/lib/models";
import { formatMicroUsd } from "@/shared/lib/usage";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Combobox, { type ComboboxOption } from "@/shared/ui/Combobox";
import CreditSupportLink from "@/shared/ui/CreditSupportLink";
import EmptyState from "@/shared/ui/EmptyState";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import Meter from "@/shared/ui/Meter";
import PageHeader from "@/shared/ui/PageHeader";
import { LoadingState } from "@/shared/ui/Spinner";
import ProviderConnectForm, {
  type CustomProviderInput,
  type ProviderConnectInput,
  type ProviderPreviewInput,
} from "@/widgets/provider-connect";
import { consumeModelConfig, modelConfigRequest } from "../model/route";
import type { SettingsReadStatus } from "../model/store";
import ModelConfigDialog from "./ModelConfigDialog";
import type { SettingsSectionHead } from "./SettingsDialog";
import CatalogSection from "./settings/CatalogSection";
import ConnectedProviderCards from "./settings/ConnectedProviderCards";
import ModelRow from "./settings/ModelRow";
import type { SectionNote } from "./settings/SectionProps";
import type { createModelSectionState } from "./settings/sectionState";
import VoiceModelsFold from "./settings/VoiceModelsFold";
import WebSearchSection from "./settings/WebSearchSection";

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
  /** Declares Add Provider in the Settings head instead of the list row. */
  onHead?: (head: SettingsSectionHead | null) => void;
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
  // The command channel the Web search fold reads and writes through; absent
  // in standalone fixtures, where the fold stays hidden.
  commands?: Commands;
  onCatalog: () => Promise<boolean>;
  onRefreshCatalog: () => Promise<void>;
  onRefreshProviders: () => Promise<void>;
  onNote: (note: SectionNote | null) => void;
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
  onSearchCatalog?: (query: string, protocol: ProviderProtocol) => Promise<CatalogModelMatch[]>;
  onPreviewProvider: (input: ProviderPreviewInput) => Promise<ProviderPreviewResult>;
}

export default function ModelSection(props: ModelSectionProps) {
  const armedRemove = () => props.state.armedRemove();
  const setArmedRemove = (next: string | null) => props.state.setArmedRemove(next);
  const editProvider: NonNullable<ModelSectionProps["onProviderEdit"]> = (provider, changes) =>
    props.onProviderEdit ? props.onProviderEdit(provider, changes) : Promise.resolve(false);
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
  const [restoreFocus, setRestoreFocus] = createSignal(false);
  const [note, setNote] = createSignal<string | null>(null);
  // The one Model whose configuration page replaces the list while open.
  const [configuring, setConfiguring] = createSignal<Model | null>(null);

  let defaultPicker: HTMLDivElement | undefined;
  let addTrigger: HTMLButtonElement | undefined;
  let addForm: HTMLDivElement | undefined;
  let configRoot: HTMLDivElement | undefined;

  const providerOf = (model: Model) => props.providers.find((entry) => entry.id === model.provider);
  function openConfig(model: Model) {
    setAdding(false);
    setConfiguring(model);
  }
  function closeConfig() {
    if (props.busy) return;
    const model = configuring();
    setConfiguring(null);
    if (!model) return;
    queueMicrotask(() => {
      // The gear carries the Model's id, so the same selector finds it whatever
      // language the button's accessible name is in.
      Array.from(document.querySelectorAll<HTMLButtonElement>("[data-model-configure]"))
        .find((element) => element.dataset.modelConfigure === model.id)
        ?.focus();
    });
  }

  const head = createMemo<SettingsSectionHead | null>(() => {
    if (!props.onHead) return null;
    const model = configuring();
    if (model) {
      return {
        title: modelLabel(model),
        backLabel: t("settings.models.config.back"),
        onBack: closeConfig,
        backDisabled: props.busy,
        subpageDepth: 1,
      };
    }
    if (!props.admin || adding()) return null;
    return {
      action: (
        <IconButton
          ref={(element) => {
            addTrigger = element;
          }}
          icon="plus"
          variant="quiet"
          label={t("settings.providers.add")}
          disabled={props.busy || props.providersStatus === "loading"}
          onClick={() => {
            setNote(null);
            setAdding(true);
          }}
        />
      ),
    };
  });
  createEffect(
    () => head(),
    (value) => {
      props.onHead?.(value);
    },
  );
  createEffect(
    () => configuring(),
    (model) => {
      if (!model) return;
      queueMicrotask(() => {
        configRoot?.querySelector<HTMLElement>("input, select, textarea, button")?.focus();
      });
      const layer = {
        id: "model-config",
        close: () => {
          // A pending write owns the page: Escape stays here instead of
          // closing the model configuration (and then the whole Settings).
          if (props.busy) release = openShortcutLayer(layer);
          else closeConfig();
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
  createEffect(
    () => [modelConfigRequest(), props.providersStatus, props.models, props.admin] as const,
    ([request, status, list, isAdmin]) => {
      if (!request || status !== "ready") return;
      if (request.scope === "personal") return;
      const spaceTarget =
        request.model === "__default__"
          ? list.find((entry) => entry.is_default && entry.scope !== "personal")
          : (list.find((entry) => entry.id === request.model && entry.scope !== "personal") ??
            list.find((entry) => entry.name === request.model && entry.scope !== "personal"));
      const personalTarget =
        request.model === "__default__"
          ? undefined
          : (list.find((entry) => entry.id === request.model && entry.scope === "personal") ??
            list.find((entry) => entry.name === request.model && entry.scope === "personal"));
      if (!spaceTarget && personalTarget) return;
      if (!consumeModelConfig(request.seq)) return;
      if (!isAdmin || !spaceTarget || spaceTarget.scope === "deployment") return;
      openConfig(spaceTarget);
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
  const modelsOf = (provider: string) =>
    props.models.filter((model) => model.provider === provider);
  const defaultOptions = createMemo<ComboboxOption[]>(() =>
    spaceProviders()
      .concat(deploymentProviders())
      .filter((provider) => providerEnabled(provider))
      .flatMap((provider) => {
        const providerName = providerSourceName(provider, props.vendors, props.providers);
        return modelsOf(provider.id)
          .filter((model) => modelEnabled(model))
          .map((model) => {
            const source = modelProviderSource(
              model,
              spaceAndDeploymentModels(),
              props.providers,
              props.vendors,
            );
            return {
              value: model.id,
              label: source === "" ? modelLabel(model) : `${modelLabel(model)} · ${source}`,
              ...(model.tools ? {} : { description: t("settings.models.setDefault.noTools") }),
              keywords: [model.name, model.display_name ?? "", providerName].join(" "),
              disabled: !model.tools || props.busy,
            };
          });
      }),
  );

  createEffect(
    () => restoreFocus() && !props.busy,
    (canRestore) => {
      if (!canRestore) return;
      queueMicrotask(() => {
        if (!restoreFocus() || props.busy) return;
        setRestoreFocus(false);
        const trigger = defaultPicker?.querySelector<HTMLButtonElement>(".model-default");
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
    if (props.busy || model === defaultModel()?.id) return;
    setNote(null);
    setRestoreFocus(true);
    if (await props.onDefault(model)) setNote(t("settings.models.setDefault.done"));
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
      <Show when={configuring()}>
        {(model) => (
          <div
            class="model-config-page"
            ref={(element) => {
              configRoot = element;
            }}
          >
            <Show when={!props.onHead}>
              <PageHeader
                variant="subpage"
                title={modelLabel(model())}
                backLabel={t("settings.models.config.back")}
                onBack={closeConfig}
              />
            </Show>
            <ModelConfigDialog
              model={model()}
              vendor={providerOf(model())?.vendor ?? null}
              protocol={providerOf(model())?.protocol ?? "chat_completions"}
              busy={props.busy}
              onClose={closeConfig}
              onSet={props.onSet}
              onReset={props.onReset}
              onSearchCatalog={props.onSearchCatalog}
            />
          </div>
        )}
      </Show>
      <Show when={!configuring()}>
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
            <div
              class="model-default-card__chooser"
              ref={(element) => {
                defaultPicker = element;
              }}
            >
              <Combobox
                class="model-default-picker"
                triggerClass="model-default"
                label={t("settings.models.default.title")}
                value={defaultModel()?.id ?? ""}
                onChange={(model) => void makeDefault(model)}
                items={defaultOptions()}
                placeholder={t("settings.models.default.none")}
                searchPlaceholder={t("settings.models.default.search")}
                emptyLabel={(query) => t("settings.models.default.empty", { query: query.trim() })}
                disabled={!props.admin || availableDefaultModels().length === 0 || props.busy}
                align="end"
                maxWidth={460}
                onOpenChange={(open) => {
                  if (!open) setRestoreFocus(true);
                }}
              />
            </div>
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
              {(credit) => {
                // The meter fills by what the Space has spent of its grant, the
                // same reading as Usage: a grant of zero stays a full, spent bar.
                const spentOfGrant = () =>
                  t("settings.spaceUsage.credit.detail", {
                    spent: formatMicroUsd(credit().spent_micro_usd),
                    granted: formatMicroUsd(credit().granted_micro_usd),
                  });
                return (
                  <div class="model-credit">
                    <div class="model-credit__line">
                      <span>
                        {t("settings.spaceUsage.credit.remaining", {
                          remaining: formatMicroUsd(credit().remaining_micro_usd),
                        })}{" "}
                        · {spentOfGrant()}
                      </span>
                      <Show when={credit().global_paused}>
                        <Badge>{t("settings.models.deployment.paused")}</Badge>
                      </Show>
                      <Show when={!credit().global_paused && credit().suspended}>
                        <Badge>{t("settings.models.deployment.suspended")}</Badge>
                      </Show>
                    </div>
                    <Meter
                      class="model-credit__meter"
                      label={t("settings.spaceUsage.credit.title")}
                      value={credit().spent_micro_usd}
                      max={credit().granted_micro_usd}
                      zeroMax="full"
                      tone={
                        credit().exhausted ? "danger" : credit().low_credit ? "warning" : "accent"
                      }
                      valueText={spentOfGrant()}
                    />
                    <Show
                      when={
                        props.admin &&
                        (credit().exhausted || credit().low_credit) &&
                        credit().billing_support_url
                      }
                    >
                      <CreditSupportLink
                        href={credit().billing_support_url ?? null}
                        label={t(
                          credit().suspended || credit().global_paused
                            ? "credit.contactOperator"
                            : "credit.requestMore",
                        )}
                      />
                    </Show>
                  </div>
                );
              }}
            </Show>
          </div>
        </section>

        {/* Read state first: a failed or unfinished read never presents itself as
          an empty Space, and the retry stays next to the failure. */}
        <Show when={props.providersStatus === "error"}>
          <Banner
            tone="error"
            retryLabel={t("common.retry")}
            retryDisabled={props.busy || props.providersStatus === "loading"}
            onRetry={() => void props.onRefreshProviders()}
          >
            {t("settings.read.error")}
          </Banner>
        </Show>
        <Show when={props.providersStatus === "idle" || props.providersStatus === "loading"}>
          <LoadingState class="rows__empty" label={t("common.loading")} />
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
            <Show when={props.admin && !adding() && !props.onHead}>
              <IconButton
                ref={(element) => {
                  addTrigger = element;
                }}
                icon="plus"
                variant="quiet"
                label={t("settings.providers.add")}
                disabled={props.busy || props.providersStatus === "loading"}
                onClick={() => {
                  setNote(null);
                  setAdding(true);
                }}
              />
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
            onConfigure={openConfig}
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
          <EmptyState
            class="settings-models__empty"
            title={t("settings.providers.empty.title")}
            description={t("settings.providers.empty.text")}
            size="sm"
            align="start"
          />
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
                      onConfigure={openConfig}
                    />
                  )}
                </For>
              )}
            </For>
          </div>
        </Show>

        <VoiceModelsFold />

        <WebSearchSection scope="space" shown commands={props.commands} onNote={props.onNote} />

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
      </Show>
    </SectionShell>
  );
}
