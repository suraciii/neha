//! Operator Deployment hosted Models and Account Credits state & HTTP actions.

import { createSignal } from "solid-js";
import type {
  StoredWebSearchConfig,
  UsagePeriod,
  WebSearchConfigView,
  WebSearchTestResult,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import type { UsageKind } from "@/shared/lib/usage";
import { call } from "./hostApi";
import type {
  AccountBillingOverview,
  AdminAccountCreditDetail,
  AdminAccountCreditRow,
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
  AdminProvidersResponse,
  AdminProviderView,
  AdminUpdateModelInput,
  AdminUsageSummary,
  AdminWebSearchKeyInput,
  AdminWebSearchUpdateInput,
  BillingConfigResponse,
  HostDeploymentConfig,
} from "./hostTypes";

export interface AdminBillingDeps {
  busy: () => boolean;
  withBusy: <T>(action: () => Promise<T>) => Promise<T | undefined>;
  setNotice: (message: string | null) => void;
  setError: (message: string | null) => void;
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
  const [previewingProvider, setPreviewingProvider] = createSignal(false);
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
    } catch (reason) {
      if (generation === modelsGeneration) deps.setError(messageFor(reason));
    } finally {
      if (generation === modelsGeneration) setLoadingModels(false);
    }
  }

  async function loadBillingConfig() {
    const generation = ++billingConfigGeneration;
    try {
      const answer = await call<BillingConfigResponse>("GET", "/api/host/admin/billing/config");
      if (generation === billingConfigGeneration) setDeploymentConfig(answer.config);
    } catch (reason) {
      if (generation === billingConfigGeneration) deps.setError(messageFor(reason));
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
      if (generation === creditsGeneration) deps.setError(messageFor(reason));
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
      if (generation === creditDetailGeneration) deps.setError(messageFor(reason));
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
      if (generation === webSearchGeneration) deps.setError(messageFor(reason));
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
      if (generation === usageGeneration) {
        deps.setError(messageFor(reason));
      }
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
    let added = false;
    await deps.withBusy(async () => {
      await call<AdminProviderCreatedResponse>("POST", "/api/host/admin/providers", input);
      // The Web search view reflects whether a DeepSeek Provider is available
      // for Automatic reuse, so it must refresh with the Provider list.
      await Promise.all([loadAdminModels(), loadAdminWebSearch()]);
      deps.setNotice(t("console.admin.models.providerConnect"));
      added = true;
    });
    return added;
  }

  async function previewProviderModels(
    input: AdminPreviewProviderInput,
  ): Promise<AdminPreviewModel[]> {
    setPreviewingProvider(true);
    try {
      const answer = await call<AdminPreviewModelsResponse>(
        "POST",
        "/api/host/admin/providers/preview",
        input,
      );
      return answer.models;
    } finally {
      setPreviewingProvider(false);
    }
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
    previewingProvider,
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
    loadAdminCredits,
    loadAccountBilling,
    loadAdminWebSearch,
    loadAdminUsage,
    toggleLedger,
    toggleGlobalPause,
    saveInitialCredit,
    saveHostedComputeRate,
    toggleHostedComputePaused,
    addProvider,
    previewProviderModels,
    removeProvider,
    updateModel,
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
