// The Credits tab's Deployment usage read: the Host route names periods in a
// short form, and an `all` read leaves the family off the request.
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setLocale, t } from "@/shared/i18n";
import { createAdminBillingActions } from "./adminBillingActions";

function controller(setError: (message: string | null) => void = () => {}) {
  return createAdminBillingActions({
    busy: () => false,
    withBusy: async (action) => action(),
    setNotice: () => {},
    setError,
  });
}

function answer(body: unknown): Response {
  return new Response(JSON.stringify(body), {
    status: 200,
    headers: { "content-type": "application/json" },
  });
}

beforeEach(() => setLocale("en-US"));
afterEach(() => vi.restoreAllMocks());

describe("admin Deployment usage", () => {
  it("asks for the chosen period and family", async () => {
    const fetchSpy = vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(
      answer({
        period: "days7",
        kind: "compute",
        total_cost_micro_usd: 500_000,
        model_cost_micro_usd: 0,
        compute_cost_micro_usd: 500_000,
        compute_seconds: 9_000,
        compute_sessions: 3,
        cache_savings_micro_usd: 0,
        active_remaining_exposure_micro_usd: 0,
        usage: {
          uncached_input: 0,
          cache_read: 0,
          cache_write: 0,
          output: 0,
          reasoning: 0,
          web_search_requests: 0,
        },
        calls: 0,
        daily: [],
        by_space: [],
        by_computer: [],
        by_model: [],
      }),
    );
    const billing = controller();
    await billing.loadAdminUsage("days7", "compute");
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/admin/usage?period=7d&kind=compute",
      expect.objectContaining({ method: "GET", credentials: "include" }),
    );
    expect(billing.usagePeriod()).toBe("days7");
    expect(billing.usageKind()).toBe("compute");
    expect(billing.adminUsage()?.compute_cost_micro_usd).toBe(500_000);
  });

  it("leaves the family off an All read for a Host that does not know it", async () => {
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(answer({ period: "month", total_cost_micro_usd: 0 }));
    const billing = controller();
    await billing.loadAdminUsage("month", "all");
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/admin/usage?period=month",
      expect.objectContaining({ method: "GET" }),
    );
  });

  it("forgets the last usage read when someone else opens the tab", async () => {
    vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(
      answer({ period: "days7", total_cost_micro_usd: 0, daily: [], by_space: [] }),
    );
    const billing = controller();
    await billing.loadAdminUsage("days7", "compute");
    expect(billing.adminUsage()).not.toBeNull();

    billing.resetAdminBilling();
    flush();

    // The previous Operator's period and family must not leak into the next
    // session on this tab.
    expect(billing.adminUsage()).toBeNull();
    expect(billing.usagePeriod()).toBe("month");
    expect(billing.usageKind()).toBe("all");
  });

  it("ignores a usage read that answers after sign-out", async () => {
    let resolve!: (response: Response) => void;
    vi.spyOn(globalThis, "fetch").mockImplementationOnce(
      () =>
        new Promise<Response>((done) => {
          resolve = done;
        }),
    );
    const billing = controller();
    const pending = billing.loadAdminUsage("days7", "compute");
    billing.resetAdminBilling();
    resolve(answer({ period: "days7", total_cost_micro_usd: 1 }));
    await pending;
    flush();
    expect(billing.adminUsage()).toBeNull();
    expect(billing.usagePeriod()).toBe("month");
    expect(billing.usageKind()).toBe("all");
  });

  it("ignores a Models read that answers after sign-out", async () => {
    let release!: (response: Response) => void;
    const gate = new Promise<Response>((resolve) => {
      release = resolve;
    });
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const path = String(input);
      if (path === "/api/host/admin/providers") return gate;
      if (path === "/api/host/admin/models") {
        return answer({ models: [], config: null });
      }
      if (path === "/api/host/admin/catalog") return answer({ vendors: [] });
      throw new Error(`unexpected request ${path}`);
    });
    const billing = controller();

    const pending = billing.loadAdminModels();
    billing.resetAdminBilling();
    release(answer({ providers: [{ id: "hp-1", name: "Hosted" }], config: null }));
    await pending;
    flush();

    expect(billing.adminProviders()).toEqual([]);
    expect(billing.loadingModels()).toBe(false);
  });

  it("names a failed Credits read with the shared refusal copy", async () => {
    // A 403 body carries the refusal code messageFor maps.
    vi.spyOn(globalThis, "fetch").mockResolvedValue(
      new Response(
        JSON.stringify({ code: "email_unverified", message: "verify your email first" }),
        { status: 403, headers: { "content-type": "application/json" } },
      ),
    );
    const errors: (string | null)[] = [];
    const billing = controller((message) => errors.push(message));

    await billing.loadAdminCredits();

    expect(errors).toEqual([t("error.emailUnverified")]);
    expect(billing.loadingCredits()).toBe(false);
  });

  it("clears Operator A's rows before Operator B's Models and Credits load", async () => {
    let phase: "a" | "b" = "a";
    let releaseProviders!: (response: Response) => void;
    const pendingProviders = new Promise<Response>((resolve) => {
      releaseProviders = resolve;
    });
    const overviewConfig = {
      managed_models_paused: false,
      hosted_compute_rate_micro_usd_per_hour: 0,
      hosted_compute_paused: false,
      default_initial_credit_micro_usd: 0,
      catalog_credits_per_usd: 1_000,
      catalog_credits_per_usd_configured: false,
      default_model_id: null,
      updated_at: 0,
    };
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const path = String(input);
      if (path === "/api/host/admin/providers") {
        if (phase === "b") return pendingProviders;
        return answer({ providers: [{ id: "hp-a", name: "Operator A" }], config: null });
      }
      if (path === "/api/host/admin/models") {
        return answer({ models: [{ id: "hm-a" }], config: null });
      }
      if (path === "/api/host/admin/catalog") return answer({ vendors: [{ id: "openai" }] });
      if (path === "/api/host/admin/credits") {
        return answer({ config: overviewConfig, accounts: [] });
      }
      throw new Error(`unexpected request ${path}`);
    });
    const billing = controller();

    await billing.loadAdminModels();
    await billing.loadAdminCredits();
    expect(billing.adminProviders().map((provider) => provider.id)).toEqual(["hp-a"]);
    expect(billing.adminModels().map((model) => model.id)).toEqual(["hm-a"]);
    expect(billing.creditsOverview()).not.toBeNull();
    expect(billing.deploymentConfig()).not.toBeNull();

    billing.resetAdminBilling();
    flush();
    expect(billing.deploymentConfig()).toBeNull();
    expect(billing.catalogVendors()).toEqual([]);
    expect(billing.adminProviders()).toEqual([]);
    expect(billing.adminModels()).toEqual([]);
    expect(billing.creditsOverview()).toBeNull();
    expect(billing.creditDetails()).toEqual({});
    expect(billing.expandedCreditAccount()).toBeNull();
    expect(billing.accountBilling()).toBeNull();
    expect(billing.loadingModels()).toBe(false);
    expect(billing.loadingCredits()).toBe(false);

    phase = "b";
    const pending = billing.loadAdminModels();
    expect(billing.adminProviders()).toEqual([]);
    expect(billing.adminModels()).toEqual([]);
    expect(billing.creditsOverview()).toBeNull();
    releaseProviders(answer({ providers: [{ id: "hp-b", name: "Operator B" }], config: null }));
    await pending;
    flush();
    expect(billing.adminProviders().map((provider) => provider.id)).toEqual(["hp-b"]);
  });

  it("loads self-service Account billing for the chosen period and clears it on reset", async () => {
    const fetchSpy = vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(
      answer({
        credit: {
          granted_micro_usd: 5_000_000,
          spent_micro_usd: 1_200_000,
          compute_spent_micro_usd: 200_000,
          model_spent_micro_usd: 1_000_000,
          remaining_micro_usd: 3_800_000,
          suspended: false,
          global_paused: false,
          low_credit: false,
          exhausted: false,
        },
        compute_supported: true,
        compute_rate_micro_usd_per_hour: 60_000,
        compute_paused: false,
        usage: {
          period: "days7",
          total_cost_micro_usd: 1_200_000,
          model_cost_micro_usd: 1_000_000,
          compute_cost_micro_usd: 200_000,
          compute_seconds: 12_000,
          compute_sessions: 2,
          cache_savings_micro_usd: 0,
          usage: {
            uncached_input: 0,
            cache_read: 0,
            cache_write: 0,
            output: 0,
            reasoning: 0,
            web_search_requests: 0,
          },
          calls: 6,
          daily: [],
          by_model: [],
          by_space: [],
        },
        grants: [],
      }),
    );
    const billing = controller();
    await billing.loadAccountBilling("days7");
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/billing?period=7d",
      expect.objectContaining({ method: "GET", credentials: "include" }),
    );
    expect(billing.accountBillingPeriod()).toBe("days7");
    expect(billing.accountBilling()?.credit?.remaining_micro_usd).toBe(3_800_000);

    billing.resetAdminBilling();
    flush();
    expect(billing.accountBilling()).toBeNull();
    expect(billing.accountBillingPeriod()).toBe("days30");
  });
});

