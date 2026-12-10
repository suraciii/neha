//! Operator Deployment hosted Providers & Models management tab.

import { createSignal, For, Show } from "solid-js";
import type { ModelPricing, ProviderProtocol } from "@/shared/api";
import { t } from "@/shared/i18n";
import { formatModelRate, microUsdToInput, parseUsdInputToMicroUsd } from "@/shared/lib/usage";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import type { AdminBillingController } from "../model/adminBillingActions";
import type { AdminModelView, AdminPreviewModel } from "../model/hostTypes";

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

  const [editingModelId, setEditingModelId] = createSignal<string | null>(null);
  const [priceInput, setPriceInput] = createSignal("");
  const [priceOutput, setPriceOutput] = createSignal("");
  const [priceCacheRead, setPriceCacheRead] = createSignal("");
  const [priceCacheWrite, setPriceCacheWrite] = createSignal("");
  const [priceError, setPriceError] = createSignal<string | null>(null);

  const paused = () => props.billing.deploymentConfig()?.managed_models_paused === true;

  function selectedVendor(): string {
    const chosen = vendor().trim();
    if (chosen !== "") return chosen;
    return props.billing.catalogVendors()[0]?.id ?? "";
  }

  function resetDiscovery() {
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
      setDiscoveryError(t("host.admin.models.discoverUrlRequired"));
      return;
    }
    try {
      const models = await props.billing.previewProviderModels({
        base_url: url,
        protocol: protocol(),
        ...(apiKey().trim() === "" ? {} : { api_key: apiKey().trim() }),
      });
      setDiscoveredModels(models);
      setSelectedModels([]);
      setModelFilter("");
      if (models.length === 0) setDiscoveryError(t("host.admin.models.discoverEmpty"));
    } catch (reason) {
      resetDiscovery();
      setDiscoveryError(reason instanceof Error ? reason.message : t("host.error.generic"));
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
      setFormError(t("host.admin.models.providerUrlRequired"));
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
      setFormError(t("host.admin.models.modelsRequired"));
      return;
    }
    const ok = await props.billing.addProvider({
      ...(providerName().trim() === "" ? {} : { name: providerName().trim() }),
      protocol: protocol(),
      base_url: url,
      api_key: key,
      models: modelNames.map((name) => ({ name })),
    });
    if (ok) clearCustomForm();
  }

  function startPricingEdit(model: AdminModelView) {
    setEditingModelId(model.id);
    setPriceError(null);
    setPriceInput(model.pricing ? microUsdToInput(model.pricing.input) : "");
    setPriceOutput(model.pricing ? microUsdToInput(model.pricing.output) : "");
    setPriceCacheRead(
      model.pricing?.cache_read !== undefined ? microUsdToInput(model.pricing.cache_read) : "",
    );
    setPriceCacheWrite(
      model.pricing?.cache_write !== undefined ? microUsdToInput(model.pricing.cache_write) : "",
    );
  }

  function setFreePrice() {
    setPriceInput("0");
    setPriceOutput("0");
    setPriceCacheRead("");
    setPriceCacheWrite("");
    setPriceError(null);
  }

  async function savePricing(modelId: string) {
    setPriceError(null);
    const input = parseUsdInputToMicroUsd(priceInput());
    const output = parseUsdInputToMicroUsd(priceOutput());
    const cacheReadRaw = priceCacheRead().trim();
    const cacheWriteRaw = priceCacheWrite().trim();
    const cacheRead = cacheReadRaw === "" ? undefined : parseUsdInputToMicroUsd(cacheReadRaw);
    const cacheWrite = cacheWriteRaw === "" ? undefined : parseUsdInputToMicroUsd(cacheWriteRaw);
    if (
      input === null ||
      output === null ||
      (cacheReadRaw !== "" && cacheRead === null) ||
      (cacheWriteRaw !== "" && cacheWrite === null)
    ) {
      setPriceError(t("settings.models.pricing.invalid"));
      return;
    }
    const pricing: ModelPricing = {
      input,
      output,
      ...(cacheRead !== undefined && cacheRead !== null ? { cache_read: cacheRead } : {}),
      ...(cacheWrite !== undefined && cacheWrite !== null ? { cache_write: cacheWrite } : {}),
    };
    const ok = await props.billing.updateModel(modelId, { pricing });
    if (ok) setEditingModelId(null);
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
            <h2 id="host-admin-models-title">{t("host.admin.models.title")}</h2>
            <p class="host__muted">{t("host.admin.models.hint")}</p>
          </div>
          <div class="host__billing-status">
            <span
              class={`host__status ${paused() ? "host__status--disabled" : "host__status--active"}`}
            >
              {t(paused() ? "host.admin.models.paused" : "host.admin.models.active")}
            </span>
            <InlineConfirm
              armed={props.billing.armedGlobalPause()}
              label={t(paused() ? "host.admin.models.resume" : "host.admin.models.pause")}
              confirmLabel={t(
                paused() ? "host.admin.models.resume_armed" : "host.admin.models.pause_armed",
              )}
              hint={t(paused() ? "host.admin.models.resume_hint" : "host.admin.models.pause_hint")}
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
          <h3>{t("host.admin.models.addProvider")}</h3>
          <fieldset class="host__join-switch" aria-label={t("host.admin.models.addProvider")}>
            <button
              class="btn btn--quiet"
              type="button"
              aria-pressed={providerMode() === "catalog" ? "true" : "false"}
              onClick={() => {
                setProviderMode("catalog");
                setApiKey("");
                setFormError(null);
                resetDiscovery();
              }}
            >
              {t("host.admin.models.providerMode.catalog")}
            </button>
            <button
              class="btn btn--quiet"
              type="button"
              aria-pressed={providerMode() === "custom" ? "true" : "false"}
              onClick={() => {
                setProviderMode("custom");
                setApiKey("");
                setFormError(null);
                resetDiscovery();
              }}
            >
              {t("host.admin.models.providerMode.custom")}
            </button>
          </fieldset>

          <form class="host__billing-form" onSubmit={(event) => void submitProvider(event)}>
            <Show
              when={providerMode() === "catalog"}
              fallback={
                <>
                  <div class="host__billing-grid">
                    <label class="field">
                      <span class="field__label">{t("host.admin.models.providerName")}</span>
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
                      <span class="field__label">{t("host.admin.models.providerProtocol")}</span>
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
                        <option value="chat_completions">OpenAI Chat Completions</option>
                        <option value="openai_responses">OpenAI Responses</option>
                        <option value="anthropic_messages">Anthropic Messages</option>
                      </select>
                    </label>
                    <label class="field">
                      <span class="field__label">{t("host.admin.models.providerUrl")}</span>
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
                      <span class="field__label">{t("host.admin.models.providerKey")}</span>
                      <input
                        class="input"
                        type="password"
                        name="deployment_provider_key"
                        required
                        autocomplete="off"
                        value={apiKey()}
                        disabled={props.busy}
                        onInput={(event) => setApiKey(event.currentTarget.value)}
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
                          : "host.admin.models.discover",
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
                      <legend>{t("host.admin.models.discovered")}</legend>
                      <div class="host__billing-discovery-tools">
                        <input
                          class="input"
                          type="search"
                          aria-label={t("host.admin.models.searchModels")}
                          placeholder={t("host.admin.models.searchModels")}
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
                          {t("host.admin.models.selectAll")}
                        </button>
                        <button
                          class="btn btn--quiet"
                          type="button"
                          disabled={props.busy}
                          onClick={() => setSelectedModels([])}
                        >
                          {t("host.admin.models.clearSelection")}
                        </button>
                        <span class="host__muted">
                          {t("host.admin.models.selectedCount", {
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
                                <label class="host__billing-model-option">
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
                        <p class="host__muted">{t("host.admin.models.noMatch")}</p>
                      </Show>
                    </fieldset>
                  </Show>

                  <details class="host__billing-manual">
                    <summary>{t("host.admin.models.manualModels")}</summary>
                    <label class="field">
                      <span class="field__label">{t("host.admin.models.providerModels")}</span>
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
                <label class="field">
                  <span class="field__label">{t("host.admin.models.providerVendor")}</span>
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
                    <select
                      class="input"
                      name="deployment_provider_vendor"
                      value={selectedVendor()}
                      disabled={props.busy}
                      onChange={(event) => setVendor(event.currentTarget.value)}
                    >
                      <For each={props.billing.catalogVendors()}>
                        {(entry) => (
                          <option value={entry.id}>
                            {entry.name} ({entry.priced_model_count}/{entry.model_count})
                          </option>
                        )}
                      </For>
                    </select>
                  </Show>
                </label>
                <label class="field">
                  <span class="field__label">{t("host.admin.models.providerKey")}</span>
                  <input
                    class="input"
                    type="password"
                    name="deployment_provider_key"
                    required
                    autocomplete="off"
                    value={apiKey()}
                    disabled={props.busy}
                    onInput={(event) => setApiKey(event.currentTarget.value)}
                  />
                </label>
                <label class="field">
                  <span class="field__label">{t("host.admin.models.providerName")}</span>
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
                  <span class="field__label">{t("host.admin.models.providerUrl")}</span>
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
                {t("host.admin.models.providerConnect")}
              </button>
            </div>
          </form>
        </div>

        <Show
          when={props.billing.adminProviders().length > 0}
          fallback={
            <Show when={!props.billing.loadingModels()}>
              <p class="host__muted">{t("host.admin.models.providersEmpty")}</p>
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
                      {t("host.admin.models.published")}
                    </span>
                  </div>
                  <div class="host__space-actions">
                    <InlineConfirm
                      armed={props.billing.armedRemoveProvider() === provider.id}
                      label={t("host.admin.models.removeProvider")}
                      confirmLabel={t("host.admin.models.removeProvider_armed")}
                      hint={t("host.admin.models.removeProvider_hint", { name: provider.name })}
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
              <p class="host__muted">{t("host.admin.models.modelsEmpty")}</p>
            </Show>
          }
        >
          <div class="host__table-wrap">
            <table class="host__table">
              <thead>
                <tr>
                  <th scope="col">{t("host.admin.tabs.models")}</th>
                  <th scope="col">{t("settings.models.pricing.title")}</th>
                  <th scope="col">{t("host.admin.credits.col.status")}</th>
                  <th scope="col">{t("host.admin.credits.col.actions")}</th>
                </tr>
              </thead>
              <tbody>
                <For each={props.billing.adminModels()}>
                  {(model) => {
                    const rate = () => formatModelRate(model.pricing);
                    const editing = () => editingModelId() === model.id;
                    return (
                      <tr>
                        <td data-label={t("host.admin.tabs.models")}>
                          <div class="host__billing-model">
                            <strong>{model.display_name ?? model.name}</strong>
                            <code class="host__id">{model.name}</code>
                            <span class="host__muted">{model.provider_name}</span>
                          </div>
                        </td>
                        <td data-label={t("settings.models.pricing.title")}>
                          <Show
                            when={editing()}
                            fallback={
                              <div class="host__billing-price-view">
                                <span class="mono">
                                  {rate() ?? t("settings.models.pricing.unpriced")}
                                </span>
                                <button
                                  class="btn btn--quiet"
                                  type="button"
                                  disabled={props.busy}
                                  onClick={() => startPricingEdit(model)}
                                >
                                  {t("settings.models.edit")}
                                </button>
                              </div>
                            }
                          >
                            <div class="host__billing-price-form">
                              <div class="host__billing-price-inputs">
                                <label class="field">
                                  <span class="field__label">
                                    {t("settings.models.pricing.input")}
                                  </span>
                                  <input
                                    class="input mono"
                                    type="text"
                                    inputmode="decimal"
                                    value={priceInput()}
                                    onInput={(event) => setPriceInput(event.currentTarget.value)}
                                  />
                                </label>
                                <label class="field">
                                  <span class="field__label">
                                    {t("settings.models.pricing.output")}
                                  </span>
                                  <input
                                    class="input mono"
                                    type="text"
                                    inputmode="decimal"
                                    value={priceOutput()}
                                    onInput={(event) => setPriceOutput(event.currentTarget.value)}
                                  />
                                </label>
                                <label class="field">
                                  <span class="field__label">
                                    {t("settings.models.pricing.cacheRead")}
                                  </span>
                                  <input
                                    class="input mono"
                                    type="text"
                                    inputmode="decimal"
                                    value={priceCacheRead()}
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
                                    type="text"
                                    inputmode="decimal"
                                    value={priceCacheWrite()}
                                    onInput={(event) =>
                                      setPriceCacheWrite(event.currentTarget.value)
                                    }
                                  />
                                </label>
                              </div>
                              <Show when={priceError()}>
                                {(message) => (
                                  <p class="field__error" role="alert">
                                    {message()}
                                  </p>
                                )}
                              </Show>
                              <div class="host__billing-actions">
                                <button class="btn btn--quiet" type="button" onClick={setFreePrice}>
                                  {t("settings.models.pricing.free")}
                                </button>
                                <button
                                  class="btn btn--quiet"
                                  type="button"
                                  onClick={() => setEditingModelId(null)}
                                >
                                  {t("common.cancel")}
                                </button>
                                <button
                                  class="btn btn--primary"
                                  type="button"
                                  disabled={props.busy}
                                  onClick={() => void savePricing(model.id)}
                                >
                                  {t("common.save")}
                                </button>
                              </div>
                            </div>
                          </Show>
                        </td>
                        <td data-label={t("host.admin.credits.col.status")}>
                          <div class="host__billing-badges">
                            <span class="host__badge badge">
                              {t(
                                model.published
                                  ? "host.admin.models.published"
                                  : "host.admin.models.draft",
                              )}
                            </span>
                            <Show when={model.is_default}>
                              <span class="host__badge badge">
                                {t("host.admin.models.default")}
                              </span>
                            </Show>
                          </div>
                        </td>
                        <td data-label={t("host.admin.credits.col.actions")}>
                          <div class="host__billing-row-actions">
                            <button
                              class="btn btn--quiet"
                              type="button"
                              disabled={props.busy || (!model.published && model.pricing === null)}
                              title={
                                !model.published && model.pricing === null
                                  ? t("host.admin.models.priceHint")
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
                                  ? "host.admin.models.unpublish"
                                  : "host.admin.models.publish",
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
                                {t("host.admin.models.setDefault")}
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
    </div>
  );
}
