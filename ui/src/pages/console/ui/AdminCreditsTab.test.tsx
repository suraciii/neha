// The Credits tab owns two operator surfaces: the global hosted pricing switch
// and the Deployment-wide usage read. These tests pin the rate validation, the
// two-press pause, and the Models/Computers narrowing without a live Host.
import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { UsagePeriod } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import type { UsageKind } from "@/shared/lib/usage";
import type { AdminBillingController } from "../model/adminBillingActions";
import type {
  AdminCreditsOverview,
  AdminUsageSummary,
  HostDeploymentConfig,
} from "../model/hostTypes";
import AdminCreditsTab from "./AdminCreditsTab";

const config: HostDeploymentConfig = {
  managed_models_paused: false,
  hosted_compute_rate_micro_usd_per_hour: 60_000,
  hosted_compute_paused: false,
  hosted_compute_rate_configured: false,
  registration_mode: "invite_only",
  default_space_quota: 0,
  default_initial_credit_micro_usd: 0,
  default_model_id: null,
  updated_at: 0,
};

function creditsOverview(): AdminCreditsOverview {
  return {
    config,
    compute_supported: true,
    total_granted_micro_usd: 10_000_000,
    total_spent_micro_usd: 1_500_000,
    total_compute_spent_micro_usd: 500_000,
    total_compute_seconds: 9_000,
    active_remaining_exposure_micro_usd: 8_500_000,
    deleted_frozen_remaining_micro_usd: 0,
    spaces: [],
  };
}

function usageSummary(kind: UsageKind): AdminUsageSummary {
  // The Host reports each family's own total; with `compute` the Space row's
  // `cost_micro_usd` is the compute total, and with `all` it is Models +
  // Computers. The row split reads the same contract in both views.
  const costs =
    kind === "model"
      ? { total: 1_000_000, model: 1_000_000, compute: 0, seconds: 0, sessions: 0, calls: 4 }
      : kind === "compute"
        ? { total: 500_000, model: 0, compute: 500_000, seconds: 9_000, sessions: 3, calls: 0 }
        : {
            total: 1_500_000,
            model: 1_000_000,
            compute: 500_000,
            seconds: 9_000,
            sessions: 3,
            calls: 4,
          };
  return {
    period: "month",
    kind,
    total_cost_micro_usd: costs.total,
    model_cost_micro_usd: costs.model,
    compute_cost_micro_usd: costs.compute,
    compute_seconds: costs.seconds,
    compute_sessions: costs.sessions,
    cache_savings_micro_usd: 0,
    active_remaining_exposure_micro_usd: 8_500_000,
    usage: {
      uncached_input: 10,
      cache_read: 0,
      cache_write: 0,
      output: 20,
      reasoning: 0,
      web_search_requests: 0,
    },
    calls: costs.calls,
    daily: [
      {
        day: "2026-12-10",
        cost_micro_usd: costs.total,
        compute_cost_micro_usd: costs.compute,
        compute_seconds: costs.seconds,
        tokens: 30,
        calls: costs.calls,
      },
    ],
    by_space: [
      {
        space_id: "s1",
        space_name: "Studio",
        space_address: "studio",
        calls: costs.calls,
        usage: {
          uncached_input: 10,
          cache_read: 0,
          cache_write: 0,
          output: 20,
          reasoning: 0,
          web_search_requests: 0,
        },
        cost_micro_usd: costs.total,
        compute_cost_micro_usd: costs.compute,
        compute_seconds: costs.seconds,
        remaining_micro_usd: 4_500_000,
      },
    ],
    by_computer: [
      {
        space_id: "s1",
        computer_id: "c1",
        sessions: costs.sessions,
        seconds: costs.seconds,
        cost_micro_usd: costs.compute,
      },
    ],
    by_model: [],
  };
}