describe("admin Deployment Providers", () => {
  it("refreshes Deployment web search after connecting and removing a Provider", async () => {
    const calls: string[] = [];
    const webSearch = {
      mode: "auto",
      provider: "auto",
      has_api_key: true,
      has_dedicated_key: false,
    };
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const path = String(input);
      const method = init?.method ?? "GET";
      calls.push(`${method} ${path}`);
      if (path === "/api/host/admin/providers" && method === "POST") {
        return answer({
          provider: {
            id: "hp-1",
            name: "DeepSeek",
            protocol: "chat_completions",
            base_url: "https://api.deepseek.com",
            vendor: "deepseek",
            enabled: true,
            created_at: 0,
            updated_at: 0,
            model_count: 1,
            published_count: 1,
          },
          models: [],
        });
      }
      if (path === "/api/host/admin/providers/hp-1" && method === "DELETE") return answer({});
      if (path === "/api/host/admin/providers") return answer({ providers: [], config: null });
      if (path === "/api/host/admin/models") return answer({ models: [], config: null });
      if (path === "/api/host/admin/catalog") return answer({ vendors: [] });
      if (path === "/api/host/admin/web-search") return answer(webSearch);
      throw new Error(`unexpected request ${path}`);
    });
    const billing = controller();

    expect(await billing.addProvider({ vendor: "deepseek", api_key: "sk-test" })).toBe(true);
    expect(calls).toContain("POST /api/host/admin/providers");
    expect(calls.filter((entry) => entry === "GET /api/host/admin/web-search")).toHaveLength(1);
    expect(billing.webSearch()).toEqual(webSearch);

    const provider = {
      id: "hp-1",
      name: "DeepSeek",
    } as Parameters<typeof billing.removeProvider>[0];
    await billing.removeProvider(provider);
    calls.length = 0;
    await billing.removeProvider(provider);
    expect(calls).toContain("DELETE /api/host/admin/providers/hp-1");
    expect(calls.filter((entry) => entry === "GET /api/host/admin/web-search")).toHaveLength(1);
    expect(billing.webSearch()).toEqual(webSearch);
  });
});
