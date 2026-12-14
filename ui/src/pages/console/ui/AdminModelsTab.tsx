//! Operator Deployment hosted Providers & Models management tab.

import { createSignal, For, Show } from "solid-js";
import type { ProviderProtocol } from "@/shared/api";
import { t } from "@/shared/i18n";
import { formatModelRate } from "@/shared/lib/usage";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import StatePill from "@/shared/ui/StatePill";
import VendorPicker from "@/shared/ui/VendorPicker";
import type { AdminBillingController } from "../model/adminBillingActions";
import type { AdminModelView, AdminPreviewModel, AdminUpdateModelInput } from "../model/hostTypes";
import AdminModelConfigDialog from "./AdminModelConfigDialog";

interface AdminModelsTabProps {
  billing: AdminBillingController;
  busy: boolean;
}

export default function AdminModelsTab(props: AdminModelsTabProps) {
  const [providerMode, setProviderMode] = createSignal<"catalog" | "custom">("catalog");
  const [vendor, setVendor] = createSignal("");
  const [providerName, setProviderName] = createSignal("");
  const [protocol, setProtocol] = createSignal<ProviderProtocol>("chat_completions");
  const [baseUrl, setBaseUrl] = createSignal("");
  const [apiKey, setApiKey] = createSignal("");
  const [customModels, setCustomModels] = createSignal("");
  const [discoveredModels, setDiscoveredModels] = createSignal<AdminPreviewModel[]>([]);
  const [selectedModels, setSelectedModels] = createSignal<string[]>([]);
  const [modelFilter, setModelFilter] = createSignal("");
  const [discoveryError, setDiscoveryError] = createSignal<string | null>(null);
  const [formError, setFormError] = createSignal<string | null>(null);

  const [configuringModel, setConfiguringModel] = createSignal<AdminModelView | null>(null);

  const paused = () => props.billing.deploymentConfig()?.managed_models_paused === true;

  function selectedVendor(): string {
    const chosen = vendor().trim();
    if (chosen !== "") return chosen;
    return props.billing.catalogVendors()[0]?.id ?? "";
  }

  let discoveryGeneration = 0;

  function resetDiscovery() {
    discoveryGeneration += 1;
    setDiscoveredModels([]);
    setSelectedModels([]);
    setModelFilter("");
    setDiscoveryError(null);
  }

  function filteredModels(): AdminPreviewModel[] {
    const query = modelFilter().trim().toLowerCase();
    if (query === "") return discoveredModels();
    return discoveredModels().filter(
      (model) =>
        model.name.toLowerCase().includes(query) ||
        (model.display_name ?? "").toLowerCase().includes(query),
    );
  }

  function toggleModelSelection(name: string) {
    setSelectedModels((current) =>
      current.includes(name) ? current.filter((entry) => entry !== name) : [...current, name],
    );
  }

  function selectFilteredModels() {
    setSelectedModels((current) => [
      ...new Set([...current, ...filteredModels().map((model) => model.name)]),
    ]);
  }

  async function fetchAvailableModels() {
    setFormError(null);
    setDiscoveryError(null);
    const url = baseUrl().trim();
    if (url === "") {
      setDiscoveryError(t("console.admin.models.discoverUrlRequired"));
      return;
    }
    const generation = discoveryGeneration;
    try {
      const models = await props.billing.previewProviderModels({
        base_url: url,
        protocol: protocol(),
        ...(apiKey().trim() === "" ? {} : { api_key: apiKey().trim() }),
      });
      if (generation !== discoveryGeneration) return;
      setDiscoveredModels(models);
      setSelectedModels([]);
      setModelFilter("");
      if (models.length === 0) setDiscoveryError(t("console.admin.models.discoverEmpty"));
    } catch (reason) {
      if (generation !== discoveryGeneration) return;
      resetDiscovery();
      setDiscoveryError(reason instanceof Error ? reason.message : t("console.error.generic"));
    }
  }

  function clearCustomForm() {
    setApiKey("");
    setProviderName("");
    setBaseUrl("");
    setCustomModels("");
    resetDiscovery();
  }

  async function submitProvider(event: SubmitEvent) {
    event.preventDefault();
    setFormError(null);
    const key = apiKey().trim();
    if (key === "") return;
    if (providerMode() === "catalog") {
      const chosenVendor = selectedVendor();
      if (chosenVendor === "") return;
      const ok = await props.billing.addProvider({
        vendor: chosenVendor,
        ...(providerName().trim() === "" ? {} : { name: providerName().trim() }),
        ...(baseUrl().trim() === "" ? {} : { base_url: baseUrl().trim() }),
        api_key: key,
      });
      if (ok) {
        setApiKey("");
        setProviderName("");
        setBaseUrl("");
      }
      return;
    }
    const url = baseUrl().trim();
    const modelNames = customModels()
      .split(",")
      .map((entry) => entry.trim())
      .filter((entry) => entry !== "");
    if (url === "") {
      setFormError(t("console.admin.models.providerUrlRequired"));
      return;
    }
    const selected = selectedModels();
    if (selected.length > 0) {
      const ok = await props.billing.addProvider({
        ...(providerName().trim() === "" ? {} : { name: providerName().trim() }),
        protocol: protocol(),
        base_url: url,
        api_key: key,
        discover: true,
        selected_models: selected,
      });
      if (ok) clearCustomForm();
      return;
    }
    if (modelNames.length === 0) {
      setFormError(t("console.admin.models.modelsRequired"));
      return;
    }
    const ok = await props.billing.addProvider({
      ...(providerName().trim() === "" ? {} : { name: providerName().trim() }),
      protocol: protocol(),
      base_url: url,
      api_key: key,
      discover: false,
      models: modelNames.map((name) => ({ name })),
    });
    if (ok) clearCustomForm();
  }

  function saveModelConfig(modelId: string, patch: AdminUpdateModelInput): Promise<boolean> {
    return props.billing.updateModel(modelId, patch);
  }

  return (
    <div
      id="host-admin-panel-models"
      role="tabpanel"
      aria-labelledby="host-admin-tab-models"
      tabindex={0}
    >
      <section class="host__section" aria-labelledby="host-admin-models-title">
        <div class="host__section-head">
          <div>
            <h2 id="host-admin-models-title">{t("console.admin.models.title")}</h2>
            <p class="host__muted">{t("console.admin.models.hint")}</p>
          </div>
          <div class="host__billing-status">
            <StatePill
              class="host__status"
              state={paused() ? "attention" : "connected"}
              label={t(paused() ? "console.admin.models.paused" : "console.admin.models.active")}
            />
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

        <Show when={props.billing.loadingModels() && props.billing.adminProviders().length === 0}>
          <p class="host__muted" role="status">
            {t("common.loading")}
          </p>
        </Show>

        <div class="host__card">
          <h3>{t("console.admin.models.addProvider")}</h3>
          <SegmentedControl<"catalog" | "custom">
            label={t("console.admin.models.addProvider")}
            value={providerMode()}
            items={[
              { value: "catalog", label: t("console.admin.models.providerMode.catalog") },
              { value: "custom", label: t("console.admin.models.providerMode.custom") },
            ]}
            onChange={(next) => {
              setProviderMode(next);
              setApiKey("");
              setFormError(null);
              resetDiscovery();
            }}
          />

          <form class="host__billing-form" onSubmit={(event) => void submitProvider(event)}>
            <Show
              when={providerMode() === "catalog"}
              fallback={
                <>
                  <div class="host__billing-grid">
                    <label class="field">
                      <span class="field__label">{t("console.admin.models.providerName")}</span>
                      <input
                        class="input"
                        type="text"
                        name="deployment_provider_name"
                        value={providerName()}
                        disabled={props.busy}
                        onInput={(event) => setProviderName(event.currentTarget.value)}
                      />
                    </label>
                    <label class="field">
                      <span class="field__label">{t("console.admin.models.providerProtocol")}</span>
                      <select
                        class="input"
                        name="deployment_provider_protocol"
                        value={protocol()}
                        disabled={props.busy}
                        onChange={(event) => {
                          setProtocol(event.currentTarget.value as ProviderProtocol);
                          resetDiscovery();
                        }}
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
                    <label class="field">
                      <span class="field__label">{t("console.admin.models.providerUrl")}</span>
                      <input
                        class="input"
                        type="url"
                        name="deployment_provider_url"
                        required
                        value={baseUrl()}
                        disabled={props.busy}
                        onInput={(event) => {
                          setBaseUrl(event.currentTarget.value);
                          resetDiscovery();
                        }}
                      />
                    </label>
                    <label class="field">
                      <span class="field__label">{t("console.admin.models.providerKey")}</span>
                      <input
                        class="input"
                        type="password"
                        name="deployment_provider_key"
                        required
                        autocomplete="off"
                        value={apiKey()}
                        disabled={props.busy}
                        onInput={(event) => {
                          setApiKey(event.currentTarget.value);
                          resetDiscovery();
                        }}
                      />
                    </label>
                  </div>

                  <div class="host__billing-actions">
                    <button
                      class="btn btn--quiet"
                      type="button"
                      disabled={props.busy || props.billing.previewingProvider()}
                      onClick={() => void fetchAvailableModels()}
                    >
                      {t(
                        props.billing.previewingProvider()
                          ? "common.loading"
                          : "console.admin.models.discover",
                      )}
                    </button>
                  </div>

                  <Show when={discoveryError()}>
                    {(message) => (
                      <p class="field__error" role="alert">
                        {message()}
                      </p>
                    )}
                  </Show>

                  <Show when={discoveredModels().length > 0}>
                    <fieldset class="host__billing-discovery">
                      <legend>{t("console.admin.models.discovered")}</legend>
                      <div class="host__billing-discovery-tools">
                        <input
                          class="input"
                          type="search"
                          aria-label={t("console.admin.models.searchModels")}
                          placeholder={t("console.admin.models.searchModels")}
                          value={modelFilter()}
                          disabled={props.busy}
                          onInput={(event) => setModelFilter(event.currentTarget.value)}
                        />
                        <button
                          class="btn btn--quiet"
                          type="button"
                          disabled={props.busy}
                          onClick={selectFilteredModels}
                        >
                          {t("console.admin.models.selectAll")}
                        </button>
                        <button
                          class="btn btn--quiet"
                          type="button"
                          disabled={props.busy}
                          onClick={() => setSelectedModels([])}
                        >
                          {t("console.admin.models.clearSelection")}
                        </button>
                        <span class="host__muted">
                          {t("console.admin.models.selectedCount", {
                            selected: selectedModels().length,
                            total: discoveredModels().length,
                          })}
                        </span>
                      </div>
                      <Show when={filteredModels().length > 0}>
                        <ul class="host__billing-model-options">
                          <For each={filteredModels()}>
                            {(model) => (
                              <li>
                                <label class="check host__billing-model-option">
                                  <input
                                    type="checkbox"
                                    aria-label={model.name}
                                    checked={selectedModels().includes(model.name)}
                                    disabled={props.busy}
                                    onChange={() => toggleModelSelection(model.name)}
                                  />
                                  <span>{model.display_name ?? model.name}</span>
                                  <Show
                                    when={
                                      model.display_name !== null &&
                                      model.display_name !== model.name
                                    }
                                  >
                                    <code class="host__id">{model.name}</code>
                                  </Show>
                                </label>
                              </li>
                            )}
                          </For>
                        </ul>
                      </Show>
                      <Show when={filteredModels().length === 0}>
                        <p class="host__muted">{t("console.admin.models.noMatch")}</p>
                      </Show>
                    </fieldset>
                  </Show>

                  <details class="host__billing-manual">
                    <summary>{t("console.admin.models.manualModels")}</summary>
                    <label class="field">
                      <span class="field__label">{t("console.admin.models.providerModels")}</span>
                      <input
                        class="input mono"
                        type="text"
                        name="deployment_provider_models"
                        placeholder="gpt-4o-mini, claude-sonnet-4-5"
                        value={customModels()}
                        disabled={props.busy}
                        onInput={(event) => setCustomModels(event.currentTarget.value)}
                      />
                    </label>
                  </details>
                </>
              }
            >
              <div class="host__billing-grid">
                <div class="field">
                  <span class="field__label">{t("console.admin.models.providerVendor")}</span>
                  <Show
                    when={props.billing.catalogVendors().length > 0}
                    fallback={
                      <input
                        class="input"
                        type="text"
                        name="deployment_provider_vendor"
                        required
                        placeholder="openai"
                        value={vendor()}
                        disabled={props.busy}
                        onInput={(event) => setVendor(event.currentTarget.value)}
                      />
                    }
                  >
                    <VendorPicker
                      name="deployment_provider_vendor"
                      ariaLabel={t("console.admin.models.providerVendor")}
                      searchPlaceholder={t("settings.models.quick.search")}
                      value={selectedVendor()}
                      disabled={props.busy}
                      options={props.billing.catalogVendors().map((entry) => ({
                        value: entry.id,
                        label: entry.name,
                        meta: `${entry.priced_model_count}/${entry.model_count}`,
                      }))}
                      onChange={setVendor}
                    />
                  </Show>
                </div>
                <label class="field">
                  <span class="field__label">{t("console.admin.models.providerKey")}</span>
                  <input
                    class="input"
                    type="password"
                    name="deployment_provider_key"
                    required
                    autocomplete="off"
                    value={apiKey()}
                    disabled={props.busy}
                    onInput={(event) => {
                      setApiKey(event.currentTarget.value);
                      resetDiscovery();
                    }}
                  />
                </label>
                <label class="field">
                  <span class="field__label">{t("console.admin.models.providerName")}</span>
                  <input
                    class="input"
                    type="text"
                    name="deployment_provider_name"
                    value={providerName()}
                    disabled={props.busy}
                    onInput={(event) => setProviderName(event.currentTarget.value)}
                  />
                </label>
                <label class="field">
                  <span class="field__label">{t("console.admin.models.providerUrl")}</span>
                  <input
                    class="input"
                    type="url"
                    name="deployment_provider_url"
                    value={baseUrl()}
                    disabled={props.busy}
                    onInput={(event) => setBaseUrl(event.currentTarget.value)}
                  />
                </label>
              </div>
            </Show>

            <Show when={formError()}>
              {(message) => (
                <p class="field__error" role="alert">
                  {message()}
                </p>
              )}
            </Show>
            <div class="host__billing-actions">
              <button
                class="btn btn--primary"
                type="submit"
                disabled={props.busy || props.billing.previewingProvider()}
              >
                {t("console.admin.models.providerConnect")}
              </button>
            </div>
          </form>
        </div>

        <Show
          when={props.billing.adminProviders().length > 0}
          fallback={
            <Show when={!props.billing.loadingModels()}>
              <p class="host__muted">{t("console.admin.models.providersEmpty")}</p>
            </Show>
          }
        >
          <ul class="host__spaces">
            <For each={props.billing.adminProviders()}>
              {(provider) => (
                <li class="host__space">
                  <div class="host__space-main">
                    <strong>{provider.name}</strong>
                    <span class="host__address">
                      {provider.protocol} · {provider.base_url}
                    </span>
                    <span class="host__muted">
                      {provider.published_count}/{provider.model_count}{" "}
                      {t("console.admin.models.published")}
                    </span>
                  </div>
                  <div class="host__space-actions">
                    <InlineConfirm
                      armed={props.billing.armedRemoveProvider() === provider.id}
                      label={t("console.admin.models.removeProvider")}
                      confirmLabel={t("console.admin.models.removeProvider_armed")}
                      hint={t("console.admin.models.removeProvider_hint", { name: provider.name })}
                      tone="danger"
                      disabled={props.busy}
                      onArm={() => void props.billing.removeProvider(provider)}
                      onCancel={() => props.billing.setArmedRemoveProvider(null)}
                      onConfirm={() => props.billing.removeProvider(provider)}
                    />
                  </div>
                </li>
              )}
            </For>
          </ul>
        </Show>

        <Show
          when={props.billing.adminModels().length > 0}
          fallback={
            <Show when={!props.billing.loadingModels()}>
              <p class="host__muted">{t("console.admin.models.modelsEmpty")}</p>
            </Show>
          }
        >
          <div class="host__table-wrap">
            <table class="host__table">
              <thead>
                <tr>
                  <th scope="col">{t("console.admin.tabs.models")}</th>
                  <th scope="col">{t("settings.models.pricing.title")}</th>
                  <th scope="col">{t("console.admin.credits.col.status")}</th>
                  <th scope="col">{t("console.admin.credits.col.actions")}</th>
                </tr>
              </thead>
              <tbody>
                <For each={props.billing.adminModels()}>
                  {(model) => {
                    const rate = () => formatModelRate(model.pricing);
                    return (
                      <tr>
                        <td data-label={t("console.admin.tabs.models")}>
                          <div class="host__billing-model">
                            <strong>{model.display_name ?? model.name}</strong>
                            <code class="host__id">{model.name}</code>
                            <span class="host__muted">{model.provider_name}</span>
                          </div>
                        </td>
                        <td data-label={t("settings.models.pricing.title")}>
                          <div class="host__billing-price-view">
                            <span class="host__num">
                              {rate() ?? t("settings.models.pricing.unpriced")}
                            </span>
                            <button
                              class="btn btn--quiet"
                              type="button"
                              disabled={props.busy}
                              onClick={() => setConfiguringModel(model)}
                            >
                              {t("settings.models.edit")}
                            </button>
                          </div>
                        </td>
                        <td data-label={t("console.admin.credits.col.status")}>
                          <div class="host__billing-badges">
                            <span class="host__badge badge">
                              {t(
                                model.published
                                  ? "console.admin.models.published"
                                  : "console.admin.models.draft",
                              )}
                            </span>
                            <Show when={model.is_default}>
                              <span class="host__badge badge">
                                {t("console.admin.models.default")}
                              </span>
                            </Show>
                          </div>
                        </td>
                        <td data-label={t("console.admin.credits.col.actions")}>
                          <div class="host__billing-row-actions">
                            <button
                              class="btn btn--quiet"
                              type="button"
                              disabled={props.busy || (!model.published && model.pricing === null)}
                              title={
                                !model.published && model.pricing === null
                                  ? t("console.admin.models.priceHint")
                                  : undefined
                              }
                              onClick={() =>
                                void props.billing.updateModel(model.id, {
                                  published: !model.published,
                                })
                              }
                            >
                              {t(
                                model.published
                                  ? "console.admin.models.unpublish"
                                  : "console.admin.models.publish",
                              )}
                            </button>
                            <Show when={model.published && !model.is_default && model.tools}>
                              <button
                                class="btn btn--quiet"
                                type="button"
                                disabled={props.busy}
                                onClick={() =>
                                  void props.billing.updateModel(model.id, { is_default: true })
                                }
                              >
                                {t("console.admin.models.setDefault")}
                              </button>
                            </Show>
                          </div>
                        </td>
                      </tr>
                    );
                  }}
                </For>
              </tbody>
            </table>
          </div>
        </Show>
      </section>

      <Show when={configuringModel()} keyed>
        {(model) => (
          <AdminModelConfigDialog
            model={model}
            busy={props.busy}
            onSave={saveModelConfig}
            onClose={() => setConfiguringModel(null)}
          />
        )}
      </Show>
    </div>
  );
}