function billingController() {
  const [credits, setCredits] = createSignal<AdminCreditsOverview | null>(creditsOverview());
  const [armed, setArmed] = createSignal(false);
  const [usage, setUsage] = createSignal<AdminUsageSummary | null>(usageSummary("all"));
  const [usageKind, setUsageKind] = createSignal<UsageKind>("all");
  const [usagePeriod, setUsagePeriod] = createSignal<UsagePeriod>("month");
  const saveHostedComputeRate = vi.fn(async () => true);
  const saveInitialCredit = vi.fn(async () => true);
  const toggleHostedComputePaused = vi.fn(async () => {
    // One call arms the switch; the next writes it, as the controller does.
    if (!armed()) {
      setArmed(true);
      return;
    }
    setArmed(false);
    setCredits((current) =>
      current
        ? {
            ...current,
            config: {
              ...current.config,
              hosted_compute_paused: !current.config.hosted_compute_paused,
            },
          }
        : current,
    );
  });
  const loadAdminUsage = vi.fn(async (period?: UsagePeriod, kind?: UsageKind) => {
    if (period !== undefined) setUsagePeriod(period);
    if (kind !== undefined) {
      setUsageKind(kind);
      setUsage(usageSummary(kind));
    }
  });
  const billing = {
    creditsOverview: credits,
    loadingCredits: () => false,
    adminUsage: usage,
    loadingUsage: () => false,
    usagePeriod,
    usageKind,
    loadAdminUsage,
    saveInitialCredit,
    saveHostedComputeRate,
    toggleHostedComputePaused,
    armedComputePause: armed,
    setArmedComputePause: setArmed,
    armedGlobalPause: () => false,
    setArmedGlobalPause: () => {},
    armedSuspendCredit: () => null,
    setArmedSuspendCredit: () => {},
    expandedCreditSpace: () => null,
    creditDetails: () => ({}),
    toggleLedger: async () => {},
    adjustCredit: async () => true,
    toggleSuspendCredit: async () => {},
    disarmBilling: () => {},
  } as unknown as AdminBillingController;
  return {
    billing,
    saveHostedComputeRate,
    toggleHostedComputePaused,
    loadAdminUsage,
  };
}

function renderTab(controller = billingController()) {
  const view = render(() => (
    <AdminCreditsTab billing={controller.billing} busy={false} domain="neha.example" />
  ));
  return { ...view, controller };
}

function rateInput(container: HTMLElement): HTMLInputElement {
  const found = container.querySelector<HTMLInputElement>('input[name="hosted_compute_rate_usd"]');
  if (!found) throw new Error("no hosted compute rate field");
  return found;
}

// One row of a Deployment usage table, by its caption. A Space row is the
// surface that proves Models and Computers stay separate amounts under one
// family total.
function usageRows(container: HTMLElement, caption: string): string[][] {
  const table = [...container.querySelectorAll("table")].find((candidate) =>
    candidate.querySelector("caption")?.textContent?.includes(caption),
  );
  if (!table) throw new Error(`no ${caption} table`);
  return [...table.querySelectorAll("tbody tr")].map((row) =>
    [...row.querySelectorAll("td")].map((cell) => (cell.textContent ?? "").trim()),
  );
}

