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
        usage: { uncached_input: 0, cache_read: 0, cache_write: 0, output: 0, reasoning: 0 },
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
});
