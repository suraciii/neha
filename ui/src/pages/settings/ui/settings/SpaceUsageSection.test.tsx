// Space Usage & Limits: the member table's coverage marks and the Space
// Computers table's Owner column. A Local Deployment keeps runtime but hides
// the compute price.
import { cleanup, render } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { Account, SpaceQuotaGetResult, UsageSummaryResult } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import SpaceUsageSection from "./SpaceUsageSection";

const owner: Account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" };

const emptyUsage = {
  uncached_input: 0,
  cache_read: 0,
  cache_write: 0,
  output: 0,
  reasoning: 0,
};

function summary(overrides: Partial<UsageSummaryResult> = {}): UsageSummaryResult {
  return {
    scope: "space",
    period: "month",
    total_cost_micro_usd: 1_000_000,
    model_cost_micro_usd: 600_000,
    compute_cost_micro_usd: 400_000,
    compute_seconds: 3_600,
    compute_sessions: 2,
    compute_rate_micro_usd_per_hour: 60_000,
    hosted_compute_paused: false,
    cache_savings_micro_usd: 0,
    usage: emptyUsage,
    run_count: 2,
    call_count: 2,
    unpriced_calls: 1,
    space_provided_cost_micro_usd: 1_000_000,
    space_owned_cost_micro_usd: 600_000,
    deployment_cost_micro_usd: 400_000,
    personal_cost_micro_usd: 0,
    daily: [],
    by_model: [],
    by_bot: [],
    by_origin: [],
    by_computer: [
      {
        computer_name: "Default Computer",
        is_default: true,
        deleted: false,
        owner_name: "Linus",
        owner_user_id: "u3",
        sessions: 2,
        seconds: 3_600,
        cost_micro_usd: 400_000,
      },
      {
        computer_name: "Build",
        is_default: false,
        deleted: false,
        owner_user_id: "u2",
        sessions: 1,
        seconds: 600,
        cost_micro_usd: 100_000,
      },
      {
        computer_name: "Old",
        is_default: false,
        deleted: true,
        sessions: 1,
        seconds: 600,
        cost_micro_usd: 100_000,
      },
    ] as unknown as UsageSummaryResult["by_computer"],
    by_member: [
      {
        user_id: "u1",
        display_name: "Ada",
        role: "owner",
        month_spent_micro_usd: 1_000_000,
        period_spent_micro_usd: 1_000_000,
        space_cost_micro_usd: 600_000,
        deployment_cost_micro_usd: 400_000,
        compute_cost_micro_usd: 400_000,
        compute_seconds: 3_600,
        compute_sessions: 2,
        usage: emptyUsage,
        calls: 2,
        unpriced_calls: 1,
        mode: "unlimited",
        effective_limit_micro_usd: undefined,
        exhausted: false,
      },
    ],
    ...overrides,
  };
}

function quota(): SpaceQuotaGetResult {
  return {
    month_key: "2026-12",
    resets_at: "2027-01-01T00:00:00Z",
    default_monthly_limit_micro_usd: 25_000_000,
    members: [],
    unpriced_space_models: [],
    deployment_credit: {
      granted_micro_usd: 100_000_000,
      spent_micro_usd: 12_500_000,
      compute_spent_micro_usd: 2_500_000,
      model_spent_micro_usd: 10_000_000,
      remaining_micro_usd: 87_500_000,
      suspended: false,
      global_paused: false,
      low_credit: false,
      exhausted: false,
    },
  };
}

function renderSection(
  options: {
    summary?: UsageSummaryResult;
    isLocalDeployment?: boolean;
    computeSupported?: boolean;
  } = {},
) {
  return render(() => (
    <SpaceUsageSection
      shown
      account={owner}
      period="month"
      summary={options.summary ?? summary()}
      summaryStatus="ready"
      quota={quota()}
      quotaStatus="ready"
      computeSupported={options.computeSupported ?? true}
      isLocalDeployment={options.isLocalDeployment}
      busy={false}
      onPeriod={async () => {}}
      onRefresh={async () => {}}
      onSetDefaultLimit={async () => true}
      onSetMemberLimit={async () => true}
      onOpenModels={() => {}}
    />
  ));
}

beforeEach(() => setLocale("en-US"));

afterEach(() => cleanup());

