//! Operator Deployment hosted Models and Account Credits state & HTTP actions.

import { createSignal } from "solid-js";
import type {
  ProviderTestResult,
  StoredWebSearchConfig,
  UsagePeriod,
  WebSearchConfigView,
  WebSearchTestResult,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import { pricingIsFree, type UsageKind } from "@/shared/lib/usage";
import { call, HostError } from "./hostApi";
import type {
  AccountBillingOverview,
  AdminAccountCreditDetail,
  AdminAccountCreditRow,
  AdminAddModelInput,
  AdminAddProviderInput,
  AdminCatalogResponse,
  AdminCatalogVendor,
  AdminCreditsOverview,
  AdminModelsResponse,
  AdminModelUpdatedResponse,
  AdminModelView,
  AdminPreviewModel,
  AdminPreviewModelsResponse,
  AdminPreviewProviderInput,
  AdminProviderCreatedResponse,
  AdminProviderRefreshedResponse,
  AdminProvidersResponse,
  AdminProviderTestResponse,
  AdminProviderUpdatedResponse,
  AdminProviderView,
  AdminTestProviderDraftInput,
  AdminUpdateModelInput,
  AdminUpdateProviderInput,
  AdminUsageSummary,
  AdminWebSearchKeyInput,
  AdminWebSearchUpdateInput,
  BillingConfigResponse,
  HostDeploymentConfig,
} from "./hostTypes";

/**
 * Converts a Deployment Provider probe response into the shared ProviderTestResult
 * shape. Unknown statuses (such as `credential_echo`) pass through verbatim so
 * `providerTestMessage` displays the server's security warning instead of hiding
 * it behind `"unreachable"`.
 */
export function toDeploymentProviderTestResult(
  response: AdminProviderTestResponse,
): ProviderTestResult {
  const status = (
    response.status && response.status.trim() !== ""
      ? response.status
      : response.ok
        ? "ok"
        : "unreachable"
  ) as ProviderTestResult["status"];
  return {
    ok: response.ok,
    status,
    http_status: response.http_status,
    model_count: response.ok || response.status === "missing_v1" ? response.model_count : undefined,
    models: response.models,
    model_found: response.model_found,
    suggested_base_url: response.suggested_base_url,
    latency_ms: response.latency_ms ?? 0,
    message: response.error ?? undefined,
  };
}

/** Published, priced Deployment Models belonging to enabled Providers. */
export function activePublishedModels(
  models: readonly AdminModelView[],
  providers: readonly AdminProviderView[],
): AdminModelView[] {
  const enabledProviders = new Set(
    providers.filter((provider) => provider.enabled).map((provider) => provider.id),
  );
  return models.filter(
    (model) => model.published && model.pricing !== null && enabledProviders.has(model.provider_id),
  );
}

/**
 * Mirrors Control Plane `build_delegated_catalog`: whether a 0-credit Account
 * can chat immediately without an initial credit grant.
 */
export function hasEffectiveFreeDefaultModel(
  models: readonly AdminModelView[],
  providers: readonly AdminProviderView[],
): boolean {
  return activePublishedModels(models, providers).some(
    (model) => model.tools && model.pricing !== null && pricingIsFree(model.pricing),
  );
}

export interface AdminBillingDeps {
  busy: () => boolean;
  withBusy: <T>(action: () => Promise<T>) => Promise<T | undefined>;
  setNotice: (message: string | null) => void;
  setError: (message: string | null) => void;
  onAdminForbidden?: () => void;
}

// The Host route names its periods in the wire's short form.
const USAGE_PERIOD_QUERY: Record<UsagePeriod, string> = {
  today: "today",
  days7: "7d",
  month: "month",
  days30: "30d",
  all: "all",
};

export function createAdminBillingActions(deps: AdminBillingDeps) {
  const [deploymentConfig, setDeploymentConfig] = createSignal<HostDeploymentConfig | null>(null);
  const [catalogVendors, setCatalogVendors] = createSignal<AdminCatalogVendor[]>([]);
  const [adminProviders, setAdminProviders] = createSignal<AdminProviderView[]>([]);
  const [adminModels, setAdminModels] = createSignal<AdminModelView[]>([]);
  const [creditsOverview, setCreditsOverview] = createSignal<AdminCreditsOverview | null>(null);
  const [creditDetails, setCreditDetails] = createSignal<Record<string, AdminAccountCreditDetail>>(
    {},
  );
  const [expandedCreditAccount, setExpandedCreditAccount] = createSignal<string | null>(null);
  const [accountBilling, setAccountBilling] = createSignal<AccountBillingOverview | null>(null);
  const [loadingAccountBilling, setLoadingAccountBilling] = createSignal(false);
  const [accountBillingPeriod, setAccountBillingPeriod] = createSignal<UsagePeriod>("days30");
  const [loadingModels, setLoadingModels] = createSignal(false);
  const [modelsLoaded, setModelsLoaded] = createSignal(false);
  const [previewingProvider, setPreviewingProvider] = createSignal(false);
  const [providerConnectError, setProviderConnectError] = createSignal<string | null>(null);
  const [loadingCredits, setLoadingCredits] = createSignal(false);
  const [adminUsage, setAdminUsage] = createSignal<AdminUsageSummary | null>(null);
  const [loadingUsage, setLoadingUsage] = createSignal(false);
  const [webSearch, setWebSearch] = createSignal<WebSearchConfigView | null>(null);
  const [loadingWebSearch, setLoadingWebSearch] = createSignal(false);
  const [usagePeriod, setUsagePeriod] = createSignal<UsagePeriod>("month");
  const [usageKind, setUsageKind] = createSignal<UsageKind>("all");
  // A sign-out may land while a usage read is still in flight. Only the latest
  // request may publish, so the next Operator never inherits that response.
  let usageGeneration = 0;
  let modelsGeneration = 0;
  let billingConfigGeneration = 0;
  let creditsGeneration = 0;
  let creditDetailGeneration = 0;
  let accountBillingGeneration = 0;
  let webSearchGeneration = 0;
  const [armedGlobalPause, setArmedGlobalPause] = createSignal(false);
  const [armedComputePause, setArmedComputePause] = createSignal(false);
  const [armedRemoveProvider, setArmedRemoveProvider] = createSignal<string | null>(null);
  const [armedSuspendCredit, setArmedSuspendCredit] = createSignal<string | null>(null);

  function reportAdminError(reason: unknown) {
    deps.setError(messageFor(reason));
    if (reason instanceof HostError && reason.status === 403) {
      deps.onAdminForbidden?.();
    }
  }

  async function loadAdminModels() {
    const generation = ++modelsGeneration;
    setLoadingModels(true);
    try {
      const [providersAnswer, modelsAnswer, catalogAnswer] = await Promise.all([
        call<AdminProvidersResponse>("GET", "/api/host/admin/providers"),
        call<AdminModelsResponse>("GET", "/api/host/admin/models"),
        call<AdminCatalogResponse>("GET", "/api/host/admin/catalog").catch(() => ({
          vendors: [] as AdminCatalogVendor[],
        })),
      ]);
      if (generation !== modelsGeneration) return;
      setDeploymentConfig(modelsAnswer.config ?? providersAnswer.config);
      setAdminProviders(providersAnswer.providers);
      setAdminModels(modelsAnswer.models);
      setCatalogVendors(catalogAnswer.vendors);
      setModelsLoaded(true);
    } catch (reason) {
      if (generation === modelsGeneration) reportAdminError(reason);
    } finally {
      if (generation === modelsGeneration) setLoadingModels(false);
    }
  }

  /** Quietly probes Deployment Providers, Models & config for the Invitations readiness hint. */
  async function peekAdminModels() {
    if (modelsLoaded() || loadingModels()) return;
    const generation = ++modelsGeneration;
    try {
      const [providersAnswer, modelsAnswer] = await Promise.all([
        call<AdminProvidersResponse>("GET", "/api/host/admin/providers"),
        call<AdminModelsResponse>("GET", "/api/host/admin/models"),
      ]);
      if (generation !== modelsGeneration) return;
      setDeploymentConfig(modelsAnswer.config ?? providersAnswer.config);
      setAdminProviders(providersAnswer.providers);
      setAdminModels(modelsAnswer.models);
      setModelsLoaded(true);
    } catch {
      // Readiness probe is advisory only; never surface a banner on Invitations.
    }
  }

  async function loadBillingConfig() {
    const generation = ++billingConfigGeneration;
    try {
      const answer = await call<BillingConfigResponse>("GET", "/api/host/admin/billing/config");
      if (generation === billingConfigGeneration) setDeploymentConfig(answer.config);
    } catch (reason) {
      if (generation === billingConfigGeneration) reportAdminError(reason);
    }
  }

  async function loadAdminCredits() {
    const generation = ++creditsGeneration;
    setLoadingCredits(true);
    try {
      const overview = await call<AdminCreditsOverview>("GET", "/api/host/admin/credits");
      if (generation !== creditsGeneration) return;
      setCreditsOverview(overview);
      setDeploymentConfig(overview.config);
    } catch (reason) {
      if (generation === creditsGeneration) reportAdminError(reason);
    } finally {
      if (generation === creditsGeneration) setLoadingCredits(false);
    }
  }

  async function loadAccountBilling(period: UsagePeriod = accountBillingPeriod()): Promise<void> {
    setAccountBillingPeriod(period);
    setLoadingAccountBilling(true);
    const generation = ++accountBillingGeneration;
    try {
      const overview = await call<AccountBillingOverview>(
        "GET",
        `/api/host/billing?period=${USAGE_PERIOD_QUERY[period]}`,
      );
      if (generation === accountBillingGeneration) setAccountBilling(overview);
    } catch (reason) {
      if (generation === accountBillingGeneration) deps.setError(messageFor(reason));
    } finally {
      if (generation === accountBillingGeneration) setLoadingAccountBilling(false);
    }
  }

  async function loadCreditDetail(accountId: string) {
    const generation = ++creditDetailGeneration;
    try {
      const detail = await call<AdminAccountCreditDetail>(
        "GET",
        `/api/host/admin/credits/${encodeURIComponent(accountId)}`,
      );
      if (generation !== creditDetailGeneration) return;
      setCreditDetails((current) => ({ ...current, [accountId]: detail }));
    } catch (reason) {
      if (generation === creditDetailGeneration) reportAdminError(reason);
    }
  }

  // Reads the Deployment's hosted search configuration. A Space without its
  // own setting uses this backend, so the Models tab shows it beside Models.
  async function loadAdminWebSearch() {
    const generation = ++webSearchGeneration;
    setLoadingWebSearch(true);
    try {
      const answer = await call<WebSearchConfigView>("GET", "/api/host/admin/web-search");
      if (generation === webSearchGeneration) setWebSearch(answer);
    } catch (reason) {
      if (generation === webSearchGeneration) reportAdminError(reason);
    } finally {
      if (generation === webSearchGeneration) setLoadingWebSearch(false);
    }
  }

  async function updateWebSearch(config: StoredWebSearchConfig): Promise<boolean> {
    if (deps.busy()) return false;
    let saved = false;
    await deps.withBusy(async () => {
      const input: AdminWebSearchUpdateInput = { config };
      const answer = await call<WebSearchConfigView>("PUT", "/api/host/admin/web-search", input);
      setWebSearch(answer);
      deps.setNotice(t("console.admin.webSearch.saved"));
      saved = true;
    });
    return saved;
  }

  async function setWebSearchKey(apiKey: string): Promise<boolean> {
    if (deps.busy()) return false;
    let saved = false;
    await deps.withBusy(async () => {
      const input: AdminWebSearchKeyInput = { api_key: apiKey };
      const answer = await call<WebSearchConfigView>(
        "PUT",
        "/api/host/admin/web-search/key",
        input,
      );
      setWebSearch(answer);
      deps.setNotice(t("console.admin.webSearch.key.saved"));
      saved = true;
    });
    return saved;
  }

  async function clearWebSearchKey(): Promise<void> {
    if (deps.busy()) return;
    await deps.withBusy(async () => {
      const answer = await call<WebSearchConfigView>("DELETE", "/api/host/admin/web-search/key");
      setWebSearch(answer);
      deps.setNotice(t("console.admin.webSearch.key.cleared"));
    });
  }

  // A diagnostic test is not a write, so it keeps its state in the section
  // instead of taking the Console's global busy flag or notice.
  function testWebSearch(): Promise<WebSearchTestResult> {
    return call<WebSearchTestResult>("POST", "/api/host/admin/web-search/test");
  }

  // Reads the Deployment's hosted usage. The selected period and family stay in
  // the controller so the tab reopens on the Operator's last view.
  async function loadAdminUsage(
    period: UsagePeriod = usagePeriod(),
    kind: UsageKind = usageKind(),
  ): Promise<void> {
    setUsagePeriod(period);
    setUsageKind(kind);
    setLoadingUsage(true);
    const generation = ++usageGeneration;
    try {
      const query = new URLSearchParams({ period: USAGE_PERIOD_QUERY[period] });
      // An `all` read leaves the family off the request, so a Host that does not
      // know `kind` still answers.
      if (kind !== "all") query.set("kind", kind);
      const usage = await call<AdminUsageSummary>(
        "GET",
        `/api/host/admin/usage?${query.toString()}`,
      );
      if (generation === usageGeneration) setAdminUsage(usage);
    } catch (reason) {
      if (generation === usageGeneration) reportAdminError(reason);
    } finally {
      if (generation === usageGeneration) setLoadingUsage(false);
    }
  }

  async function toggleLedger(accountId: string) {
    if (expandedCreditAccount() === accountId) {
      setExpandedCreditAccount(null);
      return;
    }
    setExpandedCreditAccount(accountId);
    await loadCreditDetail(accountId);
  }

  async function toggleGlobalPause(): Promise<void> {
    if (deps.busy()) return;
    if (!armedGlobalPause()) {
      setArmedGlobalPause(true);
      return;
    }
    const paused = !(deploymentConfig()?.managed_models_paused ?? false);
    await deps.withBusy(async () => {
      const answer = await call<BillingConfigResponse>("PATCH", "/api/host/admin/billing/config", {
        managed_models_paused: paused,
      });
      setArmedGlobalPause(false);
      setDeploymentConfig(answer.config);
      setCreditsOverview((current) => (current ? { ...current, config: answer.config } : current));
      deps.setNotice(t(paused ? "console.admin.models.paused" : "console.admin.models.active"));
    });
  }

  async function saveInitialCredit(microUsd: number): Promise<boolean> {
    if (deps.busy()) return false;
    let saved = false;
    await deps.withBusy(async () => {
      const answer = await call<BillingConfigResponse>("PATCH", "/api/host/admin/billing/config", {
        default_initial_credit_micro_usd: microUsd,
      });
      setDeploymentConfig(answer.config);
      setCreditsOverview((current) => (current ? { ...current, config: answer.config } : current));
      deps.setNotice(t("console.admin.credits.saveInitial"));
      saved = true;
    });
    return saved;
  }

  async function saveHostedComputeRate(microUsdPerHour: number): Promise<boolean> {
    if (deps.busy()) return false;
    let saved = false;
    await deps.withBusy(async () => {
      const answer = await call<BillingConfigResponse>("PATCH", "/api/host/admin/billing/config", {
        hosted_compute_rate_micro_usd_per_hour: microUsdPerHour,
      });
      setDeploymentConfig(answer.config);
      setCreditsOverview((current) => (current ? { ...current, config: answer.config } : current));
      deps.setNotice(t("console.admin.compute.saved"));
      saved = true;
    });
    return saved;
  }

  async function saveCatalogCreditScale(
    creditsPerUsd: number,
    resyncCatalogPrices: boolean,
  ): Promise<boolean> {
    if (deps.busy()) return false;
    let saved = false;
    await deps.withBusy(async () => {
      const answer = await call<BillingConfigResponse>("PATCH", "/api/host/admin/billing/config", {
        catalog_credits_per_usd: creditsPerUsd,
        ...(resyncCatalogPrices ? { resync_catalog_prices: true } : {}),
      });
      setDeploymentConfig(answer.config);
      setCreditsOverview((current) => (current ? { ...current, config: answer.config } : current));
      if (resyncCatalogPrices) {
        await loadAdminModels();
      }
      deps.setNotice(
        answer.resynced_models !== undefined
          ? t("console.admin.models.scale.savedResynced", { count: answer.resynced_models })
          : t("console.admin.models.scale.saved"),
      );
      saved = true;
    });
    return saved;
  }

  // The first press arms the switch; the second writes it, so a live pause
  // cannot happen on a stray click.
  async function toggleHostedComputePaused(): Promise<void> {
    if (deps.busy()) return;
    if (!armedComputePause()) {
      setArmedComputePause(true);
      return;
    }
    const paused = !(
      deploymentConfig()?.hosted_compute_paused ??
      creditsOverview()?.config.hosted_compute_paused ??
      false
    );
    await deps.withBusy(async () => {
      const answer = await call<BillingConfigResponse>("PATCH", "/api/host/admin/billing/config", {
        hosted_compute_paused: paused,
      });
      setArmedComputePause(false);
      setDeploymentConfig(answer.config);
      setCreditsOverview((current) => (current ? { ...current, config: answer.config } : current));
      deps.setNotice(t(paused ? "console.admin.compute.paused" : "console.admin.compute.active"));
    });
  }

  async function addProvider(input: AdminAddProviderInput): Promise<boolean> {
    if (deps.busy()) return false;
    setProviderConnectError(null);
    let added = false;
    await deps.withBusy(async () => {
      try {
        await call<AdminProviderCreatedResponse>("POST", "/api/host/admin/providers", input);
      } catch (reason) {
        setProviderConnectError(
          reason instanceof HostError && reason.status === 503
            ? t("console.error.generic")
            : messageFor(reason),
        );
        throw reason;
      }
      // The Web search view reflects whether a DeepSeek Provider is available
      // for Automatic reuse, so it must refresh with the Provider list.
      await Promise.all([loadAdminModels(), loadAdminWebSearch()]);
      deps.setNotice(t("console.admin.models.providerConnect"));
      added = true;
    });
    return added;
  }

  async function previewProvider(
    input: AdminPreviewProviderInput,
  ): Promise<AdminPreviewModelsResponse> {
    setPreviewingProvider(true);
    try {
      return await call<AdminPreviewModelsResponse>(
        "POST",
        "/api/host/admin/providers/preview",
        input,
      );
    } finally {
      setPreviewingProvider(false);
    }
  }

  async function previewProviderModels(
    input: AdminPreviewProviderInput,
  ): Promise<AdminPreviewModel[]> {
    const answer = await previewProvider(input);
    return answer.models;
  }

  async function testProviderDraft(
    input: AdminTestProviderDraftInput,
  ): Promise<AdminProviderTestResponse> {
    return await call<AdminProviderTestResponse>("POST", "/api/host/admin/providers/test", input);
  }

  async function testProvider(providerId: string): Promise<AdminProviderTestResponse> {
    return await call<AdminProviderTestResponse>(
      "POST",
      `/api/host/admin/providers/${encodeURIComponent(providerId)}/test`,
    );
  }

  async function updateProvider(
    providerId: string,
    patch: AdminUpdateProviderInput,
  ): Promise<boolean> {
    if (deps.busy()) return false;
    let updated = false;
    await deps.withBusy(async () => {
      await call<AdminProviderUpdatedResponse>(
        "PATCH",
        `/api/host/admin/providers/${encodeURIComponent(providerId)}`,
        patch,
      );
      await Promise.all([loadAdminModels(), loadAdminWebSearch()]);
      deps.setNotice(t("console.admin.models.providerUpdated"));
      updated = true;
    });
    return updated;
  }

  async function refreshProvider(
    providerId: string,
  ): Promise<AdminProviderRefreshedResponse | null> {
    if (deps.busy()) return null;
    let result: AdminProviderRefreshedResponse | null = null;
    await deps.withBusy(async () => {
      result = await call<AdminProviderRefreshedResponse>(
        "POST",
        `/api/host/admin/providers/${encodeURIComponent(providerId)}/refresh`,
      );
      await loadAdminModels();
      deps.setNotice(
        result.added_count > 0
          ? t("console.admin.models.refreshedAdded", { count: result.added_count })
          : t("console.admin.models.refreshedUpToDate"),
      );
    });
    return result;
  }

  async function addModel(providerId: string, input: AdminAddModelInput): Promise<boolean> {
    if (deps.busy()) return false;
    let added = false;
    await deps.withBusy(async () => {
      await call<AdminModelUpdatedResponse>(
        "POST",
        `/api/host/admin/providers/${encodeURIComponent(providerId)}/models`,
        input,
      );
      await loadAdminModels();
      deps.setNotice(t("console.admin.models.modelAdded"));
      added = true;
    });
    return added;
  }

  async function removeModel(modelId: string): Promise<boolean> {
    if (deps.busy()) return false;
    let removed = false;
    await deps.withBusy(async () => {
      await call("DELETE", `/api/host/admin/models/${encodeURIComponent(modelId)}`);
      await loadAdminModels();
      deps.setNotice(t("console.admin.models.modelRemoved"));
      removed = true;
    });
    return removed;
  }

  async function removeProvider(provider: AdminProviderView): Promise<void> {
    if (deps.busy()) return;
    if (armedRemoveProvider() !== provider.id) {
      setArmedRemoveProvider(provider.id);
      return;
    }
    await deps.withBusy(async () => {
      await call("DELETE", `/api/host/admin/providers/${encodeURIComponent(provider.id)}`);
      setArmedRemoveProvider(null);
      await Promise.all([loadAdminModels(), loadAdminWebSearch()]);
      deps.setNotice(provider.name);
    });
  }

  async function updateModel(modelId: string, patch: AdminUpdateModelInput): Promise<boolean> {
    if (deps.busy()) return false;
    let updated = false;
    await deps.withBusy(async () => {
      await call<AdminModelUpdatedResponse>(
        "PATCH",
        `/api/host/admin/models/${encodeURIComponent(modelId)}`,
        patch,
      );
      await loadAdminModels();
      updated = true;
    });
    return updated;
  }

  async function adjustCredit(
    accountId: string,
    kind: "grant" | "revoke",
    amountMicroUsd: number,
    note: string,
  ): Promise<boolean> {
    if (deps.busy()) return false;
    let done = false;
    await deps.withBusy(async () => {
      await call("POST", `/api/host/admin/credits/${encodeURIComponent(accountId)}/${kind}`, {
        amount_micro_usd: amountMicroUsd,
        ...(note.trim() === "" ? {} : { note: note.trim() }),
      });
      await loadAdminCredits();
      if (expandedCreditAccount() === accountId) {
        await loadCreditDetail(accountId);
      }
      deps.setNotice(
        t(kind === "grant" ? "console.admin.credits.grant" : "console.admin.credits.revoke"),
      );
      done = true;
    });
    return done;
  }

  async function toggleSuspendCredit(row: AdminAccountCreditRow): Promise<void> {
    if (deps.busy()) return;
    if (armedSuspendCredit() !== row.account_id) {
      setArmedSuspendCredit(row.account_id);
      return;
    }
    const nextSuspended = !row.suspended;
    await deps.withBusy(async () => {
      await call("PATCH", `/api/host/admin/credits/${encodeURIComponent(row.account_id)}`, {
        suspended: nextSuspended,
      });
      setArmedSuspendCredit(null);
      await loadAdminCredits();
      deps.setNotice(
        t(nextSuspended ? "console.admin.credits.suspended" : "console.admin.credits.resume"),
      );
    });
  }

  function disarmBilling() {
    setArmedGlobalPause(false);
    setArmedComputePause(false);
    setArmedRemoveProvider(null);
    setArmedSuspendCredit(null);
  }

  function resetAdminBilling() {
    setDeploymentConfig(null);
    setCatalogVendors([]);
    setAdminProviders([]);
    setAdminModels([]);
    setCreditsOverview(null);
    setCreditDetails({});
    setExpandedCreditAccount(null);
    setAccountBilling(null);
    setLoadingAccountBilling(false);
    setAccountBillingPeriod("days30");
    // The next Operator on this tab sees the default period and family rather
    // than the previous session's last read.
    usageGeneration += 1;
    modelsGeneration += 1;
    billingConfigGeneration += 1;
    creditsGeneration += 1;
    creditDetailGeneration += 1;
    accountBillingGeneration += 1;
    webSearchGeneration += 1;
    setAdminUsage(null);
    setWebSearch(null);
    setLoadingWebSearch(false);
    setUsagePeriod("month");
    setUsageKind("all");
    setLoadingModels(false);
    setModelsLoaded(false);
    setProviderConnectError(null);
    setLoadingCredits(false);
    setLoadingUsage(false);
    disarmBilling();
  }

  return {
    deploymentConfig,
    catalogVendors,
    adminProviders,
    adminModels,
    creditsOverview,
    creditDetails,
    expandedCreditAccount,
    accountBilling,
    loadingAccountBilling,
    accountBillingPeriod,
    loadingModels,
    modelsLoaded,
    previewingProvider,
    providerConnectError,
    loadingCredits,
    adminUsage,
    loadingUsage,
    usagePeriod,
    usageKind,
    armedGlobalPause,
    setArmedGlobalPause,
    armedComputePause,
    setArmedComputePause,
    armedRemoveProvider,
    setArmedRemoveProvider,
    armedSuspendCredit,
    setArmedSuspendCredit,
    loadBillingConfig,
    loadAdminModels,
    peekAdminModels,
    loadAdminCredits,
    loadAccountBilling,
    loadAdminWebSearch,
    loadAdminUsage,
    toggleLedger,
    toggleGlobalPause,
    saveInitialCredit,
    saveHostedComputeRate,
    saveCatalogCreditScale,
    toggleHostedComputePaused,
    addProvider,
    updateProvider,
    refreshProvider,
    testProvider,
    testProviderDraft,
    previewProvider,
    previewProviderModels,
    removeProvider,
    addModel,
    updateModel,
    removeModel,
    updateWebSearch,
    setWebSearchKey,
    clearWebSearchKey,
    testWebSearch,
    adjustCredit,
    toggleSuspendCredit,
    disarmBilling,
    resetAdminBilling,
    webSearch,
    loadingWebSearch,
  };
}

export type AdminBillingController = ReturnType<typeof createAdminBillingActions>;
