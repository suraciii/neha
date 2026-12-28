// The Credits tab owns two operator views: Account credits & hosted pricing
// policy, and Deployment-wide usage (by Account, Space, Computer, and day).
import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { UsagePeriod } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import type { UsageKind } from "@/shared/lib/usage";
import type { AdminBillingController } from "../model/adminBillingActions";
import type {
  AdminAccountCreditRow,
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
  default_initial_credit_micro_usd: 5_000_000,
  catalog_credits_per_usd: 1_000,
  catalog_credits_per_usd_configured: false,
  default_model_id: null,
  updated_at: 0,
};

function accountRow(overrides: Partial<AdminAccountCreditRow> = {}): AdminAccountCreditRow {
  return {
    account_id: "acct-1",
    display_name: "Ada Lovelace",
    email: "ada@example.test",
    account_status: "active",
    space_count: 2,
    granted_micro_usd: 10_000_000,
    spent_micro_usd: 1_500_000,
    compute_spent_micro_usd: 500_000,
    compute_seconds: 9_000,
    remaining_micro_usd: 8_500_000,
    suspended: false,
    updated_at: 0,
    ...overrides,
  };
}

function creditsOverview(accounts: AdminAccountCreditRow[] = [accountRow()]): AdminCreditsOverview {
  return {
    config,
    compute_supported: true,
    total_granted_micro_usd: accounts.reduce((sum, r) => sum + r.granted_micro_usd, 0),
    total_spent_micro_usd: accounts.reduce((sum, r) => sum + r.spent_micro_usd, 0),
    total_compute_spent_micro_usd: accounts.reduce(
      (sum, r) => sum + (r.compute_spent_micro_usd ?? 0),
      0,
    ),
    total_compute_seconds: accounts.reduce((sum, r) => sum + (r.compute_seconds ?? 0), 0),
    active_remaining_exposure_micro_usd: accounts.reduce(
      (sum, r) => sum + r.remaining_micro_usd,
      0,
    ),
    accounts,
  };
}