describe("SpaceUsageSection Space Computers", () => {
  it("names each Computer's owner and falls back to the Member list or id", () => {
    const view = renderSection();
    expect(view.getByRole("columnheader", { name: "Owner" })).toBeTruthy();
    const rows = [...view.container.querySelectorAll<HTMLTableRowElement>("tbody tr")];
    const defaultRow = rows.find((row) => row.textContent?.includes("Default Computer"));
    const buildRow = rows.find((row) => row.textContent?.includes("Build"));
    const deletedRow = rows.find((row) => row.textContent?.includes("Old (deleted)"));
    expect(defaultRow?.textContent).toContain("Linus");
    expect(buildRow?.textContent).toContain("u2");
    expect(deletedRow?.textContent).toContain("—");
  });

  it("marks an unpriced Member total with the same coverage suffix as Personal Usage", () => {
    const view = renderSection();
    const row = [...view.container.querySelectorAll<HTMLTableRowElement>("tbody tr")].find(
      (known) => known.textContent?.includes("Ada"),
    );
    if (!row) throw new Error("missing member row");
    const cells = [...row.querySelectorAll("td")].map((cell) => cell.textContent?.trim());
    // Models: $0.60 plus one unpriced call; Total: $1.00 plus the same mark.
    expect(cells).toContain("$0.60+");
    expect(cells).toContain("$1.00+");
  });

  it("marks unpriced by-Model rows and the Model split instead of $0.00", () => {
    const view = renderSection({
      summary: summary({
        total_cost_micro_usd: 0,
        model_cost_micro_usd: 0,
        compute_cost_micro_usd: 0,
        compute_seconds: 0,
        compute_sessions: 0,
        space_owned_cost_micro_usd: 0,
        deployment_cost_micro_usd: 0,
        call_count: 2,
        unpriced_calls: 2,
        by_model: [
          {
            provider_scope: "space",
            provider_name: "Space",
            model_name: "Unpriced Model",
            calls: 2,
            usage: emptyUsage,
            cost_micro_usd: 0,
            cache_savings_micro_usd: 0,
            unpriced_calls: 2,
          },
        ],
      }),
    });
    const row = [...view.container.querySelectorAll<HTMLTableRowElement>("tbody tr")].find(
      (known) => known.textContent?.includes("Unpriced Model"),
    );
    if (!row) throw new Error("missing by-Model row");
    expect(row.textContent).toContain("Unknown");
    expect(row.textContent).toContain("2 unpriced");
    expect(row.textContent).not.toContain("$0.00");
    expect(view.container.textContent).toContain(
      "Deployment Models Unknown · Space Models Unknown",
    );
  });

  it("hides the compute price in a Local Deployment but keeps the runtime", () => {
    const view = renderSection({ isLocalDeployment: true });
    expect(view.queryByRole("columnheader", { name: "Cost" })).toBeNull();
    expect(view.container.textContent).toContain("1h");
    expect(view.container.textContent).not.toContain("Hosted Computers $0.40");
    // The Member row's Computers cell keeps the runtime alone: a $0.00 price
    // would claim a charge that a Local Deployment never makes.
    const row = [...view.container.querySelectorAll<HTMLTableRowElement>("tbody tr")].find(
      (known) => known.textContent?.includes("Ada"),
    );
    if (!row) throw new Error("missing member row");
    const cells = [...row.querySelectorAll("td")].map((cell) => cell.textContent?.trim());
    expect(cells).toContain("1h");
    expect(cells.some((cell) => cell?.includes("$0.40"))).toBe(false);
  });

  it("marks the no-Compute cost split instead of $0.00 when pricing is missing", () => {
    const view = renderSection({
      computeSupported: false,
      summary: summary({
        total_cost_micro_usd: 0,
        model_cost_micro_usd: 0,
        compute_cost_micro_usd: 0,
        compute_seconds: 0,
        compute_sessions: 0,
        space_owned_cost_micro_usd: 0,
        deployment_cost_micro_usd: 0,
        call_count: 3,
        unpriced_calls: 3,
        by_computer: [],
      }),
    });
    expect(view.container.textContent).toContain("Deployment Unknown · Space Unknown");
    expect(view.container.textContent).not.toContain("Deployment $0.00");
  });
});
