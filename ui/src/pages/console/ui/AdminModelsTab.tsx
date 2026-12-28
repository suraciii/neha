//! Operator Deployment hosted Providers & Models management tab.
//!
//! Reuses the shared `ProviderConnectForm` so Operators get the exact same
//! vendor catalog, live discovery, connection testing, custom-endpoint, and
//! metadata-vendor customization as Space Admins, layered with Deployment
//! Credit pricing, immediate publishing, and initial-credit readiness.

import { createMemo, createSignal, For, Show } from "solid-js";
import type {
  CatalogVendor,
  ProviderPreviewResult,
  ProviderProtocol,
  ProviderTestResult,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  DEFAULT_CATALOG_CREDITS_PER_USD,
  formatCreditsRateNumber,
  MILLI_CREDITS_PER_CREDIT,
  parseCreditsInputToMilli,
} from "@/shared/lib/usage";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import Checkbox from "@/shared/ui/Checkbox";
import EmptyState from "@/shared/ui/EmptyState";
import { Input } from "@/shared/ui/Field";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import { LoadingState } from "@/shared/ui/Spinner";
import StatePill from "@/shared/ui/StatePill";
import { TabPanel } from "@/shared/ui/TabBar";
import ProviderConnectForm, {
  type CustomProviderInput,
  type ProviderConnectInput,
  type ProviderPreviewInput,
} from "@/widgets/provider-connect";
import {
  type AdminBillingController,
  activePublishedModels,
  hasEffectiveFreeDefaultModel,
  toDeploymentProviderTestResult,
} from "../model/adminBillingActions";
import type { AdminModelView, AdminUpdateModelInput } from "../model/hostTypes";
import AdminCatalogScaleCard from "./AdminCatalogScaleCard";
import AdminModelConfigDialog from "./AdminModelConfigDialog";
import AdminProviderCard from "./AdminProviderCard";
import AdminWebSearchSection from "./AdminWebSearchSection";

interface AdminModelsTabProps {
  billing: AdminBillingController;
  busy: boolean;
}