function usageSummary(kind: UsageKind): AdminUsageSummary {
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
    by_account: [
      {
        account_id: "acct-1",
        display_name: "Ada Lovelace",
        email: "ada@example.test",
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
        remaining_micro_usd: 8_500_000,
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

function billingController(accounts?: AdminAccountCreditRow[]) {
  const [credits, setCredits] = createSignal<AdminCreditsOverview | null>(
    creditsOverview(accounts),
  );
  const [armed, setArmed] = createSignal(false);
  const [usage, setUsage] = createSignal<AdminUsageSummary | null>(usageSummary("all"));
  const [usageKind, setUsageKind] = createSignal<UsageKind>("all");
  const [usagePeriod, setUsagePeriod] = createSignal<UsagePeriod>("month");
  const saveHostedComputeRate = vi.fn(async () => true);
  const saveInitialCredit = vi.fn(async () => true);
  const adjustCredit = vi.fn(async () => true);
  const toggleHostedComputePaused = vi.fn(async () => {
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
    expandedCreditAccount: () => null,
    creditDetails: () => ({}),
    toggleLedger: async () => {},
    adjustCredit,
    toggleSuspendCredit: async () => {},
    disarmBilling: () => {},
  } as unknown as AdminBillingController;
  return {
    billing,
    saveHostedComputeRate,
    toggleHostedComputePaused,
    loadAdminUsage,
    adjustCredit,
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

describe("AdminCreditsTab hosted pricing and Account adjustments", () => {
  it("rejects a malformed rate without saving, and saves a valid one", async () => {
    const { container, controller } = renderTab();
    const input = rateInput(container);
    await waitFor(() => expect(input.value).toBe("60"));

    fireEvent.input(input, { target: { value: "not-a-rate" } });
    flush();
    fireEvent.submit(input.closest("form") as HTMLFormElement);
    await waitFor(() =>
      expect(container.textContent).toContain("Enter an hourly rate from 0 to 1,000,000 credits."),
    );
    expect(controller.saveHostedComputeRate).not.toHaveBeenCalled();

    fireEvent.input(input, { target: { value: "65" } });
    flush();
    fireEvent.submit(input.closest("form") as HTMLFormElement);
    await waitFor(() => expect(controller.saveHostedComputeRate).toHaveBeenCalledWith(65_000));
  });

  it("pauses every Hosted Computer only after the inline confirmation", async () => {
    const { container, getByRole, controller } = renderTab();
    fireEvent.click(getByRole("button", { name: "Pause Hosted Computers" }));
    await waitFor(() => expect(controller.toggleHostedComputePaused).toHaveBeenCalledTimes(1));
    expect(container.textContent).toContain("Confirm pause");
    fireEvent.click(getByRole("button", { name: "Confirm pause" }));
    await waitFor(() => expect(controller.toggleHostedComputePaused).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(container.textContent).toContain("Hosted Computers are paused"));
  });

  it("opens an on-demand Adjust panel for one Account and submits grant or revoke", async () => {
    const { getByRole, getByPlaceholderText, queryByPlaceholderText, controller } = renderTab();
    expect(queryByPlaceholderText("Credits")).toBeNull();

    fireEvent.click(getByRole("button", { name: "Adjust" }));
    flush();
    const amount = getByPlaceholderText("Credits") as HTMLInputElement;
    const note = getByPlaceholderText("Audit note") as HTMLInputElement;
    const panel = amount.closest("form") as HTMLFormElement;

    fireEvent.input(amount, { target: { value: "12500" } });
    fireEvent.input(note, { target: { value: "Starter top-up" } });
    flush();
    fireEvent.submit(panel);
    await waitFor(() =>
      expect(controller.adjustCredit).toHaveBeenCalledWith(
        "acct-1",
        "grant",
        12_500_000,
        "Starter top-up",
      ),
    );
  });

  it("reveals search and status filters once at least 8 Accounts exist", () => {
    const small = renderTab();
    expect(small.queryByRole("searchbox")).toBeNull();
    cleanup();

    const many = Array.from({ length: 8 }, (_, index) =>
      accountRow({
        account_id: `acct-${index}`,
        display_name: index === 7 ? "Grace Hopper" : `Member ${index}`,
        email: index === 7 ? "grace@example.test" : `member${index}@example.test`,
        remaining_micro_usd: index === 7 ? 0 : 5_000_000,
        suspended: index === 6,
      }),
    );
    const { container, getByRole } = renderTab(billingController(many));
    const search = getByRole("searchbox") as HTMLInputElement;
    expect(search).toBeTruthy();

    fireEvent.click(getByRole("button", { name: "Suspended" }));
    flush();
    expect(container.textContent).toContain("Member 6");
    expect(container.textContent).not.toContain("Grace Hopper");

    fireEvent.click(getByRole("button", { name: "All" }));
    flush();
    fireEvent.input(search, { target: { value: "grace@" } });
    flush();
    expect(container.textContent).toContain("Grace Hopper");
    expect(container.textContent).not.toContain("Member 0");
  });
});

describe("AdminCreditsTab Deployment usage", () => {
  it("switches to the Usage view and narrows between Models and Computers", async () => {
    const { container, queryAllByRole, getAllByRole, getByRole, controller } = renderTab();
    // Credits view is active first; Usage stays behind the segmented switch.
    expect(container.textContent).not.toContain("Usage by Account");
    fireEvent.click(getByRole("button", { name: "Usage" }));
    flush();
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
    expect(queryAllByRole("columnheader", { name: "Calls" }).length).toBeGreaterThan(0);

    fireEvent.click(chip("Computers"));
    await waitFor(() =>
      expect(controller.loadAdminUsage).toHaveBeenCalledWith(undefined, "compute"),
    );
    await waitFor(() => expect(chip("Computers").getAttribute("aria-pressed")).toBe("true"));
    expect(chip("All").getAttribute("aria-pressed")).toBe("false");

    expect(container.textContent).toContain("Hosted Computer credits");
    expect(queryAllByRole("columnheader", { name: "Models" })).toHaveLength(0);
    expect(queryAllByRole("columnheader", { name: "Calls" })).toHaveLength(0);
    expect(getAllByRole("columnheader", { name: "Computers" }).length).toBeGreaterThan(0);
    expect(getAllByRole("columnheader", { name: "Runtime" }).length).toBeGreaterThan(0);
    expect(container.textContent).toContain("2h 30m");

    const [acctRow] = usageRows(container, "Usage by Account");
    expect(acctRow?.[0]).toContain("Ada Lovelace");
    expect(acctRow?.[1]).toBe("500 credits");
    expect(acctRow?.[2]).toBe("2h 30m");
    expect(acctRow?.[3]).toBe("500 credits");
    expect(acctRow?.[4]).toBe("8,500 credits");

    // Space usage rows are a drill-down only and carry no Remaining column.
    const [spaceRow] = usageRows(container, "Usage by Space");
    expect(spaceRow).toHaveLength(4);
    expect(spaceRow?.[0]).toContain("Studio");
    expect(spaceRow?.[1]).toBe("500 credits");
    expect(spaceRow?.[2]).toBe("2h 30m");
    expect(spaceRow?.[3]).toBe("500 credits");
  });

  it("splits Account and Space usage rows into Models and Computers under a credits total", () => {
    const { container, getByRole } = renderTab();
    fireEvent.click(getByRole("button", { name: "Usage" }));
    flush();

    const [acctRow] = usageRows(container, "Usage by Account");
    expect(acctRow?.[0]).toContain("Ada Lovelace");
    expect(acctRow?.[1]).toBe("1,000 credits");
    expect(acctRow?.[2]).toBe("500 credits");
    expect(acctRow?.[3]).toBe("2h 30m");
    expect(acctRow?.[4]).toBe("1,500 credits");
    expect(acctRow?.[5]).toBe("8,500 credits");

    const [spaceRow] = usageRows(container, "Usage by Space");
    expect(spaceRow).toHaveLength(5);
    expect(spaceRow?.[0]).toContain("Studio");
    expect(spaceRow?.[1]).toBe("1,000 credits");
    expect(spaceRow?.[2]).toBe("500 credits");
    expect(spaceRow?.[3]).toBe("2h 30m");
    expect(spaceRow?.[4]).toBe("1,500 credits");
    expect(container.textContent).toContain("Usage by Computer");
  });
});