beforeEach(() => {
  setLocale("en-US");
  Object.defineProperty(window, "requestAnimationFrame", {
    configurable: true,
    value: (callback: FrameRequestCallback) => setTimeout(() => callback(0), 0),
  });
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("AdminCreditsTab hosted pricing", () => {
  it("rejects a malformed rate without saving, and saves a valid one", async () => {
    const { container, controller } = renderTab();
    const input = rateInput(container);
    await waitFor(() => expect(input.value).toBe("0.06"));

    fireEvent.input(input, { target: { value: "not-a-rate" } });
    flush();
    fireEvent.submit(input.closest("form") as HTMLFormElement);
    await waitFor(() =>
      expect(container.textContent).toContain("Enter an hourly rate from 0 to 1000."),
    );
    expect(controller.saveHostedComputeRate).not.toHaveBeenCalled();

    fireEvent.input(input, { target: { value: "0.065" } });
    flush();
    fireEvent.submit(input.closest("form") as HTMLFormElement);
    await waitFor(() => expect(controller.saveHostedComputeRate).toHaveBeenCalledWith(65_000));
  });

  it("pauses every Hosted Computer only after the inline confirmation", async () => {
    const { container, getByRole, controller } = renderTab();
    fireEvent.click(getByRole("button", { name: "Pause Hosted Computers" }));
    await waitFor(() => expect(controller.toggleHostedComputePaused).toHaveBeenCalledTimes(1));
    // The first press arms the switch; nothing has been written yet.
    expect(container.textContent).toContain("Confirm pause");
    fireEvent.click(getByRole("button", { name: "Confirm pause" }));
    await waitFor(() => expect(controller.toggleHostedComputePaused).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(container.textContent).toContain("Hosted Computers are paused"));
  });
});

describe("AdminCreditsTab Deployment usage", () => {
  it("shows the period and family filters and reads the chosen family", async () => {
    const { container, queryAllByRole, getAllByRole, controller } = renderTab();
    expect(container.textContent).toContain("Deployment usage");
    const kindFilter = container.querySelector<HTMLElement>('[aria-label="Usage family"]');
    if (!kindFilter) throw new Error("no usage family filter");
    const chip = (label: string) => {
      const found = [...kindFilter.querySelectorAll<HTMLButtonElement>("button")].find(
        (button) => button.textContent?.trim() === label,
      );
      if (!found) throw new Error(`no ${label} usage chip`);
      return found;
    };
    expect(chip("All").getAttribute("aria-pressed")).toBe("true");
    // The All read counts Model calls, so its day table keeps the Calls column.
    expect(queryAllByRole("columnheader", { name: "Calls" }).length).toBeGreaterThan(0);
    fireEvent.click(chip("Computers"));
    await waitFor(() =>
      expect(controller.loadAdminUsage).toHaveBeenCalledWith(undefined, "compute"),
    );
    await waitFor(() => expect(chip("Computers").getAttribute("aria-pressed")).toBe("true"));
    expect(chip("All").getAttribute("aria-pressed")).toBe("false");

    // A Computers read hides the Model-only columns and keeps the runtime.
    expect(container.textContent).toContain("Hosted Computer cost");
    expect(queryAllByRole("columnheader", { name: "Models" })).toHaveLength(0);
    // A Computers-only day counts no Model calls, so its always-zero Calls
    // column would be noise.
    expect(queryAllByRole("columnheader", { name: "Calls" })).toHaveLength(0);
    expect(getAllByRole("columnheader", { name: "Computers" }).length).toBeGreaterThan(0);
    expect(getAllByRole("columnheader", { name: "Runtime" }).length).toBeGreaterThan(0);
    expect(container.textContent).toContain("2h 30m");

    // The Space row's cost is the compute-only total the Host reports for this
    // family, not the Model+Compute total of the All read.
    const [row] = usageRows(container, "Usage by Space");
    expect(row?.[0]).toContain("Studio");
    expect(row?.[1]).toBe("$0.50");
    expect(row?.[2]).toBe("2h 30m");
    expect(row?.[3]).toBe("$0.50");
    expect(row?.[4]).toBe("$4.50");
  });

  it("splits each Space row into Models and Computers under a cost total", () => {
    const { container } = renderTab();
    expect(container.textContent).toContain("Usage by Space");
    // `cost_micro_usd` is Models + Computers, so the Models cell is the
    // difference and the Cost cell the total. The sum must not read as Models
    // alone (a row would then show $1.50 there and $1.50 again as cost).
    const [row] = usageRows(container, "Usage by Space");
    expect(row?.[0]).toContain("Studio");
    expect(row?.[1]).toBe("$1.00");
    expect(row?.[2]).toBe("$0.50");
    expect(row?.[3]).toBe("2h 30m");
    expect(row?.[4]).toBe("$1.50");
    expect(row?.[5]).toBe("$4.50");
    expect(container.textContent).toContain("Usage by Computer");
  });
});