export default function AdminModelsTab(props: AdminModelsTabProps) {
  const [addingProvider, setAddingProvider] = createSignal(false);
  const [publishOnConnect, setPublishOnConnect] = createSignal(true);
  const [configuring, setConfiguring] = createSignal<{
    model: AdminModelView;
    protocol: string;
  } | null>(null);
  const [initialCreditDraft, setInitialCreditDraft] = createSignal("");
  const [initialCreditError, setInitialCreditError] = createSignal<string | null>(null);

  const paused = () => props.billing.deploymentConfig()?.managed_models_paused === true;
  const catalogScale = () =>
    props.billing.deploymentConfig()?.catalog_credits_per_usd ?? DEFAULT_CATALOG_CREDITS_PER_USD;
  const catalogScaleText = () => formatCreditsRateNumber(catalogScale() * MILLI_CREDITS_PER_CREDIT);
  const showAddForm = () => addingProvider() || props.billing.adminProviders().length === 0;

  const catalogVendors = createMemo<CatalogVendor[]>(() =>
    props.billing.catalogVendors().map((entry) => ({
      id: entry.id,
      name: entry.name,
      npm: "",
      protocol: entry.protocol ?? null,
      selectable: entry.protocol !== null,
      api: entry.base_url ?? null,
      env: [],
      doc: entry.doc ?? null,
      model_count: entry.model_count,
    })),
  );

  const modelsByProvider = createMemo(() => {
    const grouped = new Map<string, AdminModelView[]>();
    for (const model of props.billing.adminModels()) {
      const list = grouped.get(model.provider_id);
      if (list) list.push(model);
      else grouped.set(model.provider_id, [model]);
    }
    return grouped;
  });

  const publishedModels = createMemo(() =>
    activePublishedModels(props.billing.adminModels(), props.billing.adminProviders()),
  );
  const hasFreeDefault = createMemo(() =>
    hasEffectiveFreeDefaultModel(props.billing.adminModels(), props.billing.adminProviders()),
  );
  const needsInitialCredit = createMemo(
    () =>
      props.billing.modelsLoaded() &&
      !paused() &&
      publishedModels().length > 0 &&
      !hasFreeDefault() &&
      (props.billing.deploymentConfig()?.default_initial_credit_micro_usd ?? 0) === 0,
  );

  async function handleConnectCatalog(input: ProviderConnectInput): Promise<boolean> {
    const selected =
      input.enabledModels && input.enabledModels.length > 0 ? input.enabledModels : undefined;
    const ok = await props.billing.addProvider({
      vendor: input.vendor,
      ...(input.name ? { name: input.name } : {}),
      ...(input.baseUrl ? { base_url: input.baseUrl } : {}),
      ...(input.protocol ? { protocol: input.protocol } : {}),
      api_key: input.apiKey,
      ...(input.discover ? { discover: true } : {}),
      ...(selected ? { selected_models: selected } : {}),
      publish_all_priced: publishOnConnect(),
    });
    if (ok) setAddingProvider(false);
    return ok;
  }

  async function handleConnectCustom(input: CustomProviderInput): Promise<boolean> {
    const selected =
      input.enabledModels && input.enabledModels.length > 0 ? input.enabledModels : undefined;
    const manualModels = (input.models && input.models.length > 0 ? input.models : [input.model])
      .map((name) => name.trim())
      .filter((name) => name !== "");
    const contextLimit = input.overrides?.context_limit ?? undefined;
    const maxOutput = input.overrides?.max_output ?? undefined;
    const readsImages = input.overrides?.reads_images;
    const ok = await props.billing.addProvider({
      ...(input.name ? { name: input.name } : {}),
      protocol: input.protocol,
      base_url: input.baseUrl,
      api_key: input.apiKey,
      ...(input.metadataVendor ? { metadata_vendor: input.metadataVendor } : {}),
      ...(contextLimit !== undefined ? { default_context_limit: contextLimit } : {}),
      ...(maxOutput !== undefined ? { default_max_output: maxOutput } : {}),
      ...(input.discover
        ? { discover: true, ...(selected ? { selected_models: selected } : {}) }
        : {
            discover: false,
            models: manualModels.map((name) => ({
              name,
              ...(readsImages !== undefined ? { reads_images: readsImages } : {}),
            })),
          }),
      publish_all_priced: publishOnConnect(),
    });
    if (ok) setAddingProvider(false);
    return ok;
  }

  async function handlePreviewProvider(
    input: ProviderPreviewInput,
  ): Promise<ProviderPreviewResult> {
    const response = await props.billing.previewProvider({
      ...(input.vendor ? { vendor: input.vendor } : {}),
      ...(input.baseUrl ? { base_url: input.baseUrl } : {}),
      ...(input.protocol ? { protocol: input.protocol } : {}),
      ...(input.apiKey ? { api_key: input.apiKey } : {}),
      ...(input.metadataVendor ? { metadata_vendor: input.metadataVendor } : {}),
    });
    const protocol: ProviderProtocol = response.protocol ?? input.protocol ?? "chat_completions";
    return {
      ...(input.vendor ? { vendor: input.vendor } : {}),
      protocol,
      base_url: response.base_url ?? input.baseUrl ?? "",
      metadata_vendor: response.metadata_vendor ?? input.metadataVendor ?? null,
      default_model: response.default_model ?? null,
      ...(response.suggested_base_url ? { suggested_base_url: response.suggested_base_url } : {}),
      discovery_mode: response.discovery_mode === "catalog" ? "catalog" : "discover",
      models: response.models.map((model) => {
        const thinking = model.thinking ?? null;
        const levels = thinking?.levels.map((entry) => entry.level) ?? [];
        return {
          name: model.name,
          display_name: model.display_name,
          context_limit: model.context_limit ?? 128_000,
          max_output: model.max_output ?? 8_192,
          reads_images: model.reads_images,
          thinks: levels.length > 0,
          tools: model.tools,
          thinking,
          thinking_levels: levels,
        };
      }),
    };
  }

  async function handleTestProvider(input: {
    baseUrl: string;
    apiKey: string;
    protocol: ProviderProtocol;
    model?: string;
  }): Promise<ProviderTestResult> {
    const response = await props.billing.testProviderDraft({
      base_url: input.baseUrl,
      api_key: input.apiKey,
      protocol: input.protocol,
      ...(input.model ? { model: input.model } : {}),
    });
    return toDeploymentProviderTestResult(response);
  }

  async function submitInlineInitialCredit(event: SubmitEvent) {
    event.preventDefault();
    setInitialCreditError(null);
    const parsed = parseCreditsInputToMilli(initialCreditDraft());
    if (parsed === null || parsed === 0) {
      setInitialCreditError(t("console.admin.credits.invalidAmount"));
      return;
    }
    const ok = await props.billing.saveInitialCredit(parsed);
    if (ok) setInitialCreditDraft("");
  }

  function saveModelConfig(modelId: string, patch: AdminUpdateModelInput): Promise<boolean> {
    return props.billing.updateModel(modelId, patch);
  }

  return (
    <TabPanel id="host-admin-panel-models" labelledBy="host-admin-tab-models">
      <section class="host__section" aria-labelledby="host-admin-models-title">
        <div class="host__section-head">
          <div>
            <h2 id="host-admin-models-title">{t("console.admin.models.title")}</h2>
            <p class="host__muted">{t("console.admin.models.hint")}</p>
          </div>
          <div class="host__billing-status">
            <StatePill
              state={paused() ? "attention" : "connected"}
              label={t(paused() ? "console.admin.models.paused" : "console.admin.models.active")}
            />
            <Show when={props.billing.adminProviders().length > 0 && !addingProvider()}>
              <Button
                variant="primary"
                disabled={props.busy}
                onClick={() => setAddingProvider(true)}
              >
                {t("console.admin.models.addProvider")}
              </Button>
            </Show>
            <InlineConfirm
              armed={props.billing.armedGlobalPause()}
              label={t(paused() ? "console.admin.models.resume" : "console.admin.models.pause")}
              confirmLabel={t(
                paused() ? "console.admin.models.resume_armed" : "console.admin.models.pause_armed",
              )}
              hint={t(
                paused() ? "console.admin.models.resume_hint" : "console.admin.models.pause_hint",
              )}
              tone={paused() ? "neutral" : "danger"}
              disabled={props.busy}
              onArm={() => void props.billing.toggleGlobalPause()}
              onCancel={() => props.billing.setArmedGlobalPause(false)}
              onConfirm={() => props.billing.toggleGlobalPause()}
            />
          </div>
        </div>

        <Show when={needsInitialCredit()}>
          <Banner tone="info" role="status" class="host__readiness-banner">
            <div class="host__readiness-body">
              <p>{t("console.admin.models.initialCreditNeeded")}</p>
              <form
                class="host__readiness-form"
                onSubmit={(event) => void submitInlineInitialCredit(event)}
              >
                <Input
                  class="mono host__readiness-input"
                  type="text"
                  inputmode="decimal"
                  name="inline_default_initial_credit"
                  ariaLabel={t("console.admin.models.initialCreditPlaceholder")}
                  placeholder={t("console.admin.models.initialCreditPlaceholder")}
                  value={initialCreditDraft()}
                  disabled={props.busy}
                  onInput={(event) => setInitialCreditDraft(event.currentTarget.value)}
                />
                <Button variant="primary" size="sm" type="submit" disabled={props.busy}>
                  {t("console.admin.credits.saveInitial")}
                </Button>
              </form>
              <Show when={initialCreditError()}>
                {(message) => <p class="field__error">{message()}</p>}
              </Show>
            </div>
          </Banner>
        </Show>

        <Show when={props.billing.loadingModels() && props.billing.adminProviders().length === 0}>
          <LoadingState label={t("console.admin.loading")} />
        </Show>

        <Show when={showAddForm()}>
          <div class="host__card host__billing-form">
            <h3>{t("console.admin.models.addProvider")}</h3>
            <Checkbox
              name="deployment_publish_on_connect"
              checked={publishOnConnect()}
              disabled={props.busy}
              onChange={setPublishOnConnect}
            >
              <span>{t("console.admin.models.publishOnConnect")}</span>
            </Checkbox>
            <p class="host__muted">
              {t("console.admin.models.publishOnConnectHint", { scale: catalogScaleText() })}
            </p>
            <ProviderConnectForm
              vendors={catalogVendors()}
              vendorsLoading={props.billing.loadingModels() && catalogVendors().length === 0}
              busy={props.busy}
              failure={props.billing.providerConnectError()}
              onConnect={handleConnectCatalog}
              onProvider={handleConnectCustom}
              onPreviewProvider={handlePreviewProvider}
              onTestProvider={handleTestProvider}
              onCancel={
                props.billing.adminProviders().length > 0
                  ? () => setAddingProvider(false)
                  : undefined
              }
              showCancel={props.billing.adminProviders().length > 0}
              cancelInCustom={props.billing.adminProviders().length > 0}
              personal
              submitLabel={t("console.admin.models.providerConnect")}
            />
          </div>
        </Show>

        <Show
          when={props.billing.adminProviders().length > 0}
          fallback={
            <Show when={!props.billing.loadingModels()}>
              <EmptyState
                align="start"
                size="sm"
                title={t("console.admin.models.providersEmpty")}
              />
            </Show>
          }
        >
          <div class="host__provider-list">
            <For each={props.billing.adminProviders()}>
              {(provider) => (
                <AdminProviderCard
                  provider={provider}
                  models={modelsByProvider().get(provider.id) ?? []}
                  billing={props.billing}
                  busy={props.busy}
                  onConfigureModel={(model, protocol) => setConfiguring({ model, protocol })}
                />
              )}
            </For>
          </div>
        </Show>

        {/* Never offer saving the fallback scale before the server's effective rate loads. */}
        <Show when={props.billing.deploymentConfig()?.catalog_credits_per_usd}>
          {(scale) => (
            <AdminCatalogScaleCard
              scale={scale()}
              hasModels={props.billing.adminModels().length > 0}
              busy={props.busy}
              onSave={(value, resync) => props.billing.saveCatalogCreditScale(value, resync)}
            />
          )}
        </Show>

        <AdminWebSearchSection billing={props.billing} busy={props.busy} />
      </section>

      <Show when={configuring()} keyed>
        {(target) => (
          <AdminModelConfigDialog
            model={target.model}
            protocol={target.protocol}
            catalogCreditsPerUsd={catalogScale()}
            busy={props.busy}
            onSave={saveModelConfig}
            onClose={() => setConfiguring(null)}
          />
        )}
      </Show>
    </TabPanel>
  );
}
